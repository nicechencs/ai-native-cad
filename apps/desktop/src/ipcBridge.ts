import type {
  AiConfigStatus,
  AiLlmConfig,
  AiProfileDraftInput,
  AiProfilesResponse,
  AiProgressStep,
  AiTestConnectionPayload,
  AiTestConnectionResult,
  AssetInspectionSummary,
  BoundingBox3D,
  CompilerDiagnostic,
  DiagnosticsReport,
  LspQueryResponse,
  SceneMeshPayload,
  Vec3,
  WorkspaceAssetFile as WorkspaceAsset,
} from "../../../packages/workbench-shared/src/scene.ts";
import type {
  CacheStatus,
  CanonicalGraph,
  GraphPatch,
  ProjectStorageKind,
} from "../../../packages/workbench-shared/src/graphIr.ts";
import type {
  AutoDimDetailLevel,
  AutoDimOmittedItemDto,
  AutoDimReportDto,
  AutoDimSectionSuggestionDto,
  AutoDimStyle,
  AutoDraftDrawingDimensionMeta,
  AutoDraftDrawingRequest as SharedAutoDraftDrawingRequest,
  AutoDraftDrawingResult,
  DimLayoutLock,
  DimOriginKind,
  HlodLevel,
  ProjectBranchInfo,
  ProjectContainerHistory,
  ProjectExpectedRevision,
  ProjectInitResult,
  ProjectPatchResult,
  ProjectPreviewRevisions,
  PrototypeChunkMap,
  PrototypeHlodChunkIds,
  RefreshDrawingReportDto,
  TreePageSlice,
  VirtualTreeNode,
} from "../../../packages/workbench-shared/src/projectTypes.ts";
export type {
  AutoDimDetailLevel,
  AutoDimOmittedItemDto,
  AutoDimReportDto,
  AutoDimSectionSuggestionDto,
  AutoDimStyle,
  AutoDraftDrawingDimensionMeta,
  AutoDraftDrawingResult,
  DimLayoutLock,
  DimOriginKind,
  RefreshDrawingReportDto,
};
import {
  HLOD_LEVELS,
  HLOD_SECTION_KIND,
} from "../../../packages/workbench-shared/src/projectTypes.ts";
import {
  createLazyCms2SceneMesh,
  type Cms2ArtifactMetadata,
  type DecodedCompactScene,
} from "../../../packages/workbench-shared/src/cms2Decoder.ts";
import { decodeCms2EnvelopeAny } from "../../../packages/workbench-shared/src/cms2V2Delta.ts";
import {
  isValidAppUpdaterInfo,
  isValidClearLocalLogsResult,
  isValidExportBundleResult,
  isValidExportSummaryResult,
  isValidLocalLogStats,
  isValidPrivacySettingsState,
  isValidTelemetryFlushResult,
  isValidTelemetrySamplePreview,
  type ActiveRhythm,
  type AiMcpHabits,
  type ArchKind,
  type ClearLocalLogsResult,
  type CommandHabits,
  type CpuCoresBucket,
  type DiagnosticCounts,
  type EffectivePrivacyState,
  type EnvironmentInfo,
  type ExportBundleResult,
  type ExportSummaryResult,
  type GpuBackendKind,
  type HardwareOcctReport,
  type InteropHabits,
  type LocalLogFileEntry,
  type LocalLogStats,
  type ModelScaleBucket,
  type OsKind,
  type PreferencesSnapshot,
  type PrivacySettingsPatch,
  type PrivacySettingsState,
  type RuntimeCode,
  type RuntimeLogLevel,
  type SessionDurationBucket,
  type SessionRollup,
  type SessionRollupPayload,
  type TelemetryFlushResult,
  type TelemetryRollupEnvelope,
  type TelemetryRunMode,
  type TelemetrySamplePreview,
  type TelemetrySettings,
  type UiLogRecord,
  type UsageSummaryDocument,
} from "../../../packages/workbench-shared/src/telemetry.ts";
import type { I18nEngine, SupportedLocale } from "../../../packages/workbench-shared/src/i18n/index.ts";

type TranslateDesktop = (key: string, params?: Parameters<I18nEngine["t"]>[1], locale?: SupportedLocale) => string;

let translateDesktop: TranslateDesktop = (key) => key;

// The application supplies its catalog without making the desktop host depend on Studio.
export function configureDesktopIpcI18n(translate: TranslateDesktop): void {
  translateDesktop = translate;
}

interface DesktopFileFilter {
  readonly name: string;
  readonly extensions: string[];
}

export function buildDesktopFileFilters(locale: SupportedLocale) {
  const filter = (format: string, ...extensions: string[]): DesktopFileFilter => ({
    name: translateDesktop(`desktop.fileFilter.${format}`, undefined, locale),
    extensions,
  });
  return {
    step: filter("step", "step", "stp"),
    dxf: filter("dxf", "dxf"),
    svg: filter("svg", "svg"),
    pdf: filter("pdf", "pdf"),
    threeMf: filter("threeMf", "3mf"),
    project: filter("project", "aicad"),
    kcl: filter("kcl", "kcl"),
  };
}

export { createLazyCms2SceneMesh, HLOD_LEVELS, HLOD_SECTION_KIND };
export type {
  ActiveRhythm,
  AiMcpHabits,
  ArchKind,
  ClearLocalLogsResult,
  CommandHabits,
  CpuCoresBucket,
  DiagnosticCounts,
  EffectivePrivacyState,
  EnvironmentInfo,
  ExportBundleResult,
  ExportSummaryResult,
  GpuBackendKind,
  HardwareOcctReport,
  HlodLevel,
  InteropHabits,
  LocalLogFileEntry,
  LocalLogStats,
  ModelScaleBucket,
  OsKind,
  PreferencesSnapshot,
  PrivacySettingsPatch,
  PrivacySettingsState,
  PrototypeChunkMap,
  PrototypeHlodChunkIds,
  RuntimeCode,
  RuntimeLogLevel,
  SessionDurationBucket,
  SessionRollup,
  SessionRollupPayload,
  TelemetryFlushResult,
  TelemetryRollupEnvelope,
  TelemetryRunMode,
  TelemetrySamplePreview,
  TelemetrySettings,
  TreePageSlice,
  UiLogRecord,
  UsageSummaryDocument,
  VirtualTreeNode,
  WorkspaceAsset,
};

export interface EngineStatus {
  readonly runtime: "tauri-v2" | "browser-standalone";
  readonly engine_version: string;
  readonly occt_available: boolean;
  readonly wgpu_backend: string;
  readonly offline_ready: boolean;
  readonly kernel_backend?: string;
  readonly kernel_authoritative?: boolean;
  readonly fallback_reason?: string;
}

export interface CompileKclRequest {
  readonly file_name: string;
  readonly source: string;
  /** Optional identifier for a workspace already authorized by the native host. */
  readonly workspace_root?: string;
  readonly component_id?: string;
}

interface WorkspaceIpcRequest {
  /** Optional identifier for a workspace already authorized by the native host. */
  readonly workspaceRoot?: string;
  readonly traceId?: string;
}

export interface VerifyKclDocumentRequest extends WorkspaceIpcRequest {
  readonly source: string;
}

type VerificationVerdict = "PASS" | "FAIL" | "UNKNOWN";
type VerificationLayer =
  | "L0_structure_units"
  | "L1_geometry_topology"
  | "L2_interfaces_constraints"
  | "L3_manufacturability_physics"
  | "L4_interop_roundtrip";

export interface VerifyKclDocumentResult {
  readonly graph: CanonicalGraph;
  readonly report: {
    readonly schema_version: number;
    readonly overall_status: VerificationVerdict;
    readonly kernel_identity: { readonly provider: string; readonly version: string; readonly authoritative: boolean };
    readonly layers: Readonly<Record<VerificationLayer, VerificationVerdict>>;
    readonly checks: readonly {
      readonly code: string;
      readonly layer: VerificationLayer;
      readonly status: VerificationVerdict;
      readonly message: string;
      readonly evidence: Readonly<Record<string, unknown>>;
    }[];
    readonly summary?: string | null;
  };
}

export interface InspectWorkspaceAssetRequest extends WorkspaceIpcRequest {
  readonly path: string;
  readonly sourceUnit?: "mm" | "cm" | "m" | "in" | "ft" | "um";
  readonly heal?: boolean;
  readonly sewingTol?: number;
  readonly detailed?: boolean;
}

export interface InspectWorkspaceAssetResult extends AssetInspectionSummary {
  readonly status: "ok" | "error";
  readonly file: string;
  readonly format: string;
  readonly sha256?: string;
  readonly unit_detected?: string;
  readonly bbox_mm?: BoundingBox3D;
  readonly components?: readonly {
    readonly component_id: string;
    readonly part_name: string;
    readonly bbox_mm: BoundingBox3D;
  }[];
  readonly datum_planes?: readonly {
    readonly id: string;
    readonly normal: Vec3;
    readonly origin_mm: Vec3;
    readonly area_mm2: number;
  }[];
  readonly diagnostics?: readonly CompilerDiagnostic[];
  /** Present for CADPack files, instead of geometry metrics. */
  readonly size_bytes?: number;
  readonly chunk_count?: number;
  readonly chunks?: readonly {
    readonly id: number;
    readonly kind: number;
    readonly offset: number;
    readonly length: number;
  }[];
}

