import {
  CMS2_EDGE_STRIDE_BYTES,
  CMS2_ENVELOPE_HEADER_BYTES,
  CMS2_ENVELOPE_MAGIC_U32,
  CMS2_ENVELOPE_VERSION,
  CMS2_MAGIC_U32,
  CMS2_VERSION,
  CMS2_VERTEX_STRIDE_BYTES,
  decodeCms2Binary,
  type Cms2ArtifactMetadata,
  type Cms2EdgeRecord,
  type Cms2FaceRecord,
  type Cms2SceneInstance,
  type DecodedCompactScene,
  type DecodedPartPrototype,
} from "./cms2Decoder.ts";
import type { Vec3 } from "./scene.ts";

export const CMS2_VERSION_V2 = 2;
export const CMS2_V2_HEADER_BYTES = 64;
export const CMS2_V2_DIRECTORY_BYTES = 64;
export const CMS2_V2_INSTANCE_STRIDE_BYTES = 64;
export const CMS2_DELTA_MAGIC_U32 = 0x434d3244; // "CM2D" big-endian

const UPDATE_BYTES = 4 + CMS2_V2_INSTANCE_STRIDE_BYTES;
const DELTA_VERSION = 1;
const DELTA_HEADER_BYTES = 64;
const NO_INDEX = 0xffff_ffff;
const nativeLittleEndian = new Uint8Array(Uint32Array.of(1).buffer)[0] === 1;
// A leading BOM is part of a component ID, not a stream marker.
const utf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

const envelopeUtf8 = new TextDecoder("utf-8", { fatal: true });

type BinaryInput = ArrayBuffer | ArrayBufferView | readonly number[];
type SceneMetadata = Pick<DecodedCompactScene, "part_name" | "kind" | "units">;

export interface DecodedCompactSceneV2 extends DecodedCompactScene {
  readonly version: typeof CMS2_VERSION_V2;
  /** Rust's 64-bit content fingerprints, in prototype order. */
  readonly prototypeContentHashes: readonly bigint[];
  /** View of the packed 64-byte instance records, including when the table is empty. */
  readonly instanceTableView: DataView;
}

export interface DecodedSceneDelta {
  readonly targetInstanceCount: number;
  /** Indices into base prototypes followed by added prototypes. */
  readonly prototypeRefs: Uint32Array;
  /** Empty for identity mapping; otherwise base indices or 0xffffffff for an addition. */
  readonly instanceSources: Uint32Array;
  readonly addedInstances: readonly Cms2SceneInstance[];
  readonly instanceUpdates: readonly { readonly targetIndex: number; readonly instance: Cms2SceneInstance }[];
  readonly addedPrototypes: readonly DecodedPartPrototype[];
  readonly addedPrototypeContentHashes: readonly bigint[];
  readonly metadata: SceneMetadata;
}

function bytesOf(input: BinaryInput, byteOffset = 0, byteLength?: number): Uint8Array {
  const bytes = ArrayBuffer.isView(input)
    ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
    : Array.isArray(input)
      ? Uint8Array.from(input)
      : new Uint8Array(input as ArrayBuffer);
  const length = byteLength ?? bytes.byteLength - byteOffset;
  if (!Number.isSafeInteger(byteOffset) || !Number.isSafeInteger(length) ||
      byteOffset < 0 || length < 0 || length > bytes.byteLength - byteOffset) {
    throw new Error("CMS2 buffer slice is out of bounds");
  }
  return new Uint8Array(bytes.buffer, bytes.byteOffset + byteOffset, length);
}

function dataView(bytes: Uint8Array): DataView {
  return new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}

function wordsOf(bytes: Uint8Array): Uint32Array {
  if (nativeLittleEndian) {
    const aligned = bytes.byteOffset % 4 === 0 ? bytes : bytes.slice();
    return new Uint32Array(aligned.buffer, aligned.byteOffset, aligned.byteLength / 4);
  }
  const words = new Uint32Array(bytes.byteLength / 4);
  const view = dataView(bytes);
  for (let i = 0; i < words.length; i += 1) {
    words[i] = view.getUint32(i * 4, true);
  }
  return words;
}

