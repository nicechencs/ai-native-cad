/**
 * Zero-copy `CMS2` WebGPU viewport renderer (WebGPU backend).
 *
 * Design highlights:
 * - Consumes `DecodedCompactScene` directly from `cms2Decoder.ts` without expanding
 *   vertices/indices/edges into JS objects or `SceneMeshPayload`.
 * - Computes camera-relative RTE (`Relative-to-Eye`) instance transforms in `f64`
 *   before packing `f32` GPU uniforms so parts at `100,000+ mm` render without jitter.
 * - Multi-pass WGSL pipeline architecture:
 *   1. Opaque CAD 3-point shaded faces + screen-space anti-aliased wide crease edges.
 *   2. Hardware two-sided stencil section-cap pass + 45° ISO mechanical hatch overlay.
 *   3. 1-pixel `rgba32uint` GPU ID picking pass (`1x1` scissor + `256`-byte aligned readback)
 *      with lossless `encodePickTexel`/`decodePickTexel` and deterministic CPU fallback.
 *   4. Weighted Blended Order-Independent Transparency (WBOIT) overlay pass for
 *      AI `ChangePreview` ghost/diff geometry without CPU triangle sorting.
 * - Graceful `detectWebGpuCapability()` fallback to WebGL2 when WebGPU is unavailable.
 */

import {
  CMS2_EDGE_STRIDE_BYTES,
  CMS2_VERTEX_STRIDE_BYTES,
  lookupEdgeRecord,
  lookupFaceRecord,
  restoreCameraRelativeTranslation,
  type DecodedCompactScene,
  type DecodedPartPrototype,
} from "../sync/cms2Decoder.ts";
import type { ProjectionMode } from "../core/viewport/displayState.ts";
import type { SourceSpan, Vec3 } from "../types/scene.ts";
import {
  SHADE,
  VIEWPORT_PALETTE,
  shaderFloat,
  shaderVec3,
  stageFog,
  wgslBackLight,
  wgslFrontLight,
  wgslShadePrelude,
} from "../ui/theme/viewportPalette.ts";

// ---------------------------------------------------------------------------
// Alignment & Binary Layout Constants (WebGPU Spec Invariants)
// ---------------------------------------------------------------------------

/** WebGPU minimum uniform buffer offset alignment & texture copy `bytesPerRow` alignment. */
export const WEBGPU_UNIFORM_ALIGN_BYTES = 256;
/** WGSL uniform struct / vec4 alignment in bytes. */
export const WEBGPU_STRUCT_ALIGN_BYTES = 16;
/** Byte size of `FrameUniforms` (16-byte & 256-byte aligned). */
export const FRAME_UNIFORM_BYTES = 256;
/** Byte stride of one `InstanceUniforms` dynamic uniform block (256-byte aligned). */
export const INSTANCE_UNIFORM_STRIDE_BYTES = 256;
/** `rgba32uint` texel size in bytes (4 x u32). */
export const PICK_TEXEL_BYTES = 16;
/** Minimum `bytesPerRow` for WebGPU `copyTextureToBuffer` on a 1x1 `rgba32uint` readback. */
export const PICK_STAGING_BYTES_PER_ROW = 256;
/** Bit mask encoding an edge hit in channel G of the `rgba32uint` pick texture. */
export const PICK_EDGE_BIT_MASK = 0x8000_0000;
/** Bit mask extracting the 31-bit face or edge slot index from channel G. */
export const PICK_SLOT_MASK = 0x7fff_ffff;

// ---------------------------------------------------------------------------
// Minimal Structural WebGPU Types (zero `@webgpu/types` dependency)
// ---------------------------------------------------------------------------

export interface WebGpuBufferLike {
  readonly size: number;
  destroy(): void;
  mapAsync?(mode: number, offset?: number, size?: number): Promise<void>;
  getMappedRange?(offset?: number, size?: number): ArrayBufferLike;
  unmap?(): void;
}

export interface WebGpuTextureViewLike {}

export interface WebGpuTextureLike {
  createView(descriptor?: Record<string, unknown>): WebGpuTextureViewLike;
  destroy(): void;
}

export interface WebGpuRenderPassEncoderLike {
  setPipeline(pipeline: unknown): void;
  setBindGroup(index: number, bindGroup: unknown, dynamicOffsets?: readonly number[]): void;
  setVertexBuffer(slot: number, buffer: WebGpuBufferLike, offset?: number, size?: number): void;
  setIndexBuffer(buffer: WebGpuBufferLike, format: "uint32", offset?: number, size?: number): void;
  setScissorRect?(x: number, y: number, width: number, height: number): void;
  setStencilReference?(reference: number): void;
  draw(vertexCount: number, instanceCount?: number, firstVertex?: number, firstInstance?: number): void;
  drawIndexed(indexCount: number, instanceCount?: number, firstIndex?: number, baseVertex?: number, firstInstance?: number): void;
  end(): void;
}

export interface WebGpuCommandEncoderLike {
  beginRenderPass(descriptor: Record<string, unknown>): WebGpuRenderPassEncoderLike;
  copyTextureToBuffer(
    source: Record<string, unknown>,
    destination: Record<string, unknown>,
    copySize: readonly [number, number, number],
  ): void;
  finish(): unknown;
}

export interface WebGpuQueueLike {
  writeBuffer(
    buffer: WebGpuBufferLike,
    bufferOffset: number,
    data: ArrayBuffer | ArrayBufferView,
    dataOffset?: number,
    size?: number,
  ): void;
  submit(commandBuffers: readonly unknown[]): void;
  onSubmittedWorkDone?(): Promise<void>;
}

export interface WebGpuDeviceLimitsLike {
  readonly maxStorageBuffersInVertexStage?: number;
  readonly maxStorageBuffersPerShaderStage?: number;
  readonly maxBufferSize?: number;
  readonly maxStorageBufferBindingSize?: number;
  readonly minStorageBufferOffsetAlignment?: number;
}

export interface WebGpuDeviceLike {
  readonly queue: WebGpuQueueLike;
  readonly limits?: WebGpuDeviceLimitsLike;
  readonly lost?: Promise<{ readonly reason?: string; readonly message?: string }>;
  createShaderModule(descriptor: { readonly label?: string; readonly code: string }): unknown;
  createBindGroupLayout(descriptor: Record<string, unknown>): unknown;
  createPipelineLayout(descriptor: Record<string, unknown>): unknown;
  createRenderPipeline(descriptor: Record<string, unknown>): unknown;
  createBuffer(descriptor: { readonly label?: string; readonly size: number; readonly usage: number }): WebGpuBufferLike;
  createTexture(descriptor: Record<string, unknown>): WebGpuTextureLike;
  createBindGroup(descriptor: Record<string, unknown>): unknown;
  createCommandEncoder(descriptor?: Record<string, unknown>): WebGpuCommandEncoderLike;
  destroy(): void;
}

export interface WebGpuAdapterLike {
  readonly info?: {
    readonly vendor?: string;
    readonly architecture?: string;
    readonly description?: string;
  };
  requestDevice(descriptor?: Record<string, unknown>): Promise<WebGpuDeviceLike | null>;
}

export interface WebGpuNavigatorGpuLike {
  requestAdapter(options?: { readonly powerPreference?: "high-performance" | "low-power" }): Promise<WebGpuAdapterLike | null>;
  getPreferredCanvasFormat?(): string;
}

export interface WebGpuCanvasContextLike {
  configure(config: Record<string, unknown>): void;
  getCurrentTexture(): WebGpuTextureLike;
  unconfigure?(): void;
}

const GPU_BUFFER_USAGE = {
  MAP_READ: 0x0001,
  COPY_SRC: 0x0004,
  COPY_DST: 0x0008,
  INDEX: 0x0010,
  VERTEX: 0x0020,
  UNIFORM: 0x0040,
  STORAGE: 0x0080,
} as const;

const GPU_TEXTURE_USAGE = {
  COPY_SRC: 0x0001,
  TEXTURE_BINDING: 0x0004,
  RENDER_ATTACHMENT: 0x0010,
} as const;

const GPU_MAP_MODE_READ = 0x0001;

export const DEFAULT_MEGA_PAGE_BYTES = 128 * 1024 * 1024;

export interface PagedMegaBufferAllocatorOptions {
  readonly pageBytes?: number;
  readonly maxBudgetBytes?: number;
  readonly device?: Pick<WebGpuDeviceLike, "createBuffer">;
  readonly usage?: number;
  readonly allowOversizedPages?: boolean;
  readonly evictOnAllocate?: boolean;
}

export interface MegaBufferAllocation {
  readonly pageIndex: number;
  readonly buffer: WebGpuBufferLike | null;
  readonly byteOffset: number;
  readonly byteLength: number;
}

export interface MegaBufferStats {
  readonly pageCount: number;
  readonly usedBytes: number;
  readonly freeBytes: number;
  readonly maxBudgetBytes: number;
  readonly evictionCount: number;
  readonly allocationCount: number;
}

interface MegaBufferBlock {
  byteOffset: number;
  byteLength: number;
}

interface MegaBufferPage {
  readonly index: number;
  readonly buffer: WebGpuBufferLike | null;
  readonly byteLength: number;
  readonly freeBlocks: MegaBufferBlock[];
}

/** Sub-allocates GPU pages within a hard cap on resident page bytes. */
export class PagedMegaBufferAllocator {
  private readonly pageBytes: number;
  private readonly maxBudgetBytes: number;
  private readonly options: PagedMegaBufferAllocatorOptions;
  private readonly pages = new Map<number, MegaBufferPage>();
  private readonly allocations = new Map<string, MegaBufferAllocation>();
  private nextPageIndex = 0;
  private usedBytes = 0;
  private residentBytes = 0;
  private evictionCount = 0;

  constructor(options: PagedMegaBufferAllocatorOptions = {}) {
    this.pageBytes = options.pageBytes ?? DEFAULT_MEGA_PAGE_BYTES;
    this.maxBudgetBytes = options.maxBudgetBytes ?? 4 * DEFAULT_MEGA_PAGE_BYTES;
    this.options = options;
    if (!Number.isSafeInteger(this.pageBytes) || this.pageBytes <= 0 ||
        !Number.isSafeInteger(this.maxBudgetBytes) || this.maxBudgetBytes < 0) {
      throw new RangeError("Invalid mega-buffer page size or byte budget");
    }
  }

  /** Reuse a key's allocation or evict least-recently-used keys when a new slot needs space. */
  allocate(key: string, byteLength: number, alignment = WEBGPU_UNIFORM_ALIGN_BYTES): MegaBufferAllocation {
    this.validateRequest(byteLength, alignment);
    if (byteLength === 0) throw new RangeError("Mega-buffer allocations must contain at least one byte");
    const existing = this.allocations.get(key);
    if (existing) {
      if (existing.byteLength !== byteLength || existing.byteOffset % alignment !== 0) {
        throw new Error(`Free mega-buffer allocation ${key} before changing its size or alignment`);
      }
      this.touch(key);
      return existing;
    }

    const pageBytes = this.pageSizeFor(byteLength);
    if (this.options.evictOnAllocate !== false) this.evictToFit(byteLength, alignment);
    let slot = this.findSlot(byteLength, alignment);
    if (!slot) {
      this.releaseEmptyPages(pageBytes);
      if (this.residentBytes + pageBytes > this.maxBudgetBytes) {
        throw new RangeError("Mega-buffer has no free space within the byte budget");
      }
      const index = this.nextPageIndex++;
      const buffer = this.options.device?.createBuffer({
        label: `cms2-mega-page-${index}`,
        size: pageBytes,
        usage: this.options.usage ?? (GPU_BUFFER_USAGE.VERTEX | GPU_BUFFER_USAGE.INDEX | GPU_BUFFER_USAGE.STORAGE | GPU_BUFFER_USAGE.COPY_DST),
      }) ?? null;
      const page = { index, buffer, byteLength: pageBytes, freeBlocks: [{ byteOffset: 0, byteLength: pageBytes }] };
      this.pages.set(index, page);
      this.residentBytes += pageBytes;
      slot = { page, blockIndex: 0, byteOffset: 0 };
    }

    const { page, blockIndex, byteOffset } = slot;
    const block = page.freeBlocks[blockIndex];
    const before = byteOffset - block.byteOffset;
    const after = block.byteLength - before - byteLength;
    const remainder: MegaBufferBlock[] = [];
    if (before > 0) remainder.push({ byteOffset: block.byteOffset, byteLength: before });
    if (after > 0) remainder.push({ byteOffset: byteOffset + byteLength, byteLength: after });
    page.freeBlocks.splice(blockIndex, 1, ...remainder);

    const allocation = { pageIndex: page.index, buffer: page.buffer, byteOffset, byteLength };
    this.allocations.set(key, allocation);
    this.usedBytes += byteLength;
    return allocation;
  }

  touch(key: string): void {
    const allocation = this.allocations.get(key);
    if (!allocation) return;
    this.allocations.delete(key);
    this.allocations.set(key, allocation);
  }

  free(key: string): void {
    const allocation = this.allocations.get(key);
    if (!allocation) return;
    this.allocations.delete(key);
    this.usedBytes -= allocation.byteLength;
    const blocks = this.pages.get(allocation.pageIndex)!.freeBlocks;
    const { byteOffset, byteLength } = allocation;
    const following = blocks.findIndex((block) => block.byteOffset > byteOffset);
    const index = following < 0 ? blocks.length : following;
    const prev = blocks[index - 1];
    const next = blocks[index];
    const joinsPrev = prev && prev.byteOffset + prev.byteLength === byteOffset;
    const joinsNext = next && byteOffset + byteLength === next.byteOffset;
    blocks.splice(joinsPrev ? index - 1 : index, Number(Boolean(joinsPrev)) + Number(Boolean(joinsNext)), {
      byteOffset: joinsPrev ? prev.byteOffset : byteOffset,
      byteLength: byteLength + (joinsPrev ? prev.byteLength : 0) + (joinsNext ? next.byteLength : 0),
    });
  }

  /** Make room for a default-aligned allocation, or release empty pages when no bytes are requested. */
  evictToBudget(requiredBytes = 0): string[] {
    this.validateRequest(requiredBytes, WEBGPU_UNIFORM_ALIGN_BYTES);
    if (requiredBytes > 0) return this.evictToFit(requiredBytes, WEBGPU_UNIFORM_ALIGN_BYTES);
    this.releaseEmptyPages();
    return [];
  }

  stats(): MegaBufferStats {
    return {
      pageCount: this.pages.size,
      usedBytes: this.usedBytes,
      freeBytes: this.residentBytes - this.usedBytes,
      maxBudgetBytes: this.maxBudgetBytes,
      evictionCount: this.evictionCount,
      allocationCount: this.allocations.size,
    };
  }

  dispose(): void {
    for (const page of this.pages.values()) page.buffer?.destroy();
    this.pages.clear();
    this.allocations.clear();
    this.usedBytes = 0;
    this.residentBytes = 0;
  }

  private pageSizeFor(byteLength: number): number {
    return this.options.allowOversizedPages ? Math.max(this.pageBytes, Math.ceil(byteLength / 4) * 4) : this.pageBytes;
  }

  private validateRequest(byteLength: number, alignment: number): void {
    const pageBytes = this.pageSizeFor(byteLength);
    if (!Number.isSafeInteger(byteLength) || byteLength < 0 || byteLength > pageBytes ||
        (byteLength > 0 && pageBytes > this.maxBudgetBytes)) {
      throw new RangeError("Mega-buffer request does not fit in a page within the byte budget");
    }
    if (!Number.isSafeInteger(alignment) || alignment <= 0 || 2 ** Math.floor(Math.log2(alignment)) !== alignment) {
      throw new RangeError("Mega-buffer alignment must be a positive power of two");
    }
  }

  private findSlot(byteLength: number, alignment: number) {
    for (const page of this.pages.values()) {
      for (const [blockIndex, block] of page.freeBlocks.entries()) {
        const byteOffset = Math.ceil(block.byteOffset / alignment) * alignment;
        if (byteOffset - block.byteOffset <= block.byteLength - byteLength) return { page, blockIndex, byteOffset };
      }
    }
    return undefined;
  }

  private releaseEmptyPages(requiredPageBytes = Infinity): void {
    if (this.residentBytes + requiredPageBytes <= this.maxBudgetBytes) return;
    for (const [index, page] of this.pages) {
      if (page.freeBlocks[0]?.byteLength !== page.byteLength) continue;
      page.buffer?.destroy();
      this.pages.delete(index);
      this.residentBytes -= page.byteLength;
      if (this.residentBytes + requiredPageBytes <= this.maxBudgetBytes) break;
    }
  }

  private evictToFit(byteLength: number, alignment: number): string[] {
    const evicted: string[] = [];
    const pageBytes = this.pageSizeFor(byteLength);
    if (this.residentBytes + pageBytes <= this.maxBudgetBytes || this.findSlot(byteLength, alignment)) return evicted;
    this.releaseEmptyPages(pageBytes);
    for (const key of this.allocations.keys()) {
      if (this.residentBytes + pageBytes <= this.maxBudgetBytes) break;
      this.free(key);
      this.evictionCount += 1;
      evicted.push(key);
      if (this.findSlot(byteLength, alignment)) break;
      this.releaseEmptyPages(pageBytes);
    }
    return evicted;
  }
}

/** Tracks changed packed instance slots. The returned byte ranges are sorted and disjoint. */
export class InstanceTransformDirtyTracker {
  private ranges: Array<[start: number, end: number]> = [];

  markInstanceDirty(index: number): void {
    this.markInstanceRangeDirty(index, 1);
  }

  markInstanceRangeDirty(start: number, count: number): void {
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(count) || start < 0 || count < 0 ||
        !Number.isSafeInteger(start + count)) {
      throw new RangeError("Invalid dirty instance range");
    }
    if (count === 0) return;
    const last = this.ranges.at(-1);
    if (last && start >= last[0] && start <= last[1]) {
      last[1] = Math.max(last[1], start + count);
    } else {
      this.ranges.push([start, start + count]);
    }
  }

  markAllDirty(count: number): void {
    this.ranges.length = 0;
    this.markInstanceRangeDirty(0, count);
  }

  hasDirtyRanges(): boolean {
    return this.ranges.length > 0;
  }

  flushCoalescedRanges(strideBytes: number): Array<[byteOffset: number, byteLength: number]> {
    if (!Number.isSafeInteger(strideBytes) || strideBytes <= 0) throw new RangeError("Invalid instance stride");
    const result: Array<[number, number]> = [];
    for (const [start, end] of this.ranges.sort((a, b) => a[0] - b[0])) {
      const byteOffset = start * strideBytes;
      const byteEnd = end * strideBytes;
      const last = result.at(-1);
      if (last && byteOffset <= last[0] + last[1]) {
        last[1] = Math.max(last[1], byteEnd - last[0]);
      } else {
        result.push([byteOffset, byteEnd - byteOffset]);
      }
    }
    this.ranges.length = 0;
    return result;
  }
}

// ---------------------------------------------------------------------------
// Public Renderer Contracts
// ---------------------------------------------------------------------------