export interface AnalyzeKclLspRequest extends WorkspaceIpcRequest {
  readonly fileName?: string;
  readonly source: string;
  /** One-based cursor position; omitted coordinates default to 1. */
  readonly line?: number;
  readonly col?: number;
  readonly locale?: string;
}

interface LspPosition {
  readonly line: number;
  readonly character: number;
}

interface LspRange {
  readonly start: LspPosition;
  readonly end: LspPosition;
}

interface LspDocumentSymbol {
  readonly name: string;
  readonly detail: string | null;
  readonly kind: number;
  readonly range: LspRange;
  readonly selection_range: LspRange;
  readonly children: readonly LspDocumentSymbol[];
}

export interface AnalyzeKclLspResult extends Omit<LspQueryResponse, "backend"> {
  readonly backend: "cad-lsp";
  readonly file: string;
  readonly status: "ok" | "error";
  readonly variables: LspQueryResponse["completions"];
  readonly symbols: readonly LspDocumentSymbol[];
  readonly diagnostics: readonly {
    readonly range: LspRange;
    readonly severity: number;
    readonly code: string;
    readonly source: string;
    readonly message: string;
  }[];
}

export interface CompileGraphIrRequest extends WorkspaceIpcRequest {
  readonly fileName: string;
  readonly graph: CanonicalGraph;
  readonly componentId?: string;
}

export interface BuildArtifactResponse {
  readonly diagnostics: DiagnosticsReport;
  readonly scene_mesh: SceneMeshPayload;
  readonly elapsed_ms: number;
}

export interface BuildArtifactCms2Response extends BuildArtifactResponse {
  readonly compact_scene: DecodedCompactScene;
  readonly trace_id?: string;
}

type GraphArtifactMetadata = Cms2ArtifactMetadata & {
  readonly kcl: string;
  readonly graph: CanonicalGraph;
};

export interface CompileGraphIrResult extends BuildArtifactCms2Response, Pick<GraphArtifactMetadata, "kcl" | "graph"> {}

export class Cms2IpcUnavailableError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "Cms2IpcUnavailableError";
  }
}

export type PdfFontMode = "embed_subset" | "reference_only" | "outline_paths";
export type DrawingStandardId = "gbt" | "din_iso" | "jis" | "asme";

export interface AutoDraftDrawingSheetRequest extends SharedAutoDraftDrawingRequest {
  readonly drawingStandard?: string;
  readonly projection?: string;
  readonly locale?: string;
  readonly pdfFontMode?: PdfFontMode;
}

export type AutoDraftDrawingRequest = AutoDraftDrawingSheetRequest;

export interface ExportRequest {
  readonly file_name: string;
  readonly source: string;
  /** Optional identifier for a workspace already authorized by the native host. */
  readonly workspace_root?: string;
  readonly out_path: string;
  readonly component_id?: string;
  readonly include_pmi?: boolean;
  readonly views?: readonly string[];
  /** Workbench trace id. Required for desktop export cancellation to name one publication. */
  readonly trace_id?: string;
  readonly allow_non_authoritative_preview?: boolean;
  readonly drawing_standard?: string;
  readonly pdf_font_mode?: PdfFontMode;
  readonly locale?: string;
  readonly drawing_json?: string;
  readonly drawingJson?: string;
}

export type ExportDrawingPdfRequest = ExportRequest;

export interface ExportResult {
  readonly format: "STEP_AP242" | "DXF" | "DRAWING_SVG" | "DRAWING_PDF" | "3MF" | "IGES" | "URDF" | "USDA" | "SCENE_MESH_JSON";
  readonly out_path: string;
  readonly trace_id?: string;
  readonly bytes_written: number;
  readonly pmi_entity_count: number;
  readonly message: string;
  readonly authoritative?: boolean;
  readonly kernel_backend?: string;
}

export interface RegisterWorkspaceAssetHandleRequest {
  readonly relative_path: string;
  readonly workspace_root?: string;
  readonly trace_id?: string;
}

export interface WorkspaceAssetHandle {
  readonly name: string;
  readonly path: string;
  readonly sizeBytes: number;
  readonly format: "step" | "brep" | "iges" | "stl" | "3mf" | "obj" | "gltf" | "cadpack";
  readonly sha256: string;
  readonly expression: string;
  readonly source: string;
}

export interface InitAicadProjectIpcRequest {
  readonly project_path: string;
  readonly project_name: string;
  readonly format?: ProjectStorageKind;
  readonly workspace_root?: string;
}

export interface InspectAicadProjectIpcRequest {
  readonly project_path: string;
  readonly workspace_root?: string;
}

export interface DesktopProjectSummary {
  readonly status: "ok";
  readonly project_name: string;
  readonly format_version: number;
  readonly ir_schema_version: number;
  readonly active_branch: string;
  readonly node_count: number;
  readonly parameter_count: number;
  readonly blob_count: number;
  readonly external_ref_count: number;
  readonly pmi_count: number;
  readonly bom_count: number;
  readonly drawing_count: number;
  readonly node_brep_cache_count: number;
  readonly bundled_ref_count: number;
  readonly cache_status: CacheStatus;
  readonly storage: ProjectStorageKind;
  readonly blobs_verified: boolean;
}

export interface ApplyAicadPatchIpcRequest {
  readonly project_path: string;
  readonly patch: GraphPatch;
  readonly branch?: string;
  readonly workspace_root?: string;
}

export interface EmitAicadKclIpcRequest {
  readonly project_path: string;
  readonly workspace_root?: string;
}

export interface OpenAicadDocumentIpcRequest {
  readonly project_path: string;
  readonly workspace_root?: string;
}

export interface PendingOpenProject {
  readonly path: string;
  readonly source: string;
}

export interface DisplayEnvironmentInfo {
  readonly interactive: boolean;
  readonly session_label: string;
  readonly warning: string | null;
}

export const DESKTOP_OPEN_PROJECT_EVENT = "desktop://open-project";
export const DESKTOP_FILE_DRAG_STATE_EVENT = "aicad://file-drag-state";
export const DESKTOP_FILE_DROP_EVENT = "aicad://file-drop";

export interface DesktopDroppedFileInfo {
  readonly name: string;
  readonly supported: boolean;
}

export interface DesktopFileDragStateEvent {
  readonly phase: "enter" | "leave";
  readonly files: readonly DesktopDroppedFileInfo[];
  readonly aicad_count: number;
  readonly total_count: number;
}

export interface DesktopFileDropEvent {
  readonly drop_id: string | null;
  readonly files: readonly DesktopDroppedFileInfo[];
  readonly aicad_count: number;
  readonly total_count: number;
  readonly primary_aicad_name: string | null;
}

export interface ImportAicadDocumentIpcRequest {
  readonly file_name: string;
  readonly contents_base64: string;
  readonly workspace_root?: string;
}

export interface ImportDroppedAicadDocumentIpcRequest {
  readonly drop_id: string;
  readonly workspace_root?: string;
  readonly trace_id?: string;
}

export type DocumentKindIpc = "part" | "assembly";

interface DocumentRevisionIpcRequest extends ProjectExpectedRevision {
  /** Legacy alias for expected_branch. */
  readonly branch?: string;
}

function documentRevisionWire<T extends DocumentRevisionIpcRequest>(request: T) {
  const { branch, ...wire } = request;
  if (branch === undefined) return wire;
  if (request.expected_branch !== undefined && request.expected_branch !== branch) {
    throw new Error(`E409_REVISION_CONFLICT: ${translateDesktop("desktop.error.revisionBranchMismatch")}`);
  }
  return { ...wire, expected_branch: branch };
}

export interface SaveAicadDocumentIpcRequest extends DocumentRevisionIpcRequest {
  readonly project_path: string;
  readonly project_name: string;
  readonly source: string;
  readonly graph?: CanonicalGraph;
  readonly document_kind?: DocumentKindIpc;
  readonly workspace_root?: string;
  readonly trace_id?: string;
  readonly request_id?: string;
  readonly document_id?: string;
  readonly client_revision?: number;
}

export interface CancelActiveExportsRequest {
  readonly trace_id?: string | null;
}

export type AicadContainerHistoryIpc = ProjectContainerHistory;

export interface OpenAicadDocumentResult {
  readonly status: "ok";
  readonly project_path: string;
  readonly project_name: string;
  readonly document_kind?: DocumentKindIpc;
  readonly source: string;
  readonly graph: CanonicalGraph;
  readonly history?: AicadContainerHistoryIpc;
  readonly document_id?: string;
  readonly saved_revision?: number;
  readonly source_hash?: string;
}

