import type { CadSessionTransport, HlodLevel, PrototypeHlodChunkIds } from "./cadSessionTransport.ts";
import type { Vec3 } from "../types/scene.ts";

const HLOD_HEADER_BYTES = 56;
const HLOD_CODEC_VERSION = 1;
const DEFAULT_MAX_CACHED_CHUNKS = 32;
export const DEFAULT_MAX_CACHE_BYTES = 128 * 1024 * 1024;
const HLOD_LEVEL_BY_WIRE: readonly HlodLevel[] = ["hlod0", "hlod1", "hlod2"];

/** One complete prototype HLOD mesh decoded from a `.cadpack` chunk. */
export interface DecodedHlodChunk {
  readonly prototypeId: number;
  readonly level: HlodLevel;
  readonly anchorMm: Vec3;
  /** Flattened XYZ local-space vertex positions. */
  readonly positions: Float32Array;
  /** Flattened XYZ vertex normals. */
  readonly normals: Float32Array;
  readonly faceSlotIds: Uint32Array;
  readonly indices: Uint32Array;
}

/** A malformed or unsupported binary HLOD chunk. */
export class HlodDecodeError extends Error {
  readonly code:
    | "truncated"
    | "invalid-magic"
    | "unsupported-version"
    | "invalid-level"
    | "length-mismatch"
    | "metadata-mismatch";

  constructor(
    code: HlodDecodeError["code"],
    message: string,
  ) {
    super(message);
    this.name = "HlodDecodeError";
    this.code = code;
  }
}

function readU32(view: DataView, offset: number): number {
  return view.getUint32(offset, true);
}

