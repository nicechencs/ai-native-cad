import {
  AI_AGENT_PROGRESS_EVENT,
  Cms2IpcUnavailableError,
  DESKTOP_FILE_DRAG_STATE_EVENT,
  DESKTOP_FILE_DROP_EVENT,
  StepExportDiscardError,
  ThreeMfExportDiscardError,
  createDesktopIpcClient,
  isExportDiscardError,
  isTauriRuntime,
  type AicadContainerHistoryIpc,
  type AiAgentProgressEvent,
  type AiAgentRunRequest,
  type AiAgentRunResult,
  type AnalyzeKclLspResult,
  type AppUpdateCheckResult,
  type AppUpdateInstallResult,
  type AppUpdaterInfo,
  type AppUpdaterProgressEvent,
  type AutoDraftDrawingResult,
  type AutoDraftDrawingSheetRequest,
  type DesktopDroppedFileInfo,
  type DesktopFileDragStateEvent,
  type DesktopFileDropEvent,
  type DesktopIpcClient,
  type DrawingStandardId,
  type ExportUsageSummaryOptions,
  type InstallAppUpdateRequest,
  type McpConfigTarget,
  type McpSetupInfo,
  type PdfFontMode,
  type WriteMcpConfigResult,
} from "../../../desktop/src/ipcBridge.ts";
import { transportExitCodeFrom } from "./cadSessionTransport.ts";
import type { CadApiSemanticCommand } from "../../../../packages/workbench-shared/src/apiCommands.ts";
import type { SupportedLocale } from "../../../../packages/workbench-shared/src/i18n/index.ts";
import {
  isValidClearLocalLogsResult,
  isValidExportBundleResult,
  isValidExportSummaryResult,
  isValidLocalLogStats,
  isValidPrivacySettingsState,
  isValidTelemetryFlushResult,
  isValidTelemetrySamplePreview,
  type ClearLocalLogsResult,
  type ExportBundleResult,
  type ExportSummaryResult,
  type HardwareOcctReport,
  type LocalLogFileEntry,
  type LocalLogStats,
  type PrivacySettingsPatch,
  type PrivacySettingsState,
  type SessionRollup,
  type SessionRollupPayload,
  type TelemetryFlushResult,
  type TelemetryRunMode,
  type TelemetrySamplePreview,
  type TelemetrySettings,
  type UiLogRecord,
} from "../../../../packages/workbench-shared/src/telemetry.ts";
import {
  createLazyCms2SceneMesh,
  type Cms2ArtifactMetadata,
  type DecodedCompactScene,
} from "../../../../packages/workbench-shared/src/cms2Decoder.ts";
import { decodeCms2EnvelopeAny, splitCms2Envelope } from "../../../../packages/workbench-shared/src/cms2V2Delta.ts";
import { Cms2DecodeWorkerClient } from "./cms2DecodeWorker.ts";

export {
  DESKTOP_FILE_DRAG_STATE_EVENT,
  DESKTOP_FILE_DROP_EVENT,
  StepExportDiscardError,
  ThreeMfExportDiscardError,
  isExportDiscardError,
};

export function classifyNativeAgentError(error: unknown): { readonly error_code: string; readonly error: string } {
  const message = error instanceof Error && error.message.trim() ? error.message : String(error);
  const structured = message.match(/^AICAD_ERROR:([A-Za-z0-9_]+):(.*)$/s);
  if (structured) {
    return { error_code: structured[1], error: structured[2].trim() };
  }
  if (/event\.listen not allowed|allow-listen|core:event:allow-listen/i.test(message)) {
    return {
      error_code: "event_listen_denied",
      error: translateStudio("workbench.backend.eventListenDenied"),
    };
  }
  return { error_code: "ipc_error", error: message };
}


import { getActiveStudioLocale, translateStudio } from "../core/i18n/catalog.ts";
import { evaluateDemoKclModel } from "../data/demoWorkbenchState.ts";
import { browserStepBlockedMessage, previewBrowserStep } from "../preview/stepPreview.ts";
import { DIAGNOSTIC_CODES } from "../types/schemaConstants.ts";
import type { CanonicalGraph, GraphPatch } from "../types/graphIr.ts";
import type { VerificationReport } from "../types/verification.ts";
import type {
  AiConfigStatus,
  AiProfileDraftInput,
  AiProfilesResponse,
  AiTestConnectionPayload,
  AiTestConnectionResult,
  CompilerDiagnostic,
  DiagnosticsReport,
  LspQueryResponse,
  SceneMeshPayload,
  WorkspaceAsset,
} from "../types/scene.ts";
import { generateFallbackDrawingSvg, generateFallbackDxfFromMesh } from "../utils/studioHelpers.ts";
import {
  TRACE_HEADER,
  TRANSPORT_IPC_FAILED,
  createTraceId,
  normalizeTraceId,
  readTraceId,
  traceIdFrom,
  transportCodeFrom,
  transportMessageFrom,
  withTraceHeader,
  type TransportError,
} from "../utils/trace.ts";

export type {
  AppUpdateCheckResult,
  AppUpdateInstallResult,
  AppUpdaterInfo,
  AppUpdaterProgressEvent,
  ClearLocalLogsResult,
  DesktopDroppedFileInfo,
  DesktopFileDragStateEvent,
  DesktopFileDropEvent,
  ExportBundleResult,
  ExportSummaryResult,
  ExportUsageSummaryOptions,
  HardwareOcctReport,
  InstallAppUpdateRequest,
  LocalLogFileEntry,
  LocalLogStats,
  McpConfigTarget,
  McpSetupInfo,
  PrivacySettingsPatch,
  PrivacySettingsState,
  SessionRollup,
  SessionRollupPayload,
  TelemetryFlushResult,
  TelemetryRunMode,
  TelemetrySamplePreview,
  TelemetrySettings,
  UiLogRecord,
  WriteMcpConfigResult,
  WorkspaceAsset,
  TransportError,
};

export interface WorkbenchDocument {
  readonly fileName: string;
  readonly source: string;
}

export interface WorkbenchModel {
  readonly diagnostics: DiagnosticsReport;
  readonly sceneMesh: SceneMeshPayload;
  /** Optional zero-copy decoded CMS2 compact scene when transported via CMS2. */
  readonly compactScene?: DecodedCompactScene;
  readonly origin: "host" | "demo" | "browser-step";
  /** Final id from the response header or body, otherwise the id this call sent. */
  readonly traceId?: string;
  /** Network, IPC, or host crash. Never a source-span diagnostic. */
  readonly transportError?: TransportError;
}

export interface WorkbenchGraphCompileRequest {
  readonly fileName: string;
  readonly graph: CanonicalGraph;
  readonly componentId?: string;
}

export interface WorkbenchGraphCompilation {
  readonly kcl: string;
  readonly graph: CanonicalGraph;
  readonly model: WorkbenchModel;
}

type WorkbenchLspDiagnostic = AnalyzeKclLspResult["diagnostics"][number]
  & Pick<CompilerDiagnostic, "message_key" | "message_args" | "rule_layer">;

export interface WorkbenchLspAnalysis extends Omit<LspQueryResponse, "backend">,
  Partial<Pick<AnalyzeKclLspResult, "file" | "status" | "variables" | "symbols">> {
  readonly backend: LspQueryResponse["backend"] | AnalyzeKclLspResult["backend"];
  readonly diagnostics?: readonly WorkbenchLspDiagnostic[];
}

export const STUDIO_WEB_EXPORTS = {
  iges: { label: "IGES", suffix: ".iges", mimeType: "model/iges", field: "igesContent", base64: false },
  urdf: { label: "URDF", suffix: ".urdf.zip", mimeType: "application/zip", field: "urdfBase64", base64: true },
  usda: { label: "OpenUSD (USDA)", suffix: ".usda", mimeType: "model/vnd.usda", field: "usdaContent", base64: false },
} as const;

export type StudioWebExportKind = keyof typeof STUDIO_WEB_EXPORTS;

export function isStudioWebExportKind(kind: string): kind is StudioWebExportKind {
  return Object.hasOwn(STUDIO_WEB_EXPORTS, kind);
}

export type ExportKind = "step" | "dxf" | "drawing" | "pdf" | "3mf" | "mesh" | StudioWebExportKind;
type HostExportKind = Exclude<ExportKind, "mesh">;
type HttpExportKind = Exclude<HostExportKind, "pdf">;

export interface WorkbenchExportOptions {
  readonly allowNonAuthoritativePreview?: boolean;
  readonly drawingStandard?: DrawingStandardId;
  readonly pdfFontMode?: PdfFontMode;
  readonly locale?: string;
  readonly drawingJson?: string;
}

export interface WorkbenchExport {
  readonly message: string;
  readonly download?: {
    readonly filename: string;
    readonly content: string | Uint8Array<ArrayBuffer>;
    readonly mimeType: string;
  };
  readonly traceId?: string;
}

interface AicadRevisionRequest {
  readonly expectedSeq?: number;
  readonly expectedBranch?: string;
  readonly branch?: string;
}

export interface AicadContainerHistory {
  readonly canRollback: boolean;
  readonly oplogLen: number;
  readonly headSeq: number | null;
  readonly previousSeq: number | null;
  readonly branch?: string | null;
}

export interface PreviewBranchRequest {
  readonly projectPath: string;
  readonly branchName: string;
  readonly branchRevision?: number;
  readonly mainRevision?: number;
}

export interface PreviewBranchActionResult {
  readonly ok: boolean;
  readonly action: "diff" | "commit_preview" | "discard_preview";
  readonly branch: string;
  readonly diff?: unknown;
  readonly revision?: number;
  readonly activeBranch?: string;
  readonly kcl?: string;
  readonly traceId?: string;
}

interface LiveAttachUiResult {
  readonly revision: number;
  readonly active_branch: string;
}

type LiveAttachStatus = LiveAttachUiResult;

export interface SubmitTelemetryRollupOptions {
  readonly signal?: AbortSignal;
  readonly keepalive?: boolean;
}