export interface Cms2CameraState {
  readonly yaw: number;
  readonly pitch: number;
  readonly zoom: number;
  readonly panX: number;
  readonly panY: number;
  readonly cx: number;
  readonly cy: number;
  readonly width: number;
  readonly height: number;
  readonly projection: ProjectionMode;
  /** World-space camera target in `f64` millimetres (RTE origin). */
  readonly center: Vec3;
  readonly modelRadius: number;
}

export interface Cms2SectionPlaneConfig {
  readonly enabled: boolean;
  /** World-space plane normal pointing into the discarded half-space. */
  readonly normal: Vec3;
  /** World-space plane constant `d` (discard when `dot(worldPos, normal) > offsetMm`). */
  readonly offsetMm: number;
  /** Enable hardware two-sided stencil cap + 45° ISO hatch fill. */
  readonly stencilCap: boolean;
  /** Optional hatch spacing in pixels (default 8.0). */
  readonly hatchSpacingPx?: number;
}

export type WboitChangePreviewKind = "ghost" | "added" | "removed" | "modified";

export interface WboitInstanceOverlay {
  readonly instanceIndex: number;
  readonly kind: WboitChangePreviewKind;
  readonly opacity: number;
  readonly color?: readonly [number, number, number];
}

export interface Cms2FrameState {
  readonly sectionPlane?: Cms2SectionPlaneConfig;
  readonly explodeFactor?: number;
  readonly showEdges?: boolean;
  readonly edgeWidthPx?: number;
  readonly selectedInstanceIndex?: number | null;
  readonly selectedFaceSlot?: number | null;
  readonly hoveredInstanceIndex?: number | null;
  readonly hoveredFaceSlot?: number | null;
  readonly selectedEdgeSlot?: number | null;
  readonly hoveredEdgeSlot?: number | null;
  /** Translucent AI ChangePreview overlays rendered via WBOIT without CPU sorting. */
  readonly wboitOverlays?: readonly WboitInstanceOverlay[];
  readonly backgroundColor?: readonly [number, number, number, number];
  readonly baseColor?: readonly [number, number, number, number];
  readonly backColor?: readonly [number, number, number, number];
  readonly fogStrength?: number;
}

export interface WebGpuCapabilityResult {
  readonly available: boolean;
  readonly backend: "webgpu" | "webgl2-fallback";
  readonly reason: string;
  readonly adapterInfo?: {
    readonly vendor?: string;
    readonly architecture?: string;
    readonly description?: string;
  };
}

export interface PickTexelData {
  readonly kind: "face" | "edge";
  readonly instanceIndex: number;
  readonly faceSlotId: number | null;
  readonly edgeSlotId: number | null;
  readonly flags: number;
  /** Normalized depth in WebGPU NDC `[0, 1]` (0 = near, 1 = far). */
  readonly depthNdc: number;
}

export interface Cms2PickResult extends PickTexelData {
  readonly prototypeIndex: number;
  readonly componentId: string | null;
  readonly faceId: string | null;
  readonly edgeId: string | null;
  readonly worldPointMm: readonly [number, number, number];
  readonly astSpan: SourceSpan | null;
}

export interface Cms2PrototypeUploadPlan {
  readonly prototypeIndex: number;
  readonly partName: string;
  readonly vertexCount: number;
  readonly indexCount: number;
  readonly edgeSegmentCount: number;
  readonly vertexStrideBytes: number;
  readonly edgeStrideBytes: number;
  readonly vertexBytes: Uint8Array;
  readonly indices: Uint32Array;
  readonly edgeBytes: Uint8Array;
  /** True when the views directly alias the source `CMS2` buffer without copying. */
  readonly zeroCopy: boolean;
}

export type Cms2RenderPassKind =
  | "opaque-solid"
  | "opaque-edges"
  | "stencil-cap-mask"
  | "stencil-cap-hatch"
  | "wboit-accum"
  | "wboit-composite"
  | "gpu-pick-1px";

export interface PrototypeDrawBucket {
  readonly prototypeIndex: number;
  readonly firstSlot: number;
  readonly instanceCount: number;
}

export interface Cms2RenderPassDescriptor {
  readonly kind: Cms2RenderPassKind;
  readonly drawCalls: number;
  readonly instanceIndices: readonly number[];
  readonly buckets?: readonly PrototypeDrawBucket[];
  readonly scissorRect?: {
    readonly x: number;
    readonly y: number;
    readonly width: number;
    readonly height: number;
  };
  readonly readbackBytesPerRow?: number;
}

export interface Cms2RenderPlan {
  readonly prototypes: readonly Cms2PrototypeUploadPlan[];
  readonly frameUniforms: Float32Array;
  readonly instanceUniforms: Uint8Array;
  readonly instanceStrideBytes: number;
  readonly instanceCount: number;
  readonly opaqueBuckets: readonly PrototypeDrawBucket[];
  readonly wboitBuckets: readonly PrototypeDrawBucket[];
  readonly pickBuckets: readonly PrototypeDrawBucket[];
  readonly passes: readonly Cms2RenderPassDescriptor[];
  readonly stats: {
    readonly drawCalls: number;
    readonly triangles: number;
    readonly edgeSegments: number;
    readonly wboitInstances: number;
    readonly stencilCapActive: boolean;
  };
}

export interface Cms2RenderScratch {
  readonly frameUniforms: Float32Array;
  instanceBuffer: ArrayBuffer;
  instanceF32: Float32Array;
  instanceU32: Uint32Array;
  instanceCapacityBytes: number;
}

export function createCms2RenderScratch(initialInstanceCapacity = 64): Cms2RenderScratch {
  const capacityBytes = Math.max(1, initialInstanceCapacity) * INSTANCE_UNIFORM_STRIDE_BYTES;
  const instanceBuffer = new ArrayBuffer(capacityBytes);
  return {
    frameUniforms: new Float32Array(FRAME_UNIFORM_BYTES / 4),
    instanceBuffer,
    instanceF32: new Float32Array(instanceBuffer),
    instanceU32: new Uint32Array(instanceBuffer),
    instanceCapacityBytes: capacityBytes,
  };
}

export interface Cms2WebgpuRenderer {
  readonly backend: "webgpu";
  updateScene(scene: DecodedCompactScene & { readonly prototypeContentHashes?: readonly bigint[] }): boolean;
  render(camera: Cms2CameraState, state?: Cms2FrameState): Cms2RenderPlan | null;
  pickPixel(
    camera: Cms2CameraState,
    pixelX: number,
    pixelY: number,
    state?: Cms2FrameState,
    options?: Cms2PixelPickOptions,
  ): Promise<Cms2PickResult | null>;
  getMemoryStats(): {
    vertex: MegaBufferStats;
    index: MegaBufferStats;
    edge: MegaBufferStats;
    reusedPrototypeUploads: number;
  };
  dispose(): void;
}

// ---------------------------------------------------------------------------
// Alignment & Bit-Packing Utilities
// ---------------------------------------------------------------------------

/** Rounds `byteLength` up to the nearest multiple of `alignment` (power of two). */
export function alignTo(byteLength: number, alignment: number): number {
  if (alignment <= 0 || (alignment & (alignment - 1)) !== 0) {
    throw new Error(`Alignment must be a positive power of two, got ${alignment}`);
  }
  return (byteLength + alignment - 1) & ~(alignment - 1);
}

const f32Scratch = new Float32Array(1);
const u32Scratch = new Uint32Array(f32Scratch.buffer);

export function float32ToBits(value: number): number {
  f32Scratch[0] = value;
  return u32Scratch[0] >>> 0;
}

export function bitsToFloat32(bits: number): number {
  u32Scratch[0] = bits >>> 0;
  return f32Scratch[0];
}

// ---------------------------------------------------------------------------
// Graceful WebGPU Capability Detection
// ---------------------------------------------------------------------------

export interface WebGpuCapabilityEnv {
  readonly navigator?: { readonly gpu?: WebGpuNavigatorGpuLike } | null;
}

/**
 * Synchronous pre-check for WebGPU availability (never throws in Node/SSR/headless).
 */
export function detectWebGpuCapabilitySync(env?: WebGpuCapabilityEnv): WebGpuCapabilityResult {
  const nav = env ? env.navigator : (typeof navigator !== "undefined" ? (navigator as unknown as { readonly gpu?: WebGpuNavigatorGpuLike }) : null);
  if (!nav || !nav.gpu || typeof nav.gpu.requestAdapter !== "function") {
    return {
      available: false,
      backend: "webgl2-fallback",
      reason: "WebGPU API (navigator.gpu) is not available in this runtime",
    };
  }
  return {
    available: true,
    backend: "webgpu",
    reason: "WebGPU API detected; adapter probe ready",
  };
}

/**
 * Async capability probe that verifies a real `GPUAdapter` can be acquired and
 * degrades cleanly to `"webgl2-fallback"` in headless Node or unsupported browsers.
 */
export async function detectWebGpuCapability(env?: WebGpuCapabilityEnv): Promise<WebGpuCapabilityResult> {
  const sync = detectWebGpuCapabilitySync(env);
  if (!sync.available) {
    return sync;
  }
  const nav = env ? env.navigator : (navigator as unknown as { readonly gpu?: WebGpuNavigatorGpuLike });
  try {
    const adapter = await nav!.gpu!.requestAdapter({ powerPreference: "high-performance" });
    if (!adapter) {
      return {
        available: false,
        backend: "webgl2-fallback",
        reason: "No compatible WebGPU adapter available",
      };
    }
    return {
      available: true,
      backend: "webgpu",
      reason: "WebGPU high-performance adapter available",
      ...(adapter.info ? { adapterInfo: adapter.info } : {}),
    };
  } catch (error) {
    return {
      available: false,
      backend: "webgl2-fallback",
      reason: `WebGPU adapter request failed: ${error instanceof Error ? error.message : String(error)}`,
    };
  }
}

// ---------------------------------------------------------------------------
// RTE f64 Math & WebGPU Projection Matrix ([0, 1] NDC Z)
// ---------------------------------------------------------------------------

type Mat3F64 = readonly [
  number, number, number,
  number, number, number,
  number, number, number,
];

/** Matches Rust `cad_kernel_occt::Mat4::rotate_euler_deg` and `cms2Decoder.ts`: Rz * Ry * Rx. */
function rotationMatrixDegF64(rotationDeg: Vec3): Mat3F64 {
  const degToRad = Math.PI / 180;
  const rx = rotationDeg[0] * degToRad;
  const ry = rotationDeg[1] * degToRad;
  const rz = rotationDeg[2] * degToRad;
  const sx = Math.sin(rx);
  const cx = Math.cos(rx);
  const sy = Math.sin(ry);
  const cy = Math.cos(ry);
  const sz = Math.sin(rz);
  const cz = Math.cos(rz);

  return [
    cz * cy,
    cz * sy * sx - sz * cx,
    cz * sy * cx + sz * sx,
    sz * cy,
    sz * sy * sx + cz * cx,
    sz * sy * cx - cz * sx,
    -sy,
    cy * sx,
    cy * cx,
  ];
}

function mulMat3F64(m: Mat3F64, x: number, y: number, z: number): readonly [number, number, number] {
  return [
    m[0] * x + m[1] * y + m[2] * z,
    m[3] * x + m[4] * y + m[5] * z,
    m[6] * x + m[7] * y + m[8] * z,
  ];
}

function instanceExplodeOffset(instanceIndex: number, explodeFactor: number): Vec3 {
  if (instanceIndex <= 0 || explodeFactor <= 0) return [0, 0, 0];
  return [instanceIndex * 14 * explodeFactor, 0, instanceIndex * 28 * explodeFactor];
}

export interface RteInstanceTransform {
  /** Column-major 4x4 model matrix in camera-relative RTE coordinates (packed to f32). */
  readonly modelRte: Float32Array;
  /** Column-major 3x3 rotation/normal matrix packed into 3 vec4 columns (12 floats = 48B). */
  readonly normalCols: Float32Array;
  /** Exact `f64` camera-relative translation `(origin - cameraTarget + R * anchor + explode)`. */
  readonly translationF64: readonly [number, number, number];
  /** `f32` rounded RTE translation matching `restoreCameraRelativeTranslation`. */
  readonly translationF32: readonly [number, number, number];
  /** Exact `f64` rotation matrix (row-major 3x3). */
  readonly rotationF64: Mat3F64;
}

function computeRteTransformF64(
  prototype: Pick<DecodedPartPrototype, "anchor_mm">,
  instance: { readonly origin_mm: Vec3; readonly rotation_deg: Vec3 },
  cameraTargetMm: Vec3,
  explodeOffsetMm: Vec3,
): Pick<RteInstanceTransform, "translationF64" | "rotationF64"> {
  const rotationF64 = rotationMatrixDegF64(instance.rotation_deg);
  const [ax, ay, az] = mulMat3F64(rotationF64, ...prototype.anchor_mm);
  return {
    rotationF64,
    translationF64: [
      instance.origin_mm[0] - cameraTargetMm[0] + ax + explodeOffsetMm[0],
      instance.origin_mm[1] - cameraTargetMm[1] + ay + explodeOffsetMm[1],
      instance.origin_mm[2] - cameraTargetMm[2] + az + explodeOffsetMm[2],
    ],
  };
}

/**
 * Computes the camera-relative RTE instance transform in `f64` before casting to `f32`
 * uniforms, preserving sub-micrometer precision even at `100,000+ mm` world offsets.
 */
export function computeRteInstanceTransform(
  prototype: Pick<DecodedPartPrototype, "anchor_mm">,
  instance: { readonly origin_mm: Vec3; readonly rotation_deg: Vec3 },
  cameraTargetMm: Vec3,
  explodeOffsetMm: Vec3 = [0, 0, 0],
): RteInstanceTransform {
  const { rotationF64: rot, translationF64 } = computeRteTransformF64(prototype, instance, cameraTargetMm, explodeOffsetMm);
  const translationF32 = restoreCameraRelativeTranslation(prototype, instance, cameraTargetMm, explodeOffsetMm);

  // Column-major 4x4 matrix: col0, col1, col2, col3
  const modelRte = new Float32Array([
    rot[0], rot[3], rot[6], 0,
    rot[1], rot[4], rot[7], 0,
    rot[2], rot[5], rot[8], 0,
    translationF32[0], translationF32[1], translationF32[2], 1,
  ]);

  // 3 vec4 columns (48 bytes) for std140/WGSL uniform alignment
  const normalCols = new Float32Array([
    rot[0], rot[3], rot[6], 0,
    rot[1], rot[4], rot[7], 0,
    rot[2], rot[5], rot[8], 0,
  ]);

  return {
    modelRte,
    normalCols,
    translationF64,
    translationF32,
    rotationF64: rot,
  };
}

export interface WebGpuProjectionMatrices {
  /** Column-major 4x4 view-projection matrix mapping RTE world coords -> WebGPU clip space (z in [0, w]). */
  readonly viewProj: Float32Array;
  /** Exact `f64` column-major view-projection matrix for deterministic CPU picking. */
  readonly viewProjF64: Float64Array;
  /** Column-major 3x3 normal matrix packed as 3 vec4 columns (12 floats = 48B) for WGSL. */
  readonly normalViewCols: Float32Array;
}

/**
 * Builds a WebGPU-native (`ndcZ in [0, 1]`, smaller = nearer) column-major 4x4 projection matrix
 * matching `CenterViewport.projectPoint()` pixel-for-pixel in X/Y for orthographic & perspective modes.
 * Input coordinates are relative to `camera.center` (RTE).
 */
export function buildWebGpuProjectionMatrix(camera: Cms2CameraState): WebGpuProjectionMatrices | null {
  const { yaw, pitch, zoom, panX, panY, cx, cy, width, height, projection, modelRadius } = camera;
  if (
    ![yaw, pitch, zoom, panX, panY, cx, cy, width, height, modelRadius].every(Number.isFinite) ||
    width <= 0 ||
    height <= 0 ||
    zoom <= 0
  ) {
    return null;
  }

  const cosY = Math.cos(yaw);
  const sinY = Math.sin(yaw);
  const cosP = Math.cos(pitch);
  const sinP = Math.sin(pitch);

  // Camera basis rows:
  // right  (x1):  cosY * dx - sinY * dy
  // up     (z2):  sinY*sinP * dx + cosY*sinP * dy + cosP * dz
  // depth  (y2):  sinY*cosP * dx + cosY*cosP * dy - sinP * dz  (larger = farther; toward-eye = -rz)
  const rx0 = cosY, rx1 = -sinY, rx2 = 0;
  const ry0 = sinY * sinP, ry1 = cosY * sinP, ry2 = cosP;
  const rz0 = sinY * cosP, rz1 = cosY * cosP, rz2 = -sinP;

  const normalViewCols = new Float32Array([
    rx0, ry0, -rz0, 0,
    rx1, ry1, -rz1, 0,
    rx2, ry2, -rz2, 0,
  ]);

  const sx = (2 * zoom) / width;
  const sy = (2 * zoom) / height;
  const tx = (2 * (cx + panX)) / width - 1;
  const ty = 1 - (2 * (cy + panY)) / height;
  const safeRadius = Math.max(10, modelRadius);

  let viewProjF64: Float64Array;
  if (projection === "perspective") {
    const dist = Math.max(240, safeRadius * 4.2);
    const invDist = 1 / dist;
    const R = Math.min(dist * 0.85, safeRadius * 2.2);
    const wNear = 1 - R * invDist;
    const wFar = 1 + R * invDist;
    // Map y2 = -R (near) -> ndcZ = 0.04, y2 = +R (far) -> ndcZ = 0.96, clipW = 1 + invDist * y2
    const zNear = 0.04 * wNear;
    const zFar = 0.96 * wFar;
    const za = (zFar - zNear) / (2 * R);
    const zb = (zNear + zFar) / 2;

    viewProjF64 = new Float64Array([
      sx * rx0 + tx * invDist * rz0, sy * ry0 + ty * invDist * rz0, za * rz0, invDist * rz0,
      sx * rx1 + tx * invDist * rz1, sy * ry1 + ty * invDist * rz1, za * rz1, invDist * rz1,
      sx * rx2 + tx * invDist * rz2, sy * ry2 + ty * invDist * rz2, za * rz2, invDist * rz2,
      tx, ty, zb, 1,
    ]);
  } else {
    const depthRange = Math.max(1, safeRadius * 2.5);
    const za = 0.5 / depthRange;
    const zb = 0.5;
    viewProjF64 = new Float64Array([
      sx * rx0, sy * ry0, za * rz0, 0,
      sx * rx1, sy * ry1, za * rz1, 0,
      sx * rx2, sy * ry2, za * rz2, 0,
      tx, ty, zb, 1,
    ]);
  }

  const viewProj = Float32Array.from(viewProjF64);
  if (!viewProj.every(Number.isFinite)) return null;
  return { viewProj, viewProjF64, normalViewCols };
}

/**
 * Unprojects a pixel `(pixelX, pixelY)` with WebGPU NDC depth `depthNdc in [0, 1]`
 * back into world-space `f64` millimetres using the exact inverse of `buildWebGpuProjectionMatrix`.
 */
