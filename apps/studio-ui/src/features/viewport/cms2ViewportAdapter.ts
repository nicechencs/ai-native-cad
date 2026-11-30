/**
 * Modular viewport adapter connecting `CenterViewport` to the zero-copy `CMS2` WebGPU
 * renderer (`cms2WebgpuRenderer.ts`) with automatic graceful `webgl2-fallback` degradation.
 */

import type { ChangePreview } from "../../core/session/engineeringSession.ts";
import type { SelectionFilterMode, ViewportDisplayState } from "../../core/viewport/displayState.ts";
import {
  lookupEdgeRecord,
  lookupFaceRecord,
  restoreWorldPositionMm,
  type DecodedCompactScene,
} from "../../sync/cms2Decoder.ts";
import type {
  SceneMeshPayload,
  SectionCutState,
  SelectionTarget,
  Vec3,
} from "../../types/scene.ts";
import type {
  Cms2FrameState,
  Cms2PickResult,
  Cms2RenderPlan,
  Cms2SectionPlaneConfig,
  WboitChangePreviewKind,
  WboitInstanceOverlay,
  WebGpuCapabilityResult,
} from "../../utils/cms2WebgpuRenderer.ts";
import {
  buildAnalyticFaceMeshFromCms2,
  buildWorldEdgeFromCms2,
  hasLazySceneMeshGetter,
} from "../../utils/viewportMeasurement.ts";
import { SHADE, stageFog } from "../../ui/theme/viewportPalette.ts";

export type ViewportRenderBackend = "webgpu-cms2" | "webgl2-fallback" | "canvas2d-fallback";

export interface ViewportRenderBackendStatus {
  readonly backend: ViewportRenderBackend;
  readonly label: string;
  readonly reason: string;
  readonly webgpuAvailable: boolean;
  readonly hasCompactScene: boolean;
  readonly webgpuDeviceLost?: boolean;
  readonly deviceLostReason?: string;
  readonly shouldUseCadWebgl: boolean;
  readonly lastFrameStats?: Cms2RenderPlan["stats"] | null;
}

export interface SelectViewportRenderBackendInput {
  readonly compactScene: DecodedCompactScene | null | undefined;
  readonly webgpuCapability: WebGpuCapabilityResult | null | undefined;
  readonly webgpuRendererReady: boolean;
  readonly webgpuDeviceLost?: boolean;
  readonly deviceLostReason?: string;
  readonly webgpuInitPending?: boolean;
  readonly cadWebglUnavailable?: boolean;
  readonly displayState?: ViewportDisplayState;
  readonly lastFrameStats?: Cms2RenderPlan["stats"] | null;
}

/**
 * Selects between `"webgpu-cms2"`, `"webgl2-fallback"`, and `"canvas2d-fallback"`
 * based on runtime WebGPU/WebGL2 availability, active `DecodedCompactScene`, device health, and visual style.
 */