export interface WorkbenchBackend {
  readonly kind: "tauri" | "http";
  readonly liveAttach?: {
    start(projectPath: string): Promise<void>;
    stop(projectPath: string): Promise<void>;
    closeDocument(projectPath: string): Promise<void>;
    getActiveProject(): Promise<string | null>;
    updateSelection?(selectedTopoRefs: readonly string[], selectedNodeIds: readonly string[]): Promise<void>;
    getStatus?(): Promise<LiveAttachStatus>;
    applyUiCommands?(expectedRevision: number, commands: readonly CadApiSemanticCommand[]): Promise<LiveAttachUiResult>;
  };
  compile(document: WorkbenchDocument, signal: AbortSignal): Promise<WorkbenchModel>;
  compileGraph?(request: WorkbenchGraphCompileRequest, signal: AbortSignal): Promise<WorkbenchGraphCompilation>;
  verify?(source: string, signal: AbortSignal): Promise<{ report: VerificationReport; graph: CanonicalGraph }>;
  analyzeLsp?(source: string, line: number, col: number, signal: AbortSignal, locale?: SupportedLocale, fileName?: string): Promise<WorkbenchLspAnalysis>;
  listAssets(): Promise<readonly WorkspaceAsset[]>;
  uploadAsset(name: string, bytes: ArrayBuffer): Promise<WorkspaceAsset>;
  registerAssetHandle?(relativePath: string): Promise<WorkspaceAsset>;
  inspectAsset(asset: WorkspaceAsset): Promise<unknown>;
  exportArtifact(kind: HostExportKind, document: WorkbenchDocument, model: WorkbenchModel, signal: AbortSignal, options?: WorkbenchExportOptions): Promise<WorkbenchExport>;
  autoDraftDrawingSheet?(request: AutoDraftDrawingSheetRequest, signal?: AbortSignal): Promise<AutoDraftDrawingResult>;
  getAiConfig(signal: AbortSignal): Promise<AiConfigStatus | null>;
  getAiProfiles?(signal: AbortSignal): Promise<AiProfilesResponse | null>;
  saveAiProfiles?(
    payload: { readonly activeProfileId: string | null; readonly profiles: readonly AiProfileDraftInput[] },
    signal?: AbortSignal,
  ): Promise<AiProfilesResponse | null>;
  testAiConnection?(payload: AiTestConnectionPayload, signal?: AbortSignal): Promise<AiTestConnectionResult>;
  requestAi(body: unknown, signal: AbortSignal): Promise<Response | null>;
  diffPreviewBranch?(request: PreviewBranchRequest, signal?: AbortSignal): Promise<PreviewBranchActionResult>;
  commitPreviewBranch?(request: PreviewBranchRequest, signal?: AbortSignal): Promise<PreviewBranchActionResult>;
  discardPreviewBranch?(request: PreviewBranchRequest, signal?: AbortSignal): Promise<PreviewBranchActionResult>;
  initAicadProject?(req: {
    relativeDir: string;
    name: string;
    format?: "directory" | "sharded_directory" | "sqlite" | "archive";
  }): Promise<{ projectName: string; projectPath: string }>;
  applyAicadPatch?(req: {
    projectPath: string;
    patch: GraphPatch;
    branch?: string;
  }): Promise<{ patchId: string; projectPath: string }>;
  emitAicadKcl?(req: { projectPath: string }): Promise<{ kcl: string }>;
  openAicadDocument?(req: { projectPath: string }): Promise<{
    projectPath: string;
    projectName: string;
    documentKind?: "part" | "assembly";
    documentId?: string;
    savedRevision?: number;
    sourceHash?: string;
    source: string;
    graph: CanonicalGraph;
    history: AicadContainerHistory;
  }>;
  importAicadDocument?(fileName: string, contentsBase64: string): Promise<{
    projectPath: string;
    projectName: string;
    documentKind?: "part" | "assembly";
    documentId?: string;
    savedRevision?: number;
    sourceHash?: string;
    source: string;
    graph: CanonicalGraph;
    history?: AicadContainerHistory;
  }>;
  importDroppedAicadDocument?(dropId: string): Promise<{
    projectPath: string;
    projectName: string;
    documentKind?: "part" | "assembly";
    documentId?: string;
    savedRevision?: number;
    sourceHash?: string;
    source: string;
    graph: CanonicalGraph;
    history?: AicadContainerHistory;
  }>;
  saveAicadDocument?(request: AicadRevisionRequest & {
    projectPath: string;
    projectName: string;
    source: string;
    graph?: CanonicalGraph;
    documentKind?: "part" | "assembly";
    requestId?: string;
    traceId?: string;
    documentId?: string;
    clientRevision?: number;
  }): Promise<{
    projectPath: string;
    projectName: string;
    documentKind?: "part" | "assembly";
    documentId?: string;
    savedRevision?: number;
    sourceHash?: string;
    requestId?: string;
    traceId?: string;
    clientRevision?: number;
    source?: string;
    graph?: CanonicalGraph;
    contentsBase64?: string;
    history?: AicadContainerHistory;
  }>;
  undoAicadContainer?(request: AicadRevisionRequest & { projectPath: string }): Promise<{
    projectPath: string;
    projectName: string;
    documentKind?: "part" | "assembly";
    documentId?: string;
    savedRevision?: number;
    sourceHash?: string;
    source: string;
    graph: CanonicalGraph;
    history: AicadContainerHistory;
  }>;
  cancelActiveExports?(): Promise<void>;
  getAppUpdaterInfo?(): Promise<AppUpdaterInfo>;
  checkAppUpdate?(): Promise<AppUpdateCheckResult>;
  installAppUpdate?(
    request?: InstallAppUpdateRequest,
    onProgress?: (event: AppUpdaterProgressEvent) => void,
  ): Promise<AppUpdateInstallResult>;
  getMcpSetupInfo?(): Promise<McpSetupInfo>;
  writeWorkspaceMcpConfig?(target: McpConfigTarget): Promise<WriteMcpConfigResult>;
  recordUiLog?(event: UiLogRecord, signal?: AbortSignal): Promise<void>;
  getPrivacySettings?(signal?: AbortSignal): Promise<PrivacySettingsState>;
  updatePrivacySettings?(patch: PrivacySettingsPatch, signal?: AbortSignal): Promise<PrivacySettingsState>;
  resetInstallId?(signal?: AbortSignal): Promise<PrivacySettingsState>;
  submitTelemetryRollup?(
    rollup: SessionRollupPayload,
    signalOrOptions?: AbortSignal | SubmitTelemetryRollupOptions,
  ): Promise<TelemetryFlushResult>;
  previewTelemetrySample?(signal?: AbortSignal): Promise<TelemetrySamplePreview>;
  exportDiagnosticBundle?(destPath?: string, signal?: AbortSignal): Promise<ExportBundleResult>;
  exportUsageSummary?(options?: string | ExportUsageSummaryOptions, signal?: AbortSignal): Promise<ExportSummaryResult>;
  getLocalLogStats?(signal?: AbortSignal): Promise<LocalLogStats>;
  clearLocalLogs?(signal?: AbortSignal): Promise<ClearLocalLogsResult>;
}

export class WorkbenchUnavailableError extends Error {
  readonly traceId: string;

  constructor(message: string, traceId = createTraceId()) {
    super(message);
    this.name = "WorkbenchUnavailableError";
    this.traceId = traceId;
  }
}

/** Host call failed. The UI shows this beside source diagnostics, not as a fake span. */
export class WorkbenchTransportError extends Error {
  readonly code: string;
  readonly traceId: string;
  readonly operation?: string;
  readonly exitCode?: number;

  constructor(error: TransportError & { readonly exitCode?: number }) {
    super(error.message);
    this.name = "WorkbenchTransportError";
    this.code = error.code || TRANSPORT_IPC_FAILED;
    this.traceId = error.traceId;
    this.operation = error.operation;
    this.exitCode = error.exitCode;
  }

  toInfo(): TransportError & { readonly exitCode?: number } {
    return {
      code: this.code,
      message: this.message,
      traceId: this.traceId,
      ...(this.operation ? { operation: this.operation } : {}),
      ...(this.exitCode !== undefined ? { exitCode: this.exitCode } : {}),
    };
  }
}

const offlineMessage = () => translateStudio("workbench.backend.offline");

export const EMPTY_SCENE: SceneMeshPayload = {
  format_version: "0.1", part_name: "", units: "mm", faces: [], edges: [], edit_handles: [],
};

/** Empty report. Source diagnostics come from the compiler, not from a transport failure. */
export function compileErrorReport(file: string): DiagnosticsReport {
  return {
    status: "ok",
    file,
    diagnostics: [],
    metrics: { watertight: false, volume_mm3: 0, bbox_mm: { min: [0, 0, 0], max: [0, 0, 0] }, face_count: 0, edge_count: 0 },
  };
}

export function transportErrorFrom(error: unknown, traceId: string, operation: string): TransportError & { readonly exitCode?: number } {
  if (error instanceof WorkbenchTransportError) {
    return {
      ...error.toInfo(),
      traceId: error.traceId || traceId,
      operation: error.operation ?? operation,
    };
  }
  if (error instanceof WorkbenchUnavailableError) {
    return {
      code: TRANSPORT_IPC_FAILED,
      message: error.message,
      traceId: error.traceId || traceId,
      operation,
    };
  }
  const message = error instanceof Error && error.message.trim()
    ? error.message
    : translateStudio("workbench.backend.requestFailed");
  return {
    code: TRANSPORT_IPC_FAILED,
    message,
    traceId: traceIdFrom(error) ?? traceId,
    operation,
  };
}

export function transportFailureModel(file: string, error: TransportError): WorkbenchModel {
  return {
    origin: "host",
    sceneMesh: EMPTY_SCENE,
    diagnostics: compileErrorReport(file),
    traceId: error.traceId,
    transportError: error,
  };
}

interface HttpGraphBuild extends HttpBuild {
  readonly graph: CanonicalGraph;
  readonly kcl: string;
  readonly cms2Base64?: string;
}

interface HttpBuild {
  readonly ok?: boolean;
  readonly code?: string;
  readonly transport_error?: string;
  readonly exit_code?: number;
  readonly exitCode?: number;
  readonly diagnostics?: DiagnosticsReport;
  readonly sceneMesh?: SceneMeshPayload | null;
  readonly stepContent?: string;
  readonly stepAuthoritative?: boolean;
  readonly stepMessage?: string;
  readonly dxfContent?: string;
  readonly dxfIsCutProfile?: boolean;
  readonly drawingSvg?: string;
  readonly threemfBase64?: string;
  readonly igesContent?: string;
  readonly urdfBase64?: string;
  readonly usdaContent?: string;
  readonly trace_id?: string;
  readonly traceId?: string;
}

function hasLazyOrArrayProp(mesh: SceneMeshPayload, key: "faces" | "edges"): boolean {
  const desc = Object.getOwnPropertyDescriptor(mesh, key);
  if (desc && typeof desc.get === "function") return true;
  return Array.isArray(mesh[key]);
}

function isValidSceneMesh(mesh: SceneMeshPayload | null | undefined): mesh is SceneMeshPayload {
  return Boolean(
    mesh &&
    hasLazyOrArrayProp(mesh, "faces") &&
    hasLazyOrArrayProp(mesh, "edges") &&
    Array.isArray(mesh.edit_handles),
  );
}

function hostModel(
  diagnostics: DiagnosticsReport,
  sceneMesh: SceneMeshPayload | null | undefined,
  traceId: string,
  compactScene?: DecodedCompactScene,
): WorkbenchModel {
  if (!Array.isArray(diagnostics?.diagnostics) || !diagnostics.metrics?.bbox_mm) {
    throw new WorkbenchTransportError({
      code: TRANSPORT_IPC_FAILED,
      message: translateStudio("workbench.backend.invalidDiagnostics"),
      traceId,
      operation: "compile",
    });
  }
  if (diagnostics.status === "error") {
    // Keep a rolled-back solid when the compiler still sent its mesh. An error
    // with no faces stays an empty viewport instead of a demo stand-in.
    if (compactScene && compactScene.instances.length > 0 && isValidSceneMesh(sceneMesh)) {
      return { diagnostics, sceneMesh, compactScene, origin: "host", traceId };
    }
    if (isValidSceneMesh(sceneMesh) && sceneMesh.faces.length > 0) {
      return {
        diagnostics,
        sceneMesh,
        ...(compactScene ? { compactScene } : {}),
        origin: "host",
        traceId,
      };
    }
    return { diagnostics, sceneMesh: EMPTY_SCENE, origin: "host", traceId };
  }
  if (diagnostics.status !== "ok" || !isValidSceneMesh(sceneMesh)) {
    throw new WorkbenchTransportError({
      code: TRANSPORT_IPC_FAILED,
      message: translateStudio("workbench.backend.invalidMesh"),
      traceId,
      operation: "compile",
    });
  }
  return {
    diagnostics,
    sceneMesh,
    ...(compactScene ? { compactScene } : {}),
    origin: "host",
    traceId,
  };
}

/** Bytes for one requested format. A DXF rejection does not discard STEP, 3MF, or SVG that this build already wrote. */
export function selectHostExport(
  kind: HttpExportKind,
  build: HttpBuild,
): { content: string; message: string } | { error: string } {
  const failure = build.diagnostics?.diagnostics?.find((item) => item.severity === "error")?.message
    ?? translateStudio("workbench.backend.exportFailed");
  if (kind === "dxf") {
    if (!build.dxfContent) return { error: failure };
    return {
      content: build.dxfContent,
      message: build.dxfIsCutProfile
        ? translateStudio("workbench.backend.downloadedDxfCut")
        : translateStudio("workbench.backend.downloadedDxfPreview"),
    };
  }
  if (kind === "3mf") {
    if (!build.threemfBase64) return { error: failure };
    return { content: build.threemfBase64, message: translateStudio("workbench.backend.downloadedThreeMf") };
  }
  if (kind === "step") {
    if (!build.stepContent) return { error: failure };
    if (typeof build.stepMessage === "string" && build.stepMessage.trim()) {
      return { content: build.stepContent, message: build.stepMessage };
    }
    if (build.stepAuthoritative === false || build.diagnostics?.metrics?.kernel_authoritative === false) {
      return {
        content: build.stepContent,
        message: translateStudio("workbench.backend.exportedPreviewStep"),
      };
    }
    return { content: build.stepContent, message: translateStudio("workbench.backend.downloadedStep") };
  }
  if (isStudioWebExportKind(kind)) {
    const { field, label } = STUDIO_WEB_EXPORTS[kind];
    const content = build[field];
    if (typeof content !== "string" || !content.trim()) return { error: failure };
    return {
      content,
      message: kind === "urdf"
        ? translateStudio("workbench.backend.downloadedUrdf")
        : translateStudio("workbench.backend.downloadedWebFormat", { label }),
    };
  }
  if (!build.drawingSvg) return { error: failure };
  return { content: build.drawingSvg, message: translateStudio("workbench.backend.downloadedDrawingSvg") };
}