export function unprojectCms2Pixel(
  camera: Cms2CameraState,
  pixelX: number,
  pixelY: number,
  depthNdc: number,
): readonly [number, number, number] {
  const { yaw, pitch, zoom, panX, panY, cx, cy, projection, modelRadius, center } = camera;
  if (
    ![yaw, pitch, zoom, panX, panY, cx, cy, modelRadius, pixelX, pixelY, depthNdc].every(Number.isFinite) ||
    zoom <= 0
  ) {
    return [center[0], center[1], center[2]];
  }
  const safeRadius = Math.max(10, modelRadius);
  let y2: number;
  let scale: number;
  if (projection === "perspective") {
    const dist = Math.max(240, safeRadius * 4.2);
    const invDist = 1 / dist;
    const R = Math.min(dist * 0.85, safeRadius * 2.2);
    const wNear = 1 - R * invDist;
    const wFar = 1 + R * invDist;
    const zNear = 0.04 * wNear;
    const zFar = 0.96 * wFar;
    const za = (zFar - zNear) / (2 * R);
    const zb = (zNear + zFar) / 2;
    const denom = za - depthNdc * invDist;
    y2 = Math.abs(denom) > 1e-12 ? (depthNdc - zb) / denom : 0;
    scale = zoom / Math.max(1e-6, 1 + y2 * invDist);
  } else {
    const depthRange = Math.max(1, safeRadius * 2.5);
    const za = 0.5 / depthRange;
    const zb = 0.5;
    y2 = (depthNdc - zb) / za;
    scale = zoom;
  }

  const x1 = (pixelX - (cx + panX)) / scale;
  const z2 = ((cy + panY) - pixelY) / scale;
  const cosY = Math.cos(yaw);
  const sinY = Math.sin(yaw);
  const cosP = Math.cos(pitch);
  const sinP = Math.sin(pitch);

  const y1 = y2 * cosP + z2 * sinP;
  const dz = -y2 * sinP + z2 * cosP;
  const dx = x1 * cosY + y1 * sinY;
  const dy = -x1 * sinY + y1 * cosY;
  return [center[0] + dx, center[1] + dy, center[2] + dz];
}

// ---------------------------------------------------------------------------
// 1-Pixel Pick Texel Encoding / Decoding (Lossless `rgba32uint`)
// ---------------------------------------------------------------------------

/**
 * Encodes a pick hit into a 4-word `rgba32uint` texel matching Rust `cad-render`:
 * - `r`: `instanceIndex + 1` (`0` = background)
 * - `g`: `(kind === "edge" ? 0x8000_0000 : 0) | (slot & 0x7fff_ffff)`
 * - `b`: `flags` (vertex/edge semantic flags)
 * - `a`: `float32ToBits(depthNdc)`
 */
export function encodePickTexel(hit: PickTexelData): Uint32Array {
  const slot = hit.kind === "edge" ? (hit.edgeSlotId ?? 0) : (hit.faceSlotId ?? 0);
  const packedSlot = (hit.kind === "edge" ? PICK_EDGE_BIT_MASK : 0) | (slot & PICK_SLOT_MASK);
  return new Uint32Array([
    (hit.instanceIndex + 1) >>> 0,
    packedSlot >>> 0,
    hit.flags >>> 0,
    float32ToBits(hit.depthNdc),
  ]);
}

/**
 * Decodes a 4-word `rgba32uint` texel back into `PickTexelData`, or `null` for background (`r === 0`).
 */
export function decodePickTexel(texel: ArrayLike<number>): PickTexelData | null {
  if (texel.length < 4) return null;
  const instanceRaw = texel[0] >>> 0;
  if (instanceRaw === 0) return null;
  const instanceIndex = instanceRaw - 1;
  const packed = texel[1] >>> 0;
  const isEdge = (packed & PICK_EDGE_BIT_MASK) !== 0;
  const slot = (packed & PICK_SLOT_MASK) >>> 0;
  const flags = texel[2] >>> 0;
  const depthNdc = bitsToFloat32(texel[3] >>> 0);

  return {
    kind: isEdge ? "edge" : "face",
    instanceIndex,
    faceSlotId: isEdge ? null : slot,
    edgeSlotId: isEdge ? slot : null,
    flags,
    depthNdc,
  };
}

/** Resolves a decoded pick texel against `DecodedCompactScene` face/edge tables. */
export function resolvePickTexel(
  scene: DecodedCompactScene,
  texel: ArrayLike<number>,
  worldPointMm: readonly [number, number, number] = [0, 0, 0],
): Cms2PickResult | null {
  const decoded = decodePickTexel(texel);
  if (!decoded) return null;
  if (decoded.kind === "edge" && decoded.edgeSlotId !== null) {
    const resolved = lookupEdgeRecord(scene, decoded.instanceIndex, decoded.edgeSlotId);
    if (!resolved) return null;
    return {
      ...decoded,
      prototypeIndex: resolved.prototypeIndex,
      componentId: resolved.instance.component_id,
      faceId: null,
      edgeId: resolved.edge.edge_id,
      worldPointMm,
      astSpan: resolved.edge.ast_span,
    };
  }
  if (decoded.kind === "face" && decoded.faceSlotId !== null) {
    const resolved = lookupFaceRecord(scene, decoded.instanceIndex, decoded.faceSlotId);
    if (!resolved) return null;
    return {
      ...decoded,
      prototypeIndex: resolved.prototypeIndex,
      componentId: resolved.instance.component_id,
      faceId: resolved.face.face_id,
      edgeId: null,
      worldPointMm,
      astSpan: resolved.face.ast_span,
    };
  }
  return null;
}

// ---------------------------------------------------------------------------
// WBOIT Weight Function (McGuire & Bavoil 2013, NDC Depth Monotonic)
// ---------------------------------------------------------------------------

/**
 * Computes the WBOIT depth-and-alpha weight matching the WGSL WBOIT fragment shader.
 * Strictly monotonically decreasing with `depthNdc in [0, 1]` (nearer fragments weigh more)
 * and monotonically increasing with `alpha in [0, 1]`.
 */
export function computeWboitWeight(depthNdc: number, alpha: number): number {
  const clampedZ = Math.min(1, Math.max(0, depthNdc));
  const clampedA = Math.min(1, Math.max(0, alpha));
  const alphaTerm = Math.pow(Math.min(1, clampedA * 10) + 0.01, 3);
  const depthTerm = Math.pow(1 - clampedZ * 0.9, 3);
  return Math.min(3e3, Math.max(1e-2, alphaTerm * 2.5e3 * depthTerm));
}

// ---------------------------------------------------------------------------
// Deterministic CPU Fallback Picker on `DecodedCompactScene`
// ---------------------------------------------------------------------------

interface Cms2PixelPickOptions {
  readonly pickMode?: "all" | "face" | "edge";
  readonly edgeTolerancePx?: number;
}

export interface PickCompactSceneOptions extends Cms2PixelPickOptions {
  readonly sectionPlane?: Cms2SectionPlaneConfig;
  readonly explodeFactor?: number;
}

interface PickBounds {
  readonly center: Vec3;
  readonly halfExtent: Vec3;
}

const prototypePickBounds = new WeakMap<DecodedPartPrototype, PickBounds | null>();

function getPrototypePickBounds(proto: DecodedPartPrototype): PickBounds | null {
  const cached = prototypePickBounds.get(proto);
  if (cached !== undefined) return cached;

  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  const includePoint = (data: Float32Array, offset: number) => {
    for (let axis = 0; axis < 3; axis += 1) {
      const coordinate = data[offset + axis];
      if (!Number.isFinite(coordinate)) continue;
      min[axis] = Math.min(min[axis], coordinate);
      max[axis] = Math.max(max[axis], coordinate);
    }
  };
  for (let i = 0; i < proto.vertexCount; i += 1) includePoint(proto.vertexData, i * 8);
  for (let i = 0; i < proto.edgeSegmentCount; i += 1) {
    includePoint(proto.edgeData, i * 8);
    includePoint(proto.edgeData, i * 8 + 4);
  }
  const bounds: PickBounds | null = min.every(Number.isFinite) ? {
    center: [(min[0] + max[0]) / 2, (min[1] + max[1]) / 2, (min[2] + max[2]) / 2],
    halfExtent: [(max[0] - min[0]) / 2, (max[1] - min[1]) / 2, (max[2] - min[2]) / 2],
  } : null;
  prototypePickBounds.set(proto, bounds);
  return bounds;
}

function intersectsPickBounds(
  bounds: PickBounds,
  transform: Pick<RteInstanceTransform, "translationF64" | "rotationF64">,
  rayStart: Vec3,
  rayDelta: Vec3,
  viewProj: Float64Array,
  edgeToleranceMm: number,
): boolean {
  const rotation = transform.rotationF64;
  const center = mulMat3F64(rotation, ...bounds.center);
  const [hx, hy, hz] = bounds.halfExtent;
  // Transform the local box into a world-axis-aligned box in camera-relative coordinates.
  const extent = [
    Math.abs(rotation[0]) * hx + Math.abs(rotation[1]) * hy + Math.abs(rotation[2]) * hz,
    Math.abs(rotation[3]) * hx + Math.abs(rotation[4]) * hy + Math.abs(rotation[5]) * hz,
    Math.abs(rotation[6]) * hx + Math.abs(rotation[7]) * hy + Math.abs(rotation[8]) * hz,
  ];
  const [tx, ty, tz] = transform.translationF64;
  const worldCenter = [center[0] + tx, center[1] + ty, center[2] + tz];
  // Screen-space edge tolerance grows with clip W in perspective.
  const maxW = 1 +
    viewProj[3] * worldCenter[0] + Math.abs(viewProj[3]) * extent[0] +
    viewProj[7] * worldCenter[1] + Math.abs(viewProj[7]) * extent[1] +
    viewProj[11] * worldCenter[2] + Math.abs(viewProj[11]) * extent[2];
  const edgePadding = edgeToleranceMm * Math.max(0, maxW);
  let enter = 0;
  let exit = 1;
  for (let axis = 0; axis < 3; axis += 1) {
    const radius = extent[axis] * (1 + 4e-6) + edgePadding + 1e-9;
    const offset = worldCenter[axis] - rayStart[axis];
    const delta = rayDelta[axis];
    if (delta === 0) {
      if (Math.abs(offset) > radius) return false;
      continue;
    }
    const a = (offset - radius) / delta;
    const b = (offset + radius) / delta;
    enter = Math.max(enter, Math.min(a, b));
    exit = Math.min(exit, Math.max(a, b));
    if (enter > exit) return false;
  }
  return true;
}

function mulMat4F64(
  m: Float64Array,
  x: number,
  y: number,
  z: number,
): readonly [number, number, number, number] {
  return [
    m[0] * x + m[4] * y + m[8] * z + m[12],
    m[1] * x + m[5] * y + m[9] * z + m[13],
    m[2] * x + m[6] * y + m[10] * z + m[14],
    m[3] * x + m[7] * y + m[11] * z + m[15],
  ];
}

function isClippedBySectionPlane(
  worldPos: readonly [number, number, number],
  sectionPlane?: Cms2SectionPlaneConfig,
): boolean {
  if (!sectionPlane || !sectionPlane.enabled) return false;
  const d =
    worldPos[0] * sectionPlane.normal[0] +
    worldPos[1] * sectionPlane.normal[1] +
    worldPos[2] * sectionPlane.normal[2];
  return d > sectionPlane.offsetMm;
}

/**
 * Deterministic CPU fallback pixel picker directly over `DecodedCompactScene`
 * (zero `SceneMeshPayload` expansion). Uses `f64` RTE transforms, supports
 * orthographic & perspective projections, section-plane clipping, and face/edge picking.
 */
export function pickCompactScenePixel(
  scene: DecodedCompactScene,
  camera: Cms2CameraState,
  pixelX: number,
  pixelY: number,
  options: PickCompactSceneOptions = {},
): Cms2PickResult | null {
  if (
    !Number.isFinite(pixelX) ||
    !Number.isFinite(pixelY) ||
    pixelX < 0 ||
    pixelY < 0 ||
    pixelX >= camera.width ||
    pixelY >= camera.height
  ) {
    return null;
  }
  const proj = buildWebGpuProjectionMatrix(camera);
  if (!proj) return null;

  const px = pixelX + 0.5;
  const py = pixelY + 0.5;
  const explodeFactor = options.explodeFactor ?? 0;
  const pickMode = options.pickMode ?? "all";
  const edgeTolerancePx = options.edgeTolerancePx ?? 4;
  const relativeCamera: Cms2CameraState = { ...camera, center: [0, 0, 0] };
  const rayStart = unprojectCms2Pixel(relativeCamera, px, py, 0);
  const rayEnd = unprojectCms2Pixel(relativeCamera, px, py, 1);
  const rayDelta: Vec3 = [rayEnd[0] - rayStart[0], rayEnd[1] - rayStart[1], rayEnd[2] - rayStart[2]];

  let bestFace: Cms2PickResult | null = null;
  let bestEdge: Cms2PickResult | null = null;

  for (let instIdx = 0; instIdx < scene.instances.length; instIdx += 1) {
    const instance = scene.instances[instIdx];
    const proto = scene.prototypes[instance.prototype_index];
    if (!proto) continue;

    const bounds = getPrototypePickBounds(proto);
    if (!bounds) continue;
    const explode = instanceExplodeOffset(instIdx, explodeFactor);
    const rte = computeRteTransformF64(proto, instance, camera.center, explode);
    const edgeToleranceMm = pickMode !== "face" && proto.edgeSegmentCount > 0 ? edgeTolerancePx / camera.zoom : 0;
    if (!intersectsPickBounds(bounds, rte, rayStart, rayDelta, proj.viewProjF64, edgeToleranceMm)) continue;
    const [tx, ty, tz] = rte.translationF64;
    const rot = rte.rotationF64;

    if (pickMode !== "edge" && proto.indexCount >= 3) {
      const vData = proto.vertexData;
      const vWords = proto.vertexWords;
      const idxBuf = proto.indices;

      for (let t = 0; t + 2 < proto.indexCount; t += 3) {
        const i0 = idxBuf[t];
        const i1 = idxBuf[t + 1];
        const i2 = idxBuf[t + 2];
        const b0 = i0 * 8;
        const b1 = i1 * 8;
        const b2 = i2 * 8;

        const [r0x, r0y, r0z] = mulMat3F64(rot, vData[b0], vData[b0 + 1], vData[b0 + 2]);
        const [r1x, r1y, r1z] = mulMat3F64(rot, vData[b1], vData[b1 + 1], vData[b1 + 2]);
        const [r2x, r2y, r2z] = mulMat3F64(rot, vData[b2], vData[b2 + 1], vData[b2 + 2]);

        const rel0x = r0x + tx, rel0y = r0y + ty, rel0z = r0z + tz;
        const rel1x = r1x + tx, rel1y = r1y + ty, rel1z = r1z + tz;
        const rel2x = r2x + tx, rel2y = r2y + ty, rel2z = r2z + tz;

        const c0 = mulMat4F64(proj.viewProjF64, rel0x, rel0y, rel0z);
        const c1 = mulMat4F64(proj.viewProjF64, rel1x, rel1y, rel1z);
        const c2 = mulMat4F64(proj.viewProjF64, rel2x, rel2y, rel2z);
        if (c0[3] <= 1e-6 || c1[3] <= 1e-6 || c2[3] <= 1e-6) continue;

        const sx0 = ((c0[0] / c0[3] + 1) * camera.width) * 0.5;
        const sy0 = ((1 - c0[1] / c0[3]) * camera.height) * 0.5;
        const sz0 = c0[2] / c0[3];

        const sx1 = ((c1[0] / c1[3] + 1) * camera.width) * 0.5;
        const sy1 = ((1 - c1[1] / c1[3]) * camera.height) * 0.5;
        const sz1 = c1[2] / c1[3];

        const sx2 = ((c2[0] / c2[3] + 1) * camera.width) * 0.5;
        const sy2 = ((1 - c2[1] / c2[3]) * camera.height) * 0.5;
        const sz2 = c2[2] / c2[3];

        // 2D bounding box quick reject
        if (
          px < Math.min(sx0, sx1, sx2) - 1e-6 ||
          px > Math.max(sx0, sx1, sx2) + 1e-6 ||
          py < Math.min(sy0, sy1, sy2) - 1e-6 ||
          py > Math.max(sy0, sy1, sy2) + 1e-6
        ) {
          continue;
        }

        const denom = (sy1 - sy2) * (sx0 - sx2) + (sx2 - sx1) * (sy0 - sy2);
        if (Math.abs(denom) < 1e-9) continue;

        const w0 = ((sy1 - sy2) * (px - sx2) + (sx2 - sx1) * (py - sy2)) / denom;
        const w1 = ((sy2 - sy0) * (px - sx2) + (sx0 - sx2) * (py - sy2)) / denom;
        const w2 = 1 - w0 - w1;
        if (w0 < -1e-6 || w1 < -1e-6 || w2 < -1e-6) continue;

        // Perspective-correct interpolation weights
        const invW0 = w0 / c0[3];
        const invW1 = w1 / c1[3];
        const invW2 = w2 / c2[3];
        const invWSum = invW0 + invW1 + invW2;
        const p0 = invW0 / invWSum;
        const p1 = invW1 / invWSum;
        const p2 = invW2 / invWSum;

        const depthNdc = w0 * sz0 + w1 * sz1 + w2 * sz2;
        if (depthNdc < 0 || depthNdc > 1) continue;

        const worldPointMm: [number, number, number] = [
          camera.center[0] + p0 * rel0x + p1 * rel1x + p2 * rel2x,
          camera.center[1] + p0 * rel0y + p1 * rel1y + p2 * rel2y,
          camera.center[2] + p0 * rel0z + p1 * rel1z + p2 * rel2z,
        ];

        if (isClippedBySectionPlane(worldPointMm, options.sectionPlane)) continue;

        if (!bestFace || depthNdc < bestFace.depthNdc) {
          const faceSlotId = vWords[b0 + 3] >>> 0;
          const flags = vWords[b0 + 7] >>> 0;
          const faceRec = proto.face_table[faceSlotId];
          bestFace = {
            kind: "face",
            instanceIndex: instIdx,
            prototypeIndex: instance.prototype_index,
            faceSlotId,
            edgeSlotId: null,
            flags,
            depthNdc,
            componentId: instance.component_id,
            faceId: faceRec?.face_id ?? null,
            edgeId: null,
            worldPointMm,
            astSpan: faceRec?.ast_span ?? null,
          };
        }
      }
    }

    if (pickMode !== "face" && proto.edgeSegmentCount > 0) {
      const eData = proto.edgeData;
      const eWords = proto.edgeWords;
      for (let s = 0; s < proto.edgeSegmentCount; s += 1) {
        const base = s * 8;
        const [rax, ray, raz] = mulMat3F64(rot, eData[base], eData[base + 1], eData[base + 2]);
        const [rbx, rby, rbz] = mulMat3F64(rot, eData[base + 4], eData[base + 5], eData[base + 6]);
        const relAx = rax + tx, relAy = ray + ty, relAz = raz + tz;
        const relBx = rbx + tx, relBy = rby + ty, relBz = rbz + tz;

        const ca = mulMat4F64(proj.viewProjF64, relAx, relAy, relAz);
        const cb = mulMat4F64(proj.viewProjF64, relBx, relBy, relBz);
        if (ca[3] <= 1e-6 || cb[3] <= 1e-6) continue;

        const ax = ((ca[0] / ca[3] + 1) * camera.width) * 0.5;
        const ay = ((1 - ca[1] / ca[3]) * camera.height) * 0.5;
        const az = ca[2] / ca[3];
        const bx = ((cb[0] / cb[3] + 1) * camera.width) * 0.5;
        const by = ((1 - cb[1] / cb[3]) * camera.height) * 0.5;
        const bz = cb[2] / cb[3];

        const dx = bx - ax;
        const dy = by - ay;
        const lenSq = dx * dx + dy * dy;
        const u = lenSq > 1e-9 ? Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / lenSq)) : 0;
        const cx = ax + u * dx;
        const cy = ay + u * dy;
        const dist = Math.hypot(px - cx, py - cy);
        if (dist > edgeTolerancePx) continue;

        const depthNdc = az + u * (bz - az);
        if (depthNdc < 0 || depthNdc > 1) continue;

        const worldPointMm: [number, number, number] = [
          camera.center[0] + relAx + u * (relBx - relAx),
          camera.center[1] + relAy + u * (relBy - relAy),
          camera.center[2] + relAz + u * (relBz - relAz),
        ];
        if (isClippedBySectionPlane(worldPointMm, options.sectionPlane)) continue;

        if (!bestEdge || depthNdc < bestEdge.depthNdc) {
          const edgeSlotId = eWords[base + 3] >>> 0;
          const flags = eWords[base + 7] >>> 0;
          const edgeRec = proto.edge_table[edgeSlotId];
          bestEdge = {
            kind: "edge",
            instanceIndex: instIdx,
            prototypeIndex: instance.prototype_index,
            faceSlotId: null,
            edgeSlotId,
            flags,
            depthNdc,
            componentId: instance.component_id,
            faceId: null,
            edgeId: edgeRec?.edge_id ?? null,
            worldPointMm,
            astSpan: edgeRec?.ast_span ?? null,
          };
        }
      }
    }
  }

  if (pickMode === "edge") return bestEdge;
  if (pickMode === "face") return bestFace;
  if (bestEdge && (!bestFace || bestEdge.depthNdc <= bestFace.depthNdc + 0.002)) {
    return bestEdge;
  }
  return bestFace;
}