export function selectViewportRenderBackend(
  input: SelectViewportRenderBackendInput,
): ViewportRenderBackendStatus {
  const hasCompactScene = Boolean(
    input.compactScene &&
      input.compactScene.prototypes.length > 0 &&
      input.compactScene.instances.length > 0,
  );
  const webgpuAvailable = Boolean(input.webgpuCapability?.available) && !input.webgpuDeviceLost;
  const cadWebglUnavailable = Boolean(input.cadWebglUnavailable);

  if (!hasCompactScene) {
    return cadWebglUnavailable
      ? {
          backend: "canvas2d-fallback",
          label: "Canvas 2D Fallback",
          reason: "No active CMS2 compact scene and WebGL2 unavailable; using Canvas 2D fallback",
          webgpuAvailable,
          hasCompactScene: false,
          shouldUseCadWebgl: false,
          lastFrameStats: null,
        }
      : {
          backend: "webgl2-fallback",
          label: "WebGL2 Fallback",
          reason: "No active CMS2 compact scene",
          webgpuAvailable,
          hasCompactScene: false,
          shouldUseCadWebgl: true,
          lastFrameStats: null,
        };
  }

  if (input.webgpuDeviceLost) {
    return cadWebglUnavailable
      ? {
          backend: "canvas2d-fallback",
          label: "Canvas 2D Fallback",
          reason: "WebGPU device lost and WebGL2 unavailable; degraded to Canvas 2D",
          webgpuAvailable: false,
          hasCompactScene: true,
          webgpuDeviceLost: true,
          ...(input.deviceLostReason ? { deviceLostReason: input.deviceLostReason } : {}),
          shouldUseCadWebgl: false,
          lastFrameStats: null,
        }
      : {
          backend: "webgl2-fallback",
          label: "WebGL2 Fallback",
          reason: "WebGPU device lost; degraded to WebGL2",
          webgpuAvailable: false,
          hasCompactScene: true,
          webgpuDeviceLost: true,
          ...(input.deviceLostReason ? { deviceLostReason: input.deviceLostReason } : {}),
          shouldUseCadWebgl: true,
          lastFrameStats: null,
        };
  }

  if (!input.webgpuCapability?.available) {
    return cadWebglUnavailable
      ? {
          backend: "canvas2d-fallback",
          label: "Canvas 2D Fallback",
          reason: "WebGPU and WebGL2 unavailable in this runtime; using Canvas 2D fallback",
          webgpuAvailable: false,
          hasCompactScene: true,
          shouldUseCadWebgl: false,
          lastFrameStats: null,
        }
      : {
          backend: "webgl2-fallback",
          label: "WebGL2 Fallback",
          reason: input.webgpuCapability?.reason ?? "WebGPU unavailable in this runtime",
          webgpuAvailable: false,
          hasCompactScene: true,
          shouldUseCadWebgl: true,
          lastFrameStats: null,
        };
  }

  if (
    input.displayState &&
    (input.displayState.visualStyle === "wireframe" || input.displayState.visualStyle === "hlr")
  ) {
    return cadWebglUnavailable
      ? {
          backend: "canvas2d-fallback",
          label: "Canvas 2D Fallback",
          reason: `Visual style "${input.displayState.visualStyle}" degraded to Canvas 2D (WebGL2 unavailable)`,
          webgpuAvailable: true,
          hasCompactScene: true,
          shouldUseCadWebgl: false,
          lastFrameStats: null,
        }
      : {
          backend: "webgl2-fallback",
          label: "WebGL2 Fallback",
          reason: `Visual style "${input.displayState.visualStyle}" uses WebGL2 fallback`,
          webgpuAvailable: true,
          hasCompactScene: true,
          shouldUseCadWebgl: true,
          lastFrameStats: null,
        };
  }

  if (!input.webgpuRendererReady) {
    return cadWebglUnavailable
      ? {
          backend: "canvas2d-fallback",
          label: "Canvas 2D Fallback",
          reason: "WebGPU CMS2 initializing and WebGL2 unavailable; using Canvas 2D fallback",
          webgpuAvailable: true,
          hasCompactScene: true,
          shouldUseCadWebgl: false,
          lastFrameStats: null,
        }
      : {
          backend: "webgl2-fallback",
          label: "WebGL2 Fallback",
          reason: "WebGPU CMS2 pipeline initializing",
          webgpuAvailable: true,
          hasCompactScene: true,
          shouldUseCadWebgl: !input.webgpuInitPending,
          lastFrameStats: null,
        };
  }

  return {
    backend: "webgpu-cms2",
    label: "WebGPU · CMS2",
    reason: input.webgpuCapability.reason || "Zero-copy CMS2 WebGPU active",
    webgpuAvailable: true,
    hasCompactScene: true,
    shouldUseCadWebgl: false,
    lastFrameStats: input.lastFrameStats ?? null,
  };
}