function httpModel(build: HttpBuild, traceId: string): WorkbenchModel {
  // `traceId` is already header, then body, then the id this call sent.
  const finalTraceId = normalizeTraceId(traceId) ?? readTraceId(undefined, build, traceId);
  const transportCode = transportCodeFrom(build);
  const rawTransportMsg = typeof build.transport_error === "string" ? build.transport_error.trim() : "";
  if (transportCode === TRANSPORT_IPC_FAILED || rawTransportMsg) {
    throw new WorkbenchTransportError({
      code: transportCode ?? TRANSPORT_IPC_FAILED,
      exitCode: transportExitCodeFrom(build),
      message: rawTransportMsg || transportMessageFrom(build, translateStudio("workbench.backend.ipcFailed")),
      traceId: finalTraceId,
      operation: "compile",
    });
  }
  if (!build.diagnostics || (build.ok === false && build.diagnostics.status === "ok")) {
    throw new WorkbenchTransportError({
      code: transportCode ?? TRANSPORT_IPC_FAILED,
      message: translateStudio("workbench.backend.invalidDiagnostics"),
      traceId: finalTraceId,
      operation: "compile",
    });
  }
  return hostModel(build.diagnostics, build.sceneMesh, finalTraceId);
}

export function aiPreviewFromResponse(backend: WorkbenchBackend, payload: Record<string, unknown>): WorkbenchModel | undefined {
  // The HTTP agent uses the same workspace as HTTP compile; Tauri builds against its own workspace.
  if (backend.kind !== "http") return undefined;
  const traceId = readTraceId(undefined, payload, createTraceId());
  try {
    return httpModel(payload as HttpBuild, traceId);
  } catch (error) {
    if (payload.ok !== false) return undefined;
    const info = error instanceof WorkbenchTransportError
      ? { ...error.toInfo(), message: translateStudio("workbench.backend.aiCompileFailed"), operation: "ai-preview" }
      : transportErrorFrom(error, traceId, "ai-preview");
    return transportFailureModel("ai_generated.kcl", {
      ...info,
      message: translateStudio("workbench.backend.aiCompileFailed"),
      operation: "ai-preview",
    });
  }
}

export async function compileWorkbenchPreview(backend: WorkbenchBackend, document: WorkbenchDocument, signal: AbortSignal): Promise<WorkbenchModel> {
  signal.throwIfAborted();
  try {
    const model = await backend.compile(document, signal);
    signal.throwIfAborted();
    return model;
  } catch (error) {
    signal.throwIfAborted();
    if (backend.kind === "http" && error instanceof WorkbenchUnavailableError) {
      const blocked = browserStepBlockedMessage(document.source);
      if (blocked) throw new Error(blocked);
      const step = await previewBrowserStep(document.source, signal);
      signal.throwIfAborted();
      if (step) return { ...step, origin: "browser-step", traceId: error.traceId };
      if (/\bimport\s*::\s*(?:mesh|step)\s*\(/.test(document.source)) throw error;
      return { ...evaluateDemoKclModel(document.source), origin: "demo", traceId: error.traceId };
    }
    if (error instanceof WorkbenchTransportError || backend.kind === "tauri") {
      return transportFailureModel(document.fileName, transportErrorFrom(error, traceIdFrom(error) ?? createTraceId(), "compile"));
    }
    throw error;
  }
}

const EXPORT_FILES = {
  ...STUDIO_WEB_EXPORTS,
  step: { suffix: ".step", mimeType: "application/step" },
  dxf: { suffix: ".dxf", mimeType: "application/dxf" },
  drawing: { suffix: "_drawing.svg", mimeType: "image/svg+xml" },
  pdf: { suffix: "_drawing.pdf", mimeType: "application/pdf" },
  "3mf": { suffix: ".3mf", mimeType: "model/3mf" },
  mesh: { suffix: ".mesh.json", mimeType: "application/json" },
} as const;

const NATIVE_EXPORT_METHODS = {
  dxf: "exportDxfDrawing",
  drawing: "exportDrawingSvg",
  "3mf": "exportThreeMf",
} as const;

function decodeBase64Bytes(base64: string): Uint8Array<ArrayBuffer> {
  const clean = base64.replace(/\s+/g, "");
  if (typeof atob === "function") {
    const binary = atob(clean);
    const bytes = new Uint8Array(new ArrayBuffer(binary.length));
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  }
  const buf = Buffer.from(clean, "base64");
  const bytes = new Uint8Array(new ArrayBuffer(buf.byteLength));
  bytes.set(buf);
  return bytes;
}

function downloadArtifact(
  kind: ExportKind,
  partName: string,
  content: string | Uint8Array<ArrayBuffer>,
  message: string,
  traceId?: string,
): WorkbenchExport {
  const { suffix, mimeType } = EXPORT_FILES[kind];
  return {
    message,
    download: { filename: `${partName}${suffix}`, content, mimeType },
    ...(traceId ? { traceId } : {}),
  };
}

function previewExport(kind: "dxf" | "drawing", { sceneMesh, diagnostics, traceId }: WorkbenchModel): WorkbenchExport {
  const partName = sceneMesh.part_name || "model";
  return kind === "dxf"
    ? downloadArtifact(kind, partName, generateFallbackDxfFromMesh(sceneMesh), translateStudio("workbench.backend.downloadedDxfPreview"), traceId)
    : downloadArtifact(kind, partName, generateFallbackDrawingSvg(sceneMesh, diagnostics.metrics, {}), translateStudio("workbench.backend.downloadedPreviewDrawingSvg"), traceId);
}

export async function exportWorkbenchModel(backend: WorkbenchBackend, kind: ExportKind, document: WorkbenchDocument, model: WorkbenchModel, signal: AbortSignal, options?: WorkbenchExportOptions): Promise<WorkbenchExport> {
  signal.throwIfAborted();
  const { diagnostics, sceneMesh, origin } = model;
  if (diagnostics.status !== "ok" || model.transportError) {
    throw new Error(translateStudio("workbench.backend.exportFixCompileFirst"));
  }
  if (kind === "mesh") {
    const content = JSON.stringify(sceneMesh, (_key, value) =>
      value instanceof Float64Array || value instanceof Uint32Array ? Array.from(value) : value, 2);
    return downloadArtifact(kind, sceneMesh.part_name || "model", content, translateStudio("workbench.backend.downloadedMeshJson"), model.traceId);
  }
  if (origin === "host") return backend.exportArtifact(kind, document, model, signal, options);
  if (kind === "step") throw new Error(translateStudio("workbench.backend.stepRequiresService"));
  if (kind === "3mf") throw new Error(translateStudio("workbench.backend.threeMfRequiresService"));
  if (isStudioWebExportKind(kind)) {
    throw new Error(translateStudio("workbench.backend.webFormatRequiresService", { label: STUDIO_WEB_EXPORTS[kind].label }));
  }
  if (kind === "pdf") throw new Error(translateStudio("workbench.backend.pdfRequiresDesktop"));
  return previewExport(kind, model);
}

function jsonPost(body: unknown, signal?: AbortSignal): RequestInit {
  return { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body), signal };
}

function responseWithTrace(response: Response, traceId: string): Response {
  if (normalizeTraceId(response.headers.get(TRACE_HEADER))) return response;
  const headers = new Headers(response.headers);
  headers.set(TRACE_HEADER, traceId);
  return new Response(response.body, { status: response.status, statusText: response.statusText, headers });
}