// ---------------------------------------------------------------------------
// Modular WGSL Shader Builders (4 CAD Pipeline Passes)
// ---------------------------------------------------------------------------

export interface WgslShaderBuildOptions {
  readonly useStorageInstancing?: boolean;
}

const WGSL_SHARED_STRUCTS = /* wgsl */ `
struct FrameUniforms {
  view_proj: mat4x4<f32>,
  normal_view_col0: vec4<f32>,
  normal_view_col1: vec4<f32>,
  normal_view_col2: vec4<f32>,
  section_plane_rte: vec4<f32>, // xyz = normal, w = rte_offset_mm
  params: vec4<f32>,            // x = sectionEnabled, y = edgeWidthPx, z = fogStrength, w = hatchSpacingPx
  viewport: vec4<f32>,          // xy = width, height; zw = 1/width, 1/height
  fog_color: vec4<f32>,
  cap_color: vec4<f32>,
  wboit_params: vec4<f32>,      // x = weightScale, y = revealageEpsilon, zw = reserved
  _pad0: vec4<f32>,
  _pad1: vec4<f32>,
};

struct InstanceUniforms {
  model_rte: mat4x4<f32>,
  normal_col0: vec4<f32>,
  normal_col1: vec4<f32>,
  normal_col2: vec4<f32>,
  base_color: vec4<f32>,
  back_color: vec4<f32>,
  highlight_color: vec4<f32>,
  edge_color: vec4<f32>,
  ids: vec4<u32>,            // x = instanceIdOneBased, y = selectedFaceSlot (0xffffffff=none), z = hoveredFaceSlot, w bit 0 = whole instance selected
  edge_selection: vec4<u32>, // x = selectedEdgeSlot, y = hoveredEdgeSlot, z = wboitMode, w = reserved
  wboit_tint: vec4<f32>,     // rgb = tint, a = opacity
  _pad0: vec4<f32>,
  _pad1: vec4<f32>,
};
`;

function buildSharedUniformHeader(useStorageInstancing: boolean): string {
  if (useStorageInstancing) {
    return `${WGSL_SHARED_STRUCTS}
@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<storage, read> instances: array<InstanceUniforms>;

fn normal_to_view(inst: InstanceUniforms, local_normal: vec3<f32>) -> vec3<f32> {
  let world_n = normalize(
    inst.normal_col0.xyz * local_normal.x +
    inst.normal_col1.xyz * local_normal.y +
    inst.normal_col2.xyz * local_normal.z
  );
  return normalize(
    frame.normal_view_col0.xyz * world_n.x +
    frame.normal_view_col1.xyz * world_n.y +
    frame.normal_view_col2.xyz * world_n.z
  );
}
`;
  }
  return `${WGSL_SHARED_STRUCTS}
@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<uniform> inst: InstanceUniforms;

fn normal_to_view(inst_val: InstanceUniforms, local_normal: vec3<f32>) -> vec3<f32> {
  let world_n = normalize(
    inst_val.normal_col0.xyz * local_normal.x +
    inst_val.normal_col1.xyz * local_normal.y +
    inst_val.normal_col2.xyz * local_normal.z
  );
  return normalize(
    frame.normal_view_col0.xyz * world_n.x +
    frame.normal_view_col1.xyz * world_n.y +
    frame.normal_view_col2.xyz * world_n.z
  );
}
`;
}

export type CullFrustumPlane = readonly [x: number, y: number, z: number, d: number];
export type CullInstanceBounds =
  | { readonly min: Vec3; readonly max: Vec3 }
  | { readonly center: Vec3; readonly radius: number };

/**
 * Return visible input indices in order. Planes point inward (`dot(n, p) + d >= 0`).
 * Projected radius uses distance to the camera, with a bounding sphere for AABBs.
 */
export function cullVisibleInstances(
  boundsOrSpheres: readonly CullInstanceBounds[],
  frustumPlanes: readonly CullFrustumPlane[],
  cameraEye: Vec3,
  viewportHeightPx: number,
  tanHalfFov: number,
  minScreenRadiusPx: number,
): number[] {
  const viewportScale = viewportHeightPx / (2 * tanHalfFov);
  const visible: number[] = [];
  for (const [index, bounds] of boundsOrSpheres.entries()) {
    const center: Vec3 = "center" in bounds ? bounds.center : [
      (bounds.min[0] + bounds.max[0]) / 2,
      (bounds.min[1] + bounds.max[1]) / 2,
      (bounds.min[2] + bounds.max[2]) / 2,
    ];
    const halfExtents: Vec3 | null = "min" in bounds ? [
      (bounds.max[0] - bounds.min[0]) / 2,
      (bounds.max[1] - bounds.min[1]) / 2,
      (bounds.max[2] - bounds.min[2]) / 2,
    ] : null;
    const radius = "radius" in bounds ? bounds.radius : Math.hypot(...halfExtents!);
    if (frustumPlanes.some(([x, y, z, d]) => {
      const support = halfExtents
        ? Math.abs(x) * halfExtents[0] + Math.abs(y) * halfExtents[1] + Math.abs(z) * halfExtents[2]
        : radius * Math.hypot(x, y, z);
      return x * center[0] + y * center[1] + z * center[2] + d + support < 0;
    })) continue;

    const distance = Math.hypot(center[0] - cameraEye[0], center[1] - cameraEye[1], center[2] - cameraEye[2]);
    if (radius * viewportScale / Math.max(distance, 1e-6) >= minScreenRadiusPx) visible.push(index);
  }
  return visible;
}

/**
 * Cull one indexed draw's instances. Dispatch ceil(inputCount / 64) workgroups.
 * The host initializes the indirect draw fields and clears instance_count before dispatch.
 * The output list needs room for every input, and its GPU order is unspecified.
 */
export function buildFrustumCullWgsl(): string {
  return /* wgsl */ `
struct CullUniforms {
  planes: array<vec4<f32>, 6>,
  camera_eye: vec3<f32>,
  viewport_scale: f32, // viewportHeightPx / (2 * tanHalfFov)
  min_screen_radius_px: f32,
};

struct InstanceBounds {
  center_radius: vec4<f32>, // negative radius selects AABB mode
  half_extents: vec4<f32>, // xyz for AABB mode
};

struct DrawIndexedIndirect {
  index_count: u32,
  instance_count: atomic<u32>,
  first_index: u32,
  base_vertex: i32,
  first_instance: u32,
};

@group(0) @binding(0) var<uniform> cull: CullUniforms;
@group(0) @binding(1) var<storage, read> bounds: array<InstanceBounds>;
@group(0) @binding(2) var<storage, read_write> indirect: DrawIndexedIndirect;
@group(0) @binding(3) var<storage, read_write> visible_instances: array<u32>;

@compute @workgroup_size(64)
fn frustum_cull(@builtin(global_invocation_id) id: vec3<u32>) {
  if (id.x >= arrayLength(&bounds)) { return; }
  let instance = bounds[id.x];
  let center = instance.center_radius.xyz;
  let half_extents = instance.half_extents.xyz;
  let is_aabb = instance.center_radius.w < 0.0;
  let radius = select(instance.center_radius.w, length(half_extents), is_aabb);

  for (var i = 0u; i < 6u; i += 1u) {
    let plane = cull.planes[i];
    let support = select(radius * length(plane.xyz), dot(abs(plane.xyz), half_extents), is_aabb);
    if (dot(plane.xyz, center) + plane.w + support < 0.0) { return; }
  }

  let camera_distance = max(distance(center, cull.camera_eye), 1e-6);
  if (radius * cull.viewport_scale / camera_distance < cull.min_screen_radius_px) { return; }
  let slot = atomicAdd(&indirect.instance_count, 1u);
  visible_instances[slot] = id.x;
}
`;
}

/**
 * Pass 1: Opaque CAD 3-point matte shaded solid pass + screen-space anti-aliased wide crease edges.
 * Consumes 32-byte `CadVertex` and 32-byte `CadEdgeSegment` buffers directly without expansion.
 */
export function buildOpaqueCadWgsl(options: WgslShaderBuildOptions = {}): string {
  const useStorage = options.useStorageInstancing ?? true;
  const header = buildSharedUniformHeader(useStorage);
  if (useStorage) {
    return `${header}

struct CadVertexInput {
  @location(0) position: vec3<f32>,
  @location(1) face_slot_id: u32,
  @location(2) normal: vec3<f32>,
  @location(3) flags: u32,
};

struct SolidVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) view_normal: vec3<f32>,
  @location(1) rte_pos: vec3<f32>,
  @location(2) @interpolate(flat) face_slot_id: u32,
  @location(3) @interpolate(flat) flags: u32,
  @location(4) @interpolate(flat) instance_slot: u32,
};

@vertex
fn vs_solid(in: CadVertexInput, @builtin(instance_index) inst_idx: u32) -> SolidVertexOut {
  let inst = instances[inst_idx];
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: SolidVertexOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.view_normal = normal_to_view(inst, in.normal);
  out.rte_pos = rte_world.xyz;
  out.face_slot_id = in.face_slot_id;
  out.flags = in.flags;
  out.instance_slot = inst_idx;
  return out;
}

@fragment
fn fs_solid(in: SolidVertexOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  let inst = instances[in.instance_slot];

  var N = normalize(in.view_normal);
  if (!is_front) {
    N = -N;
  }

  ${wgslShadePrelude()}

  var albedo = inst.base_color.rgb;
  let is_selected = (in.face_slot_id == inst.ids.y) || ((inst.ids.w & 1u) != 0u);
  let is_hovered = in.face_slot_id == inst.ids.z;
  let is_exact_interface = (in.flags & 1u) != 0u;

  if (is_selected) {
    albedo = mix(albedo, inst.highlight_color.rgb, ${shaderFloat(SHADE.selectionMix)});
  } else if (is_hovered) {
    albedo = mix(albedo, vec3<f32>(${shaderVec3(VIEWPORT_PALETTE.hover)}), ${shaderFloat(SHADE.hoverMix)});
  } else if (is_exact_interface) {
    albedo = mix(albedo, vec3<f32>(${shaderVec3(VIEWPORT_PALETTE.semantic)}), ${shaderFloat(SHADE.semanticMix)});
  }

  var lit: vec3<f32>;
  if (!is_front) {
    var back_albedo = inst.back_color.rgb;
    if (is_selected) {
      back_albedo = mix(back_albedo, inst.highlight_color.rgb, ${shaderFloat(SHADE.selectionBackMix)});
    } else if (is_hovered) {
      back_albedo = mix(back_albedo, vec3<f32>(${shaderVec3(VIEWPORT_PALETTE.hover)}), ${shaderFloat(SHADE.hoverBackMix)});
    }
    ${wgslBackLight()}
  } else {
    ${wgslFrontLight()}
  }

  let depth_norm = clamp(in.clip_pos.z, 0.0, 1.0);
  lit = mix(lit, frame.fog_color.rgb, depth_norm * frame.params.z);
  return vec4<f32>(clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0)), inst.base_color.a);
}

struct EdgeSegmentStorage {
  point_a: vec3<f32>,
  edge_slot_id: u32,
  point_b: vec3<f32>,
  style_flags: u32,
};

@group(2) @binding(0) var<storage, read> edges: array<EdgeSegmentStorage>;

struct EdgeVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) rte_pos: vec3<f32>,
  @location(1) edge_dist: f32,
  @location(2) @interpolate(flat) edge_slot_id: u32,
  @location(3) @interpolate(flat) instance_slot: u32,
};

@vertex
fn vs_edge(@builtin(vertex_index) vid: u32, @builtin(instance_index) inst_idx: u32) -> EdgeVertexOut {
  let seg_idx = vid / 6u;
  let corner = vid % 6u;
  let seg = edges[seg_idx];
  let inst = instances[inst_idx];

  let rte_a = inst.model_rte * vec4<f32>(seg.point_a, 1.0);
  let rte_b = inst.model_rte * vec4<f32>(seg.point_b, 1.0);
  let clip_a = frame.view_proj * rte_a;
  let clip_b = frame.view_proj * rte_b;

  let ndc_a = clip_a.xy / max(abs(clip_a.w), 1e-6);
  let ndc_b = clip_b.xy / max(abs(clip_b.w), 1e-6);
  let dir_px = (ndc_b - ndc_a) * frame.viewport.xy * 0.5;
  let len_px = max(length(dir_px), 1e-4);
  let normal_px = vec2<f32>(-dir_px.y, dir_px.x) / len_px;

  var end_t = 0.0;
  var side = -1.0;
  if (corner == 1u || corner == 4u) { end_t = 0.0; side = 1.0; }
  else if (corner == 2u || corner == 3u) { end_t = 1.0; side = -1.0; }
  else if (corner == 5u) { end_t = 1.0; side = 1.0; }

  let is_hi = seg.edge_slot_id == inst.edge_selection.x || seg.edge_slot_id == inst.edge_selection.y;
  let half_width_px = select(frame.params.y, frame.params.y * 1.85, is_hi) * 0.5 + 0.75;

  var clip_p = mix(clip_a, clip_b, end_t);
  let offset_ndc = normal_px * side * half_width_px * 2.0 * frame.viewport.zw;
  clip_p.x = clip_p.x + offset_ndc.x * clip_p.w;
  clip_p.y = clip_p.y + offset_ndc.y * clip_p.w;
  clip_p.z = clip_p.z - 0.00045 * abs(clip_p.w);

  var out: EdgeVertexOut;
  out.clip_pos = clip_p;
  out.rte_pos = mix(rte_a.xyz, rte_b.xyz, end_t);
  out.edge_dist = side;
  out.edge_slot_id = seg.edge_slot_id;
  out.instance_slot = inst_idx;
  return out;
}

@fragment
fn fs_edge(in: EdgeVertexOut) -> @location(0) vec4<f32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  let inst = instances[in.instance_slot];
  let aa = 1.0 - smoothstep(0.55, 1.0, abs(in.edge_dist));
  var color = inst.edge_color.rgb;
  if (in.edge_slot_id == inst.edge_selection.x) {
    color = inst.highlight_color.rgb;
  } else if (in.edge_slot_id == inst.edge_selection.y) {
    color = vec3<f32>(0.42, 0.71, 0.98);
  }
  return vec4<f32>(color, inst.edge_color.a * aa);
}
`;
  }

  return `${header}

struct CadVertexInput {
  @location(0) position: vec3<f32>,
  @location(1) face_slot_id: u32,
  @location(2) normal: vec3<f32>,
  @location(3) flags: u32,
};

struct SolidVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) view_normal: vec3<f32>,
  @location(1) rte_pos: vec3<f32>,
  @location(2) @interpolate(flat) face_slot_id: u32,
  @location(3) @interpolate(flat) flags: u32,
};

@vertex
fn vs_solid(in: CadVertexInput) -> SolidVertexOut {
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: SolidVertexOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.view_normal = normal_to_view(inst, in.normal);
  out.rte_pos = rte_world.xyz;
  out.face_slot_id = in.face_slot_id;
  out.flags = in.flags;
  return out;
}

@fragment
fn fs_solid(in: SolidVertexOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }

  var N = normalize(in.view_normal);
  if (!is_front) {
    N = -N;
  }

  ${wgslShadePrelude()}

  var albedo = inst.base_color.rgb;
  let is_selected = (in.face_slot_id == inst.ids.y) || ((inst.ids.w & 1u) != 0u);
  let is_hovered = in.face_slot_id == inst.ids.z;
  let is_exact_interface = (in.flags & 1u) != 0u;

  if (is_selected) {
    albedo = mix(albedo, inst.highlight_color.rgb, ${shaderFloat(SHADE.selectionMix)});
  } else if (is_hovered) {
    albedo = mix(albedo, vec3<f32>(${shaderVec3(VIEWPORT_PALETTE.hover)}), ${shaderFloat(SHADE.hoverMix)});
  } else if (is_exact_interface) {
    albedo = mix(albedo, vec3<f32>(${shaderVec3(VIEWPORT_PALETTE.semantic)}), ${shaderFloat(SHADE.semanticMix)});
  }

  var lit: vec3<f32>;
  if (!is_front) {
    var back_albedo = inst.back_color.rgb;
    if (is_selected) {
      back_albedo = mix(back_albedo, inst.highlight_color.rgb, ${shaderFloat(SHADE.selectionBackMix)});
    } else if (is_hovered) {
      back_albedo = mix(back_albedo, vec3<f32>(${shaderVec3(VIEWPORT_PALETTE.hover)}), ${shaderFloat(SHADE.hoverBackMix)});
    }
    ${wgslBackLight()}
  } else {
    ${wgslFrontLight()}
  }

  let depth_norm = clamp(in.clip_pos.z, 0.0, 1.0);
  lit = mix(lit, frame.fog_color.rgb, depth_norm * frame.params.z);
  return vec4<f32>(clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0)), inst.base_color.a);
}

struct EdgeSegmentInput {
  @location(0) point_a: vec3<f32>,
  @location(1) edge_slot_id: u32,
  @location(2) point_b: vec3<f32>,
  @location(3) style_flags: u32,
};

struct EdgeVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) rte_pos: vec3<f32>,
  @location(1) edge_dist: f32,
  @location(2) @interpolate(flat) edge_slot_id: u32,
};

@vertex
fn vs_edge(in: EdgeSegmentInput, @builtin(vertex_index) vid: u32) -> EdgeVertexOut {
  let rte_a = inst.model_rte * vec4<f32>(in.point_a, 1.0);
  let rte_b = inst.model_rte * vec4<f32>(in.point_b, 1.0);
  let clip_a = frame.view_proj * rte_a;
  let clip_b = frame.view_proj * rte_b;

  let ndc_a = clip_a.xy / max(abs(clip_a.w), 1e-6);
  let ndc_b = clip_b.xy / max(abs(clip_b.w), 1e-6);
  let dir_px = (ndc_b - ndc_a) * frame.viewport.xy * 0.5;
  let len_px = max(length(dir_px), 1e-4);
  let normal_px = vec2<f32>(-dir_px.y, dir_px.x) / len_px;

  var end_t = 0.0;
  var side = -1.0;
  if (vid == 1u || vid == 4u) { end_t = 0.0; side = 1.0; }
  else if (vid == 2u || vid == 3u) { end_t = 1.0; side = -1.0; }
  else if (vid == 5u) { end_t = 1.0; side = 1.0; }

  let is_hi = in.edge_slot_id == inst.edge_selection.x || in.edge_slot_id == inst.edge_selection.y;
  let half_width_px = select(frame.params.y, frame.params.y * 1.85, is_hi) * 0.5 + 0.75;

  var clip_p = mix(clip_a, clip_b, end_t);
  let offset_ndc = normal_px * side * half_width_px * 2.0 * frame.viewport.zw;
  clip_p.x = clip_p.x + offset_ndc.x * clip_p.w;
  clip_p.y = clip_p.y + offset_ndc.y * clip_p.w;
  clip_p.z = clip_p.z - 0.00045 * abs(clip_p.w);

  var out: EdgeVertexOut;
  out.clip_pos = clip_p;
  out.rte_pos = mix(rte_a.xyz, rte_b.xyz, end_t);
  out.edge_dist = side;
  out.edge_slot_id = in.edge_slot_id;
  return out;
}

@fragment
fn fs_edge(in: EdgeVertexOut) -> @location(0) vec4<f32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  let aa = 1.0 - smoothstep(0.55, 1.0, abs(in.edge_dist));
  var color = inst.edge_color.rgb;
  if (in.edge_slot_id == inst.edge_selection.x) {
    color = inst.highlight_color.rgb;
  } else if (in.edge_slot_id == inst.edge_selection.y) {
    color = vec3<f32>(0.42, 0.71, 0.98);
  }
  return vec4<f32>(color, inst.edge_color.a * aa);
}
`;
}