export interface SaveAicadDocumentResult {
  readonly status: "ok";
  readonly project_path: string;
  readonly project_name: string;
  readonly document_kind?: DocumentKindIpc;
  readonly source?: string;
  readonly graph?: CanonicalGraph;
  readonly history?: AicadContainerHistoryIpc;
  readonly document_id?: string;
  readonly saved_revision?: number;
  readonly source_hash?: string;
  readonly request_id?: string;
  readonly client_revision?: number;
}

export interface UndoAicadContainerIpcRequest extends DocumentRevisionIpcRequest {
  readonly project_path: string;
  readonly workspace_root?: string;
}

export interface UndoAicadContainerResult {
  readonly status: "ok";
  readonly project_path: string;
  readonly project_name: string;
  readonly document_kind?: DocumentKindIpc;
  readonly source: string;
  readonly graph: CanonicalGraph;
  readonly history: AicadContainerHistoryIpc;
  readonly document_id?: string;
  readonly saved_revision?: number;
  readonly source_hash?: string;
}

export interface RenderProjectDrawingSheetRequest {
  readonly projectPath: string;
  readonly sheetId?: string;
  readonly workspaceRoot?: string;
  readonly traceId?: string;
  readonly includeDxf?: boolean;
  readonly includePdf?: boolean;
  readonly pdfFontMode?: string;
  readonly locale?: string;
}

export interface RenderedSheetViewMeta {
  readonly id: string;
  readonly kind: string;
  readonly label: string;
}

export interface RenderedSheetDimensionMeta {
  readonly id: string;
  readonly label: string;
  readonly nominalMm: number;
  readonly toleranceText: string;
  readonly status: "resolved" | "dangling" | "ambiguous";
  readonly topoRefId: string;
  readonly view: string;
  readonly viewId?: string;
  readonly origin?: DimOriginKind;
  readonly layoutLock?: DimLayoutLock;
}

export interface RenderProjectDrawingSheetResult {
  readonly status: "ok";
  readonly sheet_id: string;
  readonly title: string;
  readonly paper_size: string;
  readonly scale_label: string;
  readonly svg: string;
  readonly dxf?: string;
  readonly pdf_base64?: string;
  readonly resolved_dimensions: number;
  readonly dangling_dimensions: number;
  readonly views: readonly RenderedSheetViewMeta[];
  readonly dimensions: readonly RenderedSheetDimensionMeta[];
  readonly available_sheet_ids: readonly string[];
  readonly title_block_meta?: Readonly<Record<string, string>>;
  readonly summary_notes?: readonly string[];
  readonly trace_id?: string;
}

export interface BranchAicadProjectIpcRequest extends ProjectPreviewRevisions {
  readonly project_path: string;
  readonly action:
    | "list"
    | "create"
    | "checkout"
    | "rollback"
    | "diff"
    | "commit_preview"
    | "discard_preview";
  readonly branch_name?: string;
  readonly from_branch?: string;
  readonly purpose?: "main" | "user" | "ai_candidate";
  readonly to_seq?: number;
  /** Legacy alias for the candidate's branch_revision. */
  readonly expected_seq?: number;
  readonly workspace_root?: string;
}

export interface DesktopBranchResponse extends ProjectPreviewRevisions {
  readonly status: "ok";
  readonly action: string;
  readonly active_branch: string;
  readonly branch?: ProjectBranchInfo;
  readonly branches?: readonly ProjectBranchInfo[];
  readonly head_seq?: number;
  readonly node_count?: number;
  readonly diff?: unknown;
  readonly revision?: number;
}

export interface SliceAicadContextIpcRequest {
  readonly project_path: string;
  readonly focus_nodes: readonly string[];
  readonly upstream_depth?: number;
  readonly downstream_depth?: number;
  readonly ensure_valid_closure?: boolean;
  readonly workspace_root?: string;
}

export interface DesktopContextSliceResponse {
  readonly status: "ok";
  readonly focus_nodes: readonly string[];
  readonly kept_node_count: number;
  readonly total_node_count: number;
  readonly graph: CanonicalGraph;
  readonly kcl: string;
}

export interface VacuumAicadProjectIpcRequest {
  readonly project_path: string;
  readonly keep_recent_oplog?: number;
  readonly workspace_root?: string;
}

export interface DesktopVacuumReport {
  readonly bytes_before: number;
  readonly bytes_after: number;
  readonly reclaimed_bytes: number;
  readonly removed_blobs: number;
  readonly removed_node_caches: number;
  readonly pruned_oplog_entries: number;
}

export interface PackAndGoAicadProjectIpcRequest {
  readonly project_path: string;
  readonly output_path: string;
  readonly workspace_root?: string;
}

export interface DesktopBundledRefEntry {
  readonly ref_id: string;
  readonly original_container_path: string;
  readonly container_sha256: string;
  readonly source_format: string;
  readonly uncompressed_len: number;
  readonly bundled_at_ms: number;
}

export interface DesktopPackAndGoResponse {
  readonly status: "ok";
  readonly output_path: string;
  readonly bundled_count: number;
  readonly locked_hashes: Readonly<Record<string, string>>;
  readonly bundled_refs: readonly DesktopBundledRefEntry[];
}

interface TauriEventEnvelope<T> {
  readonly payload?: T;
}

interface TauriInternals {
  invoke<T>(cmd: string, args?: Readonly<Record<string, unknown>> | ArrayBuffer, options?: { readonly headers: Readonly<Record<string, string>> }): Promise<T>;
  transformCallback?<T>(callback: (response: T) => void): number;
}

interface WindowWithTauri {
  readonly __TAURI_INTERNALS__?: TauriInternals;
  readonly __TAURI__?: {
    readonly core?: TauriInternals;
  };
}

export function isTauriRuntime(): boolean {
  return getTauriInvoker() !== null;
}

const EXPORT_CLIENT_ABORTED = "CLIENT_ABORTED";

export class StepExportDiscardError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "StepExportDiscardError";
  }
}

export class DxfExportDiscardError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "DxfExportDiscardError";
  }
}

export class DrawingSvgExportDiscardError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "DrawingSvgExportDiscardError";
  }
}

export class DrawingPdfExportDiscardError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "DrawingPdfExportDiscardError";
  }
}

export class ThreeMfExportDiscardError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ThreeMfExportDiscardError";
  }
}

/** A failed cleanup must remain visible even when the export was cancelled. */
export function isExportDiscardError(error: unknown): error is Error {
  return error instanceof StepExportDiscardError || error instanceof ThreeMfExportDiscardError ||
    error instanceof DxfExportDiscardError || error instanceof DrawingSvgExportDiscardError ||
    error instanceof DrawingPdfExportDiscardError;
}

interface ExportPublication {
  readonly command: string;
  readonly cancelCommand: string;
  readonly format: ExportResult["format"];
}

const STEP_PUBLICATION: ExportPublication = {
  command: "export_step_ap242",
  cancelCommand: "cancel_export_step_ap242",
  format: "STEP_AP242",
};

const DXF_PUBLICATION: ExportPublication = {
  command: "export_dxf_drawing",
  cancelCommand: "cancel_export_dxf_drawing",
  format: "DXF",
};

const DRAWING_SVG_PUBLICATION: ExportPublication = {
  command: "export_drawing_svg",
  cancelCommand: "cancel_export_drawing_svg",
  format: "DRAWING_SVG",
};

const DRAWING_PDF_PUBLICATION: ExportPublication = {
  command: "export_drawing_pdf",
  cancelCommand: "cancel_export_drawing_pdf",
  format: "DRAWING_PDF",
};

const THREEMF_PUBLICATION: ExportPublication = {
  command: "export_3mf",
  cancelCommand: "cancel_export_3mf",
  format: "3MF",
};

const EXCHANGE_FORMATS = { iges: "IGES", urdf: "URDF", usda: "USDA" } as const;
type ExchangeFormat = keyof typeof EXCHANGE_FORMATS;

function invokeExchangeExport(format: ExchangeFormat, request: ExportRequest, signal?: AbortSignal): Promise<ExportResult> {
  return invokePublishedExport({ ...request, format }, signal, {
    command: "export_exchange_artifact",
    cancelCommand: "cancel_export_exchange_artifact",
    format: EXCHANGE_FORMATS[format],
  }, null);
}

export const AI_AGENT_PROGRESS_EVENT = "cad-agent://progress";
export const APP_UPDATER_PROGRESS_EVENT = "app-updater://progress";

export interface AppUpdaterInfo {
  readonly currentVersion: string;
  readonly configured: boolean;
  readonly endpoint: string;
  readonly message: string;
  readonly messageKey?: string;
  readonly messageArgs?: Readonly<Record<string, string>>;
  readonly suppressed?: boolean;
  readonly suppressReason?: string | null;
  readonly effectiveRunMode?: TelemetryRunMode;
  readonly updaterAllowed?: boolean;
}