export function createHttpWorkbenchBackend(fetcher: typeof fetch = fetch): WorkbenchBackend {
  async function request(path: string, init: RequestInit | undefined, operation: string, traceId = createTraceId()): Promise<{ response: Response; traceId: string }> {
    try {
      const response = await fetcher(path, withTraceHeader(init, traceId));
      return { response, traceId: readTraceId(response.headers.get(TRACE_HEADER), undefined, traceId) };
    } catch (error) {
      init?.signal?.throwIfAborted();
      if (error instanceof TypeError) throw new WorkbenchUnavailableError(offlineMessage(), traceId);
      throw new WorkbenchTransportError({
        code: TRANSPORT_IPC_FAILED,
        message: error instanceof Error && error.message.trim() ? error.message : offlineMessage(),
        traceId,
        operation,
      });
    }
  }

  async function json<T>(path: string, init: RequestInit | undefined, operation: string, requestedTraceId?: string): Promise<{ value: T; traceId: string }> {
    const { response, traceId } = await request(path, init, operation, requestedTraceId);
    const type = response.headers.get("content-type") ?? "";
    const body = await response.json().catch(() => null);
    const finalTraceId = readTraceId(response.headers.get(TRACE_HEADER), body, traceId);
    init?.signal?.throwIfAborted();
    // Static React hosts can answer with a 404/405 or the SPA HTML instead of an API response.
    if ((!type.includes("json") && [404, 405].includes(response.status)) ||
        (response.ok && type.includes("text/html"))) {
      throw new WorkbenchUnavailableError(offlineMessage(), finalTraceId);
    }
    if (!response.ok || !body) {
      throw new WorkbenchTransportError({
        code: transportCodeFrom(body) ?? TRANSPORT_IPC_FAILED,
        message: transportMessageFrom(body, translateStudio("workbench.backend.httpRequestFailed", { status: response.status })),
        exitCode: transportExitCodeFrom(body),
        traceId: finalTraceId,
        operation,
      });
    }
    return { value: body as T, traceId: finalTraceId };
  }

  function build(
    document: WorkbenchDocument,
    previewOnly: boolean,
    signal: AbortSignal,
    operation: string,
    exportKind?: HttpExportKind,
    allowNonAuthoritativePreview?: boolean,
  ): Promise<{ value: HttpBuild; traceId: string }> {
    const payload = exportKind
      ? {
          file: document.fileName,
          source: document.source,
          previewOnly,
          exportKind,
          ...(exportKind === "step"
            ? { allowNonAuthoritativePreview: Boolean(allowNonAuthoritativePreview) }
            : {}),
        }
      : { file: document.fileName, source: document.source, previewOnly };
    return json<HttpBuild>("/api/compile", jsonPost(payload, signal), operation);
  }

  async function loadAicadDocument(path: string, req: AicadRevisionRequest & { projectPath: string }, operation: string) {
    const { value } = await json<AicadDocumentWire>(path, jsonPost({
      project_path: req.projectPath,
      ...aicadRevisionWire(req, operation),
    }), operation);
    return normalizeAicadDocument(value);
  }

  return {
    kind: "http",
    async compile(document, signal) {
      const payload = { file: document.fileName, source: document.source, previewOnly: true };
      const init: RequestInit = {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Accept: "application/vnd.aicad.cm2e, application/json",
        },
        body: JSON.stringify(payload),
        signal,
      };
      const { response, traceId } = await request("/api/compile", init, "compile");
      const type = (response.headers.get("content-type") ?? "").toLowerCase();
      if (
        response.ok &&
        (type.includes("application/octet-stream") || type.includes("application/vnd.aicad.cm2e"))
      ) {
        const buffer = await response.arrayBuffer();
        return decodeCms2WorkbenchModelAsync(buffer, { fallbackTraceId: traceId, signal });
      }
      const body = await response.json().catch(() => null);
      const finalTraceId = readTraceId(response.headers.get(TRACE_HEADER), body, traceId);
      signal.throwIfAborted();
      if (
        (!type.includes("json") && [404, 405].includes(response.status)) ||
        (response.ok && type.includes("text/html"))
      ) {
        throw new WorkbenchUnavailableError(offlineMessage(), finalTraceId);
      }
      if (!response.ok || !body) {
        throw new WorkbenchTransportError({
          code: transportCodeFrom(body) ?? TRANSPORT_IPC_FAILED,
          message: transportMessageFrom(body, translateStudio("workbench.backend.httpRequestFailed", { status: response.status })),
          exitCode: transportExitCodeFrom(body),
          traceId: finalTraceId,
          operation: "compile",
        });
      }
      return httpModel(body as HttpBuild, finalTraceId);
    },
    async compileGraph({ fileName, graph, componentId }, signal) {
      signal.throwIfAborted();
      const { value, traceId } = await json<HttpGraphBuild>(
        "/api/compile-graph",
        jsonPost({ file: fileName, graph, componentId, previewOnly: true, format: "cms2" }, signal),
        "compile-graph",
      );
      try {
        if (typeof value.kcl !== "string" || !value.kcl.trim() ||
            typeof value.graph?.graph_id !== "string" || !value.graph.graph_id.trim()) {
          throw new Error(translateStudio("workbench.backend.invalidGraphOrKcl"));
        }
        const model = value.cms2Base64
          ? {
              ...await decodeCms2WorkbenchModelAsync(decodeBase64Bytes(value.cms2Base64), {
                fallbackTraceId: traceId,
                signal,
              }),
              traceId,
            }
          : httpModel(value, traceId);
        return { kcl: value.kcl, graph: value.graph, model };
      } catch (error) {
        signal.throwIfAborted();
        throw new WorkbenchTransportError({ ...transportErrorFrom(error, traceId, "compile-graph"), traceId, operation: "compile-graph" });
      }
    },
    async verify(source, signal) {
      return (await json<{ report: VerificationReport; graph: CanonicalGraph }>(
        "/api/verify", jsonPost({ source }, signal), "verify",
      )).value;
    },
    async analyzeLsp(source, line, col, signal, locale = getActiveStudioLocale(), fileName) {
      signal.throwIfAborted();
      return (await json<WorkbenchLspAnalysis>(
        "/api/lsp", jsonPost({ file: fileName, source, line, col, locale }, signal), "analyze-lsp",
      )).value;
    },
    async listAssets() {
      return (await json<{ assets: WorkspaceAsset[] }>("/api/assets", undefined, "list-assets")).value.assets;
    },
    async uploadAsset(name, bytes) {
      return (await json<{ asset: WorkspaceAsset }>(`/api/assets?name=${encodeURIComponent(name)}`, {
        method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: bytes,
      }, "upload-asset")).value.asset;
    },
    async registerAssetHandle(relativePath) {
      return (await json<{ asset: WorkspaceAsset }>(
        "/api/assets/handle",
        jsonPost({ path: relativePath }),
        "register-asset-handle",
      )).value.asset;
    },
    async inspectAsset(asset) {
      return (await json("/api/inspect-asset", jsonPost({ path: asset.path }), "inspect-asset")).value;
    },
    async exportArtifact(kind, document, model, signal, options) {
      signal.throwIfAborted();
      // The Web compile route publishes SVG but has no PDF export.
      if (kind === "pdf") throw new Error(translateStudio("workbench.backend.pdfRequiresDesktop"));
      const built = await build(
        document,
        false,
        signal,
        "export",
        kind,
        options?.allowNonAuthoritativePreview,
      );
      const traceId = normalizeTraceId(built.traceId) ?? built.traceId;
      const selected = selectHostExport(kind, built.value);
      if ("error" in selected) {
        throw Object.assign(new Error(selected.error), traceId ? { traceId } : {});
      }
      const isBase64 = kind === "3mf" || (isStudioWebExportKind(kind) && STUDIO_WEB_EXPORTS[kind].base64);
      const content = isBase64 ? decodeBase64Bytes(selected.content) : selected.content;
      return downloadArtifact(kind, model.sceneMesh.part_name || "model", content, selected.message, traceId);
    },
    async autoDraftDrawingSheet({ traceId, ...body }, signal) {
      signal?.throwIfAborted();
      return (await json<AutoDraftDrawingResult>(
        "/api/drawing/auto-draft", jsonPost(body, signal), "auto-draft-drawing", normalizeTraceId(traceId),
      )).value;
    },
    async getAiConfig(signal) {
      const { value: config } = await json<Partial<AiConfigStatus>>("/api/ai-config", { signal }, "ai-config");
      return typeof config.default_provider === "string" && typeof config.has_openai_key === "boolean" &&
        typeof config.has_gemini_key === "boolean" ? config as AiConfigStatus : null;
    },
    async getAiProfiles(signal) {
      try {
        const { value } = await json<Partial<AiProfilesResponse>>("/api/ai-profiles", { signal }, "ai-profiles");
        if (!Array.isArray(value?.profiles)) return null;
        return {
          storage: value.storage === "server-file" ? "server-file" : "browser-local",
          activeProfileId: typeof value.activeProfileId === "string" ? value.activeProfileId : null,
          profiles: value.profiles,
          ...(value.envStatus ? { envStatus: value.envStatus } : {}),
        };
      } catch (error) {
        if (error instanceof WorkbenchUnavailableError) return null;
        throw error;
      }
    },
    async saveAiProfiles(payload, signal) {
      try {
        const { value } = await json<Partial<AiProfilesResponse>>(
          "/api/ai-profiles",
          {
            method: "PUT",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(payload),
            signal,
          },
          "ai-profiles-save",
        );
        if (!Array.isArray(value?.profiles)) return null;
        return {
          storage: value.storage === "server-file" ? "server-file" : "browser-local",
          activeProfileId: typeof value.activeProfileId === "string" ? value.activeProfileId : null,
          profiles: value.profiles,
          ...(value.envStatus ? { envStatus: value.envStatus } : {}),
        };
      } catch (error) {
        if (error instanceof WorkbenchUnavailableError) return null;
        throw error;
      }
    },
    async testAiConnection(payload, signal) {
      const { value } = await json<AiTestConnectionResult>("/api/ai-test", jsonPost(payload, signal), "ai-test");
      return value;
    },
    async requestAi(body, signal) {
      const missing = (response: Response) => [404, 405].includes(response.status) ||
        (response.ok && response.headers.get("content-type")?.includes("text/html"));
      const post = async (path: string) => {
        const { response, traceId } = await request(path, jsonPost(body, signal), "ai-request");
        return responseWithTrace(response, traceId);
      };
      try {
        const stream = await post("/api/agent-generate-stream");
        if (!missing(stream)) return stream;
        void stream.body?.cancel().catch(() => {});
        const sync = await post("/api/agent-generate");
        if (!missing(sync)) return sync;
        void sync.body?.cancel().catch(() => {});
        return null;
      } catch (error) {
        if (error instanceof WorkbenchUnavailableError) return null;
        throw error;
      }
    },
    async diffPreviewBranch(req, signal) {
      const { value, traceId } = await json<Record<string, unknown>>(
        "/api/project/preview/diff",
        jsonPost({ relativePath: req.projectPath, branchName: req.branchName }, signal),
        "preview-diff",
      );
      return normalizePreviewBranchResult("diff", req.branchName, value, traceId);
    },
    async commitPreviewBranch(req, signal) {
      const { value, traceId } = await json<Record<string, unknown>>(
        "/api/project/preview/commit",
        jsonPost({
          relativePath: req.projectPath,
          branchName: req.branchName,
          ...(req.branchRevision !== undefined ? { branch_revision: req.branchRevision } : {}),
          ...(req.mainRevision !== undefined ? { main_revision: req.mainRevision } : {}),
        }, signal),
        "preview-commit",
      );
      return normalizePreviewBranchResult("commit_preview", req.branchName, value, traceId);
    },
    async discardPreviewBranch(req, signal) {
      const { value, traceId } = await json<Record<string, unknown>>(
        "/api/project/preview/discard",
        jsonPost({
          relativePath: req.projectPath,
          branchName: req.branchName,
          ...(req.branchRevision !== undefined ? { branch_revision: req.branchRevision } : {}),
          ...(req.mainRevision !== undefined ? { main_revision: req.mainRevision } : {}),
        }, signal),
        "preview-discard",
      );
      return normalizePreviewBranchResult("discard_preview", req.branchName, value, traceId);
    },
    async initAicadProject(req) {
      const { value } = await json<{ project_name: string; path: string }>(
        "/api/project/init",
        jsonPost({
          relativeDir: req.relativeDir,
          name: req.name,
          ...(req.format ? { format: req.format } : {}),
        }),
        "init-aicad",
      );
      return { projectName: value.project_name, projectPath: value.path };
    },
    async applyAicadPatch(req) {
      const { value } = await json<{ patch_id: string; path: string }>(
        "/api/project/apply-patch",
        jsonPost({
          relativePath: req.projectPath,
          patch: req.patch,
          ...(req.branch ? { branch: req.branch } : {}),
        }),
        "apply-aicad-patch",
      );
      return { patchId: value.patch_id, projectPath: value.path };
    },
    async emitAicadKcl(req) {
      const { value } = await json<{ kcl: string }>(
        "/api/project/emit-kcl",
        jsonPost({ relativePath: req.projectPath }),
        "emit-aicad-kcl",
      );
      return { kcl: value.kcl };
    },
    openAicadDocument(req) {
      return loadAicadDocument("/api/project/open-aicad", req, "open-aicad");
    },
    undoAicadContainer(req) {
      return loadAicadDocument("/api/project/undo-aicad", req, "undo-aicad-container");
    },
    async importAicadDocument(fileName, contentsBase64) {
      const { value } = await json<AicadDocumentWire>(
        "/api/project/import-aicad",
        jsonPost({ file_name: fileName, contents_base64: contentsBase64 }),
        "import-aicad",
      );
      return normalizeAicadDocument(value);
    },
    async saveAicadDocument(req) {
      const { value, traceId } = await json<{
        project_path: string;
        project_name: string;
        document_kind?: "part" | "assembly";
        document_id?: string;
        saved_revision?: number;
        source_hash?: string;
        request_id?: string;
        trace_id?: string;
        client_revision?: number;
        source?: string;
        graph?: CanonicalGraph;
        contents_base64?: string;
        history?: AicadContainerHistoryIpc;
      }>(
        "/api/project/save-aicad",
        jsonPost({
          project_path: req.projectPath,
          project_name: req.projectName,
          source: req.source,
          ...(req.graph ? { graph: req.graph } : {}),
          ...(req.documentKind ? { document_kind: req.documentKind } : {}),
          ...(req.requestId ? { request_id: req.requestId } : {}),
          ...(req.traceId ? { trace_id: req.traceId } : {}),
          ...(req.documentId ? { document_id: req.documentId } : {}),
          ...(req.clientRevision !== undefined ? { client_revision: req.clientRevision } : {}),
          ...aicadRevisionWire(req, "save-aicad", req.traceId),
        }),
        "save-aicad",
      );
      const resolvedTraceId = readTraceId(undefined, value, traceId);
      return {
        projectPath: value.project_path,
        projectName: value.project_name,
        documentKind: value.document_kind === "assembly" ? "assembly" : "part",
        ...(typeof value.document_id === "string" && value.document_id.trim() ? { documentId: value.document_id } : {}),
        ...(typeof value.saved_revision === "number" && Number.isSafeInteger(value.saved_revision)
          ? { savedRevision: value.saved_revision }
          : {}),
        ...(typeof value.source_hash === "string" && value.source_hash.trim() ? { sourceHash: value.source_hash } : {}),
        ...(typeof value.request_id === "string" && value.request_id.trim() ? { requestId: value.request_id } : {}),
        ...(resolvedTraceId ? { traceId: resolvedTraceId } : {}),
        ...(typeof value.client_revision === "number" && Number.isSafeInteger(value.client_revision)
          ? { clientRevision: value.client_revision }
          : {}),
        ...(typeof value.source === "string" ? { source: value.source } : {}),
        ...(value.graph && typeof value.graph === "object" ? { graph: value.graph } : {}),
        ...(typeof value.contents_base64 === "string" ? { contentsBase64: value.contents_base64 } : {}),
        history: normalizeAicadHistory(value.history),
      };
    },
    async recordUiLog(event, signal) {
      await json("/api/ui-log", jsonPost(event, signal), "record-ui-log");
    },
    async getPrivacySettings(signal) {
      const { value, traceId } = await json<unknown>("/api/telemetry/settings", { signal }, "get-privacy-settings");
      if (!isValidPrivacySettingsState(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidPrivacyResponse"),
          traceId,
          operation: "get-privacy-settings",
        });
      }
      return value;
    },
    async updatePrivacySettings(patch, signal) {
      const { value, traceId } = await json<unknown>(
        "/api/telemetry/settings",
        {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(patch),
          signal,
        },
        "update-privacy-settings",
      );
      if (!isValidPrivacySettingsState(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidPrivacyUpdateResponse"),
          traceId,
          operation: "update-privacy-settings",
        });
      }
      return value;
    },
    async resetInstallId(signal) {
      const { value, traceId } = await json<unknown>(
        "/api/telemetry/reset-install-id",
        jsonPost({}, signal),
        "reset-install-id",
      );
      if (!isValidPrivacySettingsState(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidInstallIdResetResponse"),
          traceId,
          operation: "reset-install-id",
        });
      }
      return value;
    },
    async submitTelemetryRollup(rollup, signalOrOptions) {
      const opts =
        signalOrOptions instanceof AbortSignal
          ? { signal: signalOrOptions }
          : (signalOrOptions ?? {});
      const { value, traceId } = await json<unknown>(
        "/api/telemetry/rollup",
        {
          ...jsonPost(rollup, opts.signal),
          ...(opts.keepalive ? { keepalive: true } : {}),
        },
        "submit-telemetry-rollup",
      );
      if (!isValidTelemetryFlushResult(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidTelemetrySubmitResponse"),
          traceId,
          operation: "submit-telemetry-rollup",
        });
      }
      return value;
    },
    async previewTelemetrySample(signal) {
      const { value, traceId } = await json<unknown>(
        "/api/telemetry/preview",
        { signal },
        "preview-telemetry-sample",
      );
      if (!isValidTelemetrySamplePreview(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidTelemetryPreviewResponse"),
          traceId,
          operation: "preview-telemetry-sample",
        });
      }
      return value;
    },
    async exportDiagnosticBundle(destPath, signal) {
      const { value, traceId } = await json<unknown>(
        "/api/doctor/bundle",
        jsonPost(destPath ? { destPath } : {}, signal),
        "export-diagnostic-bundle",
      );
      if (!isValidExportBundleResult(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidDiagnosticBundleResponse"),
          traceId,
          operation: "export-diagnostic-bundle",
        });
      }
      return value;
    },
    async exportUsageSummary(options, signal) {
      const body =
        typeof options === "string"
          ? { destPath: options }
          : options
            ? {
                ...(options.destPath !== undefined ? { destPath: options.destPath } : {}),
                ...(options.format !== undefined ? { format: options.format } : {}),
                ...(options.includeArchiveBase64 !== undefined
                  ? { includeArchiveBase64: options.includeArchiveBase64 }
                  : {}),
              }
            : {};
      const { value, traceId } = await json<unknown>(
        "/api/telemetry/export-summary",
        jsonPost(body, signal),
        "export-usage-summary",
      );
      if (!isValidExportSummaryResult(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidUsageSummaryResponse"),
          traceId,
          operation: "export-usage-summary",
        });
      }
      return value;
    },
    async getLocalLogStats(signal) {
      const { value, traceId } = await json<unknown>(
        "/api/telemetry/logs",
        { signal },
        "get-local-log-stats",
      );
      if (!isValidLocalLogStats(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidLocalLogStatsResponse"),
          traceId,
          operation: "get-local-log-stats",
        });
      }
      return value;
    },
    async clearLocalLogs(signal) {
      const { value, traceId } = await json<unknown>(
        "/api/telemetry/logs",
        { method: "DELETE", signal },
        "clear-local-logs",
      );
      if (!isValidClearLocalLogsResult(value)) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.invalidClearLogsResponse"),
          traceId,
          operation: "clear-local-logs",
        });
      }
      return value;
    },
  };
}