/**
 * Pass 2: Hardware two-sided stencil section-cap mask + 45° ISO mechanical cross-hatch fill.
 */
export function buildStencilSectionCapWgsl(options: WgslShaderBuildOptions = {}): string {
  const useStorage = options.useStorageInstancing ?? true;
  const header = buildSharedUniformHeader(useStorage);
  const vsStencil = useStorage
    ? `@vertex
fn vs_stencil_mask(in: CapVertexInput, @builtin(instance_index) inst_idx: u32) -> StencilOut {
  let inst = instances[inst_idx];
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: StencilOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.rte_pos = rte_world.xyz;
  return out;
}`
    : `@vertex
fn vs_stencil_mask(in: CapVertexInput) -> StencilOut {
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: StencilOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.rte_pos = rte_world.xyz;
  return out;
}`;

  return `${header}

struct CapVertexInput {
  @location(0) position: vec3<f32>,
};

struct StencilOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) rte_pos: vec3<f32>,
};

${vsStencil}

@fragment
fn fs_stencil_mask(in: StencilOut) {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
}

struct FullscreenOut {
  @builtin(position) clip_pos: vec4<f32>,
};

@vertex
fn vs_cap_hatch(@builtin(vertex_index) vid: u32) -> FullscreenOut {
  var positions = array<vec2<f32>, 3>(
    vec2<f32>(-1.0, -1.0),
    vec2<f32>(3.0, -1.0),
    vec2<f32>(-1.0, 3.0),
  );
  var out: FullscreenOut;
  out.clip_pos = vec4<f32>(positions[vid], 0.0, 1.0);
  return out;
}

@fragment
fn fs_cap_hatch(@builtin(position) frag_coord: vec4<f32>) -> @location(0) vec4<f32> {
  // 45-degree ISO 128 mechanical cross-hatching in screen space
  let spacing = max(4.0, frame.params.w);
  let diag = (frag_coord.x + frag_coord.y) / spacing;
  let phase = fract(diag);
  let stripe = select(0.0, 1.0, phase < 0.18);
  let base_fill = frame.cap_color.rgb;
  let hatch_line = base_fill * 0.52;
  let color = mix(base_fill, hatch_line, stripe);
  return vec4<f32>(color, 1.0);
}
`;
}

/**
 * Pass 3: 1-Pixel GPU ID Picking pass writing `rgba32uint`
 * `(instanceIdOneBased, packedKindAndSlot, flags, bitcast<u32>(ndcDepth))`.
 */
export function buildGpuPickWgsl(options: WgslShaderBuildOptions = {}): string {
  const useStorage = options.useStorageInstancing ?? true;
  const header = buildSharedUniformHeader(useStorage);
  if (useStorage) {
    return `${header}

struct PickVertexInput {
  @location(0) position: vec3<f32>,
  @location(1) face_slot_id: u32,
  @location(2) normal: vec3<f32>,
  @location(3) flags: u32,
};

struct PickVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) rte_pos: vec3<f32>,
  @location(1) @interpolate(flat) slot_id: u32,
  @location(2) @interpolate(flat) flags: u32,
  @location(3) @interpolate(flat) instance_id_one_based: u32,
};

@vertex
fn vs_pick_face(in: PickVertexInput, @builtin(instance_index) inst_idx: u32) -> PickVertexOut {
  let inst = instances[inst_idx];
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: PickVertexOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.rte_pos = rte_world.xyz;
  out.slot_id = in.face_slot_id & 0x7fffffffu;
  out.flags = in.flags;
  out.instance_id_one_based = inst.ids.x;
  return out;
}

@fragment
fn fs_pick_face(in: PickVertexOut) -> @location(0) vec4<u32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  return vec4<u32>(
    in.instance_id_one_based,
    in.slot_id,
    in.flags,
    bitcast<u32>(in.clip_pos.z),
  );
}

struct EdgeSegmentStorage {
  point_a: vec3<f32>,
  edge_slot_id: u32,
  point_b: vec3<f32>,
  style_flags: u32,
};

@group(2) @binding(0) var<storage, read> edges: array<EdgeSegmentStorage>;

@vertex
fn vs_pick_edge(@builtin(vertex_index) vid: u32, @builtin(instance_index) inst_idx: u32) -> PickVertexOut {
  let seg_idx = vid / 6u;
  let corner = vid % 6u;
  let seg = edges[seg_idx];
  let inst = instances[inst_idx];

  let rte_a = inst.model_rte * vec4<f32>(seg.point_a, 1.0);
  let rte_b = inst.model_rte * vec4<f32>(seg.point_b, 1.0);
  let clip_a = frame.view_proj * rte_a;
  let clip_b = frame.view_proj * rte_b;

  let ndc_a = clip_a.xy / max(abs(clip_a.w), 1e-6);
  let ndc_b = clip_b.xy / max(abs(clip_b.w), 1e-6);
  let dir_px = (ndc_b - ndc_a) * frame.viewport.xy * 0.5;
  let len_px = max(length(dir_px), 1e-4);
  let normal_px = vec2<f32>(-dir_px.y, dir_px.x) / len_px;

  var end_t = 0.0;
  var side = -1.0;
  if (corner == 1u || corner == 4u) { end_t = 0.0; side = 1.0; }
  else if (corner == 2u || corner == 3u) { end_t = 1.0; side = -1.0; }
  else if (corner == 5u) { end_t = 1.0; side = 1.0; }

  let half_width_px = max(3.5, frame.params.y * 2.0);
  var clip_p = mix(clip_a, clip_b, end_t);
  let offset_ndc = normal_px * side * half_width_px * 2.0 * frame.viewport.zw;
  clip_p.x = clip_p.x + offset_ndc.x * clip_p.w;
  clip_p.y = clip_p.y + offset_ndc.y * clip_p.w;
  clip_p.z = clip_p.z - 0.001 * abs(clip_p.w);

  var out: PickVertexOut;
  out.clip_pos = clip_p;
  out.rte_pos = mix(rte_a.xyz, rte_b.xyz, end_t);
  out.slot_id = (seg.edge_slot_id & 0x7fffffffu) | 0x80000000u;
  out.flags = seg.style_flags;
  out.instance_id_one_based = inst.ids.x;
  return out;
}

@fragment
fn fs_pick_edge(in: PickVertexOut) -> @location(0) vec4<u32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  return vec4<u32>(
    in.instance_id_one_based,
    in.slot_id,
    in.flags,
    bitcast<u32>(in.clip_pos.z),
  );
}
`;
  }

  return `${header}

struct PickVertexInput {
  @location(0) position: vec3<f32>,
  @location(1) face_slot_id: u32,
  @location(2) normal: vec3<f32>,
  @location(3) flags: u32,
};

struct PickVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) rte_pos: vec3<f32>,
  @location(1) @interpolate(flat) slot_id: u32,
  @location(2) @interpolate(flat) flags: u32,
};

@vertex
fn vs_pick_face(in: PickVertexInput) -> PickVertexOut {
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: PickVertexOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.rte_pos = rte_world.xyz;
  out.slot_id = in.face_slot_id & 0x7fffffffu;
  out.flags = in.flags;
  return out;
}

@fragment
fn fs_pick_face(in: PickVertexOut) -> @location(0) vec4<u32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  return vec4<u32>(
    inst.ids.x,
    in.slot_id,
    in.flags,
    bitcast<u32>(in.clip_pos.z),
  );
}

struct PickEdgeInput {
  @location(0) point_a: vec3<f32>,
  @location(1) edge_slot_id: u32,
  @location(2) point_b: vec3<f32>,
  @location(3) style_flags: u32,
};

@vertex
fn vs_pick_edge(in: PickEdgeInput, @builtin(vertex_index) vid: u32) -> PickVertexOut {
  let rte_a = inst.model_rte * vec4<f32>(in.point_a, 1.0);
  let rte_b = inst.model_rte * vec4<f32>(in.point_b, 1.0);
  let clip_a = frame.view_proj * rte_a;
  let clip_b = frame.view_proj * rte_b;

  let ndc_a = clip_a.xy / max(abs(clip_a.w), 1e-6);
  let ndc_b = clip_b.xy / max(abs(clip_b.w), 1e-6);
  let dir_px = (ndc_b - ndc_a) * frame.viewport.xy * 0.5;
  let len_px = max(length(dir_px), 1e-4);
  let normal_px = vec2<f32>(-dir_px.y, dir_px.x) / len_px;

  var end_t = 0.0;
  var side = -1.0;
  if (vid == 1u || vid == 4u) { end_t = 0.0; side = 1.0; }
  else if (vid == 2u || vid == 3u) { end_t = 1.0; side = -1.0; }
  else if (vid == 5u) { end_t = 1.0; side = 1.0; }

  let half_width_px = max(3.5, frame.params.y * 2.0);
  var clip_p = mix(clip_a, clip_b, end_t);
  let offset_ndc = normal_px * side * half_width_px * 2.0 * frame.viewport.zw;
  clip_p.x = clip_p.x + offset_ndc.x * clip_p.w;
  clip_p.y = clip_p.y + offset_ndc.y * clip_p.w;
  clip_p.z = clip_p.z - 0.001 * abs(clip_p.w);

  var out: PickVertexOut;
  out.clip_pos = clip_p;
  out.rte_pos = mix(rte_a.xyz, rte_b.xyz, end_t);
  out.slot_id = (in.edge_slot_id & 0x7fffffffu) | 0x80000000u;
  out.flags = in.style_flags;
  return out;
}

@fragment
fn fs_pick_edge(in: PickVertexOut) -> @location(0) vec4<u32> {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  return vec4<u32>(
    inst.ids.x,
    in.slot_id,
    in.flags,
    bitcast<u32>(in.clip_pos.z),
  );
}
`;
}

/**
 * Pass 4: Weighted Blended Order-Independent Transparency (WBOIT) accum + composite pass
 * for AI `ChangePreview` translucent ghost/diff overlays without CPU triangle sorting.
 */
export function buildWboitOverlayWgsl(options: WgslShaderBuildOptions = {}): string {
  const useStorage = options.useStorageInstancing ?? true;
  const header = buildSharedUniformHeader(useStorage);
  const wboitBody = useStorage
    ? `
struct WboitVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) view_normal: vec3<f32>,
  @location(1) rte_pos: vec3<f32>,
  @location(2) @interpolate(flat) instance_slot: u32,
};

@vertex
fn vs_wboit(in: WboitVertexInput, @builtin(instance_index) inst_idx: u32) -> WboitVertexOut {
  let inst = instances[inst_idx];
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: WboitVertexOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.view_normal = normal_to_view(inst, in.normal);
  out.rte_pos = rte_world.xyz;
  out.instance_slot = inst_idx;
  return out;
}

@fragment
fn fs_wboit(in: WboitVertexOut, @builtin(front_facing) is_front: bool) -> WboitFragOut {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }
  let inst = instances[in.instance_slot];`
    : `
struct WboitVertexOut {
  @builtin(position) clip_pos: vec4<f32>,
  @location(0) view_normal: vec3<f32>,
  @location(1) rte_pos: vec3<f32>,
};

@vertex
fn vs_wboit(in: WboitVertexInput) -> WboitVertexOut {
  let rte_world = inst.model_rte * vec4<f32>(in.position, 1.0);
  var out: WboitVertexOut;
  out.clip_pos = frame.view_proj * rte_world;
  out.view_normal = normal_to_view(inst, in.normal);
  out.rte_pos = rte_world.xyz;
  return out;
}

@fragment
fn fs_wboit(in: WboitVertexOut, @builtin(front_facing) is_front: bool) -> WboitFragOut {
  if (frame.params.x > 0.5) {
    if (dot(in.rte_pos, frame.section_plane_rte.xyz) > frame.section_plane_rte.w) {
      discard;
    }
  }`;

  return `${header}

struct WboitVertexInput {
  @location(0) position: vec3<f32>,
  @location(1) face_slot_id: u32,
  @location(2) normal: vec3<f32>,
  @location(3) flags: u32,
};

struct WboitFragOut {
  @location(0) accum: vec4<f32>,
  @location(1) revealage: f32,
};

fn wboit_weight(depth_ndc: f32, alpha: f32) -> f32 {
  let z = clamp(depth_ndc, 0.0, 1.0);
  let a = clamp(alpha, 0.0, 1.0);
  let alpha_term = pow(min(1.0, a * 10.0) + 0.01, 3.0);
  let depth_term = pow(1.0 - z * 0.9, 3.0);
  return clamp(alpha_term * 2500.0 * depth_term, 1e-2, 3e3);
}
${wboitBody}
  var N = normalize(in.view_normal);
  if (!is_front) {
    N = -N;
  }
  let V = vec3<f32>(0.0, 0.0, 1.0);
  let fresnel = pow(1.0 - max(dot(N, V), 0.0), 2.0);
  let shade = 0.45 + 0.45 * max(dot(N, normalize(vec3<f32>(0.45, 0.62, 0.72))), 0.0) + 0.25 * fresnel;
  let alpha = clamp(inst.wboit_tint.a * (0.75 + 0.45 * fresnel), 0.05, 0.92);
  var albedo = inst.wboit_tint.rgb;
  if ((inst.ids.w & 1u) != 0u) {
    albedo = mix(albedo, inst.highlight_color.rgb, ${shaderFloat(SHADE.selectionMix)});
  }
  let color = clamp(albedo * shade, vec3<f32>(0.0), vec3<f32>(1.0));
  let w = wboit_weight(in.clip_pos.z, alpha);

  var out: WboitFragOut;
  out.accum = vec4<f32>(color * alpha * w, alpha * w);
  out.revealage = alpha;
  return out;
}

@group(0) @binding(1) var accum_tex: texture_2d<f32>;
@group(0) @binding(2) var reveal_tex: texture_2d<f32>;

struct CompositeOut {
  @builtin(position) clip_pos: vec4<f32>,
};

@vertex
fn vs_wboit_composite(@builtin(vertex_index) vid: u32) -> CompositeOut {
  var positions = array<vec2<f32>, 3>(
    vec2<f32>(-1.0, -1.0),
    vec2<f32>(3.0, -1.0),
    vec2<f32>(-1.0, 3.0),
  );
  var out: CompositeOut;
  out.clip_pos = vec4<f32>(positions[vid], 0.0, 1.0);
  return out;
}

@fragment
fn fs_wboit_composite(@builtin(position) frag_coord: vec4<f32>) -> @location(0) vec4<f32> {
  let coords = vec2<i32>(frag_coord.xy);
  let accum = textureLoad(accum_tex, coords, 0);
  let revealage = textureLoad(reveal_tex, coords, 0).r;
  let eps = max(frame.wboit_params.y, 1e-5);
  let avg_color = accum.rgb / max(accum.a, eps);
  let out_alpha = clamp(1.0 - revealage, 0.0, 1.0);
  return vec4<f32>(avg_color, out_alpha);
}
`;
}

// ---------------------------------------------------------------------------
// Pure GPU Uniform Packing & Multi-Pass Frame Planner (Testable in Node)
// ---------------------------------------------------------------------------

const WBOIT_DEFAULT_COLORS: Record<WboitChangePreviewKind, readonly [number, number, number]> = {
  ghost: [0.52, 0.72, 0.94],
  added: [0.18, 0.82, 0.48],
  removed: [0.94, 0.32, 0.34],
  modified: [0.96, 0.72, 0.18],
};

const defaultRenderScratch = createCms2RenderScratch();