function floatsOf(words: Uint32Array): Float32Array {
  return new Float32Array(words.buffer, words.byteOffset, words.length);
}

function readOffset(view: DataView, field: number): number {
  const offset = view.getBigUint64(field, true);
  if (offset > BigInt(view.byteLength)) {
    throw new Error("CMS2 v2 offset is outside the payload");
  }
  return Number(offset);
}

function readJson(bytes: Uint8Array, format: string, decoder = utf8): unknown {
  try {
    return JSON.parse(decoder.decode(bytes));
  } catch (error) {
    throw new Error(`Invalid ${format} metadata JSON: ${error instanceof Error ? error.message : String(error)}`);
  }
}

function readSceneMetadata(value: unknown, format: string): SceneMetadata {
  const meta = value as Partial<Record<keyof SceneMetadata, unknown>> | null;
  if (meta?.units !== "mm") {
    throw new Error(`${format} units must be millimetres`);
  }
  if (typeof meta.part_name !== "string" || typeof meta.kind !== "string") {
    throw new Error(`Invalid ${format} scene metadata`);
  }
  return { part_name: meta.part_name, kind: meta.kind === "assembly" ? "assembly" : "part", units: "mm" };
}

function isVec3(value: unknown): value is Vec3 {
  return Array.isArray(value) && value.length === 3 && value.every(Number.isFinite);
}

function readInstance(
  view: DataView,
  offset: number,
  strings: Uint8Array,
  prototypeCount: number,
): Cms2SceneInstance {
  const prototype_index = view.getUint32(offset, true);
  const stringOffset = view.getUint32(offset + 4, true);
  const stringLength = view.getUint32(offset + 8, true);
  if (view.getUint32(offset + 12, true) !== 0) {
    throw new Error("Unsupported CMS2 instance flags");
  }
  if (prototype_index >= prototypeCount) {
    throw new Error("CMS2 instance points at a missing prototype");
  }
  let component_id: string | null = null;
  if (stringOffset === NO_INDEX) {
    if (stringLength !== 0) throw new Error("CMS2 null component ID must have zero length");
  } else {
    if (stringLength > strings.byteLength - stringOffset) {
      throw new Error("CMS2 component ID is outside the string table");
    }
    try {
      component_id = utf8.decode(strings.subarray(stringOffset, stringOffset + stringLength));
    } catch {
      throw new Error("Invalid CMS2 component ID UTF-8");
    }
  }
  const origin_mm: Vec3 = [view.getFloat64(offset + 16, true), view.getFloat64(offset + 24, true),
    view.getFloat64(offset + 32, true)];
  const rotation_deg: Vec3 = [view.getFloat64(offset + 40, true), view.getFloat64(offset + 48, true),
    view.getFloat64(offset + 56, true)];
  if (!origin_mm.every(Number.isFinite) || !rotation_deg.every(Number.isFinite)) {
    throw new Error("Non-finite CMS2 instance transform");
  }
  return { prototype_index, component_id, origin_mm, rotation_deg };
}

function readStringTable(bytes: Uint8Array): Uint8Array {
  try {
    utf8.decode(bytes);
  } catch {
    throw new Error("Invalid CMS2 string table UTF-8");
  }
  return bytes;
}

function isSpanCount(value: unknown, remaining: number): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= remaining;
}

function checkGeometrySpans(
  faces: readonly Cms2FaceRecord[],
  edges: readonly Cms2EdgeRecord[],
  vertexCount: number,
  indices: Uint32Array,
  edgeCount: number,
): void {
  let vertex = 0;
  let index = 0;
  for (const face of faces) {
    if (!face || face.vertex_begin !== vertex || face.index_begin !== index ||
        !isSpanCount(face.vertex_count, vertexCount - vertex) ||
        !isSpanCount(face.index_count, indices.length - index)) {
      throw new Error("CMS2 face ranges are not packed");
    }
    vertex += face.vertex_count;
    index += face.index_count;
  }
  if (vertex !== vertexCount || index !== indices.length) {
    throw new Error("CMS2 face ranges do not cover the mesh");
  }
  for (let i = 0; i < indices.length; i += 1) {
    if (indices[i] >= vertexCount) throw new Error("CMS2 geometry index is out of bounds");
  }
  let segment = 0;
  for (const edge of edges) {
    if (!edge || edge.segment_begin !== segment || !isSpanCount(edge.segment_count, edgeCount - segment)) {
      throw new Error("CMS2 edge ranges are not packed");
    }
    segment += edge.segment_count;
  }
  if (segment !== edgeCount) throw new Error("CMS2 edge ranges do not cover the segments");
}