interface AicadDocumentWire {
  readonly project_path: string;
  readonly project_name: string;
  readonly document_kind?: "part" | "assembly";
  readonly document_id?: string;
  readonly saved_revision?: number;
  readonly source_hash?: string;
  readonly source: string;
  readonly graph: CanonicalGraph;
  readonly history?: AicadContainerHistoryIpc;
}

function aicadRevisionWire(request: AicadRevisionRequest, operation: string, traceId?: string) {
  const expectedBranch = request.expectedBranch ?? request.branch;
  if (request.branch !== undefined && request.branch !== expectedBranch) {
    const code = DIAGNOSTIC_CODES.E409_REVISION_CONFLICT;
    throw new WorkbenchTransportError({
      code,
      message: `${code}: branch and expectedBranch disagree`,
      operation,
      traceId: traceId ?? createTraceId(),
    });
  }
  return {
    ...(expectedBranch !== undefined ? { expected_branch: expectedBranch } : {}),
    ...(request.expectedSeq !== undefined ? { expected_seq: request.expectedSeq } : {}),
  };
}

function normalizeAicadHistory(history?: AicadContainerHistoryIpc): AicadContainerHistory {
  return {
    canRollback: history?.can_rollback === true,
    oplogLen: history?.oplog_len ?? 0,
    headSeq: history?.head_seq ?? null,
    previousSeq: history?.previous_seq ?? null,
    ...(history?.branch !== undefined ? { branch: history.branch } : {}),
  };
}

function normalizeAicadDocument(value: AicadDocumentWire) {
  const documentKind: "part" | "assembly" = value.document_kind === "assembly" ? "assembly" : "part";
  return {
    projectPath: value.project_path,
    projectName: value.project_name,
    documentKind,
    ...(typeof value.document_id === "string" && value.document_id.trim() ? { documentId: value.document_id } : {}),
    ...(typeof value.saved_revision === "number" && Number.isSafeInteger(value.saved_revision)
      ? { savedRevision: value.saved_revision }
      : {}),
    ...(typeof value.source_hash === "string" && value.source_hash.trim() ? { sourceHash: value.source_hash } : {}),
    source: value.source,
    graph: value.graph,
    history: normalizeAicadHistory(value.history),
  };
}

function normalizePreviewBranchResult(
  action: PreviewBranchActionResult["action"],
  branchName: string,
  value: Record<string, unknown>,
  traceId: string,
): PreviewBranchActionResult {
  const revision = typeof value.revision === "number" && Number.isSafeInteger(value.revision)
    ? value.revision
    : undefined;
  const activeBranch = typeof value.active_branch === "string"
    ? value.active_branch
    : typeof value.activeBranch === "string"
      ? value.activeBranch
      : undefined;
  const kcl = typeof value.kcl === "string" ? value.kcl : undefined;
  return {
    ok: value.ok !== false,
    action,
    branch: typeof value.branch === "string" && value.branch.trim() ? value.branch.trim() : branchName,
    ...(value.diff !== undefined ? { diff: value.diff } : {}),
    ...(revision !== undefined ? { revision } : {}),
    ...(activeBranch !== undefined ? { activeBranch } : {}),
    ...(kcl !== undefined ? { kcl } : {}),
    traceId,
  };
}

function nativeCompileRequest(document: WorkbenchDocument, traceId: string) {
  return { file_name: document.fileName, source: document.source, trace_id: traceId };
}

function rethrowIpc(error: unknown, traceId: string, operation: string): never {
  if (error instanceof WorkbenchTransportError) throw error;
  const message = error instanceof Error ? error.message : error;
  const code = DIAGNOSTIC_CODES.E409_REVISION_CONFLICT;
  if (typeof message === "string" && message.includes(`${code}:`)) {
    throw new WorkbenchTransportError({ code, message, traceId, operation });
  }
  throw new WorkbenchTransportError(transportErrorFrom(error, traceId, operation));
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readStringArray(value: unknown): readonly string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const items = value
    .filter((entry): entry is string => typeof entry === "string" && entry.trim().length > 0)
    .map((entry) => entry.trim());
  return items.length > 0 ? items : undefined;
}

// These fields are accepted by the native command but the shared Desktop
// bridge's AI request serializer predates them.
interface NativeAiRunRequest extends AiAgentRunRequest {
  readonly preview_branch?: string;
  readonly context_asset?: string;
  readonly session_id?: string;
}

function toNativeAiRunRequest(body: unknown, traceId: string): NativeAiRunRequest {
  const raw = isRecord(body) ? body : {};
  const prompt = typeof raw.prompt === "string" ? raw.prompt : "";
  const mode = raw.mode === "edit" ? "edit" : "generate";
  const manufacturingMethod =
    typeof raw.manufacturing_method === "string"
      ? raw.manufacturing_method
      : typeof raw.manufacturingMethod === "string"
        ? raw.manufacturingMethod
        : undefined;
  const existingSource =
    typeof raw.existing_source === "string"
      ? raw.existing_source
      : typeof raw.existingSource === "string"
        ? raw.existingSource
        : undefined;
  const workspaceRoot =
    typeof raw.workspace_root === "string"
      ? raw.workspace_root
      : typeof raw.workspaceRoot === "string"
        ? raw.workspaceRoot
        : undefined;
  const projectPath =
    typeof raw.project_path === "string"
      ? raw.project_path
      : typeof raw.projectPath === "string"
        ? raw.projectPath
        : undefined;
  const referenceImages = Array.isArray(raw.referenceImages)
    ? raw.referenceImages
    : Array.isArray(raw.reference_images)
      ? raw.reference_images
      : undefined;
  const previewBranch = raw.preview_branch ?? raw.previewBranch;
  const contextAsset = raw.context_asset ?? raw.contextAsset;
  const sessionId = raw.session_id ?? raw.sessionId;
  const selectedTopoRefs = readStringArray(raw.selected_topo_refs ?? raw.selectedTopoRefs);
  const selectedNodeIds = readStringArray(raw.selected_node_ids ?? raw.selectedNodeIds);
  const llm = isRecord(raw.llm) ? (raw.llm as AiAgentRunRequest["llm"]) : undefined;

  return {
    trace_id: traceId,
    prompt,
    ...(typeof raw.locale === "string" && raw.locale ? { locale: raw.locale } : {}),
    ...(typeof raw.material === "string" ? { material: raw.material } : {}),
    ...(manufacturingMethod ? { manufacturing_method: manufacturingMethod } : {}),
    mode,
    ...(existingSource ? { existing_source: existingSource } : {}),
    ...(workspaceRoot ? { workspace_root: workspaceRoot } : {}),
    ...(projectPath ? { project_path: projectPath } : {}),
    ...(typeof previewBranch === "string" ? { preview_branch: previewBranch } : {}),
    ...(typeof contextAsset === "string" ? { context_asset: contextAsset } : {}),
    ...(typeof sessionId === "string" ? { session_id: sessionId } : {}),
    ...(selectedTopoRefs ? { selected_topo_refs: selectedTopoRefs } : {}),
    ...(selectedNodeIds ? { selected_node_ids: selectedNodeIds } : {}),
    ...(referenceImages ? { reference_images: referenceImages } : {}),
    ...(llm ? { llm } : {}),
  };
}