export interface AppUpdateCheckResult {
  readonly status: "available" | "up_to_date" | "unconfigured" | "suppressed" | "error";
  readonly currentVersion: string;
  readonly availableVersion?: string;
  readonly releaseDate?: string;
  readonly releaseNotes?: string;
  readonly downloadUrl?: string;
  readonly configured: boolean;
  readonly message: string;
  readonly messageKey?: string;
  readonly messageArgs?: Readonly<Record<string, string>>;
  readonly suppressed?: boolean;
  readonly suppressReason?: string | null;
}

export interface InstallAppUpdateRequest {
  readonly restartAfterInstall?: boolean;
}

export interface AppUpdateInstallResult {
  readonly status: "installed" | "up_to_date" | "unconfigured" | "suppressed";
  readonly currentVersion: string;
  readonly installedVersion?: string;
  readonly restarted: boolean;
  readonly message: string;
  readonly messageKey?: string;
  readonly messageArgs?: Readonly<Record<string, string>>;
  readonly suppressed?: boolean;
  readonly suppressReason?: string | null;
}

export interface ExportUsageSummaryOptions {
  readonly destPath?: string;
  readonly format?: "directory" | "zip";
  readonly includeArchiveBase64?: boolean;
}

export interface AppUpdaterProgressEvent {
  readonly event: "started" | "progress" | "finished";
  readonly downloadedBytes: number;
  readonly totalBytes?: number;
}

export interface AiReferenceImageIpcPayload {
  readonly name?: string;
  readonly mimeType: string;
  readonly dataBase64: string;
}

export interface AiAgentRunRequest {
  readonly trace_id?: string;
  readonly traceId?: string;
  readonly prompt: string;
  readonly locale?: string;
  readonly material?: string;
  readonly manufacturing_method?: string;
  readonly manufacturingMethod?: string;
  readonly mode?: "generate" | "edit";
  readonly existing_source?: string;
  readonly existingSource?: string;
  readonly workspace_root?: string;
  readonly workspaceRoot?: string;
  readonly project_path?: string;
  readonly projectPath?: string;
  readonly selected_topo_refs?: readonly string[];
  readonly selectedTopoRefs?: readonly string[];
  readonly selected_node_ids?: readonly string[];
  readonly selectedNodeIds?: readonly string[];
  readonly reference_images?: readonly AiReferenceImageIpcPayload[];
  readonly referenceImages?: readonly AiReferenceImageIpcPayload[];
  readonly llm?: AiLlmConfig;
}

export interface AiAgentRunResult {
  readonly ok: boolean;
  readonly trace_id: string;
  readonly exit_code: number;
  readonly payload: Readonly<Record<string, unknown>>;
}

export interface AiAgentProgressEvent extends AiProgressStep {
  readonly event: "progress";
  readonly trace_id: string;
}

export interface SaveAiProfilesIpcRequest {
  readonly activeProfileId: string | null;
  readonly profiles: readonly AiProfileDraftInput[];
}

function abortError(): DOMException {
  return new DOMException(translateDesktop("desktop.error.aborted"), "AbortError");
}

function errorText(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  if (error && typeof error === "object" && "message" in error) {
    const message = (error as { message: unknown }).message;
    if (typeof message === "string") return message;
  }
  return "";
}

function isPublicationAbort(error: unknown): boolean {
  return errorText(error).includes(EXPORT_CLIENT_ABORTED);
}

// Cancel while native work is in flight. A successful reply means the native
// publication already committed; a late abort must not delete that file.
async function invokePublishedExport(
  request: ExportRequest & { readonly format?: ExchangeFormat },
  signal: AbortSignal | undefined,
  publication: ExportPublication,
  standalone: Omit<ExportResult, "format"> | null,
): Promise<ExportResult> {
  signal?.throwIfAborted();
  const invoker = getTauriInvoker();
  if (!invoker) {
    if (standalone) return { ...standalone, format: publication.format };
    throw new Error(translateDesktop("desktop.error.exportRequiresDesktop", { format: publication.format }));
  }
  const traceId = request.trace_id?.trim() ?? "";
  const cancel = () => {
    if (!traceId) return;
    void invoker.invoke(publication.cancelCommand, { request: { trace_id: traceId } }).catch(() => {});
  };
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    signal?.throwIfAborted();
    const result = await invoker.invoke<ExportResult>(publication.command, { request });
    const outPath = isObject(result) && typeof result.out_path === "string" ? result.out_path : null;
    const requiresPath = request.format !== undefined || publication.format === "DRAWING_PDF" || publication.format === "3MF";
    if (outPath === null || (requiresPath && !outPath.trim()) || result.format !== publication.format || typeof result.message !== "string" ||
        !Number.isSafeInteger(result.bytes_written) || result.bytes_written < 0 ||
        !Number.isSafeInteger(result.pmi_entity_count) || result.pmi_entity_count < 0) {
      throw new Error(translateDesktop("desktop.error.ipcResponse", { command: publication.command }));
    }
    return result;
  } catch (error) {
    if (signal?.aborted || isPublicationAbort(error)) throw abortError();
    throw error;
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}

function getTauriInvoker(): TauriInternals | null {
  if (typeof window === "undefined") {
    return null;
  }
  const win = window as unknown as WindowWithTauri;
  if (typeof win.__TAURI_INTERNALS__?.invoke === "function") {
    return win.__TAURI_INTERNALS__;
  }
  if (typeof win.__TAURI__?.core?.invoke === "function") {
    return win.__TAURI__.core;
  }
  return null;
}

