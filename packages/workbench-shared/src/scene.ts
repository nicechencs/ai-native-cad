/**
 * L5 Frontend <-> L2 Compiler/Kernel Data Contracts
 * Strictly aligned with `schemas/scene-mesh.schema.json`,
 * `schemas/diagnostics.schema.json`, and `schemas/design-contract.schema.json`.
 */

export interface WorkspaceAssetFile {
  readonly name: string;
  readonly path: string;
  readonly sizeBytes: number;
  readonly format: "step" | "brep" | "iges" | "stl" | "3mf" | "obj" | "gltf";
  readonly expression: string;
  readonly source: string;
}

export interface WorkspaceAsset extends Omit<WorkspaceAssetFile, "format"> {
  readonly format: WorkspaceAssetFile["format"] | "cadpack";
  readonly sha256?: string;
  /** Open-shell preview expression (`allow_open_shell = true`) for reference mesh preview. */
  readonly previewExpression?: string;
  /** Standalone KCL wrapper using `previewExpression` for reference mesh preview. */
  readonly previewSource?: string;
}

export interface AssetInspectionSummary {
  readonly status?: string;
  readonly file?: string;
  readonly format?: string;
  readonly watertight?: boolean;
  readonly volume_mm3?: number;
  readonly [key: string]: unknown;
}

/** 1-based source location span matching Rust `cad-syntax` & `diagnostics.schema.json`. */
export interface SourceSpan {
  readonly start_line: number;
  readonly start_col: number;
  readonly end_line: number;
  readonly end_col: number;
  readonly byte_start?: number;
  readonly byte_end?: number;
}

export type SurfaceType =
  | "plane"
  | "cylinder"
  | "cone"
  | "sphere"
  | "torus"
  | "bspline"
  | "mesh";

export type CurveType =
  | "line"
  | "circle"
  | "arc"
  | "ellipse"
  | "bspline"
  | "polyline";

export type Vec3 = readonly [number, number, number];

export type ModelKind = "part" | "assembly";

export interface AssemblyComponentInfo {
  readonly component_id: string;
  readonly part_name: string;
  readonly instance_name?: string;
  readonly origin_mm?: Vec3;
  readonly rotation_deg?: Vec3;
  readonly volume_mm3?: number;
  readonly bbox_mm?: BoundingBox3D;
  readonly face_count?: number;
  readonly material?: string;
}

export interface FaceMesh {
  readonly face_id: string;
  readonly surface_type: SurfaceType | (string & {});
  /** Flattened XYZ vertex coordinates: [x0, y0, z0, x1, y1, z1, ...]. */
  readonly vertices: readonly number[] | Float64Array;
  /** Flattened XYZ vertex normals aligned 1:1 with `vertices`. */
  readonly normals: readonly number[] | Float64Array;
  /** Triangle vertex index buffer (3 indices per triangle). */
  readonly indices: readonly number[] | Uint32Array;
  /** Semantic provenance tags inherited across boolean and split ops. */
  readonly provenance_tags: readonly string[];
  readonly exact_interface?: boolean;
  readonly component_id?: string;
  readonly part_name?: string;
  readonly ast_span: SourceSpan;
}

export interface TopoEdge {
  readonly edge_id: string;
  readonly curve_type: CurveType | (string & {});
  /** Sampled 3D polyline points as flat [x0, y0, z0, ...] or [[x, y, z], ...]. */
  readonly polyline: readonly number[] | Float64Array | readonly Vec3[];
  readonly provenance_tags: readonly string[];
  readonly component_id?: string;
  readonly ast_span: SourceSpan;
}

/**
 * Bidirectional View-Update Synchronization Tiers:
 * - Tier 1: Direct literal / top-level parameter (solid blue handle, lossless in-place rewrite)
 * - Tier 2: Single-variable affine offset (dual-ring handle, choose offset constant vs upstream param)
 * - Tier 3: Coupled multi-variable expression (locked grey handle, Extract Parameter refactor)
 */
export type EditHandleTier = 1 | 2 | 3;

export interface Tier2AffineBinding {
  /** Arithmetic operator in `upstream (+ | -) offset`. */
  readonly operator: "+" | "-";
  readonly upstream_param: string;
  readonly upstream_value: number;
  readonly upstream_unit: string;
  /** Span covering the upstream parameter's literal value in source. */
  readonly upstream_span: SourceSpan;
  readonly offset_value: number;
  readonly offset_unit: string;
  /** Span covering the offset literal in the affine expression. */
  readonly offset_span: SourceSpan;
}

