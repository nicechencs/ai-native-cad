import type { HlodLevel, PrototypeHlodChunkIds, VirtualTreeNode } from "../sync/cadSessionTransport.ts";
import {
  CMS2_VERTEX_STRIDE_BYTES,
  rotationMatrixDeg,
  type Cms2FaceRecord,
  type Cms2SceneInstance,
  type DecodedCompactScene,
  type DecodedPartPrototype,
} from "../sync/cms2Decoder.ts";
import type { DecodedHlodChunk, HlodChunkStreamer, HlodPrefetchCandidate } from "../sync/hlodStreamer.ts";
import type { BoundingBox3D, FaceMesh, ModelKind, SceneMeshPayload, SourceSpan, Vec3 } from "../types/scene.ts";

type HlodViewportScene = SceneMeshPayload & { readonly bbox: BoundingBox3D };

interface FaceGeometry {
  readonly localIndices: Map<number, number>;
  readonly vertices: number[];
  readonly normals: number[];
  readonly indices: number[];
}

const AXES = [0, 1, 2] as const;
const PREVIEW_SPAN: SourceSpan = { start_line: 1, start_col: 1, end_line: 1, end_col: 1 };

/** Convert indexed HLOD geometry into world-space, face-local viewport buffers. */
export function hlodChunkToSceneMesh(
  chunk: DecodedHlodChunk,
  { node, componentId = node && String(node.instance_id) }: {
    readonly node?: VirtualTreeNode;
    readonly componentId?: string;
  } = {},
): HlodViewportScene {
  const { anchorMm, positions, normals, faceSlotIds, indices } = chunk;
  if (positions.length !== faceSlotIds.length * 3 || normals.length !== positions.length || indices.length % 3 !== 0) {
    throw new Error("Invalid HLOD mesh buffer lengths");
  }

  const partName = node?.part_number || node?.name || `hlod_prototype_${chunk.prototypeId}`;
  const origin = node?.origin_mm;
  const rot = node?.rotation_deg ? rotationMatrixDeg(node.rotation_deg) : null;
  const groups = new Map<number, FaceGeometry>();
  const min: [number, number, number] = [Infinity, Infinity, Infinity];
  const max: [number, number, number] = [-Infinity, -Infinity, -Infinity];
  for (let triangle = 0; triangle < indices.length; triangle += 3) {
    // The pack writer splits vertices at face boundaries, so all three corners share a slot.
    const slot = faceSlotIds[indices[triangle]];
    let group = groups.get(slot);
    if (!group) {
      group = { localIndices: new Map(), vertices: [], normals: [], indices: [] };
      groups.set(slot, group);
    }
    for (const corner of AXES) {
      const sourceIndex = indices[triangle + corner];
      let localIndex = group.localIndices.get(sourceIndex);
      if (localIndex === undefined) {
        if (sourceIndex >= faceSlotIds.length) throw new Error("Invalid HLOD triangle index");
        localIndex = group.vertices.length / 3;
        group.localIndices.set(sourceIndex, localIndex);
        const offset = sourceIndex * 3;
        const ax = positions[offset] + anchorMm[0];
        const ay = positions[offset + 1] + anchorMm[1];
        const az = positions[offset + 2] + anchorMm[2];
        const rx = rot ? rot[0] * ax + rot[1] * ay + rot[2] * az : ax;
        const ry = rot ? rot[3] * ax + rot[4] * ay + rot[5] * az : ay;
        const rz = rot ? rot[6] * ax + rot[7] * ay + rot[8] * az : az;
        const worldPos: readonly [number, number, number] = [
          (origin?.[0] ?? 0) + rx,
          (origin?.[1] ?? 0) + ry,
          (origin?.[2] ?? 0) + rz,
        ];
        const nx0 = normals[offset];
        const ny0 = normals[offset + 1];
        const nz0 = normals[offset + 2];
        const worldNorm: readonly [number, number, number] = rot
          ? [
              rot[0] * nx0 + rot[1] * ny0 + rot[2] * nz0,
              rot[3] * nx0 + rot[4] * ny0 + rot[5] * nz0,
              rot[6] * nx0 + rot[7] * ny0 + rot[8] * nz0,
            ]
          : [nx0, ny0, nz0];
        for (const axis of AXES) {
          const world = worldPos[axis];
          const normal = worldNorm[axis];
          if (!Number.isFinite(world) || !Number.isFinite(normal)) {
            throw new Error("Invalid HLOD vertex or normal");
          }
          group.vertices.push(world);
          group.normals.push(normal);
          min[axis] = Math.min(min[axis], world);
          max[axis] = Math.max(max[axis], world);
        }
      }
      group.indices.push(localIndex);
    }
  }

  const faces = [...groups.entries()].sort(([a], [b]) => a - b).map(
    ([slot, { vertices, normals, indices }]): FaceMesh => ({
      face_id: `hlod_face_${slot}`,
      surface_type: "mesh",
      vertices,
      normals,
      indices,
      provenance_tags: [],
      component_id: componentId,
      part_name: partName,
      ast_span: PREVIEW_SPAN,
    }),
  );
  const bbox: BoundingBox3D = faces.length > 0
    ? { min, max }
    : { min: node?.bbox_min_mm ?? anchorMm, max: node?.bbox_max_mm ?? anchorMm };

  return { format_version: "0.1", part_name: partName, units: "mm", faces, edges: [], edit_handles: [], bbox };
}