/** Decodes CMS2 v2 geometry and instance records without copying aligned binary buffers. */
export function decodeCms2V2(input: BinaryInput, byteOffset?: number, byteLength?: number): DecodedCompactSceneV2 {
  const bytes = bytesOf(input, byteOffset, byteLength);
  if (bytes.byteLength < CMS2_V2_HEADER_BYTES) throw new Error("Truncated CMS2 v2 header");
  const view = dataView(bytes);
  if (view.getUint32(0, false) !== CMS2_MAGIC_U32) throw new Error("CMS2 magic mismatch");
  if (view.getUint32(4, true) !== CMS2_VERSION_V2) throw new Error("Unsupported CMS2 version (expected v2)");
  const prototypeCount = view.getUint32(8, true);
  const instanceCount = view.getUint32(12, true);
  const directoryOffset = readOffset(view, 16);
  const instanceOffset = readOffset(view, 24);
  const stringOffset = readOffset(view, 32);
  const jsonOffset = readOffset(view, 40);
  const stringLength = view.getUint32(48, true);
  const jsonLength = view.getUint32(52, true);
  if (view.getBigUint64(56, true) !== 0n) throw new Error("Unsupported CMS2 v2 header flags");

  const directoryEnd = directoryOffset + prototypeCount * CMS2_V2_DIRECTORY_BYTES;
  const instanceEnd = instanceOffset + instanceCount * CMS2_V2_INSTANCE_STRIDE_BYTES;
  const stringEnd = stringOffset + stringLength;
  if (directoryOffset !== CMS2_V2_HEADER_BYTES || directoryEnd > instanceOffset || instanceOffset % 16 !== 0 ||
      instanceEnd > stringOffset || stringOffset % 16 !== 0 || stringEnd > jsonOffset || jsonOffset % 16 !== 0 ||
      jsonOffset + jsonLength !== bytes.byteLength) {
    throw new Error("CMS2 v2 sections are out of bounds or overlap");
  }

  const meta = readJson(bytes.subarray(jsonOffset), "CMS2 v2");
  const metadata = readSceneMetadata(meta, "CMS2 v2");
  const { prototypes: protoMetadata } = meta as { prototypes?: unknown };
  if (!Array.isArray(protoMetadata) || protoMetadata.length !== prototypeCount) {
    throw new Error("CMS2 v2 prototype count does not match the header");
  }

  const prototypes: DecodedPartPrototype[] = [];
  const prototypeContentHashes: bigint[] = [];
  let blobEnd = directoryEnd;
  const readBlob = (field: number, length: number): Uint8Array => {
    const offset = readOffset(view, field);
    if (offset % 16 !== 0 || offset < blobEnd || length > instanceOffset - offset) {
      throw new Error("CMS2 v2 geometry regions are out of bounds, overlap, or are not 16-byte aligned");
    }
    blobEnd = offset + length;
    return bytes.subarray(offset, blobEnd);
  };
  for (let i = 0; i < prototypeCount; i += 1) {
    const entry = directoryOffset + i * CMS2_V2_DIRECTORY_BYTES;
    const vertexCount = view.getUint32(entry, true);
    const indexCount = view.getUint32(entry + 4, true);
    const edgeSegmentCount = view.getUint32(entry + 8, true);
    const faceCount = view.getUint32(entry + 12, true);
    if (view.getBigUint64(entry + 48, true) !== 0n || view.getBigUint64(entry + 56, true) !== 0n) {
      throw new Error("CMS2 v2 directory reserved fields must be zero");
    }
    const vertexBytes = readBlob(entry + 16, vertexCount * CMS2_VERTEX_STRIDE_BYTES);
    const indexBytes = readBlob(entry + 24, indexCount * 4);
    const edgeBytes = readBlob(entry + 32, edgeSegmentCount * CMS2_EDGE_STRIDE_BYTES);
    const proto = protoMetadata[i];
    if (!proto || typeof proto.part_name !== "string" || !isVec3(proto.anchor_mm) ||
        !Array.isArray(proto.face_table) || !Array.isArray(proto.edge_table)) {
      throw new Error("Invalid CMS2 prototype metadata");
    }
    if (proto.face_table.length !== faceCount) throw new Error("CMS2 face table length mismatch");
    const indices = wordsOf(indexBytes);
    checkGeometrySpans(proto.face_table, proto.edge_table, vertexCount, indices, edgeSegmentCount);
    const vertexWords = wordsOf(vertexBytes);
    const edgeWords = wordsOf(edgeBytes);
    prototypes.push({
      part_name: proto.part_name,
      anchor_mm: proto.anchor_mm,
      vertexCount,
      indexCount,
      edgeSegmentCount,
      vertexData: floatsOf(vertexWords),
      vertexWords,
      vertexBytes,
      indices,
      edgeData: floatsOf(edgeWords),
      edgeWords,
      edgeBytes,
      face_table: proto.face_table,
      edge_table: proto.edge_table,
    });
    prototypeContentHashes.push(view.getBigUint64(entry + 40, true));
  }

  const strings = readStringTable(bytes.subarray(stringOffset, stringEnd));
  const instanceTableView = dataView(bytes.subarray(instanceOffset, instanceEnd));
  const instances: Cms2SceneInstance[] = [];
  for (let i = 0; i < instanceCount; i += 1) {
    instances.push(readInstance(instanceTableView, i * CMS2_V2_INSTANCE_STRIDE_BYTES, strings, prototypeCount));
  }
  return { ...metadata, version: CMS2_VERSION_V2, prototypes, instances, prototypeContentHashes, instanceTableView };
}