export interface RenderBackendTelemetryDecision {
  readonly gpuBackend: "webgpu" | "gl" | "cpu";
  readonly nextFallbackKey: string | null;
  readonly emitFallback: boolean;
  readonly logRecord?: {
    readonly level: "warn";
    readonly operation: "viewport.webgpu_device_lost" | "viewport.webgpu_fallback";
    readonly message: string;
    readonly code: "R010_GPU_FALLBACK";
    readonly error_type: "GPUDeviceLostError" | "WebGpuUnavailable";
  };
}

export function evaluateRenderBackendTelemetry(
  status: ViewportRenderBackendStatus,
  lastGpuFallbackKey: string | null,
): RenderBackendTelemetryDecision {
  const gpuBackend =
    status.backend === "webgpu-cms2"
      ? "webgpu"
      : status.backend === "canvas2d-fallback"
        ? "cpu"
        : "gl";
  if (status.webgpuAvailable) {
    return {
      gpuBackend,
      nextFallbackKey: null,
      emitFallback: false,
    };
  }
  if (status.hasCompactScene && !status.webgpuAvailable) {
    const dedupeKey = `${status.webgpuDeviceLost ? "lost" : "fallback"}:${status.reason}`;
    if (lastGpuFallbackKey !== dedupeKey) {
      return {
        gpuBackend,
        nextFallbackKey: dedupeKey,
        emitFallback: true,
        logRecord: {
          level: "warn",
          operation: status.webgpuDeviceLost
            ? "viewport.webgpu_device_lost"
            : "viewport.webgpu_fallback",
          message: status.deviceLostReason ?? status.reason,
          code: "R010_GPU_FALLBACK",
          error_type: status.webgpuDeviceLost ? "GPUDeviceLostError" : "WebGpuUnavailable",
        },
      };
    }
  }
  return {
    gpuBackend,
    nextFallbackKey: lastGpuFallbackKey,
    emitFallback: false,
  };
}

/**
 * Converts `CenterViewport`'s `SectionCutState` + `cutCoord` into the world-space
 * `Cms2SectionPlaneConfig` matching `clipToSection()` discard semantics:
 * discard when `dot(worldPos, normal) > offsetMm`.
 */
export function buildCms2SectionPlane(
  sectionCut: SectionCutState,
  cutCoord: number,
): Cms2SectionPlaneConfig | undefined {
  if (!sectionCut.enabled || !Number.isFinite(cutCoord)) {
    return undefined;
  }
  const sign = sectionCut.flip ? -1 : 1;
  const normal: Vec3 =
    sectionCut.axis === "Z"
      ? [0, 0, sign]
      : sectionCut.axis === "Y"
        ? [0, sign, 0]
        : [sign, 0, 0];
  return {
    enabled: true,
    normal,
    offsetMm: sign * cutCoord,
    stencilCap: true,
    hatchSpacingPx: 8.0,
  };
}

function previewKindFromFeatureChange(
  change: ChangePreview["featureDiffs"][number]["change"],
): WboitChangePreviewKind {
  switch (change) {
    case "added":
    case "unsuppressed":
      return "added";
    case "removed":
    case "suppressed":
      return "removed";
    case "modified":
    case "renamed":
      return "modified";
  }
}

export interface BuildCms2WboitOverlaysOptions {
  readonly changePreview?: ChangePreview | null;
  readonly explicitOverlays?: readonly WboitInstanceOverlay[];
  readonly displayState?: ViewportDisplayState;
}

/**
 * Derives WBOIT translucent overlay descriptors from an active AI `ChangePreview`,
 * explicit caller overrides, or translucent display style.
 */