export interface HlodCompactSceneInstanceInput {
  readonly prototype_index?: number;
  readonly prototypeId?: number;
  readonly component_id?: string | null;
  readonly instance_id?: number;
  readonly origin_mm?: Vec3;
  readonly rotation_deg?: Vec3;
}

export interface HlodChunksToCompactSceneOptions {
  readonly partName?: string;
  readonly kind?: ModelKind;
}

function buildHlodFaceTable(faceSlotIds: Uint32Array): readonly Cms2FaceRecord[] {
  if (faceSlotIds.length === 0) return [];
  let maxSlot = 0;
  for (let i = 0; i < faceSlotIds.length; i += 1) {
    const slot = faceSlotIds[i] >>> 0;
    if (slot > maxSlot) maxSlot = slot;
  }
  if (maxSlot > 65_535) {
    throw new Error(`HLOD face slot ID ${maxSlot} exceeds dense face table limit`);
  }
  const faceTable = new Array<Cms2FaceRecord>(maxSlot + 1);
  for (let slot = 0; slot <= maxSlot; slot += 1) {
    faceTable[slot] = {
      face_id: `hlod_face_${slot}`,
      surface_type: "mesh",
      exact_interface: false,
      is_exact_analytic: false,
      plane_origin_mm: [0, 0, 0],
      plane_normal: [0, 0, 1],
      axis_origin_mm: [0, 0, 0],
      axis_dir: [0, 0, 1],
      radius_mm: 0,
      provenance_tags: [],
      ast_span: PREVIEW_SPAN,
      vertex_begin: 0,
      vertex_count: 0,
      index_begin: 0,
      index_count: 0,
    };
  }
  return faceTable;
}

/**
 * Builds a zero-copy `DecodedCompactScene` directly from `DecodedHlodChunk` typed arrays
 * without unpacking JS `number[]` arrays.
 */