/** Dispatches a raw CMS2 payload to the v1 or v2 decoder. */
export function decodeCms2Any(
  input: BinaryInput,
  byteOffset?: number,
  byteLength?: number,
): DecodedCompactScene | DecodedCompactSceneV2 {
  const bytes = bytesOf(input, byteOffset, byteLength);
  if (bytes.byteLength < 8) throw new Error("Truncated CMS2 header");
  const view = dataView(bytes);
  if (view.getUint32(0, false) !== CMS2_MAGIC_U32) throw new Error("CMS2 magic mismatch");
  const version = view.getUint32(4, true);
  if (version === CMS2_VERSION) return decodeCms2Binary(bytes);
  if (version === CMS2_VERSION_V2) return decodeCms2V2(bytes);
  throw new Error(`Unsupported CMS2 version ${version}`);
}

/** Parses the CM2E header and metadata, leaving the embedded CMS2 payload undecoded. */
export function splitCms2Envelope<TMetadata = Cms2ArtifactMetadata>(input: BinaryInput): {
  readonly metadata: TMetadata;
  readonly cms2Bytes: Uint8Array;
  readonly alignmentOffset?: number;
} {
  const inputBytes = bytesOf(input);
  const bytes = inputBytes.buffer instanceof ArrayBuffer ? inputBytes : inputBytes.slice();
  if (bytes.byteLength < CMS2_ENVELOPE_HEADER_BYTES) {
    throw new Error("Truncated CMS2 envelope header");
  }
  const view = dataView(bytes);
  if (view.getUint32(0, false) !== CMS2_ENVELOPE_MAGIC_U32) {
    throw new Error("Invalid CMS2 envelope magic");
  }
  const version = view.getUint32(4, true);
  if (version !== CMS2_ENVELOPE_VERSION) {
    throw new Error(`Unsupported CMS2 envelope version ${version}`);
  }
  const cms2Offset = view.getUint32(8, true);
  const cms2Len = view.getUint32(12, true);
  const metadataOffset = view.getUint32(16, true);
  const metadataLen = view.getUint32(20, true);
  if (view.getUint32(24, true) !== 0 || view.getUint32(28, true) !== 0) {
    throw new Error("Unsupported CMS2 envelope flags");
  }
  if (cms2Offset < CMS2_ENVELOPE_HEADER_BYTES || cms2Offset % 16 !== 0) {
    throw new Error("CMS2 envelope payload offset must be >= 32 and 16-byte aligned");
  }
  if (cms2Offset + cms2Len > metadataOffset || metadataOffset + metadataLen !== bytes.byteLength) {
    throw new Error("CMS2 envelope regions are out of bounds");
  }

  return {
    metadata: readJson(bytes.subarray(metadataOffset), "CMS2 envelope", envelopeUtf8) as TMetadata,
    cms2Bytes: bytes.subarray(cms2Offset, cms2Offset + cms2Len),
  };
}

