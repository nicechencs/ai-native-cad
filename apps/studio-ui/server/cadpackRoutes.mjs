import { createHash, timingSafeEqual } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";

const MAX_HLOD_CHUNK_BYTES = 16 * 1024 * 1024;
const MAX_TREE_CHUNK_BYTES = 32 * 1024 * 1024;
const MAX_CADPACK_BYTES = 1024 * 1024 * 1024;
const MAX_CADPACK_CHUNKS = 8192;
const MAX_DIGEST_JSON_BYTES = 12 * 1024;
const MAX_DIGEST_COMPONENTS = 10;
const MAX_DIGEST_LABEL_BYTES = 32;
const DEFAULT_TREE_SEARCH_LIMIT = 100;
const CADPACK_MAGIC = Buffer.from("CPK1");
const CADPACK_ALIGNMENT = 64;
const CADPACK_HEADER_SIZE = 64;
const CADPACK_ENTRY_SIZE = 64;
const CHUNK_KIND_VIRTUAL_TREE = 4;
const SESSION_ROUTE = /^\/api\/v1\/sessions\/([^/]+)\/(tree\/search|tree|interface-digest|hlod-chunks\/([^/]+))$/;

export function createCadpackRoutes({ httpError, readJsonBody, sendJson, isInsideWorkspace }) {
  // Session ids become workspace file names. Reject the same escapes the project
  // bridge rejects before any path is joined.
  function assertSessionId(id) {
    if (typeof id !== "string" || id.length === 0 || id.length > 256) {
      throw httpError(400, "Invalid session id");
    }
    if (id.toLowerCase().endsWith(".cadpack")) {
      if (/[<>:"|?*#\\\p{Cc}]/u.test(id) || id.split("/").some((part) => !part || /[. ]$/.test(part))) {
        throw httpError(400, "Invalid session id");
      }
    } else if (/[<>:"|?*/\\\u0000-\u001f\u007f]/.test(id) || id.includes("..") || /[. ]$/.test(id)) {
      throw httpError(400, "Invalid session id");
    }
  }

  function decodePathToken(token, label) {
    if (typeof token !== "string" || token.length === 0 || token.includes("%00") || token.includes("\0")) {
      throw httpError(400, `Invalid ${label}`);
    }
    let decoded;
    try {
      decoded = decodeURIComponent(token);
    } catch {
      throw httpError(400, `Invalid ${label}`);
    }
    if (decoded.includes("\0")) throw httpError(400, `Invalid ${label}`);
    return decoded;
  }

  function matchSessionRoute(reqUrl) {
    const raw = typeof reqUrl === "string" ? reqUrl : "/";
    const queryAt = raw.indexOf("?");
    const pathname = queryAt === -1 ? raw : raw.slice(0, queryAt);
    const match = SESSION_ROUTE.exec(pathname);
    if (!match) return null;
    const resource = match[2];
    if (resource === "tree") return { kind: "tree", sessionToken: match[1] };
    if (resource === "tree/search") return { kind: "search", sessionToken: match[1] };
    if (resource === "interface-digest") return { kind: "digest", sessionToken: match[1] };
    return { kind: "hlod", sessionToken: match[1], chunkToken: match[3] };
  }

  function readQueryInt(params, name, fallback, { required = false, min = 0, max } = {}) {
    const raw = params.get(name);
    if (raw === null || raw === "") {
      if (required) throw httpError(400, `Expected '${name}' to be an integer`);
      return fallback;
    }
    if (!/^(?:0|[1-9]\d{0,15})$/.test(raw)) {
      throw httpError(400, `Expected '${name}' to be an integer`);
    }
    const value = Number(raw);
    if (!Number.isSafeInteger(value) || value < min || (max !== undefined && value > max)) {
      throw httpError(400, `Expected '${name}' to be an integer`);
    }
    return value;
  }

  function requireUnit(value, fieldName) {
    if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
      throw httpError(422, `Expected '${fieldName}' to be a non-negative integer`);
    }
    return value;
  }

  function requireText(value, fieldName) {
    if (typeof value !== "string") throw httpError(422, `Expected '${fieldName}' to be a string`);
    return value;
  }

  function requireBool(value, fieldName) {
    if (typeof value !== "boolean") throw httpError(422, `Expected '${fieldName}' to be a boolean`);
    return value;
  }

  function requireVec3Field(value, fieldName) {
    if (!Array.isArray(value) || value.length !== 3 || !value.every((item) => typeof item === "number" && Number.isFinite(item))) {
      throw httpError(400, `Expected '${fieldName}' to be three finite numbers`);
    }
    return [value[0], value[1], value[2]];
  }

  function normalizeTreeNode(node, index) {
    if (!node || typeof node !== "object" || Array.isArray(node)) {
      throw httpError(422, `Virtual tree node ${index} is invalid`);
    }
    return {
      instance_id: requireUnit(node.instance_id, `nodes[${index}].instance_id`),
      parent_id: node.parent_id === null ? null : requireUnit(node.parent_id, `nodes[${index}].parent_id`),
      prototype_id: requireUnit(node.prototype_id, `nodes[${index}].prototype_id`),
      name: requireText(node.name, `nodes[${index}].name`),
      part_number: requireText(node.part_number, `nodes[${index}].part_number`),
      bbox_min_mm: requireVec3Field(node.bbox_min_mm, `nodes[${index}].bbox_min_mm`),
      bbox_max_mm: requireVec3Field(node.bbox_max_mm, `nodes[${index}].bbox_max_mm`),
      frozen_lightweight: requireBool(node.frozen_lightweight, `nodes[${index}].frozen_lightweight`),
      ...(node.origin_mm !== undefined ? { origin_mm: requireVec3Field(node.origin_mm, `nodes[${index}].origin_mm`) } : {}),
      ...(node.rotation_deg !== undefined ? { rotation_deg: requireVec3Field(node.rotation_deg, `nodes[${index}].rotation_deg`) } : {}),
    };
  }

  function parsePrototypeChunks(raw) {
    if (raw == null) return {};
    if (typeof raw !== "object" || Array.isArray(raw)) {
      throw httpError(422, "Cadpack prototype_chunks must be an object");
    }
    const out = {};
    for (const [protoKey, entry] of Object.entries(raw)) {
      if (!/^(?:0|[1-9]\d{0,15})$/.test(protoKey)) {
        throw httpError(422, `Invalid prototype_chunks key '${protoKey}'`);
      }
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        throw httpError(422, `Invalid prototype_chunks entry for prototype ${protoKey}`);
      }
      const normalized = {};
      for (const level of ["hlod0", "hlod1", "hlod2"]) {
        if (entry[level] !== undefined && entry[level] !== null) {
          normalized[level] = requireUnit(entry[level], `prototype_chunks[${protoKey}].${level}`);
        }
      }
      if (Object.keys(normalized).length > 0) {
        out[protoKey] = normalized;
      }
    }
    return out;
  }

  function mergePrototypeChunks(target, source) {
    if (!source) return target;
    for (const [protoKey, entry] of Object.entries(source)) {
      target[protoKey] = {
        ...(target[protoKey] ?? {}),
        ...entry,
      };
    }
    return target;
  }

  function parseHld1Header(bytes, expectedKind = null) {
    if (!Buffer.isBuffer(bytes) || bytes.length < 56) return null;
    if (bytes.subarray(0, 4).toString("ascii") !== "HLD1") return null;
    const version = bytes.readUInt32LE(4);
    if (version !== 1) return null;
    const prototypeId = bytes.readUInt32LE(8);
    const levelByte = bytes.readUInt8(12);
    if (levelByte > 2) return null;
    if (expectedKind !== null && levelByte !== expectedKind) return null;
    return { prototypeId, levelKey: `hlod${levelByte}` };
  }

  function extractHld1PrototypeChunksFromMap(chunks) {
    const out = {};
    for (const [chunkId, bytes] of chunks.entries()) {
      const parsed = parseHld1Header(bytes, null);
      if (!parsed) continue;
      const key = String(parsed.prototypeId);
      out[key] = { ...(out[key] ?? {}), [parsed.levelKey]: chunkId };
    }
    return out;
  }

  function toByteBuffer(value, fieldName) {
    if (Buffer.isBuffer(value)) return Buffer.from(value);
    if (value instanceof Uint8Array) return Buffer.from(value);
    if (Array.isArray(value) && value.every((item) => Number.isInteger(item) && item >= 0 && item <= 255)) {
      return Buffer.from(value);
    }
    throw httpError(422, `Expected '${fieldName}' to be bytes`);
  }

  function normalizeChunks(chunks) {
    const map = new Map();
    if (chunks == null) return map;
    if (typeof chunks !== "object" || Array.isArray(chunks)) {
      throw httpError(422, "Session chunks must be an object keyed by chunk id");
    }
    for (const [key, value] of Object.entries(chunks)) {
      if (!/^(?:0|[1-9]\d{0,15})$/.test(key)) {
        throw httpError(422, "Chunk id must be a non-negative integer");
      }
      const bytes = toByteBuffer(value, `chunks.${key}`);
      if (bytes.length > MAX_HLOD_CHUNK_BYTES) {
        throw httpError(413, "HLOD chunk is larger than 16 MiB");
      }
      map.set(Number(key), bytes);
    }
    return map;
  }

  function isValidBox(min, max) {
    for (let axis = 0; axis < 3; axis += 1) {
      if (!Number.isFinite(min[axis]) || !Number.isFinite(max[axis]) || min[axis] > max[axis]) return false;
    }
    return true;
  }

  function boxesIntersect(aMin, aMax, bMin, bMax) {
    if (!isValidBox(aMin, aMax) || !isValidBox(bMin, bMax)) return false;
    for (let axis = 0; axis < 3; axis += 1) {
      if (aMax[axis] < bMin[axis] || aMin[axis] > bMax[axis]) return false;
    }
    return true;
  }

  function pageTree(nodes, offset, limit, prototypeChunks) {
    const start = offset >= nodes.length ? nodes.length : offset;
    const available = nodes.length - start;
    const count = limit > available ? available : limit;
    return {
      offset,
      limit,
      total_count: nodes.length,
      ...(prototypeChunks && Object.keys(prototypeChunks).length > 0 ? { prototype_chunks: prototypeChunks } : {}),
      nodes: nodes.slice(start, start + count),
    };
  }

  function searchTree(nodes, query, limit) {
    const needle = query.toLowerCase();
    const hits = [];
    for (const node of nodes) {
      if (node.name.toLowerCase().includes(needle) || node.part_number.toLowerCase().includes(needle)) {
        hits.push(node.instance_id);
        if (hits.length === limit) break;
      }
    }
    return hits;
  }

  function boundLabel(text) {
    const bytes = Buffer.from(text, "utf8");
    if (bytes.length <= MAX_DIGEST_LABEL_BYTES) return { text, truncated: false };
    let end = MAX_DIGEST_LABEL_BYTES;
    while (end > 0 && (bytes[end] & 0xc0) === 0x80) end -= 1;
    return { text: bytes.subarray(0, end).toString("utf8"), truncated: true };
  }

  function buildInterfaceSummary(roiMin, roiMax, matches) {
    let labelsTruncated = false;
    const components = [];
    for (const node of matches) {
      if (components.length >= MAX_DIGEST_COMPONENTS) break;
      const name = boundLabel(node.name);
      const partNumber = boundLabel(node.part_number);
      labelsTruncated ||= name.truncated || partNumber.truncated;
      components.push({
        instance_id: node.instance_id,
        prototype_id: node.prototype_id,
        name: name.text,
        part_number: partNumber.text,
        bbox_min_mm: node.bbox_min_mm,
        bbox_max_mm: node.bbox_max_mm,
        frozen_lightweight: node.frozen_lightweight,
      });
    }
    const payload = {
      schema_version: "1.0",
      roi_min_mm: roiMin,
      roi_max_mm: roiMax,
      components,
      total_matches: matches.length,
      labels_truncated: labelsTruncated,
      truncated: labelsTruncated || matches.length > components.length,
    };
    let json = JSON.stringify(payload);
    while (Buffer.byteLength(json, "utf8") >= MAX_DIGEST_JSON_BYTES && payload.components.length > 0) {
      payload.components.pop();
      payload.truncated = true;
      json = JSON.stringify(payload);
    }
    if (Buffer.byteLength(json, "utf8") >= MAX_DIGEST_JSON_BYTES) {
      payload.components = [];
      payload.labels_truncated = false;
      payload.truncated = matches.length > 0;
      json = JSON.stringify(payload);
    }
    return json;
  }

  function memorySession(id, nodes, chunks, explicitPrototypeChunks) {
    const prototypeChunks = explicitPrototypeChunks && Object.keys(explicitPrototypeChunks).length > 0
      ? explicitPrototypeChunks
      : extractHld1PrototypeChunksFromMap(chunks);
    return {
      id,
      nodes,
      prototypeChunks,
      async readChunk(chunkId) {
        const bytes = chunks.get(chunkId);
        if (!bytes) throw httpError(404, `HLOD chunk ${chunkId} not found (HTTP 404)`);
        return bytes;
      },
    };
  }

  function readU64LE(buffer, offset) {
    const low = buffer.readUInt32LE(offset);
    const high = buffer.readUInt32LE(offset + 4);
    if (high !== 0) throw httpError(422, "Cadpack field is too large");
    return low;
  }

  function parseCadpackHeader(header, fileSize) {
    if (header.length < CADPACK_HEADER_SIZE || !header.subarray(0, 4).equals(CADPACK_MAGIC)) {
      throw httpError(422, "Invalid cadpack magic");
    }
    const version = header.readUInt32LE(4);
    if (version !== 1) throw httpError(422, `Unsupported cadpack format version ${version}`);
    const directoryOffset = readU64LE(header, 8);
    const count = header.readUInt32LE(16);
    const entrySize = header.readUInt32LE(20);
    const totalSize = readU64LE(header, 24);
    if (directoryOffset < CADPACK_HEADER_SIZE || directoryOffset % CADPACK_ALIGNMENT !== 0) {
      throw httpError(422, "Cadpack directory is not 64-byte aligned");
    }
    if (entrySize !== CADPACK_ENTRY_SIZE) throw httpError(422, "Unsupported cadpack directory entry size");
    if (totalSize !== fileSize) throw httpError(422, "Cadpack total size does not match the file");
    if (count > MAX_CADPACK_CHUNKS) throw httpError(422, "Cadpack directory is too large");
    const directoryBytes = count * CADPACK_ENTRY_SIZE;
    const directoryEnd = directoryOffset + directoryBytes;
    if (directoryEnd > fileSize) throw httpError(422, "Cadpack directory is outside the file");
    return { directoryOffset, count, directoryEnd };
  }

  function parseCadpackDirectory(directory, directoryOffset, directoryEnd, fileSize) {
    if (directory.length % CADPACK_ENTRY_SIZE !== 0) {
      throw httpError(422, "Cadpack directory is truncated");
    }
    const entries = [];
    const seen = new Set();
    for (let index = 0; index < directory.length; index += CADPACK_ENTRY_SIZE) {
      const chunkId = directory.readUInt32LE(index);
      const kind = directory.readUInt32LE(index + 4);
      const offset = readU64LE(directory, index + 8);
      const length = readU64LE(directory, index + 16);
      if (kind > 5) throw httpError(422, "Cadpack directory has an unknown chunk kind");
      if (seen.has(chunkId)) throw httpError(422, `Cadpack chunk id ${chunkId} is duplicated`);
      seen.add(chunkId);
      if (offset % CADPACK_ALIGNMENT !== 0) throw httpError(422, "Cadpack chunk is not 64-byte aligned");
      const end = offset + length;
      if (offset < CADPACK_HEADER_SIZE || end > fileSize) {
        throw httpError(422, "Cadpack chunk range is outside the file");
      }
      if (length > 0 && !(end <= directoryOffset || offset >= directoryEnd)) {
        throw httpError(422, "Cadpack chunk overlaps directory");
      }
      entries.push({
        chunkId,
        kind,
        offset,
        length,
        sha256: Buffer.from(directory.subarray(index + 24, index + 56)),
      });
    }
    const ranges = entries
      .filter((entry) => entry.length > 0)
      .map((entry) => ({ start: entry.offset, end: entry.offset + entry.length }))
      .sort((left, right) => left.start - right.start);
    for (let index = 1; index < ranges.length; index += 1) {
      if (ranges[index].start < ranges[index - 1].end) {
        throw httpError(422, "Cadpack chunk ranges overlap");
      }
    }
    return entries;
  }

  function verifyChunkHash(entry, bytes) {
    if (bytes.length !== entry.length) throw httpError(422, "Cadpack chunk length does not match the directory");
    const actual = createHash("sha256").update(bytes).digest();
    if (!timingSafeEqual(actual, entry.sha256)) {
      throw httpError(422, `SHA-256 verification failed for chunk ${entry.chunkId}`);
    }
  }

  function parseTreePayload(bytes) {
    let value;
    try {
      value = JSON.parse(bytes.toString("utf8"));
    } catch {
      throw httpError(422, "Cadpack virtual tree is not JSON");
    }
    const list = Array.isArray(value) ? value : value?.nodes;
    if (!Array.isArray(list)) throw httpError(422, "Cadpack virtual tree is missing nodes");
    const prototypeChunks = !Array.isArray(value) && value?.prototype_chunks != null
      ? parsePrototypeChunks(value.prototype_chunks)
      : {};
    return {
      nodes: list.map((node, index) => normalizeTreeNode(node, index)),
      prototypeChunks,
    };
  }

  function treeNodesFromEntries(entries, readPayload) {
    const nodes = [];
    const prototypeChunks = {};
    for (const entry of entries) {
      if (entry.kind !== CHUNK_KIND_VIRTUAL_TREE || entry.length === 0) continue;
      if (entry.length > MAX_TREE_CHUNK_BYTES) throw httpError(422, "Cadpack virtual tree is too large");
      const payload = readPayload(entry);
      verifyChunkHash(entry, payload);
      const parsed = parseTreePayload(payload);
      nodes.push(...parsed.nodes);
      mergePrototypeChunks(prototypeChunks, parsed.prototypeChunks);
    }
    return { nodes, prototypeChunks };
  }

  function sessionFromCadpackBuffer(id, buffer) {
    const header = parseCadpackHeader(buffer, buffer.length);
    const directory = buffer.subarray(header.directoryOffset, header.directoryEnd);
    const entries = parseCadpackDirectory(directory, header.directoryOffset, header.directoryEnd, buffer.length);
    const { nodes, prototypeChunks } = treeNodesFromEntries(entries, (entry) => buffer.subarray(entry.offset, entry.offset + entry.length));
    const chunks = new Map();
    const hld1Chunks = {};
    for (const entry of entries) {
      if (entry.kind > 2) continue;
      if (entry.length > MAX_HLOD_CHUNK_BYTES) throw httpError(413, "HLOD chunk is larger than 16 MiB");
      const payload = Buffer.from(buffer.subarray(entry.offset, entry.offset + entry.length));
      verifyChunkHash(entry, payload);
      chunks.set(entry.chunkId, payload);
      const parsedHeader = parseHld1Header(payload, null);
      if (parsedHeader) {
        const key = String(parsedHeader.prototypeId);
        hld1Chunks[key] = { ...(hld1Chunks[key] ?? {}), [parsedHeader.levelKey]: entry.chunkId };
      }
    }
    const resolvedPrototypeChunks = Object.keys(prototypeChunks).length > 0 ? prototypeChunks : hld1Chunks;
    return memorySession(id, nodes, chunks, resolvedPrototypeChunks);
  }

  async function readExact(filePath, offset, length) {
    if (!Number.isSafeInteger(offset) || !Number.isSafeInteger(length) || offset < 0 || length < 0) {
      throw httpError(422, "Invalid cadpack range");
    }
    const handle = await fs.open(filePath, "r");
    try {
      const buffer = Buffer.alloc(length);
      let filled = 0;
      while (filled < length) {
        const { bytesRead } = await handle.read(buffer, filled, length - filled, offset + filled);
        if (bytesRead === 0) throw httpError(422, "Cadpack file is truncated");
        filled += bytesRead;
      }
      return buffer;
    } finally {
      await handle.close();
    }
  }

  function containedJoin(root, relative) {
    if (typeof relative !== "string" || relative.includes("\0") || relative.split(/[\\/]/).includes("..")) {
      return null;
    }
    const resolved = path.resolve(root, relative);
    if (!isInsideWorkspace(root, resolved)) return null;
    return resolved;
  }

  async function openWorkspaceDirectory(root, name) {
    const dir = path.join(root, name);
    let info;
    try {
      info = await fs.lstat(dir);
    } catch (err) {
      if (err?.code === "ENOENT") return null;
      throw err;
    }
    if (!info.isDirectory() || info.isSymbolicLink()) {
      throw httpError(403, `The workspace ${name} directory must be a real directory inside the workspace`);
    }
    const real = await fs.realpath(dir);
    if (!isInsideWorkspace(root, real)) {
      throw httpError(403, `The workspace ${name} directory must be a real directory inside the workspace`);
    }
    return real;
  }

  async function locateSessionCadpack(dir, relatives) {
    for (const relative of relatives) {
      const candidate = containedJoin(dir, relative);
      if (!candidate) continue;
      let info;
      try {
        info = await fs.lstat(candidate);
      } catch (err) {
        if (err?.code === "ENOENT") continue;
        throw err;
      }
      if (info.isSymbolicLink()) {
        throw httpError(403, "Session cadpack must be a regular file inside its workspace directory");
      }
      if (!info.isFile()) continue;
      if (info.nlink !== 1) {
        throw httpError(403, "Session cadpack must be a regular file inside its workspace directory");
      }
      const real = await fs.realpath(candidate);
      if (!isInsideWorkspace(dir, real)) {
        throw httpError(403, "Session cadpack must be a regular file inside its workspace directory");
      }
      if (info.size <= 0 || info.size > MAX_CADPACK_BYTES) {
        throw httpError(413, "Session cadpack size is outside the allowed range");
      }
      return { filePath: real, size: info.size, mtimeMs: info.mtimeMs };
    }
    return null;
  }

  async function loadFileSession(id, located) {
    const headerBytes = await readExact(located.filePath, 0, CADPACK_HEADER_SIZE);
    const header = parseCadpackHeader(headerBytes, located.size);
    const directory = await readExact(located.filePath, header.directoryOffset, header.directoryEnd - header.directoryOffset);
    const entries = parseCadpackDirectory(directory, header.directoryOffset, header.directoryEnd, located.size);
    const payloads = new Map();
    const readPayload = (entry) => {
      const cached = payloads.get(entry.chunkId);
      if (!cached) throw httpError(422, "Cadpack virtual tree was not loaded");
      return cached;
    };
    for (const entry of entries) {
      if (entry.kind !== CHUNK_KIND_VIRTUAL_TREE || entry.length === 0) continue;
      if (entry.length > MAX_TREE_CHUNK_BYTES) throw httpError(422, "Cadpack virtual tree is too large");
      payloads.set(entry.chunkId, await readExact(located.filePath, entry.offset, entry.length));
    }
    const { nodes, prototypeChunks } = treeNodesFromEntries(entries, readPayload);
    if (Object.keys(prototypeChunks).length === 0) {
      for (const entry of entries) {
        if (entry.kind > 2 || entry.length < 56) continue;
        const hld1Header = await readExact(located.filePath, entry.offset, 56);
        const parsedHeader = parseHld1Header(hld1Header, null);
        if (parsedHeader) {
          const key = String(parsedHeader.prototypeId);
          prototypeChunks[key] = { ...(prototypeChunks[key] ?? {}), [parsedHeader.levelKey]: entry.chunkId };
        }
      }
    }
    const byId = new Map(entries.filter((entry) => entry.kind <= 2).map((entry) => [entry.chunkId, entry]));
    return {
      id,
      nodes,
      prototypeChunks,
      async readChunk(chunkId) {
        const entry = byId.get(chunkId);
        if (!entry) throw httpError(404, `HLOD chunk ${chunkId} not found (HTTP 404)`);
        if (entry.length > MAX_HLOD_CHUNK_BYTES) throw httpError(413, "HLOD chunk is larger than 16 MiB");
        if (entry.length === 0) return Buffer.alloc(0);
        const bytes = await readExact(located.filePath, entry.offset, entry.length);
        verifyChunkHash(entry, bytes);
        return bytes;
      },
    };
  }

  function createSessionStore() {
    const memory = new Map();
    const fileCache = new Map();
    return {
      add(seed) {
        if (!seed || typeof seed !== "object" || Array.isArray(seed)) {
          throw httpError(422, "Session seed must be an object");
        }
        assertSessionId(seed.id);
        let session;
        if (seed.cadpackBytes != null) {
          session = sessionFromCadpackBuffer(seed.id, toByteBuffer(seed.cadpackBytes, "cadpackBytes"));
        } else {
          if (seed.nodes != null && !Array.isArray(seed.nodes)) {
            throw httpError(422, "Session nodes must be an array");
          }
          const nodes = Array.isArray(seed.nodes) ? seed.nodes.map((node, index) => normalizeTreeNode(node, index)) : [];
          const explicitPrototypeChunks = seed.prototype_chunks != null ? parsePrototypeChunks(seed.prototype_chunks) : undefined;
          session = memorySession(seed.id, nodes, normalizeChunks(seed.chunks), explicitPrototypeChunks);
        }
        memory.set(seed.id, session);
        return seed.id;
      },
      async open(id, workspaceRoot) {
        assertSessionId(id);
        const seeded = memory.get(id);
        if (seeded) return seeded;
        const root = await workspaceRoot();
        const hasExtension = id.toLowerCase().endsWith(".cadpack");
        let located;
        if (hasExtension && id.includes("/")) {
          located = await locateSessionCadpack(root, [id]);
        } else {
          const fileName = hasExtension ? id : `${id}.cadpack`;
          const directories = hasExtension ? [null, "assets", "sessions"] : ["sessions", null, "assets"];
          for (const name of directories) {
            const dir = name === null ? root : await openWorkspaceDirectory(root, name);
            if (!dir) continue;
            const relatives = name === "sessions" && !hasExtension
              ? [fileName, path.join(id, "scene.cadpack")]
              : [fileName];
            located = await locateSessionCadpack(dir, relatives);
            if (located) break;
          }
        }
        if (!located) throw httpError(404, "Session not found");
        const cacheKey = `${located.filePath}\0${located.mtimeMs}\0${located.size}`;
        const cached = fileCache.get(cacheKey);
        if (cached) return cached;
        const session = await loadFileSession(id, located);
        fileCache.set(cacheKey, session);
        return session;
      },
    };
  }

  function parseInclusiveByteRange(header, total) {
    if (typeof header !== "string") return null;
    const match = /^bytes=(\d+)-(\d+)$/.exec(header.trim());
    if (!match || match[1].length > 15 || match[2].length > 15) return null;
    const start = Number(match[1]);
    const end = Number(match[2]);
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || end < start) return null;
    if (total <= 0 || start >= total || end >= total) return null;
    if (end - start + 1 > MAX_HLOD_CHUNK_BYTES) return null;
    return { start, end };
  }

  function sendOctet(res, statusCode, bytes, extraHeaders = {}) {
    const body = Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes);
    const payload = body.byteOffset === 0 && body.byteLength === body.buffer.byteLength ? body : Buffer.from(body);
    res.writeHead(statusCode, {
      "Content-Type": "application/octet-stream",
      "Accept-Ranges": "bytes",
      "Cache-Control": "no-store",
      "Content-Length": payload.length,
      ...extraHeaders,
    });
    res.end(payload);
  }

  function sendUnsatisfiableRange(res, total) {
    const body = JSON.stringify({ error: "Range not satisfiable" });
    res.writeHead(416, {
      "Content-Type": "application/json; charset=utf-8",
      "Accept-Ranges": "bytes",
      "Content-Range": `bytes */${total}`,
      "Cache-Control": "no-store",
      "Content-Length": Buffer.byteLength(body),
    });
    res.end(body);
  }

  function writeChunkResponse(res, bytes, rangeHeader) {
    if (rangeHeader === undefined) {
      sendOctet(res, 200, bytes);
      return;
    }
    const range = parseInclusiveByteRange(rangeHeader, bytes.length);
    if (!range) {
      sendUnsatisfiableRange(res, bytes.length);
      return;
    }
    sendOctet(res, 206, bytes.subarray(range.start, range.end + 1), {
      "Content-Range": `bytes ${range.start}-${range.end}/${bytes.length}`,
    });
  }

  async function handleSessionRoute(req, res, url, route, sessionStore, workspaceRoot) {
    const sessionId = decodePathToken(route.sessionToken, "session id");
    const session = await sessionStore.open(sessionId, workspaceRoot);
    if (route.kind === "tree") {
      if (req.method !== "GET") throw httpError(405, "Method not allowed");
      const offset = readQueryInt(url.searchParams, "offset", 0, { min: 0 });
      const limit = readQueryInt(url.searchParams, "limit", undefined, { required: true, min: 1 });
      sendJson(res, 200, pageTree(session.nodes, offset, limit, session.prototypeChunks));
      return;
    }
    if (route.kind === "search") {
      if (req.method !== "GET") throw httpError(405, "Method not allowed");
      const query = url.searchParams.get("query");
      if (typeof query !== "string" || query.trim() === "" || query.length > 1024) {
        throw httpError(400, "Expected a non-empty query");
      }
      const limit = readQueryInt(url.searchParams, "limit", DEFAULT_TREE_SEARCH_LIMIT, { min: 1 });
      // WebHttpSessionTransport.searchAssemblyTree reads a JSON array of instance ids.
      sendJson(res, 200, searchTree(session.nodes, query.trim(), limit));
      return;
    }
    if (route.kind === "hlod") {
      if (req.method !== "GET") throw httpError(405, "Method not allowed");
      const chunkToken = decodePathToken(route.chunkToken, "chunk id");
      if (!/^(?:0|[1-9]\d{0,15})$/.test(chunkToken)) throw httpError(400, "Invalid chunk id");
      const chunkId = Number(chunkToken);
      if (!Number.isSafeInteger(chunkId) || chunkId < 0) throw httpError(400, "Invalid chunk id");
      writeChunkResponse(res, await session.readChunk(chunkId), req.headers.range);
      return;
    }
    if (req.method !== "POST") throw httpError(405, "Method not allowed");
    const body = await readJsonBody(req);
    const roiMin = requireVec3Field(body?.roi_min_mm, "roi_min_mm");
    const roiMax = requireVec3Field(body?.roi_max_mm, "roi_max_mm");
    const matches = session.nodes.filter((node) => boxesIntersect(
      node.bbox_min_mm,
      node.bbox_max_mm,
      roiMin,
      roiMax,
    ));
    const summaryJson = buildInterfaceSummary(roiMin, roiMax, matches);
    if (Buffer.byteLength(summaryJson, "utf8") >= MAX_DIGEST_JSON_BYTES) {
      throw httpError(500, "Interface digest exceeded 12 KiB");
    }
    sendJson(res, 200, {
      roi_min_mm: roiMin,
      roi_max_mm: roiMax,
      component_count: matches.length,
      summary_json: summaryJson,
    });
  }

  async function handleRequest(req, res, url, sessionStore, workspaceRoot) {
    const route = matchSessionRoute(req.url);
    if (!route) return false;
    await handleSessionRoute(req, res, url, route, sessionStore, workspaceRoot);
    return true;
  }

  return { assertSessionId, createSessionStore, handleRequest };
}