export interface Tier3CoupledBinding {
  /** Raw RHS expression text that cannot be blindly inverted. */
  readonly expression_text: string;
  /** Referenced upstream symbols inside the coupled expression. */
  readonly dependencies: readonly string[];
  /** Suggested top-level / local parameter identifier for Extract Parameter refactor. */
  readonly suggested_param_name: string;
  /** Span covering the full statement or RHS expression to be refactored. */
  readonly statement_span: SourceSpan;
  /** Span covering specifically the RHS expression to replace with the extracted identifier. */
  readonly rhs_span: SourceSpan;
}

export interface EditHandle {
  readonly handle_id: string;
  readonly param_name: string;
  readonly tier: EditHandleTier;
  readonly current_value: number;
  readonly unit: string;
  readonly ast_span: SourceSpan;
  /** Optional schema & UI metadata for 3D gizmo placement and bounds. */
  readonly label?: string;
  readonly min_value?: number;
  readonly max_value?: number;
  readonly anchor_point?: Vec3;
  readonly drag_axis?: Vec3;
  readonly upstream_param?: string;
  readonly offset_value?: number;
  readonly expression?: string;
  readonly component_id?: string;
  readonly tier2_binding?: Tier2AffineBinding;
  readonly tier3_binding?: Tier3CoupledBinding;
}

export interface HoleOffsetHandle {
  readonly face_id: string;
  readonly radius_mm: number;
  /** Selector suffix to append to the binding for the current solid. */
  readonly selector: string;
  /** UTF-8 byte offsets from the start of `return` to the exclusive end of its expression. */
  readonly return_start: number;
  readonly expression_end: number;
}

/** PMI wire types from cad-ir. Optional keys have Rust deserialization defaults. */
export type ToleranceSpec =
  | { readonly kind: "none" }
  | { readonly kind: "symmetric"; readonly plus_minus_mm: number }
  | { readonly kind: "limits"; readonly upper_mm: number; readonly lower_mm: number }
  | { readonly kind: "iso_fit"; readonly code: string; readonly upper_mm?: number | null; readonly lower_mm?: number | null }
  | { readonly kind: "reference" };

export type GdtCharacteristic =
  | "straightness" | "flatness" | "circularity" | "cylindricity"
  | "profile_of_line" | "profile_of_surface" | "parallelism" | "perpendicularity"
  | "angularity" | "position" | "concentricity" | "symmetry" | "circular_runout" | "total_runout";

export type MaterialModifier = "rfs" | "mmc" | "lmc";

export interface DatumRefSpec {
  readonly label: string;
  readonly modifier?: MaterialModifier | null;
}

export type RoughnessProcess = "any" | "machined" | "unmachined";

export interface RoughnessSpec {
  readonly process?: RoughnessProcess;
  readonly parameter: string;
  readonly value_um?: number | null;
  readonly extra_note?: string | null;
}

export type WeldType = "fillet" | "v_groove" | "bevel_groove" | "double_v_groove" | "plug" | "spot" | "seam";

export interface WeldSpec {
  readonly weld_type: WeldType;
  readonly leg_size_mm?: number | null;
  readonly pitch_mm?: number | null;
  readonly angle_deg?: number | null;
  readonly root_gap_mm?: number | null;
  readonly arrow_side?: boolean;
  readonly both_sides?: boolean;
  readonly all_around?: boolean;
  readonly field_weld?: boolean;
  readonly tail_note?: string | null;
}

export type PmiDimKind = "linear" | "diameter" | "radius" | "angle" | "chamfer" | "thread" | "taper" | "hole_callout";

// cad-topo uses externally tagged enums with PascalCase variant names.
type TopoEntityKind = "Face" | "Edge" | "Vertex";
type TopoSurfaceClass = "Plane" | "Cylinder" | "Cone" | "Sphere" | "Torus" | "BSpline" | "SubD" | "Other";
type TopoCurveClass = "Line" | "Circle" | "Ellipse" | "BSpline" | "Other";
type TopoAxisDirection = "PosX" | "NegX" | "PosY" | "NegY" | "PosZ" | "NegZ" | { readonly Custom: Vec3 };
type TopoFilter =
  | { readonly Surface: TopoSurfaceClass }
  | { readonly Curve: TopoCurveClass }
  | { readonly Normal: { readonly dir: TopoAxisDirection; readonly angle_tol_deg: number } }
  | { readonly Tagged: string }
  | { readonly WithinBBox: { readonly min_mm: Vec3; readonly max_mm: Vec3 } };