/** Decodes a CM2E envelope containing either CMS2 version. */
export function decodeCms2EnvelopeAny<TMetadata = Cms2ArtifactMetadata>(input: BinaryInput): {
  readonly metadata: TMetadata;
  readonly scene: DecodedCompactScene | DecodedCompactSceneV2;
} {
  const { metadata, cms2Bytes } = splitCms2Envelope<TMetadata>(input);
  return { metadata, scene: decodeCms2Any(cms2Bytes) };
}

function checkSources(sources: Uint32Array, targetCount: number, addedCount: number): void {
  if (sources.length !== 0 && sources.length !== targetCount) {
    throw new Error("CM2D source count does not match the target instance count");
  }
  const seen = new Set<number>();
  let additions = 0;
  for (const source of sources) {
    if (source === NO_INDEX) {
      additions += 1;
    } else if (seen.has(source)) {
      throw new Error("CM2D base instance source is duplicated");
    } else {
      seen.add(source);
    }
  }
  if (additions !== addedCount) throw new Error("CM2D added instance count does not match the source table");
}

function checkUpdateTarget(target: number, count: number, sources: Uint32Array, seen: Set<number>): void {
  if (!Number.isInteger(target) || target < 0 || target >= count || seen.has(target) || sources[target] === NO_INDEX) {
    throw new Error("CM2D update must target a unique instance with a base source");
  }
  seen.add(target);
}