export function buildCms2WboitOverlays(
  scene: DecodedCompactScene,
  options: BuildCms2WboitOverlaysOptions = {},
): readonly WboitInstanceOverlay[] {
  if (options.explicitOverlays && options.explicitOverlays.length > 0) {
    return options.explicitOverlays.filter(
      (item) => item.instanceIndex >= 0 && item.instanceIndex < scene.instances.length,
    );
  }

  const overlays: WboitInstanceOverlay[] = [];
  const preview = options.changePreview;
  if (preview && scene.instances.length > 0) {
    const matchedIndices = new Set<number>();
    for (const diff of preview.featureDiffs) {
      const kind = previewKindFromFeatureChange(diff.change);
      for (let i = 0; i < scene.instances.length; i += 1) {
        const compId = scene.instances[i]?.component_id;
        if (compId && compId === diff.nodeId && !matchedIndices.has(i)) {
          matchedIndices.add(i);
          overlays.push({ instanceIndex: i, kind, opacity: 0.45 });
        }
      }
    }

    if (overlays.length === 0) {
      const defaultKind: WboitChangePreviewKind =
        preview.featureDiffs.length > 0
          ? previewKindFromFeatureChange(preview.featureDiffs[0].change)
          : preview.mode === "generate"
            ? "added"
            : "ghost";
      for (let i = 0; i < scene.instances.length; i += 1) {
        overlays.push({ instanceIndex: i, kind: defaultKind, opacity: 0.42 });
      }
    }
    return overlays;
  }

  if (options.displayState?.visualStyle === "translucent") {
    return scene.instances.map((_, instanceIndex) => ({
      instanceIndex,
      kind: "ghost" as const,
      opacity: 0.36,
    }));
  }

  return overlays;
}

export interface Cms2SelectionState {
  readonly selectedInstanceIndex: number | null;
  readonly selectedFaceSlot: number | null;
  readonly selectedEdgeSlot: number | null;
  readonly hoveredInstanceIndex: number | null;
  readonly hoveredFaceSlot: number | null;
  readonly hoveredEdgeSlot: number | null;
}

function findTargetSlots(
  scene: DecodedCompactScene,
  target: SelectionTarget,
): { readonly instanceIndex: number; readonly faceSlot: number | null; readonly edgeSlot: number | null } | null {
  if (!target) return null;
  if (target.kind === "face") {
    const targetComp = target.face.component_id ?? null;
    for (let i = 0; i < scene.instances.length; i += 1) {
      const inst = scene.instances[i];
      if (targetComp !== null && inst.component_id !== targetComp) continue;
      const proto = scene.prototypes[inst.prototype_index];
      if (!proto) continue;
      const faceSlot = proto.face_table.findIndex((f) => f.face_id === target.face.face_id);
      if (faceSlot >= 0) {
        return { instanceIndex: i, faceSlot, edgeSlot: null };
      }
    }
  } else {
    const targetComp = target.edge.component_id ?? null;
    for (let i = 0; i < scene.instances.length; i += 1) {
      const inst = scene.instances[i];
      if (targetComp !== null && inst.component_id !== targetComp) continue;
      const proto = scene.prototypes[inst.prototype_index];
      if (!proto) continue;
      const edgeSlot = proto.edge_table.findIndex((e) => e.edge_id === target.edge.edge_id);
      if (edgeSlot >= 0) {
        return { instanceIndex: i, faceSlot: null, edgeSlot };
      }
    }
  }
  return null;
}

/**
 * Resolves `CenterViewport` face/edge/component selection and hover targets into
 * zero-copy `CMS2` instance & slot indices.
 */
export function resolveCms2SelectionState(
  scene: DecodedCompactScene,
  selectedTarget: SelectionTarget,
  hoveredTarget: SelectionTarget,
  selectedComponentId?: string | null,
): Cms2SelectionState {
  const selected = findTargetSlots(scene, selectedTarget);
  const hovered = findTargetSlots(scene, hoveredTarget);

  let selectedInstanceIndex = selected?.instanceIndex ?? null;
  if (selectedInstanceIndex === null && selectedComponentId) {
    const idx = scene.instances.findIndex((inst) => inst.component_id === selectedComponentId);
    selectedInstanceIndex = idx >= 0 ? idx : null;
  }

  return {
    selectedInstanceIndex,
    selectedFaceSlot: selected?.faceSlot ?? null,
    selectedEdgeSlot: selected?.edgeSlot ?? null,
    hoveredInstanceIndex: hovered?.instanceIndex ?? null,
    hoveredFaceSlot: hovered?.faceSlot ?? null,
    hoveredEdgeSlot: hovered?.edgeSlot ?? null,
  };
}