/** Decode one complete little-endian `HLD1` prototype chunk. */
export function decodeHlodPrototypeChunk(bytes: Uint8Array): DecodedHlodChunk {
  if (bytes.byteLength < HLOD_HEADER_BYTES) {
    throw new HlodDecodeError(
      "truncated",
      `HLOD chunk header is truncated: need ${HLOD_HEADER_BYTES} bytes, got ${bytes.byteLength}`,
    );
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (view.getUint8(0) !== 0x48 || view.getUint8(1) !== 0x4c || view.getUint8(2) !== 0x44 || view.getUint8(3) !== 0x31) {
    const magic = String.fromCharCode(view.getUint8(0), view.getUint8(1), view.getUint8(2), view.getUint8(3));
    throw new HlodDecodeError("invalid-magic", `Invalid HLOD magic ${JSON.stringify(magic)}, expected "HLD1"`);
  }

  const version = readU32(view, 4);
  if (version !== HLOD_CODEC_VERSION) {
    throw new HlodDecodeError("unsupported-version", `Unsupported HLOD codec version ${version}, expected ${HLOD_CODEC_VERSION}`);
  }

  const levelByte = view.getUint8(12);
  const level = HLOD_LEVEL_BY_WIRE[levelByte];
  if (!level) {
    throw new HlodDecodeError("invalid-level", `Invalid HLOD level ${levelByte}, expected 0, 1, or 2`);
  }

  const vertexCount = readU32(view, 40);
  const normalCount = readU32(view, 44);
  const faceSlotCount = readU32(view, 48);
  const indexCount = readU32(view, 52);
  const expectedLength =
    HLOD_HEADER_BYTES + (vertexCount + normalCount) * 12 + (faceSlotCount + indexCount) * 4;
  if (bytes.byteLength !== expectedLength) {
    throw new HlodDecodeError(
      "length-mismatch",
      `HLOD chunk length mismatch: expected ${expectedLength} bytes from header counts, got ${bytes.byteLength}`,
    );
  }

  const anchorMm: Vec3 = [
    view.getFloat64(16, true),
    view.getFloat64(24, true),
    view.getFloat64(32, true),
  ];
  const positions = new Float32Array(vertexCount * 3);
  const normals = new Float32Array(normalCount * 3);
  const faceSlotIds = new Uint32Array(faceSlotCount);
  const indices = new Uint32Array(indexCount);

  let cursor = HLOD_HEADER_BYTES;
  for (let i = 0; i < positions.length; i += 1) {
    positions[i] = view.getFloat32(cursor, true);
    cursor += 4;
  }
  for (let i = 0; i < normals.length; i += 1) {
    normals[i] = view.getFloat32(cursor, true);
    cursor += 4;
  }
  for (let i = 0; i < faceSlotIds.length; i += 1) {
    faceSlotIds[i] = readU32(view, cursor);
    cursor += 4;
  }
  for (let i = 0; i < indices.length; i += 1) {
    indices[i] = readU32(view, cursor);
    cursor += 4;
  }

  return {
    prototypeId: readU32(view, 8),
    level,
    anchorMm,
    positions,
    normals,
    faceSlotIds,
    indices,
  };
}

/** Choose the desired HLOD representation from camera distance and box size. */
export function selectHlodLevelForDistance(distanceMm: number, bboxDiagMm: number): HlodLevel {
  const normalizedDistance = distanceMm / Math.max(bboxDiagMm, 1);
  if (normalizedDistance <= 2.5) return "hlod0";
  if (normalizedDistance <= 8.0) return "hlod1";
  return "hlod2";
}

export interface HlodChunkStreamerOptions {
  readonly transport: CadSessionTransport;
  readonly maxCachedChunks?: number;
  readonly maxCacheBytes?: number;
}

export interface HlodPrefetchCandidate {
  readonly chunkId: number;
  readonly byteRange?: readonly [number, number] | null;
  readonly distanceMm: number;
  readonly projectedScreenSizePx?: number;
  /** Optional estimate of the decoded payload, in bytes. */
  readonly estimatedBytes?: number;
}

export interface HlodCacheStats {
  readonly size: number;
  readonly maxSize: number;
  readonly inFlight: number;
  readonly cachedBytes: number;
  readonly maxCacheBytes: number;
  readonly evictionCount: number;
}

function normalizeCacheLimit(value: number): number {
  return Number.isFinite(value) ? Math.max(0, Math.floor(value)) : 0;
}

function decodedChunkBytes(chunk: DecodedHlodChunk): number {
  return chunk.positions.byteLength + chunk.normals.byteLength + chunk.faceSlotIds.byteLength + chunk.indices.byteLength;
}

function makeCacheKey(sessionId: string, chunkId: number, byteRange: readonly [number, number] | null | undefined): string {
  const rangeKey = byteRange == null ? "full" : `${byteRange[0]}-${byteRange[1]}`;
  return `${sessionId}:${chunkId}:${rangeKey}`;
}

/** LRU decoded-chunk cache with request deduplication and progressive refinement. */
export class HlodChunkStreamer {
  private readonly transport: CadSessionTransport;
  private readonly maxCachedChunks: number;
  private readonly maxCacheBytes: number;
  private readonly cache = new Map<string, DecodedHlodChunk>();
  private readonly inFlight = new Map<string, Promise<DecodedHlodChunk>>();
  private readonly prefetching = new Map<string, Promise<DecodedHlodChunk>>();
  private cachedBytes = 0;
  private evictionCount = 0;
  private progressiveRequestId = 0;

  constructor(options: HlodChunkStreamerOptions) {
    this.transport = options.transport;
    this.maxCachedChunks = normalizeCacheLimit(options.maxCachedChunks ?? DEFAULT_MAX_CACHED_CHUNKS);
    this.maxCacheBytes = normalizeCacheLimit(options.maxCacheBytes ?? DEFAULT_MAX_CACHE_BYTES);
  }

  private fetchDecodedChunk(
    key: string,
    sessionId: string,
    chunkId: number,
    byteRange: readonly [number, number] | null | undefined,
  ): Promise<DecodedHlodChunk> {
    const pending = this.inFlight.get(key) ?? this.prefetching.get(key);
    if (pending) return pending;

    const fetch = async () => decodeHlodPrototypeChunk(await (byteRange == null
      ? this.transport.fetchHlodChunk(sessionId, chunkId)
      : this.transport.fetchHlodChunk(sessionId, chunkId, byteRange)));
    const request = fetch().finally(() => this.inFlight.delete(key));
    this.inFlight.set(key, request);
    return request;
  }

  private cacheChunk(key: string, chunk: DecodedHlodChunk, prefetch: boolean): void {
    if (this.cache.has(key) || this.maxCachedChunks === 0 || this.maxCacheBytes === 0) return;
    const bytes = decodedChunkBytes(chunk);
    if (bytes > this.maxCacheBytes) return;
    if (prefetch && (this.cachedBytes + bytes > this.maxCacheBytes || this.cache.size >= this.maxCachedChunks)) return;

    this.cache.set(key, chunk);
    this.cachedBytes += bytes;
    for (const [oldestKey, oldest] of this.cache) {
      if (this.cachedBytes <= this.maxCacheBytes && this.cache.size <= this.maxCachedChunks) break;
      this.cache.delete(oldestKey);
      this.cachedBytes -= decodedChunkBytes(oldest);
      this.evictionCount += 1;
    }
  }

  async loadChunk(
    sessionId: string,
    chunkId: number,
    byteRange?: readonly [number, number] | null,
    expected?: { readonly expectedPrototypeId?: number; readonly expectedLevel?: HlodLevel },
  ): Promise<DecodedHlodChunk> {
    const assertChunkMatches = (chunk: DecodedHlodChunk) => {
      if (expected?.expectedPrototypeId !== undefined && chunk.prototypeId !== expected.expectedPrototypeId) {
        throw new HlodDecodeError(
          "metadata-mismatch",
          `HLOD chunk ${chunkId} prototype mismatch: expected ${expected.expectedPrototypeId}, got ${chunk.prototypeId}`,
        );
      }
      if (expected?.expectedLevel !== undefined && chunk.level !== expected.expectedLevel) {
        throw new HlodDecodeError(
          "metadata-mismatch",
          `HLOD chunk ${chunkId} level mismatch: expected ${expected.expectedLevel}, got ${chunk.level}`,
        );
      }
    };

    const key = makeCacheKey(sessionId, chunkId, byteRange);
    const cached = this.cache.get(key);
    if (cached) {
      assertChunkMatches(cached);
      this.cache.delete(key);
      this.cache.set(key, cached);
      return cached;
    }

    const chunk = await this.fetchDecodedChunk(key, sessionId, chunkId, byteRange);
    assertChunkMatches(chunk);
    this.cacheChunk(key, chunk, false);
    return chunk;
  }

  /** Best-effort prefetch. Larger projected sizes take priority, then shorter distances. */
  async prefetchVisibleChunks(
    sessionId: string,
    candidates: readonly HlodPrefetchCandidate[],
    concurrencyLimit = 4,
  ): Promise<void> {
    const limit = normalizeCacheLimit(concurrencyLimit);
    if (limit === 0) return;
    const ordered = [...candidates].sort((a, b) =>
      (b.projectedScreenSizePx ?? 0) - (a.projectedScreenSizePx ?? 0) || a.distanceMm - b.distanceMm);
    const seen = new Set<string>();
    let cursor = 0;
    while (cursor < ordered.length) {
      const freeSlots = this.maxCachedChunks - this.cache.size - this.prefetching.size;
      let remainingBytes = this.maxCacheBytes - this.cachedBytes;
      if (freeSlots <= 0 || remainingBytes <= 0) return;
      const batch: Array<{ key: string; request: Promise<DecodedHlodChunk> }> = [];
      while (cursor < ordered.length && batch.length < Math.min(limit, freeSlots)) {
        const candidate = ordered[cursor];
        const key = makeCacheKey(sessionId, candidate.chunkId, candidate.byteRange);
        if (seen.has(key) || this.cache.has(key) || this.inFlight.has(key) || this.prefetching.has(key)) {
          cursor += 1;
          continue;
        }
        const estimate = normalizeCacheLimit(candidate.estimatedBytes ?? 0);
        if (estimate > remainingBytes && batch.length > 0) break;
        cursor += 1;
        seen.add(key);
        if (estimate > remainingBytes) continue;
        remainingBytes -= estimate;
        const request = this.fetchDecodedChunk(key, sessionId, candidate.chunkId, candidate.byteRange);
        this.prefetching.set(key, request);
        batch.push({ key, request });
      }
      const results = await Promise.allSettled(batch.map(({ request }) => request));
      for (const [index, result] of results.entries()) {
        const { key } = batch[index];
        this.prefetching.delete(key);
        if (result.status === "fulfilled") this.cacheChunk(key, result.value, true);
      }
    }
  }

  /**
   * Load coarse geometry before the selected refinement. A later call on this
   * streamer supersedes callbacks from an earlier call, while the earlier
   * promise still resolves with the chunk it requested.
   */
  async requestProgressiveMesh(
    sessionId: string,
    chunkIdsByLevel: PrototypeHlodChunkIds,
    cameraDistanceMm: number,
    bboxDiagMm: number,
    onChunkReady: (chunk: DecodedHlodChunk) => void,
    expectedPrototypeId?: number,
  ): Promise<DecodedHlodChunk> {
    const requestId = ++this.progressiveRequestId;
    const targetLevel = selectHlodLevelForDistance(cameraDistanceMm, bboxDiagMm);
    const coarseChunkId = chunkIdsByLevel.hlod2;
    if (coarseChunkId === undefined) {
      throw new Error(
        `Missing hlod2 chunk mapping${expectedPrototypeId !== undefined ? ` for prototype ${expectedPrototypeId}` : ""}`,
      );
    }
    const coarse = await this.loadChunk(sessionId, coarseChunkId, null, {
      expectedPrototypeId,
      expectedLevel: "hlod2",
    });
    if (requestId === this.progressiveRequestId) onChunkReady(coarse);
    if (targetLevel === "hlod2") return coarse;

    const targetChunkId = chunkIdsByLevel[targetLevel];
    if (targetChunkId === undefined) {
      throw new Error(
        `Missing ${targetLevel} chunk mapping${expectedPrototypeId !== undefined ? ` for prototype ${expectedPrototypeId}` : ""}`,
      );
    }
    const refined = await this.loadChunk(sessionId, targetChunkId, null, {
      expectedPrototypeId,
      expectedLevel: targetLevel,
    });
    if (requestId === this.progressiveRequestId) onChunkReady(refined);
    return refined;
  }

  /** Clear completed cache entries. Outstanding fetches may still fill it. */
  clearCache(): void {
    this.cache.clear();
    this.cachedBytes = 0;
  }

  cacheStats(): HlodCacheStats {
    return this.getCacheStats();
  }

  getCacheStats(): HlodCacheStats {
    return {
      size: this.cache.size,
      maxSize: this.maxCachedChunks,
      inFlight: this.inFlight.size,
      cachedBytes: this.cachedBytes,
      maxCacheBytes: this.maxCacheBytes,
      evictionCount: this.evictionCount,
    };
  }
}