function ensureScratchInstanceCapacity(scratch: Cms2RenderScratch, requiredBytes: number): void {
  if (requiredBytes <= scratch.instanceCapacityBytes) return;
  let nextBytes = Math.max(INSTANCE_UNIFORM_STRIDE_BYTES, scratch.instanceCapacityBytes);
  while (nextBytes < requiredBytes) {
    nextBytes *= 2;
  }
  scratch.instanceBuffer = new ArrayBuffer(nextBytes);
  scratch.instanceF32 = new Float32Array(scratch.instanceBuffer);
  scratch.instanceU32 = new Uint32Array(scratch.instanceBuffer);
  scratch.instanceCapacityBytes = nextBytes;
}

function packInstanceRteIntoF32(
  f32View: Float32Array,
  wordBase: number,
  prototype: Pick<DecodedPartPrototype, "anchor_mm">,
  instance: { readonly origin_mm: Vec3; readonly rotation_deg: Vec3 },
  cameraTargetMm: Vec3,
  explodeOffsetMm: Vec3,
): void {
  const degToRad = Math.PI / 180;
  const rx = instance.rotation_deg[0] * degToRad;
  const ry = instance.rotation_deg[1] * degToRad;
  const rz = instance.rotation_deg[2] * degToRad;
  const sx = Math.sin(rx), cx = Math.cos(rx);
  const sy = Math.sin(ry), cy = Math.cos(ry);
  const sz = Math.sin(rz), cz = Math.cos(rz);

  const m00 = cz * cy;
  const m01 = cz * sy * sx - sz * cx;
  const m02 = cz * sy * cx + sz * sx;
  const m10 = sz * cy;
  const m11 = sz * sy * sx + cz * cx;
  const m12 = sz * sy * cx - cz * sx;
  const m20 = -sy;
  const m21 = cy * sx;
  const m22 = cy * cx;

  const ax = m00 * prototype.anchor_mm[0] + m01 * prototype.anchor_mm[1] + m02 * prototype.anchor_mm[2];
  const ay = m10 * prototype.anchor_mm[0] + m11 * prototype.anchor_mm[1] + m12 * prototype.anchor_mm[2];
  const az = m20 * prototype.anchor_mm[0] + m21 * prototype.anchor_mm[1] + m22 * prototype.anchor_mm[2];

  const tx = Math.fround(instance.origin_mm[0] - cameraTargetMm[0] + ax + explodeOffsetMm[0]);
  const ty = Math.fround(instance.origin_mm[1] - cameraTargetMm[1] + ay + explodeOffsetMm[1]);
  const tz = Math.fround(instance.origin_mm[2] - cameraTargetMm[2] + az + explodeOffsetMm[2]);

  // 0..15: column-major model_rte (64B)
  f32View[wordBase] = m00; f32View[wordBase + 1] = m10; f32View[wordBase + 2] = m20; f32View[wordBase + 3] = 0;
  f32View[wordBase + 4] = m01; f32View[wordBase + 5] = m11; f32View[wordBase + 6] = m21; f32View[wordBase + 7] = 0;
  f32View[wordBase + 8] = m02; f32View[wordBase + 9] = m12; f32View[wordBase + 10] = m22; f32View[wordBase + 11] = 0;
  f32View[wordBase + 12] = tx; f32View[wordBase + 13] = ty; f32View[wordBase + 14] = tz; f32View[wordBase + 15] = 1;

  // 16..27: column-major normal_col0..2 (48B)
  f32View[wordBase + 16] = m00; f32View[wordBase + 17] = m10; f32View[wordBase + 18] = m20; f32View[wordBase + 19] = 0;
  f32View[wordBase + 20] = m01; f32View[wordBase + 21] = m11; f32View[wordBase + 22] = m21; f32View[wordBase + 23] = 0;
  f32View[wordBase + 24] = m02; f32View[wordBase + 25] = m12; f32View[wordBase + 26] = m22; f32View[wordBase + 27] = 0;
}

function buildPrototypeBuckets(
  scene: DecodedCompactScene,
  sortedInstanceIndices: readonly number[],
  firstSlotOffset: number,
): PrototypeDrawBucket[] {
  const buckets: PrototypeDrawBucket[] = [];
  let cursor = 0;
  while (cursor < sortedInstanceIndices.length) {
    const prototypeIndex = scene.instances[sortedInstanceIndices[cursor]].prototype_index;
    const firstSlot = firstSlotOffset + cursor;
    let count = 1;
    while (
      cursor + count < sortedInstanceIndices.length &&
      scene.instances[sortedInstanceIndices[cursor + count]].prototype_index === prototypeIndex
    ) {
      count += 1;
    }
    buckets.push({ prototypeIndex, firstSlot, instanceCount: count });
    cursor += count;
  }
  return buckets;
}

/**
 * Packs `FrameUniforms` into a 256-byte `Float32Array` aligned to WebGPU uniform rules.
 * Converts the world-space section plane into camera-relative RTE coordinates in `f64`.
 */
export function packFrameUniforms(
  camera: Cms2CameraState,
  proj: WebGpuProjectionMatrices,
  state: Cms2FrameState = {},
  out?: Float32Array,
): Float32Array {
  const buf = out && out.length >= FRAME_UNIFORM_BYTES / 4 ? out : new Float32Array(FRAME_UNIFORM_BYTES / 4);
  buf.fill(0);
  // 0..15: view_proj (64B)
  buf.set(proj.viewProj, 0);
  // 16..27: normal_view_col0..2 (48B)
  buf.set(proj.normalViewCols, 16);

  // 28..31: section_plane_rte (16B): dot(worldPos, n) > offsetMm <=> dot(rtePos, n) > offsetMm - dot(center, n)
  const sp = state.sectionPlane;
  if (sp && sp.enabled) {
    const centerDot =
      camera.center[0] * sp.normal[0] +
      camera.center[1] * sp.normal[1] +
      camera.center[2] * sp.normal[2];
    buf[28] = sp.normal[0];
    buf[29] = sp.normal[1];
    buf[30] = sp.normal[2];
    buf[31] = Math.fround(sp.offsetMm - centerDot);
  }

  // 32..35: params (16B)
  buf[32] = sp && sp.enabled ? 1 : 0;
  buf[33] = state.edgeWidthPx ?? 1.5;
  buf[34] = state.fogStrength ?? SHADE.fog;
  buf[35] = sp?.hatchSpacingPx ?? 8.0;

  // 36..39: viewport (16B)
  buf[36] = camera.width;
  buf[37] = camera.height;
  buf[38] = 1 / camera.width;
  buf[39] = 1 / camera.height;

  // 40..43: fog_color (16B)
  const lightFog = stageFog("light");
  const bg = state.backgroundColor ?? [lightFog[0], lightFog[1], lightFog[2], 0.0];
  buf[40] = bg[0];
  buf[41] = bg[1];
  buf[42] = bg[2];
  buf[43] = bg[3];

  // 44..47: cap_color (16B)
  buf[44] = 0.78;
  buf[45] = 0.82;
  buf[46] = 0.86;
  buf[47] = 1.0;

  // 48..51: wboit_params (16B)
  buf[48] = 1.0;
  buf[49] = 1e-5;
  buf[50] = 0.0;
  buf[51] = 0.0;

  return buf;
}

/**
 * Plans zero-copy prototype uploads, prototype-bucketed RTE instance uniforms, and
 * ordered multi-pass draw descriptors for a `DecodedCompactScene`.
 */
export function planCms2RenderFrame(
  scene: DecodedCompactScene,
  camera: Cms2CameraState,
  state: Cms2FrameState = {},
  pickPixelCoord?: { readonly x: number; readonly y: number; readonly includeFaces?: boolean },
  scratch: Cms2RenderScratch = defaultRenderScratch,
): Cms2RenderPlan | null {
  const proj = buildWebGpuProjectionMatrix(camera);
  if (!proj) return null;

  const prototypes: Cms2PrototypeUploadPlan[] = scene.prototypes.map((proto, index) => ({
    prototypeIndex: index,
    partName: proto.part_name,
    vertexCount: proto.vertexCount,
    indexCount: proto.indexCount,
    edgeSegmentCount: proto.edgeSegmentCount,
    vertexStrideBytes: CMS2_VERTEX_STRIDE_BYTES,
    edgeStrideBytes: CMS2_EDGE_STRIDE_BYTES,
    vertexBytes: proto.vertexBytes,
    indices: proto.indices,
    edgeBytes: proto.edgeBytes,
    zeroCopy:
      proto.vertexBytes.buffer === proto.vertexData.buffer &&
      proto.edgeBytes.buffer === proto.edgeData.buffer,
  }));

  const frameUniforms = packFrameUniforms(camera, proj, state, scratch.frameUniforms);

  const wboitMap = new Map<number, WboitInstanceOverlay>();
  for (const overlay of state.wboitOverlays ?? []) {
    wboitMap.set(overlay.instanceIndex, overlay);
  }

  const opaqueRawIndices: number[] = [];
  const wboitRawIndices: number[] = [];
  let totalTriangles = 0;
  let totalEdgeSegments = 0;

  for (let i = 0; i < scene.instances.length; i += 1) {
    const inst = scene.instances[i];
    const proto = scene.prototypes[inst.prototype_index];
    if (!proto) continue;
    if (wboitMap.has(i)) {
      wboitRawIndices.push(i);
    } else {
      opaqueRawIndices.push(i);
    }
    totalTriangles += Math.floor(proto.indexCount / 3);
    totalEdgeSegments += proto.edgeSegmentCount;
  }

  const byPrototype = (a: number, b: number) =>
    scene.instances[a].prototype_index - scene.instances[b].prototype_index || a - b;
  opaqueRawIndices.sort(byPrototype);
  wboitRawIndices.sort(byPrototype);

  const opaqueBuckets = buildPrototypeBuckets(scene, opaqueRawIndices, 0);
  const wboitBuckets = buildPrototypeBuckets(scene, wboitRawIndices, opaqueRawIndices.length);
  const pickBuckets = wboitBuckets.length === 0 ? opaqueBuckets : [...opaqueBuckets, ...wboitBuckets];

  const packedInstanceCount = opaqueRawIndices.length + wboitRawIndices.length;
  const usedBytes = Math.max(1, packedInstanceCount) * INSTANCE_UNIFORM_STRIDE_BYTES;
  ensureScratchInstanceCapacity(scratch, usedBytes);
  const f32View = scratch.instanceF32;
  const u32View = scratch.instanceU32;
  const instanceUniforms = new Uint8Array(scratch.instanceBuffer, 0, usedBytes);

  const explodeFactor = state.explodeFactor ?? 0;
  const baseColor = state.baseColor ?? [VIEWPORT_PALETTE.body[0], VIEWPORT_PALETTE.body[1], VIEWPORT_PALETTE.body[2], 1.0];
  const backColor = state.backColor ?? [VIEWPORT_PALETTE.bodyBack[0], VIEWPORT_PALETTE.bodyBack[1], VIEWPORT_PALETTE.bodyBack[2], 1.0];

  const packSlot = (slot: number, origIndex: number) => {
    const inst = scene.instances[origIndex];
    const proto = scene.prototypes[inst.prototype_index]!;
    const explode = instanceExplodeOffset(origIndex, explodeFactor);
    const wordBase = (slot * INSTANCE_UNIFORM_STRIDE_BYTES) / 4;

    packInstanceRteIntoF32(f32View, wordBase, proto, inst, camera.center, explode);

    // 28..31: base_color (16B)
    f32View[wordBase + 28] = baseColor[0];
    f32View[wordBase + 29] = baseColor[1];
    f32View[wordBase + 30] = baseColor[2];
    f32View[wordBase + 31] = baseColor[3];
    // 32..35: back_color (16B)
    f32View[wordBase + 32] = backColor[0];
    f32View[wordBase + 33] = backColor[1];
    f32View[wordBase + 34] = backColor[2];
    f32View[wordBase + 35] = backColor[3];
    // 36..39: highlight_color (16B) — engineering blue selection highlight
    f32View[wordBase + 36] = VIEWPORT_PALETTE.selection[0];
    f32View[wordBase + 37] = VIEWPORT_PALETTE.selection[1];
    f32View[wordBase + 38] = VIEWPORT_PALETTE.selection[2];
    f32View[wordBase + 39] = 1.0;
    // 40..43: edge_color (16B)
    f32View[wordBase + 40] = VIEWPORT_PALETTE.silhouette[0];
    f32View[wordBase + 41] = VIEWPORT_PALETTE.silhouette[1];
    f32View[wordBase + 42] = VIEWPORT_PALETTE.silhouette[2];
    f32View[wordBase + 43] = SHADE.silhouetteAlphaDark;

    // 44..47: ids (u32 x 4 = 16B)
    const isSelInst = state.selectedInstanceIndex === origIndex;
    const isHovInst = state.hoveredInstanceIndex === origIndex;
    u32View[wordBase + 44] = (origIndex + 1) >>> 0;
    u32View[wordBase + 45] =
      isSelInst && state.selectedFaceSlot != null ? (state.selectedFaceSlot >>> 0) : 0xffff_ffff;
    u32View[wordBase + 46] =
      isHovInst && state.hoveredFaceSlot != null ? (state.hoveredFaceSlot >>> 0) : 0xffff_ffff;
    u32View[wordBase + 47] = isSelInst && state.selectedFaceSlot == null && state.selectedEdgeSlot == null ? 1 : 0;

    // 48..51: edge_selection (u32 x 4 = 16B)
    const wboit = wboitMap.get(origIndex);
    u32View[wordBase + 48] =
      isSelInst && state.selectedEdgeSlot != null ? (state.selectedEdgeSlot >>> 0) : 0xffff_ffff;
    u32View[wordBase + 49] =
      isHovInst && state.hoveredEdgeSlot != null ? (state.hoveredEdgeSlot >>> 0) : 0xffff_ffff;
    u32View[wordBase + 50] = wboit ? 1 : 0;
    u32View[wordBase + 51] = 0;

    // 52..55: wboit_tint (16B)
    if (wboit) {
      const tint = wboit.color ?? WBOIT_DEFAULT_COLORS[wboit.kind];
      f32View[wordBase + 52] = tint[0];
      f32View[wordBase + 53] = tint[1];
      f32View[wordBase + 54] = tint[2];
      f32View[wordBase + 55] = Math.min(1, Math.max(0.05, wboit.opacity));
    } else {
      f32View[wordBase + 52] = 0;
      f32View[wordBase + 53] = 0;
      f32View[wordBase + 54] = 0;
      f32View[wordBase + 55] = 0;
    }
  };

  for (let s = 0; s < opaqueRawIndices.length; s += 1) {
    packSlot(s, opaqueRawIndices[s]);
  }
  for (let s = 0; s < wboitRawIndices.length; s += 1) {
    packSlot(opaqueRawIndices.length + s, wboitRawIndices[s]);
  }

  const countSolidBucketDraws = (buckets: readonly PrototypeDrawBucket[]): number => {
    let draws = 0;
    for (const bucket of buckets) {
      if ((scene.prototypes[bucket.prototypeIndex]?.indexCount ?? 0) > 0 && bucket.instanceCount > 0) {
        draws += 1;
      }
    }
    return draws;
  };
  const countEdgeBucketDraws = (buckets: readonly PrototypeDrawBucket[]): number => {
    let draws = 0;
    for (const bucket of buckets) {
      if ((scene.prototypes[bucket.prototypeIndex]?.edgeSegmentCount ?? 0) > 0 && bucket.instanceCount > 0) {
        draws += 1;
      }
    }
    return draws;
  };

  const passes: Cms2RenderPassDescriptor[] = [];
  let totalDrawCalls = 0;

  if (opaqueRawIndices.length > 0) {
    const solidDraws = countSolidBucketDraws(opaqueBuckets);
    passes.push({
      kind: "opaque-solid",
      drawCalls: solidDraws,
      instanceIndices: opaqueRawIndices,
      buckets: opaqueBuckets,
    });
    totalDrawCalls += solidDraws;
  }

  const stencilCapActive = Boolean(state.sectionPlane?.enabled && state.sectionPlane?.stencilCap && opaqueRawIndices.length > 0);
  if (stencilCapActive) {
    const maskDraws = countSolidBucketDraws(opaqueBuckets);
    passes.push({
      kind: "stencil-cap-mask",
      drawCalls: maskDraws,
      instanceIndices: opaqueRawIndices,
      buckets: opaqueBuckets,
    });
    passes.push({
      kind: "stencil-cap-hatch",
      drawCalls: 1,
      instanceIndices: [],
    });
    totalDrawCalls += maskDraws + 1;
  }

  if ((state.showEdges ?? true) && opaqueRawIndices.length > 0 && totalEdgeSegments > 0) {
    const edgeDraws = countEdgeBucketDraws(opaqueBuckets);
    passes.push({
      kind: "opaque-edges",
      drawCalls: edgeDraws,
      instanceIndices: opaqueRawIndices,
      buckets: opaqueBuckets,
    });
    totalDrawCalls += edgeDraws;
  }

  if (wboitRawIndices.length > 0) {
    const wboitDraws = countSolidBucketDraws(wboitBuckets);
    passes.push({
      kind: "wboit-accum",
      drawCalls: wboitDraws,
      instanceIndices: wboitRawIndices,
      buckets: wboitBuckets,
    });
    passes.push({
      kind: "wboit-composite",
      drawCalls: 1,
      instanceIndices: [],
    });
    totalDrawCalls += wboitDraws + 1;
  }

  if (pickPixelCoord) {
    const clampedX = Math.max(0, Math.min(Math.floor(camera.width) - 1, Math.floor(pickPixelCoord.x)));
    const clampedY = Math.max(0, Math.min(Math.floor(camera.height) - 1, Math.floor(pickPixelCoord.y)));
    const pickFaceDraws = pickPixelCoord.includeFaces === false ? 0 : countSolidBucketDraws(pickBuckets);
    const pickEdgeDraws = (state.showEdges ?? true) ? countEdgeBucketDraws(pickBuckets) : 0;
    const pickDraws = pickFaceDraws + pickEdgeDraws;
    passes.push({
      kind: "gpu-pick-1px",
      drawCalls: pickDraws,
      instanceIndices: [...opaqueRawIndices, ...wboitRawIndices],
      buckets: pickBuckets,
      scissorRect: { x: clampedX, y: clampedY, width: 1, height: 1 },
      readbackBytesPerRow: PICK_STAGING_BYTES_PER_ROW,
    });
    totalDrawCalls += pickDraws;
  }

  return {
    prototypes,
    frameUniforms,
    instanceUniforms,
    instanceStrideBytes: INSTANCE_UNIFORM_STRIDE_BYTES,
    instanceCount: packedInstanceCount,
    opaqueBuckets,
    wboitBuckets,
    pickBuckets,
    passes,
    stats: {
      drawCalls: totalDrawCalls,
      triangles: totalTriangles,
      edgeSegments: totalEdgeSegments,
      wboitInstances: wboitRawIndices.length,
      stencilCapActive,
    },
  };
}

// ---------------------------------------------------------------------------
// Real WebGPU Multi-Pass Renderer Implementation
// ---------------------------------------------------------------------------

type GpuBufferSlice = MegaBufferAllocation & { readonly buffer: WebGpuBufferLike };