export interface BuildCms2FrameStateInput {
  readonly scene: DecodedCompactScene;
  readonly displayState: ViewportDisplayState;
  readonly sectionCut: SectionCutState;
  readonly cutCoord: number;
  readonly explodeFactor: number;
  readonly selectedTarget: SelectionTarget;
  readonly hoveredTarget: SelectionTarget;
  readonly selectedComponentId?: string | null;
  readonly changePreview?: ChangePreview | null;
  readonly wboitOverlays?: readonly WboitInstanceOverlay[];
  readonly theme?: "dark" | "light";
}

/**
 * Builds the full `Cms2FrameState` consumed by `cms2WebgpuRenderer.render()` and
 * `cms2WebgpuRenderer.pickPixel()`.
 */
export function buildCms2FrameState(input: BuildCms2FrameStateInput): Cms2FrameState {
  const sectionPlane = buildCms2SectionPlane(input.sectionCut, input.cutCoord);
  const selection = resolveCms2SelectionState(
    input.scene,
    input.selectedTarget,
    input.hoveredTarget,
    input.selectedComponentId,
  );
  const wboitOverlays = buildCms2WboitOverlays(input.scene, {
    changePreview: input.changePreview,
    explicitOverlays: input.wboitOverlays,
    displayState: input.displayState,
  });
  const showEdges =
    input.displayState.visualStyle !== "shaded" && input.displayState.categories.edges;
  const isHlr = input.displayState.visualStyle === "hlr";
  const isLight = isHlr || (input.theme ?? "light") === "light";
  const fog = stageFog(isHlr ? "hlr" : isLight ? "light" : "dark");
  const backgroundColor: readonly [number, number, number, number] = [fog[0], fog[1], fog[2], 0.0];

  return {
    ...(sectionPlane ? { sectionPlane } : {}),
    explodeFactor: input.explodeFactor,
    showEdges,
    edgeWidthPx: 1.35,
    fogStrength: isHlr ? 0.03 : SHADE.fog,
    backgroundColor,
    selectedInstanceIndex: selection.selectedInstanceIndex,
    selectedFaceSlot: selection.selectedFaceSlot,
    selectedEdgeSlot: selection.selectedEdgeSlot,
    hoveredInstanceIndex: selection.hoveredInstanceIndex,
    hoveredFaceSlot: selection.hoveredFaceSlot,
    hoveredEdgeSlot: selection.hoveredEdgeSlot,
    ...(wboitOverlays.length > 0 ? { wboitOverlays } : {}),
  };
}

export interface CompactSceneBounds {
  readonly minX: number;
  readonly maxX: number;
  readonly minY: number;
  readonly maxY: number;
  readonly minZ: number;
  readonly maxZ: number;
  readonly maxR: number;
  readonly radius: number;
  readonly center: Vec3;
}

/**
 * Computes world-space `f64` bounds directly from a `DecodedCompactScene` in
 * `O(prototypes * verts + instances * 8)` without expanding lazy `SceneMeshPayload.faces`.
 */