function buildNativeChangePreview(
  raw: Record<string, unknown>,
  request: AiAgentRunRequest,
): Record<string, unknown> | null {
  if (isRecord(raw.changePreview)) return raw.changePreview;
  const isV2 =
    raw.runtime_path === "semantic_v2" ||
    typeof raw.preview_branch === "string" ||
    typeof raw.branch === "string" ||
    raw.verification !== undefined ||
    raw.diff !== undefined;
  if (!isV2) return null;
  const previewBranch =
    typeof raw.preview_branch === "string" && raw.preview_branch.trim()
      ? raw.preview_branch.trim()
      : typeof raw.branch === "string" && raw.branch.trim()
        ? raw.branch.trim()
        : null;
  const verdict =
    typeof raw.overall_status === "string"
      ? raw.overall_status
      : typeof raw.verdict === "string"
        ? raw.verdict
        : raw.passed === true
          ? "PASS"
          : "UNKNOWN";
  return {
    runtime_path: typeof raw.runtime_path === "string" ? raw.runtime_path : "semantic_v2",
    mode: typeof raw.mode === "string" ? raw.mode : (request.mode ?? "generate"),
    project_path: request.project_path ?? null,
    preview_branch: previewBranch,
    base_branch: typeof raw.base_branch === "string" && raw.base_branch.trim() ? raw.base_branch.trim() : "main",
    revision: typeof raw.revision === "number" && Number.isSafeInteger(raw.revision) ? raw.revision : null,
    passed: Boolean(raw.passed),
    verdict,
    diff: raw.diff ?? null,
    verification: raw.verification ?? null,
    explanation: raw.explanation ?? null,
    commands: Array.isArray(raw.commands) ? raw.commands : [],
    selected_topo_refs: request.selected_topo_refs ?? [],
    selected_node_ids: request.selected_node_ids ?? [],
  };
}

function buildNativeAgentSummary(raw: Record<string, unknown>, mode: "generate" | "edit"): Record<string, unknown> {
  if (isRecord(raw.agentSummary)) return raw.agentSummary;
  return {
    mode: typeof raw.mode === "string" ? raw.mode : mode,
    passed: typeof raw.passed === "boolean" ? raw.passed : undefined,
    used_llm: raw.used_llm === true,
    ...(typeof raw.llm_provider === "string" ? { llm_provider: raw.llm_provider } : {}),
    ...(typeof raw.llm_model === "string" ? { llm_model: raw.llm_model } : {}),
    ...(typeof raw.vlm_enabled === "boolean" ? { vlm_enabled: raw.vlm_enabled } : {}),
    ...(typeof raw.contract_repair_attempts === "number"
      ? { contract_repair_attempts: raw.contract_repair_attempts }
      : {}),
    ...(Array.isArray(raw.retrieved_examples) ? { retrieved_examples: raw.retrieved_examples } : {}),
  };
}

async function normalizeNativeAiEvent(
  ipc: DesktopIpcClient,
  result: AiAgentRunResult,
  request: AiAgentRunRequest,
  fallbackTraceId: string,
): Promise<{ readonly event: "result" | "error"; readonly data: Record<string, unknown> }> {
  const raw: Record<string, unknown> = isRecord(result.payload) ? result.payload : {};
  const mode = request.mode === "edit" ? "edit" : "generate";
  const traceId = normalizeTraceId(result.trace_id) ?? readTraceId(undefined, raw, fallbackTraceId);
  const verdictStr = String(
    raw.overall_status ??
      raw.verdict ??
      (isRecord(raw.changePreview) ? raw.changePreview.verdict : "") ??
      "",
  ).toUpperCase();
  const explicitError =
    (typeof raw.error === "string" && raw.error.trim().length > 0) ||
    (typeof raw.error_code === "string" && raw.error_code.trim().length > 0);
  const changePreview = buildNativeChangePreview(raw, request);
  const agentSummary = buildNativeAgentSummary(raw, mode);
  const rawDiffBundle =
    raw.diff_bundle ??
    raw.drawing_diff_bundle ??
    (isRecord(raw.agentSummary) ? raw.agentSummary.diff_bundle : undefined) ??
    (isRecord(raw.changePreview) ? raw.changePreview.diff_bundle : undefined);

  if (explicitError) {
    const errorText =
      typeof raw.error === "string" && raw.error.trim()
        ? raw.error.trim()
        : typeof raw.message === "string" && raw.message.trim()
          ? raw.message.trim()
          : translateStudio("workbench.backend.agentFailed");
    return {
      event: "error",
      data: {
        ok: false,
        status: 422,
        trace_id: traceId,
        mode,
        error: errorText,
        ...(typeof raw.error_code === "string" ? { error_code: raw.error_code } : {}),
        agentSummary,
        ...(changePreview ? { changePreview } : {}),
        ...(rawDiffBundle !== undefined ? { diff_bundle: rawDiffBundle } : {}),
      },
    };
  }

  // Distinguish honest UNKNOWN verdict (e.g. non-OCCT L4) from hard FAIL.
  const isHardFail = verdictStr === "FAIL" || (!result.ok && verdictStr !== "UNKNOWN");
  if (isHardFail) {
    const reason =
      typeof raw.explanation === "string" && raw.explanation.trim()
        ? raw.explanation.trim()
        : translateStudio(
            mode === "edit"
              ? "workbench.backend.semanticEditGateFailed"
              : "workbench.backend.semanticModelGateFailed",
          );
    return {
      event: "error",
      data: {
        ok: false,
        status: 422,
        trace_id: traceId,
        mode,
        error: reason,
        error_code: mode === "edit" ? "edit_validation_failed" : "verification_failed",
        agentSummary,
        ...(changePreview ? { changePreview } : {}),
        ...(rawDiffBundle !== undefined ? { diff_bundle: rawDiffBundle } : {}),
      },
    };
  }

  let source =
    typeof raw.source === "string" && raw.source.trim()
      ? raw.source
      : typeof raw.kcl_code === "string" && raw.kcl_code.trim()
        ? raw.kcl_code
        : "";
  if (!source && request.project_path) {
    try {
      const emitted = await ipc.emitAicadKcl({ project_path: request.project_path });
      if (typeof emitted === "string" && emitted.trim()) {
        source = emitted;
      }
    } catch {
      // Keep source empty; downstream handles missing KCL cleanly.
    }
  }

  return {
    event: "result",
    data: {
      ok: true,
      trace_id: traceId,
      mode,
      generatorBackend: "tauri-native-v2",
      source,
      agentSummary,
      ...(changePreview ? { changePreview } : {}),
      ...(rawDiffBundle !== undefined ? { diff_bundle: rawDiffBundle } : {}),
    },
  };
}

function cms2WorkbenchModel(
  metadata: Cms2ArtifactMetadata,
  scene: DecodedCompactScene,
  fallbackTraceId: string,
): WorkbenchModel {
  const sceneMesh = createLazyCms2SceneMesh(scene, metadata);
  const traceId = readTraceId(undefined, metadata, fallbackTraceId);
  return hostModel(metadata.diagnostics, sceneMesh, traceId, scene);
}

/** Decodes a `CM2E` binary CMS2 artifact envelope directly into a `WorkbenchModel`. */
export function decodeCms2WorkbenchModel(
  payload: ArrayBuffer | ArrayBufferView | readonly number[],
  fallbackTraceId = createTraceId(),
): WorkbenchModel {
  const { metadata, scene } = decodeCms2EnvelopeAny<Cms2ArtifactMetadata>(payload);
  return cms2WorkbenchModel(metadata, scene, fallbackTraceId);
}

let sharedCms2DecodeWorker: Cms2DecodeWorkerClient | undefined;

function getSharedCms2DecodeWorker(): Cms2DecodeWorkerClient {
  return sharedCms2DecodeWorker ??= new Cms2DecodeWorkerClient();
}

/** Decodes the embedded scene in a worker when available, transferring the envelope's backing buffer. */
export async function decodeCms2WorkbenchModelAsync(
  payload: ArrayBuffer | ArrayBufferView | readonly number[],
  { fallbackTraceId = createTraceId(), signal, workerClient }: {
    readonly fallbackTraceId?: string;
    readonly signal?: AbortSignal;
    readonly workerClient?: Cms2DecodeWorkerClient;
  } = {},
): Promise<WorkbenchModel> {
  signal?.throwIfAborted();
  const { metadata, cms2Bytes } = splitCms2Envelope<Cms2ArtifactMetadata>(payload);
  const scene = await (workerClient ?? getSharedCms2DecodeWorker()).decodeScene(cms2Bytes, signal);
  signal?.throwIfAborted();
  return cms2WorkbenchModel(metadata, scene, fallbackTraceId);
}

function shouldFallbackFromCms2(error: unknown): boolean {
  if (error instanceof Cms2IpcUnavailableError) return true;
  const text = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return /build_cad_artifact_cms2/i.test(text) && /not found|unknown command|unregistered/i.test(text);
}

export interface TauriWorkbenchBackendOptions {
  readonly preferCms2?: boolean;
}

interface StudioTauriInvoker {
  invoke<T>(command: string, args?: Readonly<Record<string, unknown>>): Promise<T>;
  transformCallback?(callback: (event: { payload?: AiAgentProgressEvent }) => void): number;
}

function studioTauriInvoker(): StudioTauriInvoker | undefined {
  const host = (globalThis as { window?: {
    readonly __TAURI_INTERNALS__?: StudioTauriInvoker;
    readonly __TAURI__?: { readonly core?: StudioTauriInvoker };
  } }).window;
  return typeof host?.__TAURI_INTERNALS__?.invoke === "function" ? host.__TAURI_INTERNALS__ : host?.__TAURI__?.core;
}

async function invokeStudioTauri<T>(command: string, args?: Readonly<Record<string, unknown>>): Promise<T> {
  const invoker = studioTauriInvoker();
  if (!invoker) throw new WorkbenchUnavailableError(translateStudio("workbench.backend.desktopDisconnected"));
  return invoker.invoke<T>(command, args);
}

// Only use the supplement for contextual runs. Ordinary AI runs, including
// the injected transport used by tests/embedders, keep the existing bridge.
async function runStudioNativeAi(
  ipc: DesktopIpcClient,
  request: NativeAiRunRequest,
  signal: AbortSignal,
  onProgress: (progress: AiAgentProgressEvent) => void,
): Promise<AiAgentRunResult> {
  const invoker = studioTauriInvoker();
  if (!invoker || (request.preview_branch === undefined && request.context_asset === undefined && request.session_id === undefined)) {
    return ipc.runAiAgent(request, signal, onProgress);
  }
  signal.throwIfAborted();
  let eventId: number | undefined;
  if (invoker.transformCallback) {
    try {
      const handler = invoker.transformCallback(({ payload }) => {
        if (payload && payload.trace_id === request.trace_id) onProgress(payload);
      });
      eventId = await invoker.invoke<number>("plugin:event|listen", {
        event: AI_AGENT_PROGRESS_EVENT, target: { kind: "Any" }, handler,
      });
    } catch (error) {
      // Missing event permissions must not prevent the native run.
      console.warn("Tauri event listen failed; continuing without streaming progress.", error);
    }
  }
  try {
    signal.throwIfAborted();
    const result = await invoker.invoke<AiAgentRunResult>("run_ai_agent", { request });
    signal.throwIfAborted();
    return result;
  } finally {
    if (eventId !== undefined) {
      void invoker.invoke("plugin:event|unlisten", { event: AI_AGENT_PROGRESS_EVENT, eventId }).catch(() => {});
    }
  }
}