function requireTauri(command: string): TauriInternals {
  const invoker = getTauriInvoker();
  if (!invoker) {
    throw new Error(translateDesktop("desktop.error.ipcUnavailable", { command }));
  }
  return invoker;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasGraphId(value: unknown): boolean {
  return isObject(value) && typeof value.graph_id === "string";
}

function isReportStatus(value: unknown): value is "ok" | "error" {
  return value === "ok" || value === "error";
}

function hasValidUpdaterMessageFields(value: Record<string, unknown>): boolean {
  if (value.messageKey !== undefined && typeof value.messageKey !== "string") return false;
  if (value.messageArgs !== undefined) {
    if (!isObject(value.messageArgs)) return false;
    if (!Object.values(value.messageArgs).every((entry) => typeof entry === "string")) return false;
  }
  return true;
}

function isValidAppUpdateCheckResult(value: unknown): value is AppUpdateCheckResult {
  if (!isObject(value)) return false;
  return (
    (value.status === "available" ||
      value.status === "up_to_date" ||
      value.status === "unconfigured" ||
      value.status === "suppressed" ||
      value.status === "error") &&
    typeof value.currentVersion === "string" &&
    typeof value.configured === "boolean" &&
    typeof value.message === "string" &&
    hasValidUpdaterMessageFields(value) &&
    (value.suppressed === undefined || typeof value.suppressed === "boolean") &&
    (value.suppressReason === undefined || value.suppressReason === null || typeof value.suppressReason === "string")
  );
}

function isValidAppUpdateInstallResult(value: unknown): value is AppUpdateInstallResult {
  if (!isObject(value)) return false;
  return (
    (value.status === "installed" ||
      value.status === "up_to_date" ||
      value.status === "unconfigured" ||
      value.status === "suppressed") &&
    typeof value.currentVersion === "string" &&
    typeof value.restarted === "boolean" &&
    typeof value.message === "string" &&
    hasValidUpdaterMessageFields(value) &&
    (value.suppressed === undefined || typeof value.suppressed === "boolean") &&
    (value.suppressReason === undefined || value.suppressReason === null || typeof value.suppressReason === "string")
  );
}

// Read-only invokes cannot stop native work, but aborted callers must not use its reply.
async function invokeCheckedRead<T extends object>(
  command: string,
  request: object | undefined,
  isValid: (result: T) => boolean,
  signal?: AbortSignal,
): Promise<T> {
  const invoker = requireTauri(command);
  signal?.throwIfAborted();
  const result = request === undefined
    ? await invoker.invoke<T>(command)
    : await invoker.invoke<T>(command, { request });
  signal?.throwIfAborted();
  if (!isObject(result) || !isValid(result)) throw new Error(translateDesktop("desktop.error.ipcResponse", { command }));
  return result;
}

function newAgentTraceId(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function agentTraceId(request: AiAgentRunRequest): string {
  const supplied = (request.trace_id ?? request.traceId ?? "").trim();
  return supplied || newAgentTraceId();
}

function agentRequestBody(request: AiAgentRunRequest, traceId: string): AiAgentRunRequest {
  return {
    trace_id: traceId,
    prompt: request.prompt,
    material: request.material,
    manufacturing_method: request.manufacturing_method ?? request.manufacturingMethod,
    mode: request.mode,
    existing_source: request.existing_source ?? request.existingSource,
    workspace_root: request.workspace_root ?? request.workspaceRoot,
    project_path: request.project_path ?? request.projectPath,
    selected_topo_refs: request.selected_topo_refs ?? request.selectedTopoRefs,
    selected_node_ids: request.selected_node_ids ?? request.selectedNodeIds,
    reference_images: request.reference_images ?? request.referenceImages,
    llm: request.llm,
    ...(request.locale !== undefined ? { locale: request.locale } : {}),
  };
}

async function listenTauriEvent<T>(
  invoker: TauriInternals,
  event: string,
  handler: (payload: T) => void,
): Promise<() => void> {
  if (typeof invoker.transformCallback !== "function") {
    return () => {};
  }
  const callbackId = invoker.transformCallback((response: TauriEventEnvelope<T>) => {
    if (response.payload !== undefined) handler(response.payload);
  });
  try {
    const eventId = await invoker.invoke<number>("plugin:event|listen", {
      event,
      target: { kind: "Any" },
      handler: callbackId,
    });
    return () => {
      void invoker.invoke<void>("plugin:event|unlisten", { event, eventId }).catch(() => {});
    };
  } catch (error) {
    console.warn(translateDesktop("desktop.error.eventListenFailed"), error);
    return () => {};
  }
}

export type McpConfigTarget = "claude" | "cursor" | "codex";

export interface McpSetupInfo {
  readonly workspaceRoot: string;
  readonly cadCliPath?: string;
  readonly cadCliAvailable: boolean;
  readonly activeProjectPath?: string;
  readonly liveAttachRunning: boolean;
  readonly docsDir?: string;
  readonly skillPath?: string;
  readonly pythonAvailable: boolean;
  readonly pythonBundled: boolean;
  readonly pythonSource: "bundled" | "env" | "system" | "missing";
  readonly claudeCodeMcpJson: string;
  readonly cursorMcpJson: string;
  readonly codexConfigToml: string;
  readonly quickstartPrompt: string;
}

export interface WriteMcpConfigResult {
  readonly target: McpConfigTarget;
  readonly writtenPath: string;
  readonly mergedExisting: boolean;
  readonly message: string;
}

export interface DesktopIpcClient {
  takePendingOpenProject(): Promise<PendingOpenProject | null>;
  getDisplayEnvironment(): Promise<DisplayEnvironmentInfo>;
  onDesktopOpenProject(handler: (project: PendingOpenProject) => void): Promise<() => void>;
  getEngineStatus(): Promise<EngineStatus>;
  compileKcl(request: CompileKclRequest): Promise<DiagnosticsReport>;
  verifyKclDocument(request: VerifyKclDocumentRequest, signal?: AbortSignal): Promise<VerifyKclDocumentResult>;
  analyzeKclLsp(request: AnalyzeKclLspRequest, signal?: AbortSignal): Promise<AnalyzeKclLspResult>;
  compileGraphIr(request: CompileGraphIrRequest, signal?: AbortSignal): Promise<CompileGraphIrResult>;
  buildCadArtifact(request: CompileKclRequest): Promise<BuildArtifactResponse>;
  buildCadArtifactBinary(request: CompileKclRequest, signal?: AbortSignal): Promise<BuildArtifactResponse>;
  buildCadArtifactCms2?(request: CompileKclRequest, signal?: AbortSignal): Promise<BuildArtifactCms2Response>;
  listWorkspaceAssets(): Promise<readonly WorkspaceAsset[]>;
  inspectWorkspaceAsset(request: InspectWorkspaceAssetRequest, signal?: AbortSignal): Promise<InspectWorkspaceAssetResult>;
  uploadWorkspaceAsset(name: string, bytes: ArrayBuffer): Promise<WorkspaceAsset>;
  registerWorkspaceAssetHandle?(request: RegisterWorkspaceAssetHandleRequest, signal?: AbortSignal): Promise<WorkspaceAssetHandle>;
  exportStepAp242(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  exportDxfDrawing(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  exportDrawingSvg(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  exportDrawingPdf(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  exportThreeMf(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  exportIges(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  /** Writes a .urdf.zip archive containing URDF and STL files. */
  exportUrdf(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  exportUsda(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult>;
  cancelActiveExports?(request?: CancelActiveExportsRequest): Promise<void>;
  getAiConfig(): Promise<AiConfigStatus>;
  getAiProfiles(): Promise<AiProfilesResponse>;
  saveAiProfiles(request: SaveAiProfilesIpcRequest): Promise<AiProfilesResponse>;
  testAiConnection(request: AiTestConnectionPayload): Promise<AiTestConnectionResult>;
  runAiAgent(
    request: AiAgentRunRequest,
    signal?: AbortSignal,
    onProgress?: (event: AiAgentProgressEvent) => void,
  ): Promise<AiAgentRunResult>;
  cancelAiAgent(traceId: string): Promise<boolean>;
  initAicadProject(request: InitAicadProjectIpcRequest): Promise<ProjectInitResult>;
  inspectAicadProject(request: InspectAicadProjectIpcRequest, signal?: AbortSignal): Promise<DesktopProjectSummary>;
  applyAicadPatch(request: ApplyAicadPatchIpcRequest): Promise<ProjectPatchResult>;
  emitAicadKcl(request: EmitAicadKclIpcRequest): Promise<string>;
  branchAicadProject(request: BranchAicadProjectIpcRequest): Promise<DesktopBranchResponse>;
  sliceAicadContext(request: SliceAicadContextIpcRequest): Promise<DesktopContextSliceResponse>;
  vacuumAicadProject(request: VacuumAicadProjectIpcRequest): Promise<DesktopVacuumReport>;
  packAndGoAicadProject(request: PackAndGoAicadProjectIpcRequest): Promise<DesktopPackAndGoResponse>;
  openAicadDocument(request: OpenAicadDocumentIpcRequest): Promise<OpenAicadDocumentResult>;
  importAicadDocument(request: ImportAicadDocumentIpcRequest): Promise<OpenAicadDocumentResult>;
  importDroppedAicadDocument(request: ImportDroppedAicadDocumentIpcRequest): Promise<OpenAicadDocumentResult>;
  saveAicadDocument(request: SaveAicadDocumentIpcRequest): Promise<SaveAicadDocumentResult>;
  undoAicadContainer(request: UndoAicadContainerIpcRequest): Promise<UndoAicadContainerResult>;
  renderProjectDrawingSheet?(
    request: RenderProjectDrawingSheetRequest,
    signal?: AbortSignal,
  ): Promise<RenderProjectDrawingSheetResult>;
  autoDraftDrawingSheet?(
    request: AutoDraftDrawingSheetRequest,
    signal?: AbortSignal,
  ): Promise<AutoDraftDrawingResult>;
  startLiveAttach(projectPath: string): Promise<void>;
  stopLiveAttach(projectPath: string): Promise<void>;
  closeLiveAttachDocument(projectPath: string): Promise<void>;
  getLiveAttachActiveProject(): Promise<string | null>;
  updateLiveAttachSelection(selectedTopoRefs: readonly string[], selectedNodeIds: readonly string[]): Promise<void>;
  getMcpSetupInfo(): Promise<McpSetupInfo>;
  writeWorkspaceMcpConfig(target: McpConfigTarget): Promise<WriteMcpConfigResult>;
  getAppUpdaterInfo(): Promise<AppUpdaterInfo>;
  checkAppUpdate(): Promise<AppUpdateCheckResult>;
  installAppUpdate(
    request?: InstallAppUpdateRequest,
    onProgress?: (event: AppUpdaterProgressEvent) => void,
  ): Promise<AppUpdateInstallResult>;
  recordUiLog(event: UiLogRecord, signal?: AbortSignal): Promise<void>;
  getPrivacySettings(signal?: AbortSignal): Promise<PrivacySettingsState>;
  updatePrivacySettings(patch: PrivacySettingsPatch, signal?: AbortSignal): Promise<PrivacySettingsState>;
  resetInstallId(signal?: AbortSignal): Promise<PrivacySettingsState>;
  submitTelemetryRollup(rollup: SessionRollupPayload, signal?: AbortSignal): Promise<TelemetryFlushResult>;
  previewTelemetrySample(signal?: AbortSignal): Promise<TelemetrySamplePreview>;
  exportDiagnosticBundle(destPath?: string, signal?: AbortSignal): Promise<ExportBundleResult>;
  exportUsageSummary(options?: string | ExportUsageSummaryOptions, signal?: AbortSignal): Promise<ExportSummaryResult>;
  getLocalLogStats(signal?: AbortSignal): Promise<LocalLogStats>;
  clearLocalLogs(signal?: AbortSignal): Promise<ClearLocalLogsResult>;
}

const nativeLittleEndian = new Uint8Array(Uint32Array.of(1).buffer)[0] === 1;

function decodeBinaryArtifact(payload: ArrayBuffer | number[]): BuildArtifactResponse {
  // Tauri's raw postMessage fallback can deliver an array of bytes.
  const buffer = Array.isArray(payload) ? Uint8Array.from(payload).buffer : payload;
  const view = new DataView(buffer);
  if (view.byteLength < 8 || view.getUint32(0) !== 0x434d5331) { // CMS1
    throw new Error(translateDesktop("desktop.error.sceneHeader"));
  }
  const metadataOffset = view.getUint32(4, true);
  if (metadataOffset < 8 || metadataOffset >= view.byteLength) {
    throw new Error(translateDesktop("desktop.error.sceneMetadataOffset"));
  }
  const metadata = JSON.parse(
    new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(buffer, metadataOffset)),
  ) as BuildArtifactResponse;
  if (!Array.isArray(metadata?.scene_mesh?.faces) || !Array.isArray(metadata.scene_mesh.edges)) {
    throw new Error(translateDesktop("desktop.error.sceneMetadata"));
  }

  let cursor = 8;
  function readArray(elementBytes: number): { start: number; count: number } {
    if (cursor + 4 > metadataOffset) throw new Error(translateDesktop("desktop.error.sceneArrayHeader"));
    const count = view.getUint32(cursor, true);
    const start = Math.ceil((cursor + 4) / elementBytes) * elementBytes;
    cursor = start + count * elementBytes;
    if (cursor > metadataOffset) throw new Error(translateDesktop("desktop.error.sceneArray"));
    return { start, count };
  }
  function readFloats(): Float64Array {
    const { start, count } = readArray(Float64Array.BYTES_PER_ELEMENT);
    if (nativeLittleEndian) return new Float64Array(buffer, start, count);
    const values = new Float64Array(count);
    for (let i = 0; i < count; i++) values[i] = view.getFloat64(start + i * 8, true);
    return values;
  }
  function readIndices(): Uint32Array {
    const { start, count } = readArray(Uint32Array.BYTES_PER_ELEMENT);
    if (nativeLittleEndian) return new Uint32Array(buffer, start, count);
    const values = new Uint32Array(count);
    for (let i = 0; i < count; i++) values[i] = view.getUint32(start + i * 4, true);
    return values;
  }

  const faces = metadata.scene_mesh.faces.map((face) => ({
    ...face, vertices: readFloats(), normals: readFloats(), indices: readIndices(),
  }));
  const edges = metadata.scene_mesh.edges.map((edge) => ({ ...edge, polyline: readFloats() }));
  if (cursor !== metadataOffset) throw new Error(translateDesktop("desktop.error.sceneUnexpectedData"));
  return { ...metadata, scene_mesh: { ...metadata.scene_mesh, faces, edges } };
}

async function invokeCms2Artifact<T extends Cms2ArtifactMetadata>(
  command: string,
  request: CompileKclRequest | CompileGraphIrRequest,
  signal?: AbortSignal,
) {
  const invoker = getTauriInvoker();
  if (!invoker) throw new Cms2IpcUnavailableError(translateDesktop("desktop.error.cms2Unavailable"));
  signal?.throwIfAborted();
  const payload = await invoker.invoke<ArrayBuffer | number[]>(command, { request });
  signal?.throwIfAborted();
  const artifact = decodeCms2EnvelopeAny<T>(payload);
  if (!isObject(artifact.metadata) || !isObject(artifact.metadata.diagnostics) ||
      !Number.isFinite(artifact.metadata.elapsed_ms)) {
    throw new Error(translateDesktop("desktop.error.cms2Metadata"));
  }
  return artifact;
}

function toCms2Artifact({ metadata, scene }: {
  metadata: Cms2ArtifactMetadata;
  scene: DecodedCompactScene;
}): BuildArtifactCms2Response {
  return {
    diagnostics: metadata.diagnostics,
    scene_mesh: createLazyCms2SceneMesh(scene, metadata),
    compact_scene: scene,
    elapsed_ms: metadata.elapsed_ms,
    ...(metadata.trace_id ? { trace_id: metadata.trace_id } : {}),
  };
}

function isPendingOpenProject(value: unknown): value is PendingOpenProject {
  return isObject(value) && typeof value.path === "string" && value.path.length > 0 &&
    typeof value.source === "string";
}

export function createDesktopIpcClient(): DesktopIpcClient {
  return {
    async takePendingOpenProject() {
      const command = "take_pending_open_project";
      const pending = await requireTauri(command).invoke<unknown>(command);
      if (pending === null || isPendingOpenProject(pending)) return pending;
      throw new Error(translateDesktop("desktop.error.ipcResponse", { command }));
    },

    getDisplayEnvironment() {
      return invokeCheckedRead<DisplayEnvironmentInfo>("get_display_environment", undefined, (info) => (
        typeof info.interactive === "boolean" && typeof info.session_label === "string" &&
        (info.warning === null || typeof info.warning === "string")
      ));
    },

    async onDesktopOpenProject(handler) {
      const invoker = requireTauri(DESKTOP_OPEN_PROJECT_EVENT);
      return listenTauriEvent<unknown>(invoker, DESKTOP_OPEN_PROJECT_EVENT, (payload) => {
        if (isPendingOpenProject(payload)) handler(payload);
      });
    },

    async getEngineStatus(): Promise<EngineStatus> {
      const invoker = getTauriInvoker();
      if (invoker) {
        return invoker.invoke<EngineStatus>("get_engine_status");
      }
      return {
        runtime: "browser-standalone",
        engine_version: "0.1.0-preview",
        occt_available: false,
        wgpu_backend: translateDesktop("desktop.engine.webGpuFallback"),
        offline_ready: true,
      };
    },

    async compileKcl(request: CompileKclRequest): Promise<DiagnosticsReport> {
      const invoker = getTauriInvoker();
      if (!invoker) {
        throw new Error(
          translateDesktop("desktop.error.ipcUnavailable", { command: "compile_kcl" }),
        );
      }
      return invoker.invoke<DiagnosticsReport>("compile_kcl", { request });
    },

    async verifyKclDocument(request, signal) {
      return invokeCheckedRead<VerifyKclDocumentResult>("verify_kcl_document", request, ({ report, graph }) => (
        isObject(report) && Number.isInteger(report.schema_version) && Array.isArray(report.checks) && hasGraphId(graph)
      ), signal);
    },

    async analyzeKclLsp(request, signal) {
      return invokeCheckedRead<AnalyzeKclLspResult>("analyze_kcl_lsp", request, (result) => (
        result.backend === "cad-lsp" && typeof result.file === "string" && isReportStatus(result.status) &&
        Array.isArray(result.completions) && Array.isArray(result.variables) && Array.isArray(result.symbols) &&
        Array.isArray(result.diagnostics) && (result.hover === null || isObject(result.hover))
      ), signal);
    },

    async compileGraphIr(request, signal) {
      const artifact = await invokeCms2Artifact<GraphArtifactMetadata>("compile_graph_ir", request, signal);
      signal?.throwIfAborted();
      const { kcl, graph } = artifact.metadata;
      if (typeof kcl !== "string" || !hasGraphId(graph)) {
        throw new Error(translateDesktop("desktop.error.graphCms2Metadata"));
      }
      return { ...toCms2Artifact(artifact), kcl, graph };
    },

    async buildCadArtifact(
      request: CompileKclRequest,
    ): Promise<BuildArtifactResponse> {
      const invoker = getTauriInvoker();
      if (!invoker) {
        throw new Error(
          translateDesktop("desktop.error.ipcUnavailable", { command: "build_cad_artifact" }),
        );
      }
      return invoker.invoke<BuildArtifactResponse>("build_cad_artifact", {
        request,
      });
    },

    async buildCadArtifactBinary(request, signal) {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.binarySceneUnavailable"));
      signal?.throwIfAborted();
      const payload = await invoker.invoke<ArrayBuffer | number[]>("build_cad_artifact_binary", { request });
      signal?.throwIfAborted();
      return decodeBinaryArtifact(payload);
    },

    async buildCadArtifactCms2(request, signal) {
      const artifact = await invokeCms2Artifact<Cms2ArtifactMetadata>("build_cad_artifact_cms2", request, signal);
      signal?.throwIfAborted();
      return toCms2Artifact(artifact);
    },

    async listWorkspaceAssets() {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.nativeWorkspace"));
      return invoker.invoke<readonly WorkspaceAsset[]>("list_workspace_assets");
    },

    async inspectWorkspaceAsset(request, signal) {
      return invokeCheckedRead<InspectWorkspaceAssetResult>("inspect_workspace_asset", request, (result) => (
        isReportStatus(result.status) && typeof result.file === "string" && typeof result.format === "string"
      ), signal);
    },

    async uploadWorkspaceAsset(name, bytes) {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.nativeWorkspace"));
      return invoker.invoke<WorkspaceAsset>("upload_workspace_asset", bytes, {
        headers: {
          "X-Asset-Name": encodeURIComponent(name),
          "X-Asset-Name-Encoding": "uri",
        },
      });
    },

    async registerWorkspaceAssetHandle(request, signal) {
      return invokeCheckedRead<WorkspaceAssetHandle>("register_workspace_asset_handle", request, (result) => (
        typeof result.name === "string" && typeof result.path === "string" && typeof result.format === "string" &&
        Number.isSafeInteger(result.sizeBytes) && result.sizeBytes > 0 &&
        typeof result.sha256 === "string" && /^[0-9a-f]{64}$/.test(result.sha256) &&
        typeof result.expression === "string" && typeof result.source === "string"
      ), signal);
    },

    async exportStepAp242(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult> {
      return invokePublishedExport(request, signal, STEP_PUBLICATION, {
        out_path: request.out_path,
        bytes_written: 0,
        pmi_entity_count: 2,
        message: translateDesktop("desktop.export.preview.step"),
      });
    },

    async exportDxfDrawing(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult> {
      return invokePublishedExport(request, signal, DXF_PUBLICATION, {
        out_path: request.out_path,
        bytes_written: 0,
        pmi_entity_count: 0,
        message: translateDesktop("desktop.export.preview.dxf"),
      });
    },

    async exportDrawingSvg(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult> {
      return invokePublishedExport(request, signal, DRAWING_SVG_PUBLICATION, {
        out_path: request.out_path,
        bytes_written: 0,
        pmi_entity_count: 0,
        message: translateDesktop("desktop.export.preview.svg"),
      });
    },

    async exportDrawingPdf(request: ExportDrawingPdfRequest, signal?: AbortSignal): Promise<ExportResult> {
      const { drawing_standard, pdf_font_mode, locale, drawing_json, drawingJson, ...baseRequest } = request;
      const resolvedDrawingJson = drawing_json ?? drawingJson;
      return invokePublishedExport({
        ...baseRequest,
        ...(drawing_standard !== undefined ? { drawing_standard } : {}),
        ...(pdf_font_mode !== undefined ? { pdf_font_mode } : {}),
        ...(locale !== undefined ? { locale } : {}),
        ...(resolvedDrawingJson !== undefined ? { drawing_json: resolvedDrawingJson } : {}),
      }, signal, DRAWING_PDF_PUBLICATION, {
        out_path: request.out_path,
        bytes_written: 0,
        pmi_entity_count: 0,
        message: translateDesktop("desktop.export.preview.pdf"),
      });
    },

    async exportThreeMf(request: ExportRequest, signal?: AbortSignal): Promise<ExportResult> {
      return invokePublishedExport(request, signal, THREEMF_PUBLICATION, null);
    },

    exportIges(request, signal) {
      return invokeExchangeExport("iges", request, signal);
    },

    exportUrdf(request, signal) {
      return invokeExchangeExport("urdf", request, signal);
    },

    exportUsda(request, signal) {
      return invokeExchangeExport("usda", request, signal);
    },

    async cancelActiveExports(request?: CancelActiveExportsRequest): Promise<void> {
      const invoker = getTauriInvoker();
      if (!invoker) return;
      await invoker.invoke<void>("cancel_active_exports", request ? { request } : {});
    },

    async getAiConfig(): Promise<AiConfigStatus> {
      const invoker = requireTauri("get_ai_config");
      return invoker.invoke<AiConfigStatus>("get_ai_config");
    },

    async getAiProfiles(): Promise<AiProfilesResponse> {
      const invoker = requireTauri("get_ai_profiles");
      return invoker.invoke<AiProfilesResponse>("get_ai_profiles");
    },

    async saveAiProfiles(request: SaveAiProfilesIpcRequest): Promise<AiProfilesResponse> {
      const invoker = requireTauri("save_ai_profiles");
      return invoker.invoke<AiProfilesResponse>("save_ai_profiles", { request });
    },

    async testAiConnection(request: AiTestConnectionPayload): Promise<AiTestConnectionResult> {
      const invoker = requireTauri("test_ai_connection");
      return invoker.invoke<AiTestConnectionResult>("test_ai_connection", { request });
    },

    async runAiAgent(request, signal, onProgress): Promise<AiAgentRunResult> {
      const invoker = requireTauri("run_ai_agent");
      signal?.throwIfAborted();
      const traceId = agentTraceId(request);
      const body = agentRequestBody(request, traceId);
      const stop = onProgress
        ? await listenTauriEvent<AiAgentProgressEvent>(invoker, AI_AGENT_PROGRESS_EVENT, (payload) => {
            if (payload.trace_id === traceId) onProgress(payload);
          })
        : () => {};
      const cancel = () => {
        void invoker.invoke<boolean>("cancel_ai_agent", { request: { trace_id: traceId } }).catch(() => {});
      };
      signal?.addEventListener("abort", cancel, { once: true });
      try {
        signal?.throwIfAborted();
        const result = await invoker.invoke<AiAgentRunResult>("run_ai_agent", { request: body });
        if (signal?.aborted) throw abortError();
        return result;
      } catch (error) {
        if (signal?.aborted || isPublicationAbort(error)) throw abortError();
        throw error;
      } finally {
        signal?.removeEventListener("abort", cancel);
        stop();
      }
    },

    async cancelAiAgent(traceId: string): Promise<boolean> {
      const invoker = requireTauri("cancel_ai_agent");
      return invoker.invoke<boolean>("cancel_ai_agent", { request: { trace_id: traceId } });
    },

    async initAicadProject(request: InitAicadProjectIpcRequest): Promise<ProjectInitResult> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "init_aicad_project" }));
      return invoker.invoke<ProjectInitResult>("init_aicad_project", { request });
    },

    async inspectAicadProject(request, signal) {
      return invokeCheckedRead<DesktopProjectSummary>("inspect_aicad_project", request, (result) => (
        result.status === "ok" && typeof result.project_name === "string" &&
        typeof result.active_branch === "string" && Number.isSafeInteger(result.node_count) &&
        result.node_count >= 0
      ), signal);
    },

    async applyAicadPatch(request: ApplyAicadPatchIpcRequest): Promise<ProjectPatchResult> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "apply_aicad_patch" }));
      return invoker.invoke<ProjectPatchResult>("apply_aicad_patch", { request });
    },

    async emitAicadKcl(request: EmitAicadKclIpcRequest): Promise<string> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "emit_aicad_kcl" }));
      return invoker.invoke<string>("emit_aicad_kcl", { request });
    },

    async branchAicadProject(request: BranchAicadProjectIpcRequest): Promise<DesktopBranchResponse> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "branch_aicad_project" }));
      const { expected_seq, ...wire } = request;
      if (expected_seq !== undefined && wire.branch_revision !== undefined && expected_seq !== wire.branch_revision) {
        throw new Error(`E409_REVISION_CONFLICT: ${translateDesktop("desktop.error.revisionSequenceMismatch")}`);
      }
      const branchRevision = wire.branch_revision ?? expected_seq;
      return invoker.invoke<DesktopBranchResponse>("branch_aicad_project", {
        request: { ...wire, ...(branchRevision !== undefined ? { branch_revision: branchRevision } : {}) },
      });
    },

    async sliceAicadContext(request: SliceAicadContextIpcRequest): Promise<DesktopContextSliceResponse> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "slice_aicad_context" }));
      return invoker.invoke<DesktopContextSliceResponse>("slice_aicad_context", { request });
    },

    async vacuumAicadProject(request: VacuumAicadProjectIpcRequest): Promise<DesktopVacuumReport> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "vacuum_aicad_project" }));
      return invoker.invoke<DesktopVacuumReport>("vacuum_aicad_project", { request });
    },

    async packAndGoAicadProject(request: PackAndGoAicadProjectIpcRequest): Promise<DesktopPackAndGoResponse> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "pack_and_go_aicad_project" }));
      return invoker.invoke<DesktopPackAndGoResponse>("pack_and_go_aicad_project", { request });
    },

    async openAicadDocument(request: OpenAicadDocumentIpcRequest): Promise<OpenAicadDocumentResult> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "open_aicad_document" }));
      return invoker.invoke<OpenAicadDocumentResult>("open_aicad_document", { request });
    },

    async importAicadDocument(request: ImportAicadDocumentIpcRequest): Promise<OpenAicadDocumentResult> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "import_aicad_document" }));
      return invoker.invoke<OpenAicadDocumentResult>("import_aicad_document", { request });
    },

    async importDroppedAicadDocument(request: ImportDroppedAicadDocumentIpcRequest): Promise<OpenAicadDocumentResult> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "import_dropped_aicad_document" }));
      return invoker.invoke<OpenAicadDocumentResult>("import_dropped_aicad_document", { request });
    },

    async saveAicadDocument(request: SaveAicadDocumentIpcRequest): Promise<SaveAicadDocumentResult> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "save_aicad_document" }));
      return invoker.invoke<SaveAicadDocumentResult>("save_aicad_document", { request: documentRevisionWire(request) });
    },

    async undoAicadContainer(request: UndoAicadContainerIpcRequest): Promise<UndoAicadContainerResult> {
      const invoker = getTauriInvoker();
      if (!invoker) throw new Error(translateDesktop("desktop.error.ipcRequired", { command: "undo_aicad_container" }));
      return invoker.invoke<UndoAicadContainerResult>("undo_aicad_container", { request: documentRevisionWire(request) });
    },

    async autoDraftDrawingSheet(
      request: AutoDraftDrawingSheetRequest,
      signal?: AbortSignal,
    ): Promise<AutoDraftDrawingResult> {
      const { drawingStandard, projection, locale, pdfFontMode, ...baseRequest } = request;
      return invokeCheckedRead<AutoDraftDrawingResult>(
        "auto_draft_drawing_sheet",
        {
          ...baseRequest,
          ...(drawingStandard !== undefined ? { drawingStandard } : {}),
          ...(projection !== undefined ? { projection } : {}),
          ...(locale !== undefined ? { locale } : {}),
          ...(pdfFontMode !== undefined ? { pdfFontMode } : {}),
        },
        (result) => (
          result.status === "ok" &&
          typeof result.sheet_id === "string" &&
          typeof result.svg === "string" &&
          typeof result.drawing_json === "string" &&
          Array.isArray(result.views) &&
          Array.isArray(result.dimensions)
        ),
        signal,
      );
    },

    async renderProjectDrawingSheet(
      request: RenderProjectDrawingSheetRequest,
      signal?: AbortSignal,
    ): Promise<RenderProjectDrawingSheetResult> {
      return invokeCheckedRead<RenderProjectDrawingSheetResult>(
        "render_project_drawing_sheet",
        request,
        (result) => (
          result.status === "ok" &&
          typeof result.sheet_id === "string" &&
          typeof result.svg === "string" &&
          Array.isArray(result.views) &&
          Array.isArray(result.dimensions)
        ),
        signal,
      );
    },

    async startLiveAttach(projectPath) {
      await requireTauri("live_attach_start").invoke("live_attach_start", { projectPath });
    },

    stopLiveAttach(projectPath) {
      return requireTauri("live_attach_stop").invoke<void>("live_attach_stop", { projectPath });
    },

    closeLiveAttachDocument(projectPath) {
      return requireTauri("live_attach_close_document").invoke<void>("live_attach_close_document", { projectPath });
    },

    getLiveAttachActiveProject() {
      return requireTauri("live_attach_active_project").invoke<string | null>("live_attach_active_project");
    },

    async updateLiveAttachSelection(
      selectedTopoRefs: readonly string[],
      selectedNodeIds: readonly string[],
    ): Promise<void> {
      await requireTauri("live_attach_update_selection").invoke<void>("live_attach_update_selection", {
        selectedTopoRefs,
        selectedNodeIds,
      });
    },

    async getMcpSetupInfo(): Promise<McpSetupInfo> {
      return requireTauri("get_mcp_setup_info").invoke<McpSetupInfo>("get_mcp_setup_info");
    },

    async writeWorkspaceMcpConfig(target: McpConfigTarget): Promise<WriteMcpConfigResult> {
      return requireTauri("write_workspace_mcp_config").invoke<WriteMcpConfigResult>(
        "write_workspace_mcp_config",
        { request: { target } },
      );
    },

    async getAppUpdaterInfo(): Promise<AppUpdaterInfo> {
      return invokeCheckedRead<AppUpdaterInfo>(
        "get_app_updater_info",
        undefined,
        (value) => isValidAppUpdaterInfo(value) && hasValidUpdaterMessageFields(value as unknown as Record<string, unknown>),
      );
    },

    async checkAppUpdate(): Promise<AppUpdateCheckResult> {
      return invokeCheckedRead<AppUpdateCheckResult>("check_app_update", undefined, isValidAppUpdateCheckResult);
    },

    async installAppUpdate(
      request?: InstallAppUpdateRequest,
      onProgress?: (event: AppUpdaterProgressEvent) => void,
    ): Promise<AppUpdateInstallResult> {
      const invoker = requireTauri("install_app_update");
      const stop = onProgress
        ? await listenTauriEvent<AppUpdaterProgressEvent>(invoker, APP_UPDATER_PROGRESS_EVENT, onProgress)
        : () => {};
      try {
        const result = await invoker.invoke<AppUpdateInstallResult>(
          "install_app_update",
          request ? { request } : {},
        );
        if (!isValidAppUpdateInstallResult(result)) {
          throw new Error(translateDesktop("desktop.error.ipcResponse", { command: "install_app_update" }));
        }
        return result;
      } finally {
        stop();
      }
    },

    async recordUiLog(event: UiLogRecord, signal?: AbortSignal): Promise<void> {
      const invoker = requireTauri("record_ui_log");
      signal?.throwIfAborted();
      await invoker.invoke<void>("record_ui_log", { request: event });
      signal?.throwIfAborted();
    },

    async getPrivacySettings(signal?: AbortSignal): Promise<PrivacySettingsState> {
      return invokeCheckedRead<PrivacySettingsState>(
        "get_privacy_settings",
        undefined,
        isValidPrivacySettingsState,
        signal,
      );
    },

    async updatePrivacySettings(
      patch: PrivacySettingsPatch,
      signal?: AbortSignal,
    ): Promise<PrivacySettingsState> {
      return invokeCheckedRead<PrivacySettingsState>(
        "update_privacy_settings",
        patch,
        isValidPrivacySettingsState,
        signal,
      );
    },

    async resetInstallId(signal?: AbortSignal): Promise<PrivacySettingsState> {
      return invokeCheckedRead<PrivacySettingsState>(
        "reset_install_id",
        undefined,
        isValidPrivacySettingsState,
        signal,
      );
    },

    async submitTelemetryRollup(
      rollup: SessionRollupPayload,
      signal?: AbortSignal,
    ): Promise<TelemetryFlushResult> {
      return invokeCheckedRead<TelemetryFlushResult>(
        "submit_telemetry_rollup",
        rollup,
        isValidTelemetryFlushResult,
        signal,
      );
    },

    async previewTelemetrySample(signal?: AbortSignal): Promise<TelemetrySamplePreview> {
      return invokeCheckedRead<TelemetrySamplePreview>(
        "preview_telemetry_sample",
        undefined,
        isValidTelemetrySamplePreview,
        signal,
      );
    },

    async exportDiagnosticBundle(destPath?: string, signal?: AbortSignal): Promise<ExportBundleResult> {
      return invokeCheckedRead<ExportBundleResult>(
        "export_diagnostic_bundle",
        destPath !== undefined ? { dest_path: destPath } : {},
        isValidExportBundleResult,
        signal,
      );
    },

    async exportUsageSummary(
      options?: string | ExportUsageSummaryOptions,
      signal?: AbortSignal,
    ): Promise<ExportSummaryResult> {
      const request =
        typeof options === "string"
          ? { dest_path: options }
          : options
            ? {
                ...(options.destPath !== undefined ? { dest_path: options.destPath } : {}),
                ...(options.format !== undefined ? { format: options.format } : {}),
                ...(options.includeArchiveBase64 !== undefined
                  ? { include_archive_base64: options.includeArchiveBase64 }
                  : {}),
              }
            : {};
      return invokeCheckedRead<ExportSummaryResult>(
        "export_usage_summary",
        request,
        isValidExportSummaryResult,
        signal,
      );
    },

    async getLocalLogStats(signal?: AbortSignal): Promise<LocalLogStats> {
      return invokeCheckedRead<LocalLogStats>(
        "get_local_log_stats",
        undefined,
        isValidLocalLogStats,
        signal,
      );
    },

    async clearLocalLogs(signal?: AbortSignal): Promise<ClearLocalLogsResult> {
      return invokeCheckedRead<ClearLocalLogsResult>(
        "clear_local_logs",
        undefined,
        isValidClearLocalLogsResult,
        signal,
      );
    },
  };
}