export function computeCompactSceneBounds(scene: DecodedCompactScene): CompactSceneBounds | null {
  if (scene.prototypes.length === 0 || scene.instances.length === 0) return null;

  const protoBounds = scene.prototypes.map((proto) => {
    let lx0 = Infinity, lx1 = -Infinity;
    let ly0 = Infinity, ly1 = -Infinity;
    let lz0 = Infinity, lz1 = -Infinity;
    const data = proto.vertexData;
    for (let v = 0; v < proto.vertexCount; v += 1) {
      const i = v * 8;
      const x = data[i];
      const y = data[i + 1];
      const z = data[i + 2];
      if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) continue;
      if (x < lx0) lx0 = x;
      if (x > lx1) lx1 = x;
      if (y < ly0) ly0 = y;
      if (y > ly1) ly1 = y;
      if (z < lz0) lz0 = z;
      if (z > lz1) lz1 = z;
    }
    if (!Number.isFinite(lx0)) return null;
    return [
      [lx0, ly0, lz0] as const,
      [lx1, ly0, lz0] as const,
      [lx0, ly1, lz0] as const,
      [lx1, ly1, lz0] as const,
      [lx0, ly0, lz1] as const,
      [lx1, ly0, lz1] as const,
      [lx0, ly1, lz1] as const,
      [lx1, ly1, lz1] as const,
    ] as const;
  });

  let minX = Infinity, maxX = -Infinity;
  let minY = Infinity, maxY = -Infinity;
  let minZ = Infinity, maxZ = -Infinity;
  let maxR = 25;

  for (const inst of scene.instances) {
    const corners = protoBounds[inst.prototype_index];
    const proto = scene.prototypes[inst.prototype_index];
    if (!corners || !proto) continue;
    for (const corner of corners) {
      const [wx, wy, wz] = restoreWorldPositionMm(proto, inst, corner);
      if (wx < minX) minX = wx;
      if (wx > maxX) maxX = wx;
      if (wy < minY) minY = wy;
      if (wy > maxY) maxY = wy;
      if (wz < minZ) minZ = wz;
      if (wz > maxZ) maxZ = wz;
      maxR = Math.max(maxR, Math.hypot(wx, wy));
    }
  }

  if (!Number.isFinite(minX)) return null;
  const cx = (minX + maxX) / 2;
  const cy = (minY + maxY) / 2;
  const cz = (minZ + maxZ) / 2;
  const radius = Math.max(10, Math.hypot(maxX - minX, maxY - minY, maxZ - minZ) / 2);
  return {
    minX,
    maxX,
    minY,
    maxY,
    minZ,
    maxZ,
    maxR,
    radius,
    center: [cx, cy, cz],
  };
}

export interface CompactSceneTopologyItem {
  readonly key: string;
  readonly instanceIndex: number;
  readonly slotId: number;
  readonly id: string;
  readonly componentId?: string;
}

/** Counts total instanced faces in a `DecodedCompactScene` in `O(instances)` without unpacking geometry. */
export function countCompactSceneFaces(scene: DecodedCompactScene): number {
  let total = 0;
  for (const instance of scene.instances) {
    const proto = scene.prototypes[instance.prototype_index];
    if (proto) total += proto.face_table.length;
  }
  return total;
}

/** Counts total instanced edges in a `DecodedCompactScene` in `O(instances)` without unpacking geometry. */
export function countCompactSceneEdges(scene: DecodedCompactScene): number {
  let total = 0;
  for (const instance of scene.instances) {
    const proto = scene.prototypes[instance.prototype_index];
    if (proto) total += proto.edge_table.length;
  }
  return total;
}

/** Counts faces without triggering lazy `CMS2` `SceneMeshPayload.faces` expansion getters. */
export function countSceneFacesWithoutUnpack(
  sceneMesh: SceneMeshPayload | null | undefined,
  compactScene?: DecodedCompactScene | null,
  fallbackKernelCount?: number,
): number {
  if (compactScene) return countCompactSceneFaces(compactScene);
  if (hasLazySceneMeshGetter(sceneMesh, "faces")) return fallbackKernelCount ?? 0;
  return sceneMesh?.faces.length ?? 0;
}