/**
 * Attach an in-memory or `.cadpack`-byte session to a server from `createStudioServer`.
 * File-backed sessions can also be dropped in `<workspace>/sessions/<id>.cadpack`.
 */
export function registerStudioSession(server, seed) {
  if (typeof server?.registerStudioSession !== "function") {
    throw new TypeError("registerStudioSession requires a createStudioServer instance");
  }
  return server.registerStudioSession(seed);
}

function encodeDemoHlodBox(node, level) {
  const anchor = node.bbox_min_mm;
  const [x, y, z] = node.bbox_max_mm.map((max, axis) => max - anchor[axis]);
  // Each face has its own outward winding, normals, and vertex slots.
  const faces = [
    { origin: [0, 0, 0], u: [0, 0, z], v: [0, y, 0], normal: [-1, 0, 0] },
    { origin: [x, 0, 0], u: [0, y, 0], v: [0, 0, z], normal: [1, 0, 0] },
    { origin: [0, 0, 0], u: [x, 0, 0], v: [0, 0, z], normal: [0, -1, 0] },
    { origin: [0, y, 0], u: [0, 0, z], v: [x, 0, 0], normal: [0, 1, 0] },
    { origin: [0, 0, 0], u: [0, y, 0], v: [x, 0, 0], normal: [0, 0, -1] },
    { origin: [0, 0, z], u: [x, 0, 0], v: [0, y, 0], normal: [0, 0, 1] },
  ];
  const divisions = 3 - level;
  const stride = divisions + 1;
  const positions = [];
  const normals = [];
  const faceSlots = [];
  const indices = [];
  for (const [slot, { origin, u, v, normal }] of faces.entries()) {
    const base = faceSlots.length;
    for (let row = 0; row <= divisions; row += 1) {
      for (let col = 0; col <= divisions; col += 1) {
        positions.push(...origin.map((value, axis) => value + u[axis] * col / divisions + v[axis] * row / divisions));
        normals.push(...normal);
        faceSlots.push(slot);
      }
    }
    for (let row = 0; row < divisions; row += 1) {
      for (let col = 0; col < divisions; col += 1) {
        const corner = base + row * stride + col;
        indices.push(corner, corner + 1, corner + stride + 1, corner, corner + stride + 1, corner + stride);
      }
    }
  }

  const headerBytes = 56;
  const vertexCount = faceSlots.length;
  const bytes = Buffer.alloc(headerBytes + 4 * (positions.length + normals.length + vertexCount + indices.length));
  bytes.write("HLD1");
  bytes.writeUInt32LE(1, 4);
  bytes.writeUInt32LE(node.prototype_id, 8);
  bytes.writeUInt8(level, 12);
  anchor.forEach((value, axis) => bytes.writeDoubleLE(value, 16 + axis * 8));
  bytes.writeUInt32LE(vertexCount, 40);
  bytes.writeUInt32LE(vertexCount, 44);
  bytes.writeUInt32LE(vertexCount, 48);
  bytes.writeUInt32LE(indices.length, 52);
  let cursor = headerBytes;
  for (const value of [...positions, ...normals]) cursor = bytes.writeFloatLE(value, cursor);
  for (const value of [...faceSlots, ...indices]) cursor = bytes.writeUInt32LE(value, cursor);
  return bytes;
}