type TopoTieBreaker =
  | { readonly MaxByCoord: "X" | "Y" | "Z" }
  | { readonly MinByCoord: "X" | "Y" | "Z" }
  | "MaxByRadius" | "MinByRadius" | "MaxByAreaOrLength" | "MinByAreaOrLength"
  | { readonly NearestTo: Vec3 };
type TopoEvolutionOp =
  | "Created" | "Survived" | "Trimmed" | "Deleted"
  | { readonly Split: { readonly part_index: number } }
  | { readonly Merged: { readonly sources: readonly string[] } };

export type PmiTopoRef =
  | { readonly Query: {
      readonly entity_kind: TopoEntityKind;
      readonly filters: readonly TopoFilter[];
      readonly tie_breakers: readonly TopoTieBreaker[];
      readonly require_unique: boolean;
    } }
  | { readonly Lineage: {
      readonly ref_id: string;
      readonly creator_node_id: string;
      readonly local_output_slot: string;
      readonly evolution_chain: readonly {
        readonly step_node_id: string;
        readonly op: TopoEvolutionOp;
        readonly note?: string | null;
      }[];
      readonly fingerprint: {
        readonly entity_kind: TopoEntityKind;
        readonly surface_class?: TopoSurfaceClass | null;
        readonly curve_class?: TopoCurveClass | null;
        readonly centroid_mm: Vec3;
        readonly normal_or_axis?: Vec3 | null;
        readonly area_or_length_mm: number;
        readonly radius_mm?: number | null;
        readonly min_curvature?: number | null;
        readonly max_curvature?: number | null;
        readonly adjacent_signature: readonly TopoSurfaceClass[];
      };
      readonly provenance_tags: readonly string[];
    } };

export interface PmiAnchor3D {
  readonly topo_ref?: PmiTopoRef | null;
  readonly target_tags?: readonly string[];
  readonly component_id?: string | null;
  readonly point_mm?: Vec3;
  readonly secondary_point_mm?: Vec3 | null;
  readonly normal?: Vec3;
  readonly display_plane_x?: Vec3;
  readonly display_plane_y?: Vec3;
  readonly text_offset_mm?: Vec3;
}

export type PmiPayload =
  | {
      readonly kind: "dimension";
      readonly dim_kind: PmiDimKind;
      readonly nominal: number;
      readonly unit: string;
      readonly prefix?: string | null;
      readonly suffix?: string | null;
      readonly tolerance?: ToleranceSpec;
      readonly display_text?: string | null;
    }
  | { readonly kind: "datum"; readonly label: string; readonly flatness_mm?: number | null }
  | {
      readonly kind: "gdt";
      readonly characteristic: GdtCharacteristic;
      readonly diameter_zone?: boolean;
      readonly tolerance_mm: number;
      readonly modifier?: MaterialModifier | null;
      readonly datums?: readonly DatumRefSpec[];
    }
  | ({ readonly kind: "roughness" } & RoughnessSpec)
  | ({ readonly kind: "weld" } & WeldSpec)
  | { readonly kind: "balloon"; readonly item_number: number; readonly part_name?: string | null }
  | { readonly kind: "note"; readonly text: string };

export interface PmiAnnotation3D {
  readonly id: string;
  readonly view_capture?: string | null;
  readonly anchor?: PmiAnchor3D;
  readonly payload: PmiPayload;
}

export interface DatumFrameOverlay {
  readonly node_id: string;
  readonly name: string;
  readonly origin_mm: Vec3;
  readonly x_axis: Vec3;
  readonly y_axis: Vec3;
  readonly z_axis: Vec3;
}

export interface DatumPlaneOverlay {
  readonly node_id: string;
  readonly name: string;
  readonly origin_mm: Vec3;
  readonly x_axis: Vec3;
  readonly y_axis: Vec3;
  readonly normal: Vec3;
  readonly half_extent_mm: number;
}

export interface DatumPointOverlay {
  readonly node_id: string;
  readonly name: string;
  readonly position_mm: Vec3;
}

export interface Curve3DOverlay {
  readonly node_id: string;
  readonly name: string;
  readonly closed: boolean;
  readonly points_mm: readonly Vec3[];
  readonly start_tangent: Vec3;
  readonly arc_length_mm: number;
}

export interface DatumOverlay3D {
  readonly frames: readonly DatumFrameOverlay[];
  readonly planes: readonly DatumPlaneOverlay[];
  readonly points: readonly DatumPointOverlay[];
  readonly curves: readonly Curve3DOverlay[];
}