export function hlodChunksToCompactScene(
  chunks: readonly DecodedHlodChunk[],
  instances: readonly HlodCompactSceneInstanceInput[],
  options: HlodChunksToCompactSceneOptions = {},
): DecodedCompactScene {
  const prototypes = new Array<DecodedPartPrototype>(chunks.length);
  const protoIndexById = new Map<number, number>();
  const emptyEdgeData = new Float32Array(0);
  const emptyEdgeWords = new Uint32Array(emptyEdgeData.buffer);
  const emptyEdgeBytes = new Uint8Array(emptyEdgeData.buffer);

  for (let p = 0; p < chunks.length; p += 1) {
    const chunk = chunks[p];
    const { anchorMm, positions, normals, faceSlotIds, indices } = chunk;
    if (
      positions.length !== faceSlotIds.length * 3 ||
      normals.length !== positions.length ||
      indices.length % 3 !== 0
    ) {
      throw new Error("Invalid HLOD mesh buffer lengths");
    }

    const vertexCount = faceSlotIds.length;
    const vertexBuffer = new ArrayBuffer(vertexCount * CMS2_VERTEX_STRIDE_BYTES);
    const vertexData = new Float32Array(vertexBuffer);
    const vertexWords = new Uint32Array(vertexBuffer);
    const vertexBytes = new Uint8Array(vertexBuffer);

    for (let v = 0; v < vertexCount; v += 1) {
      const src = v * 3;
      const dst = v * 8;
      vertexData[dst] = positions[src];
      vertexData[dst + 1] = positions[src + 1];
      vertexData[dst + 2] = positions[src + 2];
      vertexWords[dst + 3] = faceSlotIds[v] >>> 0;
      vertexData[dst + 4] = normals[src];
      vertexData[dst + 5] = normals[src + 1];
      vertexData[dst + 6] = normals[src + 2];
      vertexWords[dst + 7] = 0;
    }

    prototypes[p] = {
      part_name: `hlod_prototype_${chunk.prototypeId}`,
      anchor_mm: anchorMm,
      vertexCount,
      indexCount: indices.length,
      edgeSegmentCount: 0,
      vertexData,
      vertexWords,
      vertexBytes,
      indices,
      edgeData: emptyEdgeData,
      edgeWords: emptyEdgeWords,
      edgeBytes: emptyEdgeBytes,
      face_table: buildHlodFaceTable(faceSlotIds),
      edge_table: [],
    };
    if (!protoIndexById.has(chunk.prototypeId)) {
      protoIndexById.set(chunk.prototypeId, p);
    }
  }

  const normalizedInstances = new Array<Cms2SceneInstance>(instances.length);
  for (let i = 0; i < instances.length; i += 1) {
    const inst = instances[i];
    let prototypeIndex = inst.prototype_index;
    if (prototypeIndex === undefined && inst.prototypeId !== undefined) {
      prototypeIndex = protoIndexById.get(inst.prototypeId);
    }
    if (
      prototypeIndex === undefined ||
      !Number.isInteger(prototypeIndex) ||
      prototypeIndex < 0 ||
      prototypeIndex >= prototypes.length
    ) {
      throw new Error(`HLOD instance ${i} points at a missing prototype`);
    }
    normalizedInstances[i] = {
      prototype_index: prototypeIndex,
      component_id:
        inst.component_id !== undefined
          ? inst.component_id
          : inst.instance_id !== undefined
            ? String(inst.instance_id)
            : null,
      origin_mm: inst.origin_mm ?? [0, 0, 0],
      rotation_deg: inst.rotation_deg ?? [0, 0, 0],
    };
  }

  return {
    part_name: options.partName ?? prototypes[0]?.part_name ?? "hlod_scene",
    kind: options.kind ?? (normalizedInstances.length > 1 ? "assembly" : "part"),
    units: "mm",
    prototypes,
    instances: normalizedInstances,
  };
}

interface ProgressiveViewportOptions {
  readonly streamer: Pick<HlodChunkStreamer, "requestProgressiveMesh"> & Partial<Pick<HlodChunkStreamer, "prefetchVisibleChunks">>;
  readonly onSceneReady: (scene: HlodViewportScene, level: HlodLevel) => void;
  readonly onError?: (error: unknown) => void;
}

interface FocusInstanceOptions {
  readonly sessionId: string;
  readonly node: VirtualTreeNode;
  readonly chunkIdsByLevel: PrototypeHlodChunkIds;
  readonly cameraDistanceMm: number;
  readonly prefetchCandidates?: readonly HlodPrefetchCandidate[];
}

/** Publish each available level for the current focus and resolve with the requested scene. */
export function createProgressiveViewportController({ streamer, onSceneReady, onError }: ProgressiveViewportOptions) {
  let focusId = 0;
  return {
    async focusInstance({ sessionId, node, chunkIdsByLevel, cameraDistanceMm, prefetchCandidates }: FocusInstanceOptions): Promise<HlodViewportScene> {
      const currentFocusId = ++focusId;
      const { bbox_min_mm: min, bbox_max_mm: max } = node;
      const bboxDiagMm = Math.hypot(max[0] - min[0], max[1] - min[1], max[2] - min[2]);
      let lastReady: { chunk: DecodedHlodChunk; scene: HlodViewportScene } | undefined;
      try {
        const pending = streamer.requestProgressiveMesh(
          sessionId,
          chunkIdsByLevel,
          cameraDistanceMm,
          bboxDiagMm,
          (chunk) => {
            if (currentFocusId !== focusId) return;
            const scene = hlodChunkToSceneMesh(chunk, { node });
            lastReady = { chunk, scene };
            onSceneReady(scene, chunk.level);
          },
          node.prototype_id,
        );
        if (prefetchCandidates?.length && streamer.prefetchVisibleChunks) {
          // Start the focus request first and keep speculative failures out of its error path.
          void Promise.resolve().then(() => {
            if (currentFocusId === focusId) return streamer.prefetchVisibleChunks?.(sessionId, prefetchCandidates);
          }).catch(() => {});
        }
        const finalChunk = await pending;
        return lastReady?.chunk === finalChunk ? lastReady.scene : hlodChunkToSceneMesh(finalChunk, { node });
      } catch (error) {
        if (currentFocusId === focusId) onError?.(error);
        throw error;
      }
    },
  };
}