/** Decodes CM2D without a base scene; base-dependent references are checked on application. */
export function decodeSceneDeltaBinary(input: BinaryInput, byteOffset?: number, byteLength?: number): DecodedSceneDelta {
  const bytes = bytesOf(input, byteOffset, byteLength);
  if (bytes.byteLength < DELTA_HEADER_BYTES) throw new Error("Truncated CM2D header");
  const view = dataView(bytes);
  if (view.getUint32(0, false) !== CMS2_DELTA_MAGIC_U32) throw new Error("CM2D magic mismatch");
  const version = view.getUint32(4, true);
  if (version !== DELTA_VERSION) throw new Error(`Unsupported CM2D version ${version}`);
  const targetInstanceCount = view.getUint32(8, true);
  const prototypeCount = view.getUint32(12, true);
  const sourceCount = view.getUint32(16, true);
  const addedCount = view.getUint32(20, true);
  const updateCount = view.getUint32(24, true);
  const stringLength = view.getUint32(28, true);
  const blockLength = view.getUint32(32, true);
  const jsonLength = view.getUint32(36, true);
  if (view.getBigUint64(40, true) !== 0n || view.getBigUint64(48, true) !== 0n || view.getBigUint64(56, true) !== 0n) {
    throw new Error("Unsupported CM2D header flags");
  }

  const refsOffset = DELTA_HEADER_BYTES;
  const sourcesOffset = refsOffset + prototypeCount * 4;
  const addedOffset = sourcesOffset + sourceCount * 4;
  const updatesOffset = addedOffset + addedCount * CMS2_V2_INSTANCE_STRIDE_BYTES;
  const stringsOffset = updatesOffset + updateCount * UPDATE_BYTES;
  const stringsEnd = stringsOffset + stringLength;
  // Arithmetic rather than bitwise rounding: section offsets can exceed 32 bits.
  const blockOffset = Math.ceil(stringsEnd / 16) * 16;
  const jsonOffset = blockOffset + blockLength;
  if (jsonOffset + jsonLength !== bytes.byteLength) throw new Error("CM2D sections are out of bounds");

  const prototypeRefs = wordsOf(bytes.subarray(refsOffset, sourcesOffset));
  const instanceSources = wordsOf(bytes.subarray(sourcesOffset, addedOffset));
  checkSources(instanceSources, targetInstanceCount, addedCount);
  const strings = readStringTable(bytes.subarray(stringsOffset, stringsEnd));
  const addedInstances: Cms2SceneInstance[] = [];
  for (let i = 0; i < addedCount; i += 1) {
    addedInstances.push(readInstance(view, addedOffset + i * CMS2_V2_INSTANCE_STRIDE_BYTES, strings, prototypeCount));
  }
  const instanceUpdates: DecodedSceneDelta["instanceUpdates"][number][] = [];
  const updated = new Set<number>();
  for (let i = 0; i < updateCount; i += 1) {
    const offset = updatesOffset + i * UPDATE_BYTES;
    const targetIndex = view.getUint32(offset, true);
    checkUpdateTarget(targetIndex, targetInstanceCount, instanceSources, updated);
    instanceUpdates.push({ targetIndex, instance: readInstance(view, offset + 4, strings, prototypeCount) });
  }

  const addedScene = blockLength === 0 ? undefined : decodeCms2V2(bytes, blockOffset, blockLength);
  if (addedScene && (addedScene.instances.length !== 0 || addedScene.prototypes.length === 0)) {
    throw new Error("CM2D added CMS2 v2 block must contain only prototypes");
  }
  const metadata = readSceneMetadata(readJson(bytes.subarray(jsonOffset), "CM2D"), "CM2D");
  return {
    targetInstanceCount,
    prototypeRefs,
    instanceSources,
    addedInstances,
    instanceUpdates,
    addedPrototypes: addedScene?.prototypes ?? [],
    addedPrototypeContentHashes: addedScene?.prototypeContentHashes ?? [],
    metadata,
  };
}

/** Rebuilds the target tables while reusing prototype objects and their geometry buffers. */
export function applySceneDelta(base: DecodedCompactScene, delta: DecodedSceneDelta): DecodedCompactScene {
  const { instanceSources, targetInstanceCount, addedInstances } = delta;
  checkSources(instanceSources, targetInstanceCount, addedInstances.length);
  if (instanceSources.length === 0 && targetInstanceCount > base.instances.length) {
    throw new Error("CM2D identity mapping exceeds base instance count");
  }
  const prototypes = Array.from(delta.prototypeRefs, (ref) => {
    const prototype = ref < base.prototypes.length
      ? base.prototypes[ref]
      : delta.addedPrototypes[ref - base.prototypes.length];
    if (!prototype) throw new Error("CM2D prototype reference is out of bounds");
    return prototype;
  });
  const instances: Cms2SceneInstance[] = [];
  let nextAdded = 0;
  for (let i = 0; i < targetInstanceCount; i += 1) {
    const source = instanceSources.length === 0 ? i : instanceSources[i];
    const instance = source === NO_INDEX ? addedInstances[nextAdded++] : base.instances[source];
    if (!instance) throw new Error("CM2D instance source is out of bounds");
    instances.push(instance);
  }
  const updated = new Set<number>();
  for (const { targetIndex, instance } of delta.instanceUpdates) {
    checkUpdateTarget(targetIndex, targetInstanceCount, instanceSources, updated);
    instances[targetIndex] = instance;
  }
  for (const instance of instances) {
    // A base instance keeps its numeric index in the target unless explicitly updated.
    if (!Number.isInteger(instance.prototype_index) || instance.prototype_index < 0 ||
        instance.prototype_index >= prototypes.length) {
      throw new Error("CM2D target instance points at a missing prototype");
    }
  }
  return { ...delta.metadata, prototypes, instances };
}