export interface SceneMeshPayload {
  readonly format_version: "0.1";
  readonly part_name: string;
  readonly kind?: ModelKind;
  readonly units: "mm" | "m" | "in";
  readonly components?: readonly AssemblyComponentInfo[];
  readonly faces: readonly FaceMesh[];
  readonly edges: readonly TopoEdge[];
  readonly topo_node_ids?: Readonly<Record<string, string>>;
  readonly edit_handles: readonly EditHandle[];
  readonly hole_offsets?: readonly HoleOffsetHandle[];
  readonly pmi_annotations?: readonly PmiAnnotation3D[];
  readonly datum_overlay?: DatumOverlay3D;
}

export type DiagnosticSeverity = "error" | "warning" | "info";

export interface CompilerDiagnostic {
  readonly code: string;
  readonly severity: DiagnosticSeverity;
  readonly message: string;
  readonly message_key?: string;
  readonly message_args?: Readonly<Record<string, string>>;
  readonly hint?: string;
  readonly rule_layer?: "L0" | "L1" | "L2" | "L3" | "L4";
  readonly span: SourceSpan;
}

export interface BoundingBox3D {
  readonly min: Vec3;
  readonly max: Vec3;
}

export interface GeometryMetrics {
  readonly watertight: boolean;
  readonly volume_mm3: number;
  readonly surface_area_mm2?: number;
  readonly bbox_mm: BoundingBox3D;
  readonly face_count: number;
  readonly edge_count: number;
  readonly open_edge_count?: number;
  readonly compile_time_ms?: number;
  readonly kernel_backend?: string;
  readonly kernel_authoritative?: boolean;
  readonly kernel_fallback_reason?: string;
}

export interface DiagnosticsReport {
  readonly status: "ok" | "error";
  readonly file: string;
  readonly part_name?: string;
  readonly kind?: ModelKind;
  readonly components?: readonly AssemblyComponentInfo[];
  readonly diagnostics: readonly CompilerDiagnostic[];
  readonly metrics: GeometryMetrics;
}

export interface KeepOutZone {
  readonly zone_id: string;
  readonly kind: "box" | "cylinder" | "sphere";
  readonly origin_mm?: Vec3;
  readonly diameter_mm?: number;
  readonly height_mm?: number;
  readonly size_mm?: Vec3;
  readonly description?: string;
}

export interface DesignInterfaceSpec {
  readonly interface_id: string;
  readonly kind:
    | "bore"
    | "shaft_seat"
    | "mounting_face"
    | "bolt_pattern"
    | "counterbore_pattern"
    | "slot"
    | "datum";
  readonly diameter_mm?: number;
  readonly tolerance?: string;
  readonly roughness?: string;
  readonly preserve_exact_brep?: boolean;
  readonly notes?: string;
}

export interface DesignLoadSpec {
  readonly load_id: string;
  readonly kind: "force" | "torque" | "pressure" | "fixed_support";
  readonly target_interface?: string;
  readonly magnitude?: number;
  readonly unit?: "N" | "kN" | "N*m" | "MPa";
  readonly vector?: Vec3;
  readonly min_safety_factor?: number;
}

export interface DesignContract {
  readonly contract_version?: string;
  readonly part_name: string;
  readonly summary?: string;
  readonly units:
    | "mm"
    | "m"
    | "in"
    | { readonly length: "mm" | "m" | "in"; readonly angle?: "deg" | "rad"; readonly force?: "N" | "kN" };
  readonly material:
    | string
    | {
        readonly name: string;
        readonly yield_strength_mpa?: number;
        readonly elastic_modulus_gpa?: number;
        readonly density_g_cm3?: number;
      };
  readonly manufacturing_method: string;
  readonly keep_in_bbox_mm: BoundingBox3D;
  readonly keep_out_zones: readonly KeepOutZone[];
  readonly interfaces: readonly DesignInterfaceSpec[];
  readonly loads: readonly DesignLoadSpec[];
}

export interface MaterialPreset {
  readonly id: string;
  readonly name: string;
  readonly display_names?: Readonly<Record<string, string>>;
  readonly standard_equivalents?: Readonly<Record<string, string>>;
  readonly aliases?: readonly string[];
  readonly density_g_cm3: number;
  readonly yield_strength_mpa: number;
  readonly machinability_index: number;
}

export interface LspCompletionItem {
  readonly label: string;
  readonly kind: "operator" | "namespace" | "variable" | "keyword" | "type";
  readonly detail: string;
  readonly insert_text: string;
}