/** Build the in-memory assembly used by the Studio HLOD demo. */
export function buildDemoSessionSeed() {
  const nodes = [
    {
      instance_id: 1, parent_id: null, prototype_id: 0,
      name: "Stepper drive assembly", part_number: "DRV-ASM-001",
      bbox_min_mm: [0, 0, 0], bbox_max_mm: [140, 90, 78], frozen_lightweight: true,
    },
    {
      instance_id: 2, parent_id: 1, prototype_id: 1,
      name: "Aluminum mounting plate", part_number: "DRV-PLT-140",
      bbox_min_mm: [0, 0, 0], bbox_max_mm: [140, 90, 12], frozen_lightweight: true,
    },
    {
      instance_id: 3, parent_id: 1, prototype_id: 2,
      name: "NEMA 23 stepper motor", part_number: "DRV-MTR-023",
      bbox_min_mm: [42, 16, 12], bbox_max_mm: [98, 72, 70], frozen_lightweight: true,
    },
    {
      instance_id: 4, parent_id: 1, prototype_id: 3,
      name: "Terminal cover", part_number: "DRV-CVR-080",
      bbox_min_mm: [30, 10, 70], bbox_max_mm: [110, 80, 78], frozen_lightweight: true,
    },
  ];
  const chunks = {};
  const prototype_chunks = {};
  for (const node of nodes) {
    const base = node.prototype_id * 3;
    prototype_chunks[String(node.prototype_id)] = {
      hlod0: base,
      hlod1: base + 1,
      hlod2: base + 2,
    };
    for (let level = 0; level < 3; level += 1) {
      chunks[base + level] = encodeDemoHlodBox(node, level);
    }
  }
  return { id: "demo", nodes, chunks, prototype_chunks };
}
