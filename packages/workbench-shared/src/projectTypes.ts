import type {
  CacheStatus,
  CanonicalGraph,
  ProjectStorageKind,
} from "./graphIr.ts";

export interface ProjectInitResult {
  readonly status: "ok";
  readonly project_name: string;
  readonly path: string;
}

export interface ProjectInspectResult {
  readonly status: "ok";
  readonly project_name: string;
  readonly format_version: number;
  readonly ir_schema_version: number;
  readonly node_count: number;
  readonly parameter_count: number;
  readonly blob_count: number;
  readonly pmi_count: number;
  readonly bom_count: number;
  readonly drawing_count: number;
  readonly cache_status: CacheStatus;
  readonly storage: ProjectStorageKind;
  readonly active_branch?: string;
  readonly external_ref_count?: number;
  readonly node_brep_cache_count?: number;
  readonly bundled_ref_count?: number;
  readonly has_cadpack?: boolean;
  readonly blobs_verified?: boolean;
}

export interface ProjectPatchResult {
  readonly status: "ok";
  readonly patch_id: string;
  readonly path: string;
  readonly branch_name?: string;
  readonly oplog_seq?: number;
  readonly outputs_merkle?: string;
}

export interface ProjectEmitKclResult {
  readonly ok: true;
  readonly kcl: string;
}

export type ProjectBranchPurpose = "main" | "user" | "ai_candidate";
export type ProjectBranchStatus = "active" | "promoted" | "discarded" | "archived";

export interface ProjectBranchInfo {
  readonly branch_name: string;
  readonly head_seq: number;
  readonly base_branch?: string | null;
  readonly base_seq?: number | null;
  readonly purpose: ProjectBranchPurpose;
  readonly status: ProjectBranchStatus;
  readonly gate_score?: number | null;
  readonly is_active: boolean;
  readonly created_at_ms: number;
}

export type ProjectBranchCommand =
  | { readonly action: "list" }
  | {
      readonly action: "create";
      readonly branchName: string;
      readonly fromBranch?: string;
      readonly purpose?: "user" | "ai_candidate";
    }
  | {
      readonly action: "checkout";
      readonly branchName: string;
    }
  | {
      readonly action: "rollback";
      readonly toSeq: number;
    };

export type ProjectBranchResult =
  | {
      readonly status: "ok";
      readonly action: "list";
      readonly active_branch: string;
      readonly branches: readonly ProjectBranchInfo[];
    }
  | {
      readonly status: "ok";
      readonly action: "create";
      readonly branch: ProjectBranchInfo;
      readonly active_branch?: string;
    }
  | {
      readonly status: "ok";
      readonly action: "checkout";
      readonly active_branch: string;
      readonly node_count: number;
    }
  | {
      readonly status: "ok";
      readonly action: "rollback";
      readonly active_branch: string;
      readonly head_seq: number;
      readonly node_count: number;
    };

export interface SliceContextRequest {
  readonly focusNodes: readonly string[];
  readonly upstreamDepth?: number;
  readonly downstreamDepth?: number;
  readonly ensureValidClosure?: boolean;
}

export interface ProjectContextSliceResult {
  readonly status: "ok";
  readonly focus_nodes: readonly string[];
  readonly kept_node_count: number;
  readonly total_node_count: number;
  readonly graph: CanonicalGraph;
  readonly kcl: string;
}

export interface ProjectVacuumResult {
  readonly status: "ok";
  readonly bytes_before: number;
  readonly bytes_after: number;
  readonly reclaimed_bytes: number;
  readonly removed_blobs: number;
  readonly removed_node_caches: number;
  readonly pruned_oplog_entries: number;
}

export interface ProjectPackAndGoResult {
  readonly status: "ok";
  readonly output_path: string;
  readonly bundled_count: number;
  readonly locked_hashes: Readonly<Record<string, string>>;
}

/** Mesh detail stored in a `.cadpack` HLOD section. `hlod2` is the coarse first paint. */
export type HlodLevel = "hlod0" | "hlod1" | "hlod2";

export const HLOD_LEVELS: readonly HlodLevel[] = ["hlod0", "hlod1", "hlod2"];

/** Section directory names from the `.cadpack` layout. */
export const HLOD_SECTION_KIND: Readonly<Record<HlodLevel, string>> = {
  hlod0: "SEC_MESH_HLOD0",
  hlod1: "SEC_MESH_HLOD1",
  hlod2: "SEC_MESH_HLOD2",
};

/** Explicit prototype -> HLOD chunk ID mapping from CADPack VirtualTree / HLD1 directory. */
export interface PrototypeHlodChunkIds {
  readonly hlod0?: number;
  readonly hlod1?: number;
  readonly hlod2?: number;
}

export type PrototypeChunkMap = Readonly<Record<string, PrototypeHlodChunkIds>>;

/** One row of the virtual assembly tree. The full tree stays on the host. */
export interface VirtualTreeNode {
  readonly instance_id: number;
  readonly parent_id: number | null;
  readonly prototype_id: number;
  readonly name: string;
  readonly part_number: string;
  readonly bbox_min_mm: readonly [number, number, number];
  readonly bbox_max_mm: readonly [number, number, number];
  readonly frozen_lightweight: boolean;
  readonly origin_mm?: readonly [number, number, number];
  readonly rotation_deg?: readonly [number, number, number];
  readonly placeholder_envelope?: boolean;
  readonly placeholder_note?: string;
}

/** A window of tree rows. `total_count` is the whole tree, not this page. */
export interface TreePageSlice {
  readonly offset: number;
  readonly limit: number;
  readonly total_count: number;
  readonly prototype_chunks?: PrototypeChunkMap;
  readonly nodes: readonly VirtualTreeNode[];
}

/** HTTP or response-shape failure from a project bridge call. */