/** Counts edges without triggering lazy `CMS2` `SceneMeshPayload.edges` expansion getters. */
export function countSceneEdgesWithoutUnpack(
  sceneMesh: SceneMeshPayload | null | undefined,
  compactScene?: DecodedCompactScene | null,
  fallbackKernelCount?: number,
): number {
  if (compactScene) return countCompactSceneEdges(compactScene);
  if (hasLazySceneMeshGetter(sceneMesh, "edges")) return fallbackKernelCount ?? 0;
  return sceneMesh?.edges.length ?? 0;
}

/** Determines assembly status from `DecodedCompactScene` metadata without expanding lazy arrays. */
export function isCompactSceneAssembly(scene: DecodedCompactScene): boolean {
  if (scene.kind === "assembly") return true;
  let firstComponentId: string | undefined;
  for (const instance of scene.instances) {
    if (!instance.component_id) continue;
    if (firstComponentId === undefined) {
      firstComponentId = instance.component_id;
    } else if (instance.component_id !== firstComponentId) {
      return true;
    }
  }
  return false;
}

/** Returns one paginated slice `[start, end)` of face identifiers from `DecodedCompactScene` in `O(instances + pageSize)`. */
export function sliceCompactSceneFaceItems(
  scene: DecodedCompactScene,
  start: number,
  end: number,
): readonly CompactSceneTopologyItem[] {
  const clampedStart = Math.max(0, start);
  const clampedEnd = Math.max(clampedStart, end);
  if (clampedStart >= clampedEnd) return [];
  const items: CompactSceneTopologyItem[] = [];
  let cursor = 0;
  for (let instanceIndex = 0; instanceIndex < scene.instances.length; instanceIndex += 1) {
    const instance = scene.instances[instanceIndex];
    const proto = scene.prototypes[instance.prototype_index];
    if (!proto) continue;
    const len = proto.face_table.length;
    const nextCursor = cursor + len;
    if (nextCursor <= clampedStart) {
      cursor = nextCursor;
      continue;
    }
    const localStart = Math.max(0, clampedStart - cursor);
    const localEnd = Math.min(len, clampedEnd - cursor);
    for (let slotId = localStart; slotId < localEnd; slotId += 1) {
      const face = proto.face_table[slotId];
      items.push({
        key: `${instanceIndex}:${slotId}:${face.face_id}`,
        instanceIndex,
        slotId,
        id: face.face_id,
        componentId: instance.component_id ?? undefined,
      });
    }
    cursor = nextCursor;
    if (cursor >= clampedEnd) break;
  }
  return items;
}

/** Returns one paginated slice `[start, end)` of edge identifiers from `DecodedCompactScene` in `O(instances + pageSize)`. */
export function sliceCompactSceneEdgeItems(
  scene: DecodedCompactScene,
  start: number,
  end: number,
): readonly CompactSceneTopologyItem[] {
  const clampedStart = Math.max(0, start);
  const clampedEnd = Math.max(clampedStart, end);
  if (clampedStart >= clampedEnd) return [];
  const items: CompactSceneTopologyItem[] = [];
  let cursor = 0;
  for (let instanceIndex = 0; instanceIndex < scene.instances.length; instanceIndex += 1) {
    const instance = scene.instances[instanceIndex];
    const proto = scene.prototypes[instance.prototype_index];
    if (!proto) continue;
    const len = proto.edge_table.length;
    const nextCursor = cursor + len;
    if (nextCursor <= clampedStart) {
      cursor = nextCursor;
      continue;
    }
    const localStart = Math.max(0, clampedStart - cursor);
    const localEnd = Math.min(len, clampedEnd - cursor);
    for (let slotId = localStart; slotId < localEnd; slotId += 1) {
      const edge = proto.edge_table[slotId];
      items.push({
        key: `${instanceIndex}:${slotId}:${edge.edge_id}`,
        instanceIndex,
        slotId,
        id: edge.edge_id,
        componentId: instance.component_id ?? undefined,
      });
    }
    cursor = nextCursor;
    if (cursor >= clampedEnd) break;
  }
  return items;
}