export interface DesktopWindowControls {
  readonly supported: boolean;
  minimize(): Promise<void>;
  toggleMaximize(): Promise<boolean>;
  isMaximized(): Promise<boolean>;
  close(): Promise<void>;
  startDragging(): Promise<void>;
  setTitle(title: string): Promise<void>;
}

/**
 * Window chrome controls for frameless Tauri desktop windows (`decorations: false`).
 * Safely degrades to no-ops in browser standalone mode.
 */
export function createDesktopWindowControls(): DesktopWindowControls {
  const invoker = getTauriInvoker();
  if (!invoker) {
    return {
      supported: false,
      async minimize() {},
      async toggleMaximize() {
        return false;
      },
      async isMaximized() {
        return false;
      },
      async close() {},
      async startDragging() {},
      async setTitle() {},
    };
  }
  return {
    supported: true,
    async minimize() {
      await invoker.invoke<void>("window_minimize");
    },
    async toggleMaximize() {
      return invoker.invoke<boolean>("window_toggle_maximize");
    },
    async isMaximized() {
      return invoker.invoke<boolean>("window_is_maximized");
    },
    async close() {
      await invoker.invoke<void>("window_close");
    },
    async startDragging() {
      await invoker.invoke<void>("window_start_dragging");
    },
    async setTitle(title) {
      await invoker.invoke<void>("plugin:window|set_title", { value: title });
    },
  };
}