export function createTauriWorkbenchBackend(
  ipc: DesktopIpcClient,
  _deprecatedHttpAi?: Pick<WorkbenchBackend, "getAiConfig" | "getAiProfiles" | "saveAiProfiles" | "testAiConnection" | "requestAi">,
  options?: TauriWorkbenchBackendOptions,
): WorkbenchBackend {
  void _deprecatedHttpAi;
  const preferCms2 = options?.preferCms2 !== false;

  async function runRead<T>(operation: string, signal: AbortSignal | undefined, invoke: (traceId: string) => Promise<T>, traceId = createTraceId()): Promise<T> {
    signal?.throwIfAborted();
    try {
      const result = await invoke(traceId);
      signal?.throwIfAborted();
      return result;
    } catch (error) {
      signal?.throwIfAborted();
      rethrowIpc(error, traceId, operation);
    }
  }

  return {
    kind: "tauri",
    async compile(document, signal) {
      const traceId = createTraceId();
      const request = nativeCompileRequest(document, traceId);
      try {
        if (preferCms2 && typeof ipc.buildCadArtifactCms2 === "function") {
          try {
            const cms2Artifact = await ipc.buildCadArtifactCms2(request, signal);
            signal.throwIfAborted();
            return hostModel(
              cms2Artifact.diagnostics,
              cms2Artifact.scene_mesh,
              readTraceId(undefined, cms2Artifact, traceId),
              cms2Artifact.compact_scene,
            );
          } catch (cms2Error) {
            signal.throwIfAborted();
            if (!shouldFallbackFromCms2(cms2Error)) {
              throw cms2Error;
            }
          }
        }
        const artifact = await ipc.buildCadArtifactBinary(request, signal);
        signal.throwIfAborted();
        return hostModel(artifact.diagnostics, artifact.scene_mesh, readTraceId(undefined, artifact, traceId));
      } catch (error) {
        signal.throwIfAborted();
        rethrowIpc(error, traceId, "compile");
      }
    },
    compileGraph({ fileName, graph, componentId }, signal) {
      return runRead("compile-graph", signal, async (traceId) => {
        const artifact = await ipc.compileGraphIr({ fileName, graph, ...(componentId !== undefined ? { componentId } : {}), traceId }, signal);
        return {
          kcl: artifact.kcl,
          graph: artifact.graph,
          model: hostModel(artifact.diagnostics, artifact.scene_mesh, readTraceId(undefined, artifact, traceId), artifact.compact_scene),
        };
      });
    },
    verify(source, signal) {
      return runRead("verify", signal, (traceId) => ipc.verifyKclDocument({ source, traceId }, signal));
    },
    analyzeLsp(source, line, col, signal, locale = getActiveStudioLocale(), fileName) {
      return runRead("analyze-lsp", signal, (traceId) => ipc.analyzeKclLsp({
        source, line, col, locale, ...(fileName !== undefined ? { fileName } : {}), traceId,
      }, signal));
    },
    async listAssets() {
      const traceId = createTraceId();
      try {
        return await ipc.listWorkspaceAssets();
      } catch (error) {
        rethrowIpc(error, traceId, "list-assets");
      }
    },
    async uploadAsset(name, bytes) {
      const traceId = createTraceId();
      try {
        return await ipc.uploadWorkspaceAsset(name, bytes);
      } catch (error) {
        rethrowIpc(error, traceId, "upload-asset");
      }
    },
    async registerAssetHandle(relativePath) {
      const traceId = createTraceId();
      try {
        if (!ipc.registerWorkspaceAssetHandle) {
          throw new Error("Desktop asset handle registration is unavailable");
        }
        return await ipc.registerWorkspaceAssetHandle({
          relative_path: relativePath,
          trace_id: traceId,
        });
      } catch (error) {
        rethrowIpc(error, traceId, "register-asset-handle");
      }
    },
    inspectAsset(asset) {
      return runRead("inspect-asset", undefined, (traceId) => ipc.inspectWorkspaceAsset({ path: asset.path, traceId }));
    },
    async exportArtifact(kind, document, model, signal, options) {
      signal.throwIfAborted();
      if (isStudioWebExportKind(kind)) {
        throw new Error(translateStudio("workbench.backend.webFormatUnsupportedDesktop", { label: STUDIO_WEB_EXPORTS[kind].label }));
      }
      const traceId = createTraceId();
      try {
        const partName = model.sceneMesh.part_name || "model";
        const safePart = partName.replace(/[^A-Za-z0-9_-]/g, "_");
        const request = {
          ...nativeCompileRequest(document, traceId),
          out_path: `out/${safePart}${EXPORT_FILES[kind].suffix}`,
        };
        const drawingMeta =
          kind === "pdf" || kind === "drawing" || kind === "dxf"
            ? {
                ...(options?.drawingStandard !== undefined ? { drawing_standard: options.drawingStandard } : {}),
                ...(options?.locale !== undefined ? { locale: options.locale } : {}),
              }
            : {};
        const result = await (kind === "step"
          ? ipc.exportStepAp242({
              ...request,
              include_pmi: true,
              allow_non_authoritative_preview: options?.allowNonAuthoritativePreview,
            }, signal)
          : kind === "pdf"
            ? ipc.exportDrawingPdf({
                ...request,
                ...drawingMeta,
                ...(options?.pdfFontMode !== undefined ? { pdf_font_mode: options.pdfFontMode } : {}),
                ...(options?.drawingJson !== undefined ? { drawing_json: options.drawingJson } : {}),
              }, signal)
            : ipc[NATIVE_EXPORT_METHODS[kind]]({
                ...request,
                ...drawingMeta,
              }, signal));
        if (kind === "step" && result.authoritative === false && !options?.allowNonAuthoritativePreview) {
          throw new Error(translateStudio("workbench.backend.previewStepRequiresConfirm"));
        }
        const message =
          kind === "step" && result.authoritative === false
            && !result.message.includes("非权威预览")
            && !result.message.toLowerCase().includes("non-authoritative preview")
            ? translateStudio("workbench.backend.exportedPreviewStepAt", { path: result.out_path })
            : `${result.message} → ${result.out_path}`;
        return { message, traceId: readTraceId(undefined, result, traceId) };
      } catch (error) {
        if (isExportDiscardError(error)) throw error;
        signal.throwIfAborted();
        if (error instanceof Error && error.name === "AbortError") throw error;
        rethrowIpc(error, traceId, "export");
      }
    },
    autoDraftDrawingSheet({ traceId, ...body }, signal) {
      return runRead("auto-draft-drawing", signal, (requestTraceId) => {
        if (!ipc.autoDraftDrawingSheet) throw new Error("Desktop drawing auto-draft is unavailable");
        return ipc.autoDraftDrawingSheet({ ...body, traceId: requestTraceId }, signal);
      }, normalizeTraceId(traceId));
    },
    async getAiConfig(signal) {
      signal.throwIfAborted();
      const traceId = createTraceId();
      try {
        const config = await ipc.getAiConfig();
        signal.throwIfAborted();
        return config;
      } catch (error) {
        signal.throwIfAborted();
        rethrowIpc(error, traceId, "ai-config");
      }
    },
    async getAiProfiles(signal) {
      signal.throwIfAborted();
      const traceId = createTraceId();
      try {
        const profiles = await ipc.getAiProfiles();
        signal.throwIfAborted();
        return profiles;
      } catch (error) {
        signal.throwIfAborted();
        rethrowIpc(error, traceId, "ai-profiles");
      }
    },
    async saveAiProfiles(payload, signal) {
      signal?.throwIfAborted();
      const traceId = createTraceId();
      try {
        const saved = await ipc.saveAiProfiles(payload);
        signal?.throwIfAborted();
        return saved;
      } catch (error) {
        signal?.throwIfAborted();
        rethrowIpc(error, traceId, "ai-profiles-save");
      }
    },
    async testAiConnection(payload, signal) {
      signal?.throwIfAborted();
      const traceId = createTraceId();
      try {
        const result = await ipc.testAiConnection(payload);
        signal?.throwIfAborted();
        return result;
      } catch (error) {
        signal?.throwIfAborted();
        rethrowIpc(error, traceId, "ai-test");
      }
    },
    async requestAi(body, signal) {
      signal.throwIfAborted();
      const traceId = createTraceId();
      const nativeRequest = toNativeAiRunRequest(body, traceId);
      const encoder = new TextEncoder();
      let closed = false;
      let cancelRequested = false;

      const requestNativeCancel = () => {
        if (cancelRequested) return;
        cancelRequested = true;
        void ipc.cancelAiAgent(traceId).catch(() => {});
      };

      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          const enqueueEvent = (eventName: string, data: unknown) => {
            if (closed || signal.aborted) return;
            try {
              controller.enqueue(encoder.encode(`event: ${eventName}\ndata: ${JSON.stringify(data)}\n\n`));
            } catch {
              closed = true;
            }
          };
          const closeStream = () => {
            if (closed) return;
            closed = true;
            try {
              controller.close();
            } catch {
              // Stream may already be closed or cancelled.
            }
          };
          const onAbort = () => {
            requestNativeCancel();
            if (!closed) {
              closed = true;
              try {
                controller.error(new DOMException("The operation was aborted.", "AbortError"));
              } catch {
                // Ignore if already errored/closed.
              }
            }
          };
          signal.addEventListener("abort", onAbort, { once: true });

          void runStudioNativeAi(ipc, nativeRequest, signal, (progress) => {
              enqueueEvent("progress", progress);
            })
            .then(async (result) => {
              if (signal.aborted || closed) return;
              const normalized = await normalizeNativeAiEvent(ipc, result, nativeRequest, traceId);
              if (signal.aborted || closed) return;
              enqueueEvent(normalized.event, normalized.data);
              closeStream();
            })
            .catch((error) => {
              if (signal.aborted || closed) return;
              if (error instanceof Error && error.name === "AbortError") {
                onAbort();
                return;
              }
              const classified = classifyNativeAgentError(error);
              enqueueEvent("error", {
                ok: false,
                status: 500,
                trace_id: traceId,
                error: classified.error,
                error_code: classified.error_code,
              });
              closeStream();
            })
            .finally(() => {
              signal.removeEventListener("abort", onAbort);
            });
        },
        cancel() {
          closed = true;
          requestNativeCancel();
        },
      });

      return new Response(stream, {
        status: 200,
        headers: {
          "Content-Type": "text/event-stream; charset=utf-8",
          [TRACE_HEADER]: traceId,
        },
      });
    },
    async diffPreviewBranch(req, signal) {
      signal?.throwIfAborted();
      const traceId = createTraceId();
      const target = req.branchName.trim();
      if (!target) {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.diffPreviewRequiresBranch"),
          traceId,
          operation: "preview-diff",
        });
      }
      try {
        const diffed = await ipc.branchAicadProject({
          project_path: req.projectPath,
          action: "diff",
          branch_name: target,
        });
        signal?.throwIfAborted();
        return {
          ok: true,
          action: "diff",
          branch: target,
          ...(diffed.diff !== undefined ? { diff: diffed.diff } : {}),
          ...(typeof diffed.revision === "number" ? { revision: diffed.revision } : {}),
          activeBranch: diffed.active_branch,
          traceId,
        };
      } catch (error) {
        signal?.throwIfAborted();
        rethrowIpc(error, traceId, "preview-diff");
      }
    },
    async commitPreviewBranch(req, signal) {
      signal?.throwIfAborted();
      const traceId = createTraceId();
      const branch = req.branchName.trim();
      if (!branch || branch === "main") {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.commitPreviewMainForbidden"),
          traceId,
          operation: "preview-commit",
        });
      }
      try {
        const committed = await ipc.branchAicadProject({
          project_path: req.projectPath,
          action: "commit_preview",
          branch_name: branch,
          ...(req.branchRevision !== undefined ? { branch_revision: req.branchRevision } : {}),
          ...(req.mainRevision !== undefined ? { main_revision: req.mainRevision } : {}),
        });
        signal?.throwIfAborted();
        const kcl = await ipc.emitAicadKcl({ project_path: req.projectPath });
        signal?.throwIfAborted();
        return {
          ok: true,
          action: "commit_preview",
          branch,
          activeBranch: committed.active_branch,
          ...(typeof committed.revision === "number" ? { revision: committed.revision } : {}),
          kcl,
          traceId,
        };
      } catch (error) {
        signal?.throwIfAborted();
        const message = error instanceof Error ? error.message : error;
        const conflictCode = DIAGNOSTIC_CODES.E409_PREVIEW_DIVERGED;
        if (typeof message === "string" && message.includes(`${conflictCode}:`)) {
          throw new WorkbenchTransportError({
            code: conflictCode,
            message: translateStudio("workbench.backend.commitPreviewMainAdvanced"),
            traceId,
            operation: "preview-commit",
          });
        }
        rethrowIpc(error, traceId, "preview-commit");
      }
    },
    async discardPreviewBranch(req, signal) {
      signal?.throwIfAborted();
      const traceId = createTraceId();
      const branch = req.branchName.trim();
      if (!branch || branch === "main") {
        throw new WorkbenchTransportError({
          code: TRANSPORT_IPC_FAILED,
          message: translateStudio("workbench.backend.discardPreviewMainForbidden"),
          traceId,
          operation: "preview-discard",
        });
      }
      try {
        const discarded = await ipc.branchAicadProject({
          project_path: req.projectPath,
          action: "discard_preview",
          branch_name: branch,
          ...(req.branchRevision !== undefined ? { branch_revision: req.branchRevision } : {}),
          ...(req.mainRevision !== undefined ? { main_revision: req.mainRevision } : {}),
        });
        signal?.throwIfAborted();
        return {
          ok: true,
          action: "discard_preview",
          branch,
          activeBranch: discarded.active_branch,
          ...(typeof discarded.revision === "number" ? { revision: discarded.revision } : {}),
          traceId,
        };
      } catch (error) {
        signal?.throwIfAborted();
        rethrowIpc(error, traceId, "preview-discard");
      }
    },
    liveAttach: {
      start: (projectPath) => ipc.startLiveAttach(projectPath),
      stop: (projectPath) => ipc.stopLiveAttach(projectPath),
      closeDocument: (projectPath) => ipc.closeLiveAttachDocument(projectPath),
      getActiveProject: () => ipc.getLiveAttachActiveProject(),
      getStatus: () => invokeStudioTauri<LiveAttachStatus>("live_attach_get_status"),
      applyUiCommands: (expectedRevision, commands) =>
        invokeStudioTauri<LiveAttachUiResult>("live_attach_apply_ui_commands", {
          expectedRevision, commandsJson: JSON.stringify(commands),
        }),
      updateSelection: (selectedTopoRefs, selectedNodeIds) =>
        ipc.updateLiveAttachSelection(selectedTopoRefs, selectedNodeIds),
    },
    async initAicadProject(req) {
      const traceId = createTraceId();
      try {
        const format = req.format === "archive" ? undefined : req.format;
        const created = await ipc.initAicadProject({
          project_path: req.relativeDir,
          project_name: req.name,
          ...(format ? { format } : {}),
        });
        return { projectName: created.project_name, projectPath: created.path };
      } catch (error) {
        rethrowIpc(error, traceId, "init-aicad");
      }
    },
    async applyAicadPatch(req) {
      const traceId = createTraceId();
      try {
        const patched = await ipc.applyAicadPatch({
          project_path: req.projectPath,
          patch: req.patch,
          ...(req.branch ? { branch: req.branch } : {}),
        });
        return { patchId: patched.patch_id, projectPath: patched.path };
      } catch (error) {
        rethrowIpc(error, traceId, "apply-aicad-patch");
      }
    },
    async emitAicadKcl(req) {
      const traceId = createTraceId();
      try {
        const kcl = await ipc.emitAicadKcl({ project_path: req.projectPath });
        return { kcl };
      } catch (error) {
        rethrowIpc(error, traceId, "emit-aicad-kcl");
      }
    },
    async openAicadDocument(req) {
      const traceId = createTraceId();
      try {
        const opened = await ipc.openAicadDocument({ project_path: req.projectPath });
        return normalizeAicadDocument(opened);
      } catch (error) {
        rethrowIpc(error, traceId, "open-aicad");
      }
    },
    async importAicadDocument(fileName, contentsBase64) {
      const traceId = createTraceId();
      try {
        const opened = await ipc.importAicadDocument({
          file_name: fileName,
          contents_base64: contentsBase64,
        });
        return normalizeAicadDocument(opened);
      } catch (error) {
        rethrowIpc(error, traceId, "import-aicad");
      }
    },
    async importDroppedAicadDocument(dropId) {
      const traceId = createTraceId();
      try {
        const opened = await ipc.importDroppedAicadDocument({
          drop_id: dropId,
          trace_id: traceId,
        });
        return normalizeAicadDocument(opened);
      } catch (error) {
        rethrowIpc(error, traceId, "import-dropped-aicad");
      }
    },
    async saveAicadDocument(request) {
      const traceId = request.traceId ?? createTraceId();
      try {
        const saved = await ipc.saveAicadDocument({
          project_path: request.projectPath,
          project_name: request.projectName,
          source: request.source,
          ...(request.graph ? { graph: request.graph } : {}),
          ...(request.documentKind ? { document_kind: request.documentKind } : {}),
          ...(request.requestId ? { request_id: request.requestId } : {}),
          trace_id: traceId,
          ...(request.documentId ? { document_id: request.documentId } : {}),
          ...(request.clientRevision !== undefined ? { client_revision: request.clientRevision } : {}),
          ...aicadRevisionWire(request, "save-aicad", traceId),
        });
        return {
          projectPath: saved.project_path,
          projectName: saved.project_name,
          documentKind: saved.document_kind === "assembly" ? "assembly" : "part",
          ...(typeof saved.document_id === "string" && saved.document_id.trim() ? { documentId: saved.document_id } : {}),
          ...(typeof saved.saved_revision === "number" && Number.isSafeInteger(saved.saved_revision)
            ? { savedRevision: saved.saved_revision }
            : {}),
          ...(typeof saved.source_hash === "string" && saved.source_hash.trim() ? { sourceHash: saved.source_hash } : {}),
          ...(typeof saved.request_id === "string" && saved.request_id.trim() ? { requestId: saved.request_id } : {}),
          traceId,
          ...(typeof saved.client_revision === "number" && Number.isSafeInteger(saved.client_revision)
            ? { clientRevision: saved.client_revision }
            : {}),
          ...(typeof saved.source === "string" ? { source: saved.source } : {}),
          ...(saved.graph && typeof saved.graph === "object" ? { graph: saved.graph } : {}),
          history: normalizeAicadHistory(saved.history),
        };
      } catch (error) {
        rethrowIpc(error, traceId, "save-aicad");
      }
    },
    async undoAicadContainer(request) {
      const traceId = createTraceId();
      try {
        const undone = await ipc.undoAicadContainer({
          project_path: request.projectPath,
          ...aicadRevisionWire(request, "undo-aicad-container", traceId),
        });
        return normalizeAicadDocument(undone);
      } catch (error) {
        rethrowIpc(error, traceId, "undo-aicad-container");
      }
    },
    async cancelActiveExports() {
      await ipc.cancelActiveExports?.();
    },
    async getAppUpdaterInfo() {
      return ipc.getAppUpdaterInfo();
    },
    async checkAppUpdate() {
      return ipc.checkAppUpdate();
    },
    async installAppUpdate(request, onProgress) {
      return ipc.installAppUpdate(request, onProgress);
    },
    async getMcpSetupInfo() {
      return ipc.getMcpSetupInfo();
    },
    async writeWorkspaceMcpConfig(target) {
      return ipc.writeWorkspaceMcpConfig(target);
    },
    recordUiLog(event, signal) {
      return runRead("record-ui-log", signal, () => ipc.recordUiLog(event, signal));
    },
    getPrivacySettings(signal) {
      return runRead("get-privacy-settings", signal, () => ipc.getPrivacySettings(signal));
    },
    updatePrivacySettings(patch, signal) {
      return runRead("update-privacy-settings", signal, () => ipc.updatePrivacySettings(patch, signal));
    },
    resetInstallId(signal) {
      return runRead("reset-install-id", signal, () => ipc.resetInstallId(signal));
    },
    submitTelemetryRollup(rollup, signalOrOptions) {
      const signal = signalOrOptions instanceof AbortSignal ? signalOrOptions : signalOrOptions?.signal;
      return runRead("submit-telemetry-rollup", signal, () => ipc.submitTelemetryRollup(rollup, signal));
    },
    previewTelemetrySample(signal) {
      return runRead("preview-telemetry-sample", signal, () => ipc.previewTelemetrySample(signal));
    },
    exportDiagnosticBundle(destPath, signal) {
      return runRead("export-diagnostic-bundle", signal, () => ipc.exportDiagnosticBundle(destPath, signal));
    },
    exportUsageSummary(options, signal) {
      return runRead("export-usage-summary", signal, () => ipc.exportUsageSummary(options, signal));
    },
    getLocalLogStats(signal) {
      return runRead("get-local-log-stats", signal, () => ipc.getLocalLogStats(signal));
    },
    clearLocalLogs(signal) {
      return runRead("clear-local-logs", signal, () => ipc.clearLocalLogs(signal));
    },
  };
}