/** Materializes ONLY one face record from `DecodedCompactScene` for tree inspection/selection. */
export function materializeCompactSceneFace(
  scene: DecodedCompactScene,
  instanceIndex: number,
  faceSlotId: number,
) {
  const rec = lookupFaceRecord(scene, instanceIndex, faceSlotId);
  return rec ? buildAnalyticFaceMeshFromCms2(rec) : null;
}

/** Materializes ONLY one edge record from `DecodedCompactScene` for tree inspection/selection. */
export function materializeCompactSceneEdge(
  scene: DecodedCompactScene,
  instanceIndex: number,
  edgeSlotId: number,
) {
  const rec = lookupEdgeRecord(scene, instanceIndex, edgeSlotId);
  return rec ? buildWorldEdgeFromCms2(rec) : null;
}

export interface ResolvedViewportPick {
  readonly target: SelectionTarget;
  readonly componentId: string | null;
  readonly label: string | null;
}

/**
 * Maps a 1-pixel `CMS2` GPU pick result back to `CenterViewport`'s `SelectionTarget`
 * and component selection while respecting `selectionFilter`.
 * When `sceneMesh` holds an unmaterialized lazy `CMS2` getter and `compactScene` is supplied,
 * materializes ONLY the single hit face/edge rather than expanding all scene geometry.
 */
export function resolveCms2PickToViewportTarget(
  pick: Cms2PickResult | null,
  sceneMesh: SceneMeshPayload,
  selectionFilter: SelectionFilterMode,
  compactScene?: DecodedCompactScene | null,
): ResolvedViewportPick | null {
  if (!pick) return null;

  if (pick.kind === "edge" && pick.edgeId) {
    if (selectionFilter === "face" || selectionFilter === "body") {
      return null;
    }
    let edge =
      compactScene && pick.edgeSlotId != null && hasLazySceneMeshGetter(sceneMesh, "edges")
        ? (() => {
            const rec = lookupEdgeRecord(compactScene, pick.instanceIndex, pick.edgeSlotId);
            return rec ? buildWorldEdgeFromCms2(rec) : undefined;
          })()
        : undefined;
    if (!edge && !hasLazySceneMeshGetter(sceneMesh, "edges")) {
      edge =
        sceneMesh.edges.find(
          (item) =>
            item.edge_id === pick.edgeId &&
            (pick.componentId == null || item.component_id === pick.componentId),
        ) ?? sceneMesh.edges.find((item) => item.edge_id === pick.edgeId);
    }
    if (!edge) return null;
    return {
      target: { kind: "edge", edge },
      componentId: null,
      label: `Edge: ${edge.edge_id}`,
    };
  }

  if (pick.kind === "face" && pick.faceId) {
    if (selectionFilter === "edge") {
      return null;
    }
    let face =
      compactScene && pick.faceSlotId != null && hasLazySceneMeshGetter(sceneMesh, "faces")
        ? (() => {
            const rec = lookupFaceRecord(compactScene, pick.instanceIndex, pick.faceSlotId);
            return rec ? buildAnalyticFaceMeshFromCms2(rec) : undefined;
          })()
        : undefined;
    if (!face && !hasLazySceneMeshGetter(sceneMesh, "faces")) {
      face =
        sceneMesh.faces.find(
          (item) =>
            item.face_id === pick.faceId &&
            (pick.componentId == null || item.component_id === pick.componentId),
        ) ?? sceneMesh.faces.find((item) => item.face_id === pick.faceId);
    }
    if (!face) return null;
    if (selectionFilter === "body") {
      const compId = face.component_id ?? pick.componentId ?? null;
      return {
        target: { kind: "face", face },
        componentId: compId,
        label: compId ? `Body: ${compId}` : `Face: ${face.face_id}`,
      };
    }
    return {
      target: { kind: "face", face },
      componentId: null,
      label: `Face: ${face.face_id}`,
    };
  }

  return null;
}