export interface LspHoverInfo {
  readonly symbol: string;
  readonly dimension_type: string;
  readonly summary: string;
  readonly span?: SourceSpan;
}

export interface LspQueryResponse {
  readonly backend: "cad-cli-lsp" | "builtin-analyzer";
  readonly completions: readonly LspCompletionItem[];
  readonly hover: LspHoverInfo | null;
}

export interface SectionCutState {
  readonly enabled: boolean;
  readonly axis: "X" | "Y" | "Z";
  /** Normalized depth ratio in [0, 1] across the active bounding box axis. */
  readonly ratio: number;
  /** Flip which half-space is kept by the clipping plane. */
  readonly flip?: boolean;
}

export type SelectionTarget =
  | { readonly kind: "face"; readonly face: FaceMesh }
  | { readonly kind: "edge"; readonly edge: TopoEdge }
  | null;

export type AiProvider = "auto" | "template" | "openai" | "gemini";

export type AiPresetId =
  | "openai"
  | "gemini"
  | "deepseek"
  | "openrouter"
  | "ollama"
  | "custom"
  | "template";

export type AiGenerateMode = "generate" | "edit";

export type AiLlmConfig = {
  provider: AiProvider;
  model?: string;
  base_url?: string;
  api_key?: string;
  readonly profile_id?: string;
  readonly enable_vlm?: boolean;
  readonly few_shot_k?: number;
};

export interface AiReferenceImagePayload {
  readonly name?: string;
  readonly mimeType: "image/png" | "image/jpeg" | "image/webp" | "application/pdf";
  readonly dataBase64: string;
}

export interface AiReferenceImageAttachment extends AiReferenceImagePayload {
  readonly id: string;
  readonly previewUrl: string;
  readonly sizeBytes: number;
}

export type AiRequestOptions = {
  mode: AiGenerateMode;
  llm: AiLlmConfig;
  readonly locale?: string;
  readonly selectedTopoRefs?: readonly string[];
  readonly selectedNodeIds?: readonly string[];
  readonly referenceImages?: readonly AiReferenceImagePayload[];
};

export type AiConfigStatus = {
  default_provider: string;
  has_openai_key: boolean;
  has_gemini_key: boolean;
  openai_base_url?: string;
  openai_model?: string;
  gemini_model?: string;
};

export interface AiProfile {
  readonly id: string;
  readonly name: string;
  readonly preset: AiPresetId;
  readonly provider: AiProvider;
  readonly model: string;
  readonly baseUrl: string;
  readonly hasApiKey: boolean;
  readonly apiKeyMask: string;
  /** Used only in browser-local fallback mode when no backend profile store is reachable. */
  readonly localApiKey?: string;
  readonly enableVlm: boolean;
  readonly fewShotK: number;
  readonly updatedAt?: string;
}

export interface AiProfileDraftInput {
  readonly id: string;
  readonly name: string;
  readonly preset: AiPresetId;
  readonly provider: AiProvider;
  readonly model: string;
  readonly baseUrl: string;
  readonly apiKey?: string;
  readonly clearApiKey?: boolean;
  readonly enableVlm: boolean;
  readonly fewShotK: number;
}

export interface AiProfilesResponse {
  readonly storage: "server-file" | "browser-local";
  readonly activeProfileId: string | null;
  readonly profiles: readonly AiProfile[];
  readonly envStatus?: AiConfigStatus | null;
}

export interface AiTestConnectionPayload {
  readonly profileId?: string;
  readonly provider: AiProvider;
  readonly model?: string;
  readonly baseUrl?: string;
  readonly apiKey?: string;
  readonly clearApiKey?: boolean;
}

export interface AiTestConnectionResult {
  readonly ok: boolean;
  readonly provider: string;
  readonly model?: string;
  readonly status?: number;
  readonly latencyMs?: number;
  readonly message: string;
}

export interface AiProgressStep {
  readonly stage: string;
  readonly message: string;
  readonly iteration?: number;
  readonly max_iters?: number;
  readonly passed?: boolean;
  readonly timestamp?: number;
}

export interface AiRunFeedback {
  readonly status: "success" | "error";
  readonly message: string;
  readonly detail?: string;
  readonly vlmEnabled?: boolean;
  readonly retrievedExamples?: readonly string[];
  readonly contractRepairAttempts?: number;
  readonly durationMs?: number;
  readonly beforeSource?: string;
  readonly afterSource?: string;
  readonly beforeMetrics?: GeometryMetrics;
  readonly afterMetrics?: GeometryMetrics;
}