interface UploadedGpuPrototype {
  readonly vertex: GpuBufferSlice | null;
  readonly index: GpuBufferSlice | null;
  readonly edge: GpuBufferSlice | null;
  readonly edgeBindGroup: unknown | null;
  readonly indexCount: number;
  readonly edgeSegmentCount: number;
}

export interface Cms2WebgpuRendererOptions {
  readonly navigatorGpu?: WebGpuNavigatorGpuLike;
  readonly onDeviceLost?: (reason: string) => void;
  readonly megaBufferPageBytes?: number;
  /** Maximum resident page bytes per geometry allocator. */
  readonly megaBufferMaxBudgetBytes?: number;
}

export interface CreateCms2WebgpuRendererOptions extends Cms2WebgpuRendererOptions {}

function prototypeContentKey(proto: DecodedPartPrototype, hashOverride?: bigint): string {
  const metadata = JSON.stringify([
    proto.part_name, proto.anchor_mm, proto.vertexCount, proto.indexCount, proto.edgeSegmentCount,
    proto.vertexBytes.byteLength, proto.indices.byteLength, proto.edgeBytes.byteLength,
  ]);
  if (hashOverride !== undefined) return `v2:${hashOverride}:${metadata}`;

  // FNV-1a/64 over the packed words. Multiply by 2^40 + 435 using two u32 halves.
  let high = 0xcbf29ce4;
  let low = 0x84222325;
  for (const words of [proto.vertexWords, proto.indices, proto.edgeWords]) {
    for (let i = 0; i < words.length; i += 1) {
      const word = words[i];
      for (let shift = 0; shift < 32; shift += 8) {
        low = (low ^ ((word >>> shift) & 0xff)) >>> 0;
        const product = low * 435;
        high = (Math.imul(high, 435) + (low << 8) + Math.floor(product / 0x1_0000_0000)) >>> 0;
        low = product >>> 0;
      }
    }
  }
  return `v1:${high}:${low}:${metadata}`;
}

/**
 * Creates a live zero-copy `CMS2` WebGPU renderer bound to an `HTMLCanvasElement`.
 * Returns `null` cleanly if WebGPU is unavailable so callers can fall back to WebGL2.
 */
