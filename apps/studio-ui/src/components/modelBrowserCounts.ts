import type { DecodedCompactScene } from "../sync/cms2Decoder.ts";

/**
 * TES-1 / S8 — model-browser header badge vs status-bar counts.
 *
 * The title badge and the status bar must share kernel face/edge counts.
 * Preview-mesh lengths stay reserved for the pickable face/edge lists.
 */
export interface KernelTopoCounts {
  readonly face_count?: number;
  readonly edge_count?: number;
}

export interface PreviewMeshCounts {
  readonly faces?: { readonly length: number };
  readonly edges?: { readonly length: number };
}

export interface ModelBrowserTopoBadge {
  readonly faces: number;
  readonly edges: number;
  readonly source: "kernel" | "preview-mesh";
}

function isFiniteCount(value: number | undefined): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function hasLazyGetter(obj: object | null | undefined, prop: "faces" | "edges"): boolean {
  return Boolean(obj && typeof Object.getOwnPropertyDescriptor(obj, prop)?.get === "function");
}

function countCompactFaces(scene: DecodedCompactScene): number {
  let total = 0;
  for (const inst of scene.instances) {
    total += scene.prototypes[inst.prototype_index]?.face_table.length ?? 0;
  }
  return total;
}

function countCompactEdges(scene: DecodedCompactScene): number {
  let total = 0;
  for (const inst of scene.instances) {
    total += scene.prototypes[inst.prototype_index]?.edge_table.length ?? 0;
  }
  return total;
}

export function modelBrowserTopoBadge(
  metrics?: KernelTopoCounts | null,
  sceneMesh?: PreviewMeshCounts | null,
  compactScene?: DecodedCompactScene | null,
): ModelBrowserTopoBadge {
  if (isFiniteCount(metrics?.face_count) && isFiniteCount(metrics?.edge_count)) {
    return { faces: metrics.face_count, edges: metrics.edge_count, source: "kernel" };
  }
  if (compactScene) {
    return {
      faces: countCompactFaces(compactScene),
      edges: countCompactEdges(compactScene),
      source: "preview-mesh",
    };
  }
  return {
    faces: hasLazyGetter(sceneMesh, "faces") ? 0 : (sceneMesh?.faces?.length ?? 0),
    edges: hasLazyGetter(sceneMesh, "edges") ? 0 : (sceneMesh?.edges?.length ?? 0),
    source: "preview-mesh",
  };
}