export function createWorkbenchBackend(): WorkbenchBackend {
  return isTauriRuntime() ? createTauriWorkbenchBackend(createDesktopIpcClient()) : createHttpWorkbenchBackend();
}

export type OptimisticPrivacyToggles = Pick<
  PrivacySettingsPatch,
  "usage_telemetry_enabled" | "crash_report_enabled" | "local_usage_summary_enabled"
>;

export interface SequencedPrivacyPatchDeps {
  readonly seqRef: { current: number };
  readonly backend: Pick<
    WorkbenchBackend,
    "updatePrivacySettings" | "previewTelemetrySample" | "getLocalLogStats"
  >;
  readonly refreshUpdaterInfo?: () => Promise<unknown>;
  readonly setOptimisticToggles: (
    updater:
      | OptimisticPrivacyToggles
      | null
      | ((prev: OptimisticPrivacyToggles | null) => OptimisticPrivacyToggles | null),
  ) => void;
  readonly setBusyAction: (value: string | null) => void;
  readonly setErrorMsg: (value: string | null) => void;
  readonly setStatusMsg: (value: string | null) => void;
  readonly setPrivacyState: (state: PrivacySettingsState) => void;
  readonly setDraftMode: (mode: TelemetryRunMode) => void;
  readonly setEndpointDraft: (endpoint: string) => void;
  readonly onPrivacySettingsChanged?: (state: PrivacySettingsState) => void;
  readonly setPreview: (preview: TelemetrySamplePreview | null) => void;
  readonly setLogStats: (stats: LocalLogStats | null) => void;
}

export async function applySequencedPrivacyPatch(
  deps: SequencedPrivacyPatchDeps,
  patch: PrivacySettingsPatch,
  feedbackLabel: string,
): Promise<boolean> {
  if (!deps.backend.updatePrivacySettings) return false;
  const seq = ++deps.seqRef.current;
  if (
    patch.usage_telemetry_enabled !== undefined ||
    patch.crash_report_enabled !== undefined ||
    patch.local_usage_summary_enabled !== undefined
  ) {
    deps.setOptimisticToggles((prev) => ({
      ...prev,
      ...(patch.usage_telemetry_enabled !== undefined
        ? { usage_telemetry_enabled: patch.usage_telemetry_enabled }
        : {}),
      ...(patch.crash_report_enabled !== undefined
        ? { crash_report_enabled: patch.crash_report_enabled }
        : {}),
      ...(patch.local_usage_summary_enabled !== undefined
        ? { local_usage_summary_enabled: patch.local_usage_summary_enabled }
        : {}),
    }));
  }
  deps.setBusyAction(feedbackLabel);
  deps.setErrorMsg(null);
  deps.setStatusMsg(null);
  try {
    const updated = await deps.backend.updatePrivacySettings(patch);
    if (seq !== deps.seqRef.current) {
      return false;
    }
    deps.setPrivacyState(updated);
    deps.setOptimisticToggles(null);
    if (patch.run_mode !== undefined) {
      deps.setDraftMode(updated.settings.run_mode);
    }
    if (patch.endpoint !== undefined || patch.clear_endpoint !== undefined) {
      deps.setEndpointDraft(updated.settings.endpoint ?? "");
    }
    deps.onPrivacySettingsChanged?.(updated);
    const [, previewRes, statsRes] = await Promise.allSettled([
      deps.refreshUpdaterInfo ? deps.refreshUpdaterInfo() : Promise.resolve(),
      deps.backend.previewTelemetrySample ? deps.backend.previewTelemetrySample() : Promise.resolve(null),
      deps.backend.getLocalLogStats ? deps.backend.getLocalLogStats() : Promise.resolve(null),
    ]);
    if (seq !== deps.seqRef.current) {
      return false;
    }
    if (previewRes.status === "fulfilled" && deps.backend.previewTelemetrySample) {
      deps.setPreview(previewRes.value);
    }
    if (statsRes.status === "fulfilled" && deps.backend.getLocalLogStats) {
      deps.setLogStats(statsRes.value);
    }
    deps.setStatusMsg(feedbackLabel);
    return true;
  } catch (error) {
    if (seq === deps.seqRef.current) {
      deps.setErrorMsg(error instanceof Error ? error.message : String(error));
    }
    return false;
  } finally {
    if (seq === deps.seqRef.current) {
      deps.setOptimisticToggles(null);
      deps.setBusyAction(null);
    }
  }
}