export async function createCms2WebgpuRenderer(
  canvas: HTMLCanvasElement,
  options: Cms2WebgpuRendererOptions = {},
): Promise<Cms2WebgpuRenderer | null> {
  const gpu =
    options.navigatorGpu ??
    (typeof navigator !== "undefined"
      ? (navigator as unknown as { readonly gpu?: WebGpuNavigatorGpuLike }).gpu
      : undefined);
  if (!gpu || typeof gpu.requestAdapter !== "function") {
    return null;
  }

  let adapter: WebGpuAdapterLike | null = null;
  let device: WebGpuDeviceLike | null = null;
  try {
    adapter = await gpu.requestAdapter({ powerPreference: "high-performance" });
    if (!adapter) return null;
    device = await adapter.requestDevice();
    if (!device) return null;
  } catch {
    return null;
  }

  const context = (canvas.getContext("webgpu") as unknown as WebGpuCanvasContextLike | null);
  if (!context) {
    device.destroy();
    return null;
  }

  const presentationFormat = gpu.getPreferredCanvasFormat?.() ?? "bgra8unorm";
  context.configure({
    device,
    format: presentationFormat,
    alphaMode: "premultiplied",
  });

  const maxVertexStorageBuffers = device.limits?.maxStorageBuffersInVertexStage ?? 8;
  const useStorageInstancing = maxVertexStorageBuffers >= 2;
  const shaderOpts: WgslShaderBuildOptions = { useStorageInstancing };
  const maxBufferSize = device.limits?.maxBufferSize ?? Infinity;
  const maxBudgetBytes = options.megaBufferMaxBudgetBytes ?? 4 * DEFAULT_MEGA_PAGE_BYTES;
  // Keep the initial footprint small for typical part previews. Larger prototypes get larger pages.
  const requestedPageBytes = options.megaBufferPageBytes ?? 16 * 1024 * 1024;
  if (!Number.isSafeInteger(requestedPageBytes) || requestedPageBytes <= 0 ||
      !Number.isSafeInteger(maxBudgetBytes) || maxBudgetBytes < 0) {
    context.unconfigure?.();
    device.destroy();
    return null;
  }
  const pageBytes = Math.max(4, Math.min(Math.ceil(requestedPageBytes / 4) * 4,
    Math.floor(Math.min(maxBufferSize, maxBudgetBytes) / 4) * 4));
  // Every resident slice can be referenced by the active scene, so keep it pinned.
  const allocatorOptions = { device, pageBytes, maxBudgetBytes, allowOversizedPages: true, evictOnAllocate: false };
  const vertexAllocator = new PagedMegaBufferAllocator({
    ...allocatorOptions, usage: GPU_BUFFER_USAGE.VERTEX | GPU_BUFFER_USAGE.COPY_DST,
  });
  const indexAllocator = new PagedMegaBufferAllocator({
    ...allocatorOptions, usage: GPU_BUFFER_USAGE.INDEX | GPU_BUFFER_USAGE.COPY_DST,
  });
  const edgeAllocator = new PagedMegaBufferAllocator({
    ...allocatorOptions,
    usage: GPU_BUFFER_USAGE.VERTEX | GPU_BUFFER_USAGE.COPY_DST | (useStorageInstancing ? GPU_BUFFER_USAGE.STORAGE : 0),
  });
  const edgeAlignment = useStorageInstancing
    ? Math.max(WEBGPU_UNIFORM_ALIGN_BYTES, device.limits?.minStorageBufferOffsetAlignment ?? 0)
    : 4;
  const edgeBindingLimit = useStorageInstancing ? device.limits?.maxStorageBufferBindingSize ?? Infinity : Infinity;

  // Compile all 4 modular WGSL shader modules
  const opaqueModule = device.createShaderModule({ label: "cms2-opaque-cad", code: buildOpaqueCadWgsl(shaderOpts) });
  const stencilCapModule = device.createShaderModule({ label: "cms2-stencil-cap", code: buildStencilSectionCapWgsl(shaderOpts) });
  const pickModule = device.createShaderModule({ label: "cms2-gpu-pick", code: buildGpuPickWgsl(shaderOpts) });
  const wboitModule = device.createShaderModule({ label: "cms2-wboit", code: buildWboitOverlayWgsl(shaderOpts) });

  const frameBindGroupLayout = device.createBindGroupLayout({
    label: "cms2-frame-bgl",
    entries: [{ binding: 0, visibility: 0x3, buffer: { type: "uniform" } }],
  });
  const instanceBindGroupLayout = device.createBindGroupLayout({
    label: "cms2-instance-bgl",
    entries: [
      useStorageInstancing
        ? { binding: 0, visibility: 0x3, buffer: { type: "read-only-storage" } }
        : { binding: 0, visibility: 0x3, buffer: { type: "uniform", hasDynamicOffset: true } },
    ],
  });
  const edgeBindGroupLayout = useStorageInstancing
    ? device.createBindGroupLayout({
        label: "cms2-edge-bgl",
        entries: [{ binding: 0, visibility: 0x1, buffer: { type: "read-only-storage" } }],
      })
    : null;
  const compositeBindGroupLayout = device.createBindGroupLayout({
    label: "cms2-wboit-composite-bgl",
    entries: [
      { binding: 0, visibility: 0x3, buffer: { type: "uniform" } },
      { binding: 1, visibility: 0x2, texture: { sampleType: "unfilterable-float" } },
      { binding: 2, visibility: 0x2, texture: { sampleType: "unfilterable-float" } },
    ],
  });

  const sharedPipelineLayout = device.createPipelineLayout({
    bindGroupLayouts: [frameBindGroupLayout, instanceBindGroupLayout],
  });
  const edgePipelineLayout = useStorageInstancing && edgeBindGroupLayout
    ? device.createPipelineLayout({
        bindGroupLayouts: [frameBindGroupLayout, instanceBindGroupLayout, edgeBindGroupLayout],
      })
    : sharedPipelineLayout;
  const compositePipelineLayout = device.createPipelineLayout({
    bindGroupLayouts: [compositeBindGroupLayout],
  });

  const cadVertexBufferLayout = {
    arrayStride: CMS2_VERTEX_STRIDE_BYTES,
    stepMode: "vertex",
    attributes: [
      { shaderLocation: 0, offset: 0, format: "float32x3" },
      { shaderLocation: 1, offset: 12, format: "uint32" },
      { shaderLocation: 2, offset: 16, format: "float32x3" },
      { shaderLocation: 3, offset: 28, format: "uint32" },
    ],
  };

  const edgeInstanceBufferLayout = {
    arrayStride: CMS2_EDGE_STRIDE_BYTES,
    stepMode: "instance",
    attributes: [
      { shaderLocation: 0, offset: 0, format: "float32x3" },
      { shaderLocation: 1, offset: 12, format: "uint32" },
      { shaderLocation: 2, offset: 16, format: "float32x3" },
      { shaderLocation: 3, offset: 28, format: "uint32" },
    ],
  };

  const solidPipelineCulled = device.createRenderPipeline({
    label: "cms2-solid-pipeline-culled",
    layout: sharedPipelineLayout,
    vertex: { module: opaqueModule, entryPoint: "vs_solid", buffers: [cadVertexBufferLayout] },
    fragment: { module: opaqueModule, entryPoint: "fs_solid", targets: [{ format: presentationFormat }] },
    primitive: { topology: "triangle-list", cullMode: "back", frontFace: "ccw" },
    depthStencil: { format: "depth24plus-stencil8", depthWriteEnabled: true, depthCompare: "less-equal" },
  });

  const solidPipelineUnculled = device.createRenderPipeline({
    label: "cms2-solid-pipeline-unculled",
    layout: sharedPipelineLayout,
    vertex: { module: opaqueModule, entryPoint: "vs_solid", buffers: [cadVertexBufferLayout] },
    fragment: { module: opaqueModule, entryPoint: "fs_solid", targets: [{ format: presentationFormat }] },
    primitive: { topology: "triangle-list", cullMode: "none", frontFace: "ccw" },
    depthStencil: { format: "depth24plus-stencil8", depthWriteEnabled: true, depthCompare: "less-equal" },
  });

  const edgePipeline = device.createRenderPipeline({
    label: "cms2-edge-pipeline",
    layout: edgePipelineLayout,
    vertex: {
      module: opaqueModule,
      entryPoint: "vs_edge",
      buffers: useStorageInstancing ? [] : [edgeInstanceBufferLayout],
    },
    fragment: {
      module: opaqueModule,
      entryPoint: "fs_edge",
      targets: [{
        format: presentationFormat,
        blend: {
          color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha", operation: "add" },
          alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha", operation: "add" },
        },
      }],
    },
    primitive: { topology: "triangle-list", cullMode: "none" },
    depthStencil: { format: "depth24plus-stencil8", depthWriteEnabled: false, depthCompare: "less-equal" },
  });

  const stencilMaskPipeline = device.createRenderPipeline({
    label: "cms2-stencil-mask-pipeline",
    layout: sharedPipelineLayout,
    vertex: { module: stencilCapModule, entryPoint: "vs_stencil_mask", buffers: [cadVertexBufferLayout] },
    fragment: { module: stencilCapModule, entryPoint: "fs_stencil_mask", targets: [] },
    primitive: { topology: "triangle-list", cullMode: "none", frontFace: "ccw" },
    depthStencil: {
      format: "depth24plus-stencil8",
      depthWriteEnabled: false,
      depthCompare: "always",
      stencilFront: { compare: "always", passOp: "decrement-wrap", failOp: "keep", depthFailOp: "keep" },
      stencilBack: { compare: "always", passOp: "increment-wrap", failOp: "keep", depthFailOp: "keep" },
    },
  });

  const capHatchPipeline = device.createRenderPipeline({
    label: "cms2-cap-hatch-pipeline",
    layout: sharedPipelineLayout,
    vertex: { module: stencilCapModule, entryPoint: "vs_cap_hatch", buffers: [] },
    fragment: { module: stencilCapModule, entryPoint: "fs_cap_hatch", targets: [{ format: presentationFormat }] },
    primitive: { topology: "triangle-list", cullMode: "none" },
    depthStencil: {
      format: "depth24plus-stencil8",
      depthWriteEnabled: false,
      depthCompare: "always",
      stencilFront: { compare: "not-equal", passOp: "keep", failOp: "keep", depthFailOp: "keep" },
      stencilBack: { compare: "not-equal", passOp: "keep", failOp: "keep", depthFailOp: "keep" },
    },
  });

  const pickFacePipeline = device.createRenderPipeline({
    label: "cms2-pick-face-pipeline",
    layout: sharedPipelineLayout,
    vertex: { module: pickModule, entryPoint: "vs_pick_face", buffers: [cadVertexBufferLayout] },
    fragment: { module: pickModule, entryPoint: "fs_pick_face", targets: [{ format: "rgba32uint" }] },
    primitive: { topology: "triangle-list", cullMode: "none" },
    depthStencil: { format: "depth24plus-stencil8", depthWriteEnabled: true, depthCompare: "less-equal" },
  });

  const pickEdgePipeline = device.createRenderPipeline({
    label: "cms2-pick-edge-pipeline",
    layout: edgePipelineLayout,
    vertex: {
      module: pickModule,
      entryPoint: "vs_pick_edge",
      buffers: useStorageInstancing ? [] : [edgeInstanceBufferLayout],
    },
    fragment: { module: pickModule, entryPoint: "fs_pick_edge", targets: [{ format: "rgba32uint" }] },
    primitive: { topology: "triangle-list", cullMode: "none" },
    depthStencil: { format: "depth24plus-stencil8", depthWriteEnabled: true, depthCompare: "less-equal" },
  });

  const wboitAccumPipeline = device.createRenderPipeline({
    label: "cms2-wboit-accum-pipeline",
    layout: sharedPipelineLayout,
    vertex: { module: wboitModule, entryPoint: "vs_wboit", buffers: [cadVertexBufferLayout] },
    fragment: {
      module: wboitModule,
      entryPoint: "fs_wboit",
      targets: [
        {
          format: "rgba16float",
          blend: {
            color: { srcFactor: "one", dstFactor: "one", operation: "add" },
            alpha: { srcFactor: "one", dstFactor: "one", operation: "add" },
          },
        },
        {
          format: "r8unorm",
          blend: {
            color: { srcFactor: "zero", dstFactor: "one-minus-src", operation: "add" },
            alpha: { srcFactor: "zero", dstFactor: "one-minus-src", operation: "add" },
          },
        },
      ],
    },
    primitive: { topology: "triangle-list", cullMode: "none" },
    depthStencil: { format: "depth24plus-stencil8", depthWriteEnabled: false, depthCompare: "less-equal" },
  });

  const wboitCompositePipeline = device.createRenderPipeline({
    label: "cms2-wboit-composite-pipeline",
    layout: compositePipelineLayout,
    vertex: { module: wboitModule, entryPoint: "vs_wboit_composite", buffers: [] },
    fragment: {
      module: wboitModule,
      entryPoint: "fs_wboit_composite",
      targets: [{
        format: presentationFormat,
        blend: {
          color: { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha", operation: "add" },
          alpha: { srcFactor: "one", dstFactor: "one-minus-src-alpha", operation: "add" },
        },
      }],
    },
    primitive: { topology: "triangle-list", cullMode: "none" },
  });

  const frameUniformBuffer = device.createBuffer({
    label: "cms2-frame-uniforms",
    size: FRAME_UNIFORM_BYTES,
    usage: GPU_BUFFER_USAGE.UNIFORM | GPU_BUFFER_USAGE.COPY_DST,
  });

  const instanceBufferUsage =
    (useStorageInstancing ? GPU_BUFFER_USAGE.STORAGE : GPU_BUFFER_USAGE.UNIFORM) |
    GPU_BUFFER_USAGE.COPY_DST;

  let instanceUniformBuffer = device.createBuffer({
    label: "cms2-instance-uniforms",
    size: INSTANCE_UNIFORM_STRIDE_BYTES,
    usage: instanceBufferUsage,
  });
  let instanceUniformCapacity = INSTANCE_UNIFORM_STRIDE_BYTES;

  const pickStagingBuffer = device.createBuffer({
    label: "cms2-pick-staging",
    size: PICK_STAGING_BYTES_PER_ROW,
    usage: GPU_BUFFER_USAGE.COPY_DST | GPU_BUFFER_USAGE.MAP_READ,
  });

  const frameBindGroup = device.createBindGroup({
    layout: frameBindGroupLayout,
    entries: [{ binding: 0, resource: { buffer: frameUniformBuffer } }],
  });

  const createInstanceBindGroup = (buffer: WebGpuBufferLike) =>
    device!.createBindGroup({
      layout: instanceBindGroupLayout,
      entries: [
        useStorageInstancing
          ? { binding: 0, resource: { buffer } }
          : { binding: 0, resource: { buffer, size: INSTANCE_UNIFORM_STRIDE_BYTES } },
      ],
    });

  let instanceBindGroup = createInstanceBindGroup(instanceUniformBuffer);
  const renderScratch = createCms2RenderScratch();
  const instanceDirtyTracker = new InstanceTransformDirtyTracker();
  let uploadedInstanceWords = new Uint32Array(instanceUniformCapacity / 4);
  let uploadedInstanceCount = 0;

  let currentScene: DecodedCompactScene | null = null;
  let uploadedPrototypes: UploadedGpuPrototype[] = [];
  const residentPrototypes = new Map<string, UploadedGpuPrototype>();
  let reusedPrototypeUploads = 0;
  let depthStencilTex: WebGpuTextureLike | null = null;
  let pickTex: WebGpuTextureLike | null = null;
  let wboitAccumTex: WebGpuTextureLike | null = null;
  let wboitRevealTex: WebGpuTextureLike | null = null;
  let wboitCompositeBindGroup: unknown = null;
  let targetWidth = 0;
  let targetHeight = 0;
  let disposed = false;
  let deviceLost = false;
  let pickQueue: Promise<unknown> = Promise.resolve();

  device.lost?.then((info) => {
    // destroy() during cleanup also resolves lost; it is not a runtime loss.
    if (disposed) return;
    deviceLost = true;
    options.onDeviceLost?.(info?.message ?? info?.reason ?? "WebGPU device lost");
  });

  function ensureRenderTargets(width: number, height: number): void {
    const w = Math.max(1, Math.floor(width));
    const h = Math.max(1, Math.floor(height));
    if (w === targetWidth && h === targetHeight && depthStencilTex && pickTex && wboitAccumTex && wboitRevealTex) {
      return;
    }
    depthStencilTex?.destroy();
    pickTex?.destroy();
    wboitAccumTex?.destroy();
    wboitRevealTex?.destroy();

    depthStencilTex = device!.createTexture({
      label: "cms2-depth-stencil",
      size: [w, h, 1],
      format: "depth24plus-stencil8",
      usage: GPU_TEXTURE_USAGE.RENDER_ATTACHMENT,
    });
    pickTex = device!.createTexture({
      label: "cms2-pick-id",
      size: [w, h, 1],
      format: "rgba32uint",
      usage: GPU_TEXTURE_USAGE.RENDER_ATTACHMENT | GPU_TEXTURE_USAGE.COPY_SRC,
    });
    wboitAccumTex = device!.createTexture({
      label: "cms2-wboit-accum",
      size: [w, h, 1],
      format: "rgba16float",
      usage: GPU_TEXTURE_USAGE.RENDER_ATTACHMENT | GPU_TEXTURE_USAGE.TEXTURE_BINDING,
    });
    wboitRevealTex = device!.createTexture({
      label: "cms2-wboit-reveal",
      size: [w, h, 1],
      format: "r8unorm",
      usage: GPU_TEXTURE_USAGE.RENDER_ATTACHMENT | GPU_TEXTURE_USAGE.TEXTURE_BINDING,
    });
    wboitCompositeBindGroup = device!.createBindGroup({
      layout: compositeBindGroupLayout,
      entries: [
        { binding: 0, resource: { buffer: frameUniformBuffer } },
        { binding: 1, resource: wboitAccumTex.createView() },
        { binding: 2, resource: wboitRevealTex.createView() },
      ],
    });
    targetWidth = w;
    targetHeight = h;
  }

  function ensureInstanceBufferCapacity(requiredBytes: number): void {
    if (requiredBytes <= instanceUniformCapacity) return;
    const capacity = alignTo(requiredBytes, WEBGPU_UNIFORM_ALIGN_BYTES);
    const buffer = device!.createBuffer({
      label: "cms2-instance-uniforms",
      size: capacity,
      usage: instanceBufferUsage,
    });
    instanceUniformBuffer.destroy();
    instanceUniformBuffer = buffer;
    instanceUniformCapacity = capacity;
    instanceBindGroup = createInstanceBindGroup(buffer);
    uploadedInstanceWords = new Uint32Array(capacity / 4);
    uploadedInstanceCount = 0;
  }

  function uploadFrameUniforms(plan: Cms2RenderPlan): void {
    const { instanceUniforms, instanceStrideBytes } = plan;
    ensureInstanceBufferCapacity(instanceUniforms.byteLength);
    device!.queue.writeBuffer(frameUniformBuffer, 0, plan.frameUniforms);

    // Compare the packed bytes shared by rendering and picking. Orbit changes the
    // view matrix, while pan of the RTE origin, transforms and per-slot styling can change these bytes.
    const instanceCount = instanceUniforms.byteLength / instanceStrideBytes;
    const strideWords = instanceStrideBytes / 4;
    const words = renderScratch.instanceU32;
    const comparableCount = Math.min(instanceCount, uploadedInstanceCount);
    for (let slot = 0; slot < comparableCount; slot += 1) {
      const start = slot * strideWords;
      for (let word = start; word < start + strideWords; word += 1) {
        if (words[word] === uploadedInstanceWords[word]) continue;
        instanceDirtyTracker.markInstanceDirty(slot);
        break;
      }
    }
    instanceDirtyTracker.markInstanceRangeDirty(comparableCount, instanceCount - comparableCount);
    if (!instanceDirtyTracker.hasDirtyRanges()) return;

    for (const [offset, length] of instanceDirtyTracker.flushCoalescedRanges(instanceStrideBytes)) {
      device!.queue.writeBuffer(instanceUniformBuffer, offset, instanceUniforms.subarray(offset, offset + length));
      uploadedInstanceWords.set(words.subarray(offset / 4, (offset + length) / 4), offset / 4);
    }
    uploadedInstanceCount = Math.max(instanceCount, uploadedInstanceCount);
  }

  function releasePrototype(key: string): void {
    vertexAllocator.free(key);
    indexAllocator.free(key);
    edgeAllocator.free(key);
    residentPrototypes.delete(key);
  }

  function uploadSlice(
    allocator: PagedMegaBufferAllocator, key: string, bytes: ArrayBufferView, alignment: number,
  ): GpuBufferSlice | null {
    if (bytes.byteLength === 0) return null;
    const allocation = allocator.allocate(key, bytes.byteLength, alignment);
    const { buffer, byteOffset } = allocation;
    if (!buffer) throw new Error("Missing GPU buffer for CMS2 upload");
    device!.queue.writeBuffer(buffer, byteOffset, bytes);
    return { ...allocation, buffer };
  }

  function encodeSolidBuckets(
    pass: WebGpuRenderPassEncoderLike,
    buckets: readonly PrototypeDrawBucket[],
    instanceIndices: readonly number[],
  ): void {
    if (useStorageInstancing) {
      pass.setBindGroup(1, instanceBindGroup);
      for (const bucket of buckets) {
        const gpuProto = uploadedPrototypes[bucket.prototypeIndex];
        if (!gpuProto?.vertex || !gpuProto.index || gpuProto.indexCount === 0 || bucket.instanceCount === 0) continue;
        pass.setVertexBuffer(0, gpuProto.vertex.buffer, gpuProto.vertex.byteOffset, gpuProto.vertex.byteLength);
        pass.setIndexBuffer(gpuProto.index.buffer, "uint32", gpuProto.index.byteOffset, gpuProto.index.byteLength);
        pass.drawIndexed(gpuProto.indexCount, bucket.instanceCount, 0, 0, bucket.firstSlot);
      }
      return;
    }
    let slotOffset = 0;
    for (const bucket of buckets) {
      const gpuProto = uploadedPrototypes[bucket.prototypeIndex];
      if (!gpuProto?.vertex || !gpuProto.index || gpuProto.indexCount === 0) {
        slotOffset += bucket.instanceCount;
        continue;
      }
      pass.setVertexBuffer(0, gpuProto.vertex.buffer, gpuProto.vertex.byteOffset, gpuProto.vertex.byteLength);
      pass.setIndexBuffer(gpuProto.index.buffer, "uint32", gpuProto.index.byteOffset, gpuProto.index.byteLength);
      for (let k = 0; k < bucket.instanceCount; k += 1) {
        const slot = bucket.firstSlot + k;
        if (slot >= instanceIndices.length && slotOffset >= instanceIndices.length) break;
        pass.setBindGroup(1, instanceBindGroup, [slot * INSTANCE_UNIFORM_STRIDE_BYTES]);
        pass.drawIndexed(gpuProto.indexCount);
        slotOffset += 1;
      }
    }
  }

  function encodeEdgeBuckets(
    pass: WebGpuRenderPassEncoderLike,
    buckets: readonly PrototypeDrawBucket[],
  ): void {
    if (useStorageInstancing) {
      pass.setBindGroup(1, instanceBindGroup);
      for (const bucket of buckets) {
        const gpuProto = uploadedPrototypes[bucket.prototypeIndex];
        if (!gpuProto?.edgeBindGroup || gpuProto.edgeSegmentCount === 0 || bucket.instanceCount === 0) continue;
        pass.setBindGroup(2, gpuProto.edgeBindGroup);
        pass.draw(6 * gpuProto.edgeSegmentCount, bucket.instanceCount, 0, bucket.firstSlot);
      }
      return;
    }
    for (const bucket of buckets) {
      const gpuProto = uploadedPrototypes[bucket.prototypeIndex];
      if (!gpuProto?.edge || gpuProto.edgeSegmentCount === 0) continue;
      pass.setVertexBuffer(0, gpuProto.edge.buffer, gpuProto.edge.byteOffset, gpuProto.edge.byteLength);
      for (let k = 0; k < bucket.instanceCount; k += 1) {
        const slot = bucket.firstSlot + k;
        pass.setBindGroup(1, instanceBindGroup, [slot * INSTANCE_UNIFORM_STRIDE_BYTES]);
        pass.draw(6, gpuProto.edgeSegmentCount);
      }
    }
  }

  return {
    backend: "webgpu",

    updateScene(scene): boolean {
      if (disposed || deviceLost) return false;
      const keys = scene.prototypes.map((proto, index) => prototypeContentKey(proto, scene.prototypeContentHashes?.[index]));
      const nextKeys = new Set(keys);
      for (const key of residentPrototypes.keys()) {
        if (!nextKeys.has(key)) releasePrototype(key);
      }

      currentScene = null;
      uploadedPrototypes = [];
      const nextPrototypes: UploadedGpuPrototype[] = [];
      let reused = 0;
      for (const [index, proto] of scene.prototypes.entries()) {
        const key = keys[index];
        const resident = residentPrototypes.get(key);
        if (resident) {
          vertexAllocator.touch(key);
          indexAllocator.touch(key);
          edgeAllocator.touch(key);
          nextPrototypes.push(resident);
          reused += 1;
          continue;
        }

        if (Math.max(proto.vertexBytes.byteLength, proto.indices.byteLength, proto.edgeBytes.byteLength) > maxBufferSize ||
            proto.edgeBytes.byteLength > edgeBindingLimit) return false;
        try {
          const vertex = uploadSlice(vertexAllocator, key, proto.vertexBytes, 4);
          const index = uploadSlice(indexAllocator, key, proto.indices, 4);
          const edge = uploadSlice(edgeAllocator, key, proto.edgeBytes, edgeAlignment);
          const edgeBindGroup = edge && edgeBindGroupLayout ? device!.createBindGroup({
            label: `cms2-ebg-${proto.part_name}`,
            layout: edgeBindGroupLayout,
            entries: [{ binding: 0, resource: { buffer: edge.buffer, offset: edge.byteOffset, size: edge.byteLength } }],
          }) : null;
          const uploaded = { vertex, index, edge, edgeBindGroup, indexCount: proto.indexCount, edgeSegmentCount: proto.edgeSegmentCount };
          residentPrototypes.set(key, uploaded);
          nextPrototypes.push(uploaded);
        } catch (error) {
          releasePrototype(key);
          if (error instanceof RangeError) return false;
          throw error;
        }
      }
      uploadedPrototypes = nextPrototypes;
      currentScene = scene;
      reusedPrototypeUploads += reused;
      return true;
    },

    getMemoryStats() {
      return {
        vertex: vertexAllocator.stats(),
        index: indexAllocator.stats(),
        edge: edgeAllocator.stats(),
        reusedPrototypeUploads,
      };
    },

    render(camera: Cms2CameraState, state: Cms2FrameState = {}): Cms2RenderPlan | null {
      if (disposed || deviceLost || !currentScene) return null;
      const plan = planCms2RenderFrame(currentScene, camera, state, undefined, renderScratch);
      if (!plan) return null;

      // The camera uses CSS pixels; the swapchain and matching attachments use backing pixels.
      ensureRenderTargets(canvas.width, canvas.height);
      uploadFrameUniforms(plan);

      const colorView = context.getCurrentTexture().createView();
      const depthView = depthStencilTex!.createView();
      const lightFog = stageFog("light");
  const bg = state.backgroundColor ?? [lightFog[0], lightFog[1], lightFog[2], 0.0];
      const encoder = device!.createCommandEncoder({ label: "cms2-frame-encoder" });

      // Pass 1: Opaque CAD Solid + Edges
      const mainPass = encoder.beginRenderPass({
        colorAttachments: [{
          view: colorView,
          clearValue: { r: bg[0] * bg[3], g: bg[1] * bg[3], b: bg[2] * bg[3], a: bg[3] },
          loadOp: "clear",
          storeOp: "store",
        }],
        depthStencilAttachment: {
          view: depthView,
          depthClearValue: 1.0,
          depthLoadOp: "clear",
          depthStoreOp: "store",
          stencilClearValue: 0,
          stencilLoadOp: "clear",
          stencilStoreOp: "store",
        },
      });

      const opaquePass = plan.passes.find((p) => p.kind === "opaque-solid");
      if (opaquePass) {
        const solidPipeline = state.sectionPlane?.enabled ? solidPipelineUnculled : solidPipelineCulled;
        mainPass.setPipeline(solidPipeline);
        mainPass.setBindGroup(0, frameBindGroup);
        encodeSolidBuckets(mainPass, plan.opaqueBuckets, opaquePass.instanceIndices);
      }

      // Pass 2: Hardware Stencil Section-Cap Mask + 45° ISO Hatch
      if (plan.stats.stencilCapActive && opaquePass) {
        mainPass.setPipeline(stencilMaskPipeline);
        mainPass.setBindGroup(0, frameBindGroup);
        encodeSolidBuckets(mainPass, plan.opaqueBuckets, opaquePass.instanceIndices);
        mainPass.setPipeline(capHatchPipeline);
        mainPass.setStencilReference?.(0);
        mainPass.setBindGroup(0, frameBindGroup);
        if (useStorageInstancing) {
          mainPass.setBindGroup(1, instanceBindGroup);
        } else {
          mainPass.setBindGroup(1, instanceBindGroup, [0]);
        }
        mainPass.draw(3);
      }

      const edgePass = plan.passes.find((p) => p.kind === "opaque-edges");
      if (edgePass) {
        mainPass.setPipeline(edgePipeline);
        mainPass.setBindGroup(0, frameBindGroup);
        encodeEdgeBuckets(mainPass, plan.opaqueBuckets);
      }
      mainPass.end();

      // Pass 4: WBOIT Translucent Change-Preview Overlay
      const wboitPass = plan.passes.find((p) => p.kind === "wboit-accum");
      if (wboitPass && wboitAccumTex && wboitRevealTex) {
        const accumPass = encoder.beginRenderPass({
          colorAttachments: [
            { view: wboitAccumTex.createView(), clearValue: { r: 0, g: 0, b: 0, a: 0 }, loadOp: "clear", storeOp: "store" },
            { view: wboitRevealTex.createView(), clearValue: { r: 1, g: 1, b: 1, a: 1 }, loadOp: "clear", storeOp: "store" },
          ],
          depthStencilAttachment: {
            view: depthView,
            depthLoadOp: "load",
            depthStoreOp: "store",
            stencilLoadOp: "load",
            stencilStoreOp: "store",
          },
        });
        accumPass.setPipeline(wboitAccumPipeline);
        accumPass.setBindGroup(0, frameBindGroup);
        encodeSolidBuckets(accumPass, plan.wboitBuckets, wboitPass.instanceIndices);
        accumPass.end();

        const compPass = encoder.beginRenderPass({
          colorAttachments: [{ view: colorView, loadOp: "load", storeOp: "store" }],
        });
        compPass.setPipeline(wboitCompositePipeline);
        compPass.setBindGroup(0, wboitCompositeBindGroup);
        compPass.draw(3);
        compPass.end();
      }

      device!.queue.submit([encoder.finish()]);
      return plan;
    },

    async pickPixel(
      camera: Cms2CameraState,
      pixelX: number,
      pixelY: number,
      state: Cms2FrameState = {},
      options: Cms2PixelPickOptions = {},
    ): Promise<Cms2PickResult | null> {
      const scene = currentScene;
      if (!scene) return null;
      const pickMode = options.pickMode;
      const pickState = pickMode === undefined ? state : {
        ...state,
        showEdges: pickMode !== "face",
        edgeWidthPx: options.edgeTolerancePx === undefined ? state.edgeWidthPx : options.edgeTolerancePx / 2,
      };

      const runGpuPick = async (): Promise<Cms2PickResult | null> => {
        if (currentScene !== scene) return null;
        if (disposed || deviceLost || !pickStagingBuffer.mapAsync || !pickStagingBuffer.getMappedRange) {
          return pickCompactScenePixel(scene, camera, pixelX, pixelY, {
            sectionPlane: state.sectionPlane,
            explodeFactor: state.explodeFactor,
            ...options,
          });
        }

        const plan = planCms2RenderFrame(scene, camera, pickState, {
          x: pixelX, y: pixelY, includeFaces: pickMode !== "edge",
        }, renderScratch);
        if (!plan) return null;
        const pickDesc = plan.passes.find((p) => p.kind === "gpu-pick-1px");
        if (!pickDesc?.scissorRect) return null;

        // The camera uses CSS pixels; the swapchain and matching attachments use backing pixels.
        ensureRenderTargets(canvas.width, canvas.height);
        uploadFrameUniforms(plan);

        const encoder = device!.createCommandEncoder({ label: "cms2-pick-encoder" });
        const pass = encoder.beginRenderPass({
          colorAttachments: [{
            view: pickTex!.createView(),
            clearValue: { r: 0, g: 0, b: 0, a: 0 },
            loadOp: "clear",
            storeOp: "store",
          }],
          depthStencilAttachment: {
            view: depthStencilTex!.createView(),
            depthClearValue: 1.0,
            depthLoadOp: "clear",
            depthStoreOp: "store",
            stencilClearValue: 0,
            stencilLoadOp: "clear",
            stencilStoreOp: "store",
          },
        });
        const x = Math.max(0, Math.min(targetWidth - 1, Math.floor(pixelX * targetWidth / camera.width)));
        const y = Math.max(0, Math.min(targetHeight - 1, Math.floor(pixelY * targetHeight / camera.height)));
        pass.setScissorRect?.(x, y, 1, 1);

        if (pickMode !== "edge") {
          pass.setPipeline(pickFacePipeline);
          pass.setBindGroup(0, frameBindGroup);
          encodeSolidBuckets(pass, plan.pickBuckets, pickDesc.instanceIndices);
        }
        if (pickState.showEdges ?? true) {
          pass.setPipeline(pickEdgePipeline);
          pass.setBindGroup(0, frameBindGroup);
          encodeEdgeBuckets(pass, plan.pickBuckets);
        }
        pass.end();

        encoder.copyTextureToBuffer(
          { texture: pickTex!, origin: [x, y, 0] },
          { buffer: pickStagingBuffer, bytesPerRow: PICK_STAGING_BYTES_PER_ROW },
          [1, 1, 1],
        );
        device!.queue.submit([encoder.finish()]);

        let mappedCopy: Uint32Array;
        await pickStagingBuffer.mapAsync(GPU_MAP_MODE_READ, 0, PICK_TEXEL_BYTES);
        try {
          if (disposed || currentScene !== scene) return null;
          mappedCopy = new Uint32Array(pickStagingBuffer.getMappedRange(0, PICK_TEXEL_BYTES).slice(0));
        } finally {
          if (!disposed) {
            pickStagingBuffer.unmap?.();
          }
        }

        const decoded = decodePickTexel(mappedCopy);
        if (!decoded) return null;
        const worldPointMm = unprojectCms2Pixel(camera, pixelX, pixelY, decoded.depthNdc);
        return resolvePickTexel(scene, mappedCopy, worldPointMm);
      };

      const task = pickQueue.then(runGpuPick, runGpuPick);
      pickQueue = task.then(() => undefined, () => undefined);
      return task;
    },

    dispose(): void {
      if (disposed) return;
      disposed = true;
      residentPrototypes.clear();
      uploadedPrototypes = [];
      vertexAllocator.dispose();
      indexAllocator.dispose();
      edgeAllocator.dispose();
      depthStencilTex?.destroy();
      pickTex?.destroy();
      wboitAccumTex?.destroy();
      wboitRevealTex?.destroy();
      frameUniformBuffer.destroy();
      instanceUniformBuffer.destroy();
      pickStagingBuffer.destroy();
      context.unconfigure?.();
      device?.destroy();
      currentScene = null;
    },
  };
}
