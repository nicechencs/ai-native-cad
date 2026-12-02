import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import {
  createDesktopIpcClient,
  isTauriRuntime,
  type DesktopIpcClient,
  type PendingOpenProject,
  type RenderProjectDrawingSheetResult,
} from "../../../desktop/src/ipcBridge.ts";
import {
  parseEngineeringNumber,
  resolveDrawingStandardForLocale,
  type DecimalSeparatorMode,
  type DrawingStandardId,
  type SupportedLocale,
} from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { loadWorkbenchUiPrefs, type PersistedPdfFontMode } from "../core/layout/workbenchPrefsStore.ts";
import { getActiveStudioLocale, translateStudio as t } from "../core/i18n/catalog.ts";
import { formatCompilerDiagnostic } from "../core/i18n/diagnosticFormat.ts";
import { MATERIAL_PRESETS } from "../data/demoWorkbenchState.ts";
import {
  applyDimensionLockToDrawingJson,
  type AssociativeDrawingSheetData,
  type AutoDimDetailLevel,
  type AutoDimReportDto,
  type DimLayoutLock,
  type DimOriginKind,
  type DrawingDimensionItem,
  type DrawingViewInstance,
  type DrawingViewKind,
  type FlatPatternDrawingMode,
  type RefreshDrawingReportDto,
} from "../features/drawing/drawingSheetModel.ts";
import type { CanonicalGraph } from "../types/graphIr.ts";
import {
  compileErrorReport,
  compileWorkbenchPreview,
  EMPTY_SCENE,
  exportWorkbenchModel,
  isExportDiscardError,
  transportErrorFrom,
  transportFailureModel,
  WorkbenchUnavailableError,
  type AicadContainerHistory,
  type ExportKind,
  type WorkbenchBackend,
  type WorkbenchModel,
} from "../sync/workbenchBackend.ts";
import { isAicadFileName } from "../sync/fileDrop.ts";
import {
  dispatchSessionCommand,
  holeRadiusCommand,
  SessionCommandError,
  type ChangePreviewInput,
} from "../core/session/engineeringSession.ts";
import type { AiRequestOptions, HoleOffsetHandle } from "../types/scene.ts";
import { isCompactSceneAssembly } from "../features/viewport/cms2ViewportAdapter.ts";
import { hasLazySceneMeshGetter } from "../utils/viewportMeasurement.ts";
import {
  applyFaceQuickFeatureToKcl,
  EXPORT_CANCELLED_MESSAGE,
  type QuickFeatureKind,
} from "../utils/studioHelpers.ts";
import { createTraceId, traceIdFrom } from "../utils/trace.ts";
import { useEngineeringSession } from "./useEngineeringSession.ts";
import { shouldUndoContainerHistory } from "./containerUndoPolicy.ts";
import {
  canApplyQuickFeature,
  MISSING_TARGET_REASON,
  selectedQuickFeatureTargetId,
} from "./quickFeatureApplyPolicy.ts";
import { useWorkbenchAi } from "./useWorkbenchAi.ts";
import type { useWorkbenchViewport } from "./useWorkbenchViewport.ts";
import { selectDisplayedSolid, type SolidSelection } from "./displayedSolid.ts";
import { quickFeatureNotice } from "./quickFeatureOutcome.ts";
import { sourceUndoAction, WORKBENCH_FILE, type ApplySourceUpdate, type WorkbenchNotify } from "./workbenchSource.ts";


type WorkbenchSourceUpdateOptions = NonNullable<Parameters<ApplySourceUpdate>[1]> & {
  readonly intent?: "edit" | "reset" | "profile-import";
};

type ApplyWorkbenchSourceUpdate = (
  source: string,
  options?: WorkbenchSourceUpdateOptions,
) => ReturnType<ApplySourceUpdate>;

export function localizedSourceUndoAction(revision: number | undefined) {
  const action = sourceUndoAction(revision);
  return action && { ...action, label: t("commands.action.edit.undo.title") };
}

export type DesktopOpenDecision = "save" | "discard" | "cancel";

export const DesktopOpenConfirmContext = createContext<((fileName: string) => Promise<DesktopOpenDecision>) | null>(null);
export const StudioExtendedExportContext = createContext<((kind: ExportKind) => void) | null>(null);
export const RegisterStudioExtendedExportContext = createContext<((handler: (kind: ExportKind) => void) => () => void) | null>(null);

/** The event wakes the consumer; taking the native slot prevents startup/event duplicates. */
export function subscribeDesktopProjectOpens(
  client: Pick<DesktopIpcClient, "takePendingOpenProject" | "onDesktopOpenProject">,
  open: (pending: PendingOpenProject, signal: AbortSignal) => Promise<void>,
  onError: (error: unknown) => void,
): () => void {
  const lifetime = new AbortController();
  const { signal } = lifetime;
  let unlisten: (() => void) | undefined;
  let draining = false;
  let notified = false;
  const report = (error: unknown) => { if (!signal.aborted) onError(error); };
  const drain = async () => {
    notified = true;
    if (draining) return;
    draining = true;
    try {
      while (notified && !signal.aborted) {
        notified = false;
        try {
          const pending = await client.takePendingOpenProject();
          if (pending && !signal.aborted) await open(pending, signal);
        } catch (error) {
          report(error);
        }
      }
    } finally {
      draining = false;
    }
  };
  // Register before checking the startup slot, so a secondary launch cannot fall between them.
  void client.onDesktopOpenProject(() => { void drain(); }).then((stop) => {
    if (signal.aborted) stop();
    else unlisten = stop;
  }, report).then(() => drain());
  return () => {
    lifetime.abort();
    unlisten?.();
  };
}

export async function confirmDesktopProjectSwitch(options: {
  readonly signal: AbortSignal;
  readonly hasUnsavedEdits: () => boolean;
  readonly isSameDocument: () => boolean;
  readonly confirm: () => Promise<DesktopOpenDecision>;
  readonly save: () => Promise<string | null>;
}): Promise<boolean> {
  const active = () => !options.signal.aborted && options.isSameDocument();
  if (!active()) return false;
  if (!options.hasUnsavedEdits()) return true;
  const decision = await options.confirm();
  if (!active() || decision === "cancel") return false;
  if (decision === "discard") return true;
  return Boolean(await options.save()) && active() && !options.hasUnsavedEdits();
}

function createSaveRequestId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `save-${crypto.randomUUID()}`;
  }
  return `save-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

export type SaveCompletionDisposition =
  | "ignore_stale"
  | "apply_baseline_preserve_edits"
  | "apply_clean";

export interface SaveGuardSnapshot {
  readonly requestId: string;
  readonly documentEpoch: number;
  readonly documentId: string | null;
  readonly startRevision: number;
  readonly startSource: string;
}

export interface SaveGuardCurrentState {
  readonly latestRequestId: string | null;
  readonly documentEpoch: number;
  readonly activeDocumentId: string | null;
  readonly revision: number;
  readonly kclSource: string;
}

export interface SaveCompletionResultMeta {
  readonly echoedRequestId?: string;
  readonly savedDocumentId?: string;
  readonly savedRevision?: number;
}

export function classifySaveCompletion(
  snapshot: SaveGuardSnapshot,
  current: SaveGuardCurrentState,
  resultMeta: SaveCompletionResultMeta = {},
): SaveCompletionDisposition {
  if (current.latestRequestId !== snapshot.requestId) {
    return "ignore_stale";
  }
  if (resultMeta.echoedRequestId && resultMeta.echoedRequestId !== snapshot.requestId) {
    return "ignore_stale";
  }
  if (current.documentEpoch !== snapshot.documentEpoch) {
    return "ignore_stale";
  }
  if (current.activeDocumentId !== snapshot.documentId) {
    return "ignore_stale";
  }
  if (snapshot.documentId && resultMeta.savedDocumentId !== undefined && resultMeta.savedDocumentId !== snapshot.documentId) {
    return "ignore_stale";
  }
  if (current.revision !== snapshot.startRevision || current.kclSource !== snapshot.startSource) {
    return "apply_baseline_preserve_edits";
  }
  return "apply_clean";
}

export function isContainerUndoCurrent(
  snapshot: {
    readonly documentEpoch: number;
    readonly documentId: string | null;
    readonly startRevision: number;
  },
  current: {
    readonly documentEpoch: number;
    readonly activeDocumentId: string | null;
    readonly revision: number;
  },
): boolean {
  if (current.documentEpoch !== snapshot.documentEpoch) return false;
  if (snapshot.documentId && current.activeDocumentId !== snapshot.documentId) return false;
  return current.revision === snapshot.startRevision;
}

export function applyContainerUndoResult<T>(input: {
  readonly snapshot: {
    readonly documentEpoch: number;
    readonly documentId: string | null;
    readonly startRevision: number;
  };
  readonly current: {
    readonly documentEpoch: number;
    readonly activeDocumentId: string | null;
    readonly revision: number;
  };
  readonly undone: T;
  readonly onApply: (undone: T) => void;
  readonly onTelemetry?: Pick<DocumentTelemetryCallbacks, "onUndo">;
}): boolean {
  if (!isContainerUndoCurrent(input.snapshot, input.current)) {
    return false;
  }
  input.onApply(input.undone);
  input.onTelemetry?.onUndo?.();
  return true;
}

export function emitSaveCompletionInteropTelemetry(input: {
  readonly disposition: SaveCompletionDisposition;
  readonly durationMs: number;
  readonly onTelemetry?: Pick<DocumentTelemetryCallbacks, "onInterop">;
}): boolean {
  if (input.disposition === "ignore_stale") {
    return false;
  }
  input.onTelemetry?.onInterop?.({
    kind: "export",
    format: "aicad",
    durationMs: input.durationMs,
    cancelled: false,
  });
  return true;
}

export function reportExportErrorTelemetry(input: {
  readonly err: unknown;
  readonly aborted: boolean;
  readonly format: string;
  readonly durationMs: number;
  readonly onTelemetry?: Pick<DocumentTelemetryCallbacks, "onInterop">;
}): boolean {
  const cancelledByUser =
    (input.err instanceof Error && (
      input.err.message === EXPORT_CANCELLED_MESSAGE ||
      input.err.message === t("common.workbenchAction.exportCancelled")
    )) ||
    (input.aborted && !isExportDiscardError(input.err));
  if (cancelledByUser) {
    input.onTelemetry?.onInterop?.({
      kind: "export",
      format: input.format,
      durationMs: input.durationMs,
      cancelled: true,
    });
  }
  return cancelledByUser;
}

function bytesToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  const step = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += step) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + step));
  }
  return btoa(binary);
}

function aicadProjectName(fileName: string, fallback = "model"): string {
  const leaf = fileName.split(/[\\/]/).pop() ?? fallback;
  const base = leaf.replace(/\.(kcl|aicad)$/i, "").trim();
  return (base || fallback).slice(0, 80);
}

function defaultAicadPath(fileName: string): string {
  return `projects/${aicadProjectName(fileName)}.aicad`;
}

function triggerDownload(filename: string, content: string | Uint8Array<ArrayBuffer>, mimeType: string): void {
  if (typeof document === "undefined" || typeof URL === "undefined") return;
  const blob = new Blob([content], { type: mimeType });
  const link = document.createElement("a");
  const url = URL.createObjectURL(blob);
  link.href = url;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function base64ToUint8Array(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64);
  const buffer = new ArrayBuffer(binary.length);
  const bytes = new Uint8Array(buffer);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

const VALID_DRAWING_VIEW_KINDS = new Set<DrawingViewKind>([
  "front",
  "top",
  "right",
  "iso",
  "section_aa",
  "left",
  "bottom",
  "back",
  "auxiliary",
  "half_section",
  "stepped_section",
  "local_section",
  "removed_section",
  "detail",
  "flat_pattern",
]);

function normalizeDrawingViewKind(raw: unknown): DrawingViewKind {
  if (typeof raw !== "string") return "front";
  const lower = raw.trim().toLowerCase();
  if (lower === "isometric") return "iso";
  if (lower === "section" || lower === "full_section") return "section_aa";
  return VALID_DRAWING_VIEW_KINDS.has(lower as DrawingViewKind) ? (lower as DrawingViewKind) : "front";
}

function extractSavedDrawingSheetIds(graph: CanonicalGraph | null | undefined): readonly string[] {
  if (!graph?.blobs) return [];
  const ids = new Set<string>();
  for (const key of Object.keys(graph.blobs)) {
    if (key.startsWith("drawing:gbt:")) {
      const id = key.slice("drawing:gbt:".length).trim();
      if (id) ids.add(id);
    } else if (key.startsWith("drawing:")) {
      const id = key.slice("drawing:".length).trim();
      if (id) ids.add(id);
    }
  }
  return Array.from(ids).sort();
}

const VALID_DIM_ORIGINS = new Set<DimOriginKind>([
  "auto_envelope",
  "auto_parametric",
  "auto_brep",
  "projected_pmi",
  "manual",
  "ai_agent",
]);

const VALID_DIM_LOCKS = new Set<DimLayoutLock>([
  "unlocked",
  "text_position_locked",
  "view_locked",
  "fully_locked",
  "suppressed",
]);

function normalizeDimOrigin(raw: unknown): DimOriginKind | undefined {
  if (typeof raw !== "string") return undefined;
  return VALID_DIM_ORIGINS.has(raw as DimOriginKind) ? (raw as DimOriginKind) : undefined;
}

function normalizeDimLock(raw: unknown): DimLayoutLock | undefined {
  if (typeof raw !== "string") return undefined;
  return VALID_DIM_LOCKS.has(raw as DimLayoutLock) ? (raw as DimLayoutLock) : undefined;
}

function sheetDataFromRenderedPayload(
  fallbackSheetId: string,
  payload: Partial<RenderProjectDrawingSheetResult> & {
    readonly svg?: string;
    readonly sheet_id?: string;
    readonly title?: string;
    readonly scale_label?: string;
    readonly paper_size?: string;
    readonly drawing_json?: string;
    readonly auto_dim_report?: AutoDimReportDto;
    readonly refresh_report?: RefreshDrawingReportDto;
    readonly views?: readonly { readonly id?: string; readonly kind?: string; readonly label?: string }[];
    readonly dimensions?: readonly {
      readonly id?: string;
      readonly label?: string;
      readonly nominalMm?: number;
      readonly toleranceText?: string;
      readonly status?: string;
      readonly topoRefId?: string;
      readonly view?: string;
      readonly viewId?: string;
      readonly origin?: string;
      readonly layoutLock?: string;
    }[];
    readonly title_block_meta?: Readonly<Record<string, string>>;
    readonly summary_notes?: readonly string[];
  },
): AssociativeDrawingSheetData {
  const sheetId = typeof payload.sheet_id === "string" && payload.sheet_id.trim()
    ? payload.sheet_id.trim()
    : fallbackSheetId;
  const viewInstances: DrawingViewInstance[] = Array.isArray(payload.views)
    ? payload.views
        .filter((v): v is { readonly id: string; readonly kind?: string; readonly label?: string } =>
          Boolean(v && typeof v.id === "string" && v.id.trim()),
        )
        .map((v) => ({
          id: v.id.trim(),
          kind: normalizeDrawingViewKind(v.kind),
          label: typeof v.label === "string" && v.label.trim() ? v.label.trim() : v.id.trim(),
        }))
    : [];
  const views: DrawingViewKind[] = Array.from(new Set(viewInstances.map((v) => v.kind)));
  const dimensions: DrawingDimensionItem[] = Array.isArray(payload.dimensions)
    ? payload.dimensions
        .filter((d): d is NonNullable<typeof d> => Boolean(d && typeof d.id === "string" && d.id.trim()))
        .map((d) => {
          const origin = normalizeDimOrigin(d.origin);
          const layoutLock = normalizeDimLock(d.layoutLock);
          return {
            id: d.id!.trim(),
            label: typeof d.label === "string" && d.label.trim() ? d.label.trim() : d.id!.trim(),
            nominalMm: typeof d.nominalMm === "number" && Number.isFinite(d.nominalMm) ? d.nominalMm : 0,
            toleranceText: typeof d.toleranceText === "string" ? d.toleranceText : "",
            status: d.status === "dangling" ? "dangling" : d.status === "ambiguous" ? "ambiguous" : "resolved",
            topoRefId: typeof d.topoRefId === "string" ? d.topoRefId : "",
            view: normalizeDrawingViewKind(d.view),
            ...(typeof d.viewId === "string" && d.viewId.trim() ? { viewId: d.viewId.trim() } : {}),
            ...(origin ? { origin } : {}),
            ...(layoutLock ? { layoutLock } : {}),
          };
        })
    : [];
  const titleBlockMeta: Record<string, string> = {
    ...(payload.paper_size ? { paper_size: payload.paper_size } : {}),
    ...(payload.title_block_meta ?? {}),
  };
  return {
    sheetId,
    title: typeof payload.title === "string" && payload.title.trim() ? payload.title.trim() : sheetId,
    scaleLabel: typeof payload.scale_label === "string" && payload.scale_label.trim() ? payload.scale_label.trim() : "1:1",
    svgMarkup: typeof payload.svg === "string" ? payload.svg : "",
    views,
    ...(viewInstances.length > 0 ? { viewInstances } : {}),
    dimensions,
    ...(Array.isArray(payload.summary_notes) && payload.summary_notes.length > 0
      ? { summaryNotes: payload.summary_notes }
      : {}),
    ...(Object.keys(titleBlockMeta).length > 0 ? { titleBlockMeta } : {}),
    ...(typeof payload.drawing_json === "string" && payload.drawing_json.trim()
      ? { drawingJson: payload.drawing_json }
      : {}),
    ...(payload.auto_dim_report ? { autoDimReport: payload.auto_dim_report } : {}),
    ...(payload.refresh_report ? { refreshReport: payload.refresh_report } : {}),
  };
}

type DocumentViewport = Pick<ReturnType<typeof useWorkbenchViewport>,
  "clearDocumentSelection" | "selectedTarget" | "selectedTargetRef" | "quickParamInput" | "setSelectedMaterial"
>;

export interface DocumentTelemetryCallbacks {
  readonly onAiRun?: (event: {
    readonly mode: "generate" | "edit";
    readonly pointSelected: boolean;
    readonly repairRounds?: number;
    readonly verdict?: string;
  }) => void;
  readonly onPreviewDecision?: (decision: "accept" | "discard") => void;
  readonly onVerifyVerdict?: (verdict: string) => void;
  readonly onInterop?: (event: {
    readonly kind: "import" | "export";
    readonly format: string;
    readonly durationMs: number;
    readonly cancelled: boolean;
  }) => void;
  readonly onEditMutation?: () => void;
  readonly onUndo?: () => void;
}

export function useWorkbenchDocument(
  backend: WorkbenchBackend,
  notify: WorkbenchNotify,
  { clearDocumentSelection, selectedTarget, selectedTargetRef, quickParamInput, setSelectedMaterial }: DocumentViewport,
  onSourceLoaded: (tab: "source") => void,
  activeProjectPath: string | null = null,
  onDocumentKindLoaded?: (kind: "part" | "assembly") => void,
  onTelemetry?: DocumentTelemetryCallbacks,
  drawingPreferences?: {
    readonly locale: SupportedLocale;
    readonly drawingStandard: Exclude<DrawingStandardId, "auto">;
    readonly pdfFontMode: PersistedPdfFontMode;
    readonly decimalSeparator?: DecimalSeparatorMode;
  },
) {
  const { locale, drawingStandard, pdfFontMode, decimalSeparator } = drawingPreferences ?? {};
  const activeLocale = locale ?? getActiveStudioLocale();
  const activeDecimalSeparator = decimalSeparator ?? loadWorkbenchUiPrefs().decimalSeparator;
  const session = useEngineeringSession();
  const {
    kclSource,
    revision,
    designContract,
    verificationReport,
    canUndo: sessionCanUndo,
    canRedo,
    setActiveProjectPath,
    markProjectSaved,
    registerExportCanceller,
    cancelActiveExports,
    dispatchSemanticCommand,
    undo,
    redo,
    getStore,
  } = session;
  const sourceRevisionRef = useRef(revision);
  sourceRevisionRef.current = getStore().state.revision;
  const documentEpochRef = useRef(0);
  const activeDocumentIdRef = useRef<string | null>(null);
  const latestSaveRequestIdRef = useRef<string | null>(null);
  const saveQueueRef = useRef<Promise<unknown>>(Promise.resolve());
  const enqueueContainerWrite = useCallback(<T>(task: () => Promise<T>): Promise<T> => {
    const next = saveQueueRef.current.then(task, task);
    saveQueueRef.current = next;
    return next;
  }, []);
  const [previewDisplayMode, setPreviewDisplayMode] = useState<"candidate" | "base">("candidate");
  useEffect(() => {
    setPreviewDisplayMode("candidate");
  }, [session.preview?.previewBranch, session.preview?.candidateSource]);
  const togglePreviewDisplayMode = useCallback(() => {
    cancelActiveExports();
    setPreviewDisplayMode((prev) => (prev === "candidate" ? "base" : "candidate"));
  }, [cancelActiveExports]);
  const canPreviewCandidate = Boolean(session.preview?.candidateSource?.trim());
  const showingCandidatePreview = canPreviewCandidate && previewDisplayMode === "candidate";
  const compileSource = showingCandidatePreview ? session.preview!.candidateSource! : kclSource;
  const compileGraph = !showingCandidatePreview && session.graphAuthoritative ? session.graphIr : undefined;
  const compileKey = showingCandidatePreview
    ? `${revision}:preview:${session.preview!.previewBranch}:${compileSource}`
    : `${revision}:main`;
  const compileKeyRef = useRef(compileKey);
  compileKeyRef.current = compileKey;
  const [preview, setPreview] = useState<{
    revision: number;
    backend: WorkbenchBackend;
    model: WorkbenchModel;
  }>();

  const sourceFileInput = useRef<HTMLInputElement>(null);
  const aicadFileInput = useRef<HTMLInputElement>(null);
  const [documentFileName, setDocumentFileName] = useState(WORKBENCH_FILE);
  const [documentProjectPath, setDocumentProjectPath] = useState<string | null>(null);
  const [containerHistory, setContainerHistoryState] = useState<AicadContainerHistory | null>(null);
  const containerHeadRef = useRef<{
    path: string;
    headSeq: number | undefined;
    history: AicadContainerHistory | null;
  } | null>(null);
  const setContainerHistory = useCallback((history: AicadContainerHistory | null, path?: string, savedRevision?: number) => {
    containerHeadRef.current = path === undefined ? null : { path, headSeq: history?.headSeq ?? savedRevision, history };
    setContainerHistoryState(history);
  }, []);
  const [baselineHeadSeq, setBaselineHeadSeq] = useState<number | null>(null);
  const [savedSource, setSavedSourceState] = useState<string | null>(null);
  const savedSourceRef = useRef<string | null>(null);
  const initialSourceRef = useRef(kclSource);
  const setSavedSource = useCallback((source: string | null) => {
    savedSourceRef.current = source;
    setSavedSourceState(source);
  }, []);
  const savedGraphRef = useRef(getStore().state.graphIr);
  const savedDocumentKindRef = useRef<"part" | "assembly">(undefined);
  const confirmDesktopOpen = useContext(DesktopOpenConfirmContext);
  const registerStudioExtendedExport = useContext(RegisterStudioExtendedExportContext);
  const [pendingPreviewExport, setPendingPreviewExport] = useState<ExportKind | null>(null);
  const sourceFileRead = useRef<AbortController | null>(null);
  const exportRequest = useRef<AbortController | null>(null);
  const verificationRequest = useRef<AbortController | null>(null);
  const containerUndoInFlight = useRef(false);
  const [exportState, setExportState] = useState<{
    revision: number;
    backend: WorkbenchBackend;
    message: string;
  }>();
  const [exporting, setExporting] = useState<ExportKind>();
  const currentExport = exportState?.revision === revision && exportState.backend === backend ? exportState : undefined;
  const previewRequest = useRef<AbortController | null>(null);
  const holeOffsetRequest = useRef<AbortController | null>(null);
  const pendingPreviewMetaRef = useRef<{
    readonly previewBranch: string;
    readonly previewModel?: WorkbenchModel;
    readonly candidateSource?: string;
    readonly materialId?: string;
    readonly runId?: string;
  } | null>(null);
  const [compiled, setCompiled] = useState<{
    revision: number;
    compileKey: string;
    backend: WorkbenchBackend;
    model?: WorkbenchModel;
    error?: string;
  } | null>(null);
  // The source sync publishes a new revision but does not change the evaluated graph.
  const projectedCompile = useRef<{ revision: number; compileKey: string; backend: WorkbenchBackend; fileName: string } | null>(null);
  const [holeOffsetPending, setHoleOffsetPending] = useState(false);
  const pendingMeta = pendingPreviewMetaRef.current;
  const candidatePreCompiledModel =
    showingCandidatePreview &&
    pendingMeta?.previewModel &&
    pendingMeta.previewBranch === session.preview?.previewBranch &&
    (pendingMeta.candidateSource === session.preview?.candidateSource || !session.preview?.candidateSource)
      ? pendingMeta.previewModel
      : undefined;
  const activePreview =
    candidatePreCompiledModel ??
    (!showingCandidatePreview && preview?.revision === revision && preview.backend === backend
      ? preview.model
      : undefined);
  const pendingQuickFeature = useRef<{ revision: number; summary: string } | null>(null);
  const lastSolidRef = useRef<WorkbenchModel | undefined>(undefined);
  const displayCache = useRef<SolidSelection | undefined>(undefined);
  const currentCompile =
    compiled?.compileKey === compileKey && compiled.revision === revision && compiled.backend === backend
      ? compiled
      : null;
  const liveModel = activePreview ?? currentCompile?.model;
  const selection = selectDisplayedSolid(liveModel, lastSolidRef.current);
  const cached = displayCache.current;
  if (
    !cached
    || cached.live !== selection.live
    || cached.retained !== selection.retained
    || cached.pending !== selection.pending
    || cached.showingLastAccepted !== selection.showingLastAccepted
  ) {
    displayCache.current = selection;
  }
  const displayed = displayCache.current ?? selection;
  lastSolidRef.current = displayed.retained;
  const model = displayed.model;
  const compilePending = displayed.pending;
  const showingLastAccepted = displayed.showingLastAccepted;
  const currentMetrics = model?.diagnostics.metrics;

  const [previewActionPending, setPreviewActionPending] = useState(false);

  const handleOpenAiPreview = useCallback(
    (
      nextPreview: ChangePreviewInput,
      meta?: {
        readonly previewModel?: WorkbenchModel;
        readonly materialId?: string;
        readonly runId?: string;
      },
    ) => {
      pendingPreviewMetaRef.current = {
        previewBranch: nextPreview.previewBranch,
        previewModel: meta?.previewModel,
        candidateSource: nextPreview.candidateSource,
        materialId: meta?.materialId,
        runId: meta?.runId,
      };
      cancelActiveExports();
      dispatchSemanticCommand({ op: "open_preview", preview: nextPreview }, t("common.workbenchDocument.openPreview", { branch: nextPreview.previewBranch }));
      sourceRevisionRef.current = getStore().state.revision;
    },
    [cancelActiveExports, dispatchSemanticCommand, getStore],
  );

  const {
    abortAiRequest,
    cancelAiOnSourceUpdate,
    setAiGenerating,
    generateAi,
    handleCancelAi,
    attachCommittedPreviewRevision,
    aiConfigStatus,
    aiProfiles,
    activeAiProfileId,
    aiProfileStorage,
    handleSaveAiProfiles,
    handleSelectAiProfile,
    handleResetAiProfiles,
    handleTestAiConnection,
    aiGenerating,
    aiFeedback,
    aiUndoRevision,
    aiProgressSteps,
    aiThread,
    drawingDiffBundle,
    diffBundleStale,
    clearDrawingDiffBundle,
    markDrawingDiffStale,
    handleClearAiThread,
  } = useWorkbenchAi({
    backend,
    kclSource,
    activeSource: compileSource,
    activeProjectPath,
    currentMetrics,
    revision,
    sourceRevisionRef,
    setSelectedMaterial,
    onOpenPreview: handleOpenAiPreview,
    notify,
    onAiTelemetry: onTelemetry?.onAiRun,
  });

  const savedDrawingSheetIds = useMemo(
    () => extractSavedDrawingSheetIds(session.graphIr),
    [session.graphIr],
  );
  const [renderedSavedSheetState, setRenderedSavedSheetState] = useState<{
    readonly projectPath: string;
    readonly revision: number;
    readonly compileKey: string;
    readonly sheet: AssociativeDrawingSheetData;
  } | null>(null);
  const [renderingSavedSheet, setRenderingSavedSheet] = useState(false);
  const renderSavedSheetRequest = useRef<AbortController | null>(null);
  const [autoDraftSheetState, setAutoDraftSheetState] = useState<{
    readonly documentEpoch: number;
    readonly revision: number;
    readonly compileKey: string;
    readonly sheet: AssociativeDrawingSheetData;
  } | null>(null);
  const [autoDraftingSheet, setAutoDraftingSheet] = useState(false);
  const autoDraftRequest = useRef<AbortController | null>(null);
  const activeSavedProjectPath = documentProjectPath ?? activeProjectPath;
  const activeSavedSheet =
    renderedSavedSheetState !== null &&
    renderedSavedSheetState.projectPath === activeSavedProjectPath &&
    renderedSavedSheetState.revision === revision &&
    renderedSavedSheetState.compileKey === compileKey
      ? renderedSavedSheetState.sheet
      : null;
  const activeAutoDraftSheet =
    autoDraftSheetState !== null &&
    autoDraftSheetState.documentEpoch === documentEpochRef.current
      ? autoDraftSheetState.sheet
      : null;
  const renderedSavedSheet = activeSavedSheet ?? activeAutoDraftSheet;
  const autoDraftStale = Boolean(
    activeAutoDraftSheet !== null &&
    activeSavedSheet === null &&
    (autoDraftSheetState!.revision !== revision || autoDraftSheetState!.compileKey !== compileKey),
  );

  const cancelInFlightDocumentOps = useCallback(() => {
    sourceFileRead.current?.abort();
    sourceFileRead.current = null;
    exportRequest.current?.abort();
    cancelActiveExports();
    verificationRequest.current?.abort();
    verificationRequest.current = null;
    previewRequest.current?.abort();
    holeOffsetRequest.current?.abort();
    holeOffsetRequest.current = null;
    renderSavedSheetRequest.current?.abort();
    renderSavedSheetRequest.current = null;
    autoDraftRequest.current?.abort();
    autoDraftRequest.current = null;
    setRenderingSavedSheet(false);
    setAutoDraftingSheet(false);
    setHoleOffsetPending(false);
    cancelAiOnSourceUpdate();
    clearDocumentSelection();
  }, [cancelActiveExports, cancelAiOnSourceUpdate, clearDocumentSelection]);

  useEffect(() => {
    return registerExportCanceller(() => {
      exportRequest.current?.abort();
      renderSavedSheetRequest.current?.abort();
      renderSavedSheetRequest.current = null;
      autoDraftRequest.current?.abort();
      autoDraftRequest.current = null;
      setRenderingSavedSheet(false);
      setAutoDraftingSheet(false);
      void backend.cancelActiveExports?.().catch(() => undefined);
    });
  }, [backend, registerExportCanceller]);

  const applySourceUpdate = useCallback<ApplyWorkbenchSourceUpdate>(
    (nextSource, options) => {
      const current = getStore().state;
      const isReset = options?.intent === "reset";
      if (!isReset && !options?.replaceDocument && nextSource === current.kclSource) return undefined;
      if (isReset) {
        documentEpochRef.current += 1;
        activeDocumentIdRef.current = null;
        latestSaveRequestIdRef.current = null;
      }

      const recordHistory = options?.recordHistory !== false;
      const summary = options?.summary ?? t(
        isReset ? "commands.action.file.resetDemo.title"
          : options?.intent === "profile-import" ? "common.workbenchAction.importProfile"
            : "common.workbenchAction.editSource",
      );
      const committed = isReset
        ? dispatchSemanticCommand({ op: "reset_document" }, summary)
        : options?.replaceDocument
          ? dispatchSemanticCommand({
            op: "load_kcl_document",
            source: nextSource,
            ...(options.graph ? { graph: options.graph } : {}),
            recordHistory,
          }, summary)
          : dispatchSemanticCommand(
            { op: "sync_kcl_view", source: nextSource, recordHistory },
            summary,
          );
      if (committed === undefined) return undefined;

      pendingPreviewMetaRef.current = null;
      if (isReset) {
        clearDrawingDiffBundle();
        setAutoDraftSheetState(null);
      } else if (
        options?.replaceDocument &&
        options.intent !== "edit" &&
        options.intent !== "profile-import"
      ) {
        clearDrawingDiffBundle();
        setAutoDraftSheetState(null);
      } else {
        markDrawingDiffStale();
      }
      setRenderedSavedSheetState(null);
      cancelInFlightDocumentOps();
      sourceRevisionRef.current = getStore().state.revision;
      if (options?.previewModel) {
        setPreview({ revision: committed, backend, model: options.previewModel });
      } else {
        setPreview(undefined);
      }
      if (recordHistory) {
        onTelemetry?.onEditMutation?.();
      }
      return recordHistory ? committed : undefined;
    },
    [
      backend,
      cancelInFlightDocumentOps,
      clearDrawingDiffBundle,
      dispatchSemanticCommand,
      getStore,
      markDrawingDiffStale,
      onTelemetry,
    ],
  );

  useEffect(() => {
    setHoleOffsetPending(false);
    setAiGenerating(false);
    return () => {
      sourceFileRead.current?.abort();
      sourceFileRead.current = null;
      exportRequest.current?.abort();
      holeOffsetRequest.current?.abort();
      holeOffsetRequest.current = null;
      abortAiRequest();
    };
  }, [backend, abortAiRequest, setAiGenerating]);

  useEffect(() => () => {
    verificationRequest.current?.abort();
    verificationRequest.current = null;
  }, [backend, revision, kclSource]);

  const handleVerify = useCallback(async () => {
    if (!backend.verify) {
      notify({ level: "warning", title: t("common.workbenchDocument.verifyUnsupported"), source: t("common.workbenchAction.verify") });
      return;
    }
    if (verificationRequest.current) return;
    const started = getStore();
    if (started.state.revision !== revision || started.state.kclSource !== kclSource || started.state.preview) return;
    const request = new AbortController();
    verificationRequest.current = request;
    const isCurrent = () => {
      const current = getStore();
      return !request.signal.aborted
        && current.state.revision === started.state.revision
        && current.state.kclSource === started.state.kclSource
        && current.state.activeBranch === started.state.activeBranch
        && current.nextSeq === started.nextSeq
        && !current.state.preview;
    };
    try {
      const { report, graph } = await backend.verify(kclSource, request.signal);
      if (!isCurrent()) return;
      onTelemetry?.onVerifyVerdict?.(report.overall_status);
      dispatchSemanticCommand({ op: "set_verification_report", report, graph });
      notify({
        level: report.overall_status === "FAIL" ? "warning" : "info",
        title: t("common.workbenchDocument.verifyStatus", { status: report.overall_status }),
        source: t("common.workbenchAction.verify"),
      });
    } catch (error) {
      if (!isCurrent()) return;
      notify({
        level: "error",
        title: t("common.workbenchDocument.verifyFailed"),
        detail: error instanceof Error ? error.message : String(error),
        source: t("common.workbenchAction.verify"),
      });
    } finally {
      if (verificationRequest.current === request) verificationRequest.current = null;
    }
  }, [backend, dispatchSemanticCommand, getStore, kclSource, notify, onTelemetry, revision]);

  // Debounced compile. A preview belongs only to the revision and compileKey that produced it.
  const suppliedPreview = activePreview;
  const compileDebounceMs = showingCandidatePreview ? 80 : 240;
  useEffect(() => {
    if (suppliedPreview) return;
    const projected = projectedCompile.current;
    if (projected?.revision === revision && projected.compileKey === compileKey &&
        projected.backend === backend && projected.fileName === documentFileName) return;
    projectedCompile.current = null;
    const abort = new AbortController();
    previewRequest.current = abort;
    const expectedKey = compileKey;
    const expectedEpoch = documentEpochRef.current;
    const isCurrent = () =>
      !abort.signal.aborted &&
      documentEpochRef.current === expectedEpoch &&
      getStore().state.revision === revision &&
      compileKeyRef.current === expectedKey;
    const compile = async () => {
      try {
        if (compileGraph && backend.compileGraph) {
          const result = await backend.compileGraph({ fileName: documentFileName, graph: compileGraph }, abort.signal);
          if (!isCurrent()) return;
          const current = getStore().state;
          // Container loads already supply their KCL. Only project local graph edits back into
          // the editor; a verification projection is otherwise discarded by a text edit.
          const syncedRevision = !current.preview && current.graphIr !== current.verificationGraph &&
            result.kcl.trim() && result.kcl !== current.kclSource
            ? dispatchSemanticCommand({ op: "sync_kcl_view", source: result.kcl, recordHistory: false })
            : undefined;
          if (syncedRevision !== undefined) {
            sourceRevisionRef.current = syncedRevision;
            projectedCompile.current = { revision: syncedRevision, compileKey: `${syncedRevision}:main`, backend, fileName: documentFileName };
          }
          setCompiled({
            revision: syncedRevision ?? revision,
            compileKey: syncedRevision === undefined ? expectedKey : `${syncedRevision}:main`,
            backend,
            model: result.model,
          });
          return;
        }
        const model = await compileWorkbenchPreview(
          backend,
          { fileName: documentFileName, source: compileSource },
          abort.signal,
        );
        if (!isCurrent()) return;
        setCompiled({ revision, compileKey: expectedKey, backend, model });
        // Verification is a read-only projection. In particular, startup must not
        // issue a document-load command (which advances the revision during saves).
        if (!showingCandidatePreview && model.origin === "host" && model.diagnostics.status === "ok" && backend.verify) {
          const current = getStore().state;
          if (!current.graphIr || current.graphIsPlaceholder) {
            const projected = await backend.verify(compileSource, abort.signal).catch(() => undefined);
            if (!projected || !isCurrent() || getStore().state.preview) return;
            dispatchSemanticCommand({ op: "set_verification_report", ...projected });
          }
        }
      } catch (error) {
        if (isCurrent()) {
          const info = transportErrorFrom(error, traceIdFrom(error) ?? createTraceId(), "compile");
          setCompiled({
            revision,
            compileKey: expectedKey,
            backend,
            model: transportFailureModel(documentFileName, info),
          });
        }
      }
    };
    const timer = compileGraph ? undefined : window.setTimeout(() => void compile(), compileDebounceMs);
    if (compileGraph) void compile();
    return () => {
      window.clearTimeout(timer);
      abort.abort();
      if (previewRequest.current === abort) previewRequest.current = null;
    };
  }, [backend, compileDebounceMs, compileGraph, compileKey, compileSource, dispatchSemanticCommand,
    documentFileName, revision, showingCandidatePreview, suppliedPreview]);

  const compiling = compilePending || (!liveModel && !currentCompile);
  const evaluated = useMemo(
    () =>
      model ?? {
        sceneMesh: EMPTY_SCENE,
        diagnostics: compileErrorReport(documentFileName),
        origin: "demo" as const,
      },
    [documentFileName, model],
  );
  const transportError = model?.transportError;
  const reportedTraceIds = useRef(new Set<string>());
  useEffect(() => {
    const compileFailed = !transportError && model?.diagnostics.status === "error";
    const traceId = transportError?.traceId ?? (compileFailed ? model?.traceId : undefined);
    if (!traceId || reportedTraceIds.current.has(traceId)) return;
    reportedTraceIds.current.add(traceId);
    if (transportError) {
      notify({
        level: "error",
        title: t("common.workbenchDocument.transportFailed"),
        detail: transportError.message,
        source: t("common.workbenchDocument.compileSource"),
        traceId: transportError.traceId,
      });
      return;
    }
    const firstError = model?.diagnostics.diagnostics.find((item) => item.severity === "error");
    notify({
      level: "error",
      title: t("common.workbenchDocument.compileFailed"),
      detail: firstError ? formatCompilerDiagnostic(firstError, activeLocale) : undefined,
      source: t("common.workbenchDocument.compileSource"),
      traceId,
      persistent: false,
      action: { label: t("common.workbenchDocument.viewDiagnostics"), commandId: "panel.openChecks" },
    });
  }, [activeLocale, model, notify, transportError]);

  const isAssembly = useMemo(() => {
    const { kind, components } = evaluated.sceneMesh;
    if (kind === "assembly" || (components?.length ?? 0) > 1) return true;
    if (evaluated.compactScene) {
      return isCompactSceneAssembly(evaluated.compactScene);
    }
    if (hasLazySceneMeshGetter(evaluated.sceneMesh, "faces")) {
      return false;
    }
    const { faces } = evaluated.sceneMesh;
    const firstId = components?.[0]?.component_id ?? faces.find((face) => face.component_id)?.component_id;
    return firstId !== undefined && faces.some((face) => face.component_id && face.component_id !== firstId);
  }, [evaluated.compactScene, evaluated.sceneMesh]);

  const canExport =
    liveModel !== undefined && !liveModel.transportError && liveModel.diagnostics.status === "ok" &&
    (
      Boolean(liveModel.compactScene && liveModel.compactScene.instances.length > 0) ||
      (!hasLazySceneMeshGetter(liveModel.sceneMesh, "faces") && liveModel.sceneMesh.faces.length > 0) ||
      (!hasLazySceneMeshGetter(liveModel.sceneMesh, "edges") && liveModel.sceneMesh.edges.length > 0)
    );
  useEffect(() => {
    const pending = pendingQuickFeature.current;
    if (!pending) return;
    if (revision !== pending.revision) {
      pendingQuickFeature.current = null;
      return;
    }
    if (!liveModel || currentCompile?.revision !== pending.revision) return;
    pendingQuickFeature.current = null;
    const notice = quickFeatureNotice("compiled", pending.summary, liveModel.diagnostics.status);
    if (!notice || liveModel.transportError) return;
    notify({
      level: notice.level,
      title: notice.title,
      source: t("common.workbenchAction.quickModeling"),
      action: localizedSourceUndoAction(pending.revision),
    });
  }, [currentCompile, liveModel, notify, revision]);
  const errorCount = evaluated.diagnostics.diagnostics.filter((d) => d.severity === "error").length;
  const statusErrorCount = errorCount + (transportError ? 1 : 0);

  const handleCommitPreview = useCallback(async () => {
    const currentPreview = getStore().state.preview;
    if (!currentPreview || previewActionPending) return;
    setPreviewActionPending(true);
    const startEpoch = documentEpochRef.current;
    await enqueueContainerWrite(async () => {
      try {
        if (documentEpochRef.current !== startEpoch || getStore().state.preview !== currentPreview) return;
        const targetProject = currentPreview.projectPath ?? activeProjectPath;
        let remoteKcl: string | undefined;
        if (
          targetProject &&
          backend.commitPreviewBranch &&
          currentPreview.previewBranch &&
          currentPreview.previewBranch !== "main"
        ) {
          const result = await backend.commitPreviewBranch({
            projectPath: targetProject,
            branchName: currentPreview.previewBranch,
            branchRevision: currentPreview.branchRevision,
            mainRevision: currentPreview.mainRevision,
          });
          if (!result.ok) throw new Error(t("common.workbenchDocument.previewNotMerged"));
          if (documentEpochRef.current !== startEpoch) return;
          const container = containerHeadRef.current;
          if (result.revision !== undefined && (!container || container.path === targetProject)) {
            const branch = result.activeBranch ?? "main";
            const history = container?.history;
            const sameBranch = history?.branch === branch || (history?.branch == null && branch === "main");
            const previousSeq = currentPreview.mainRevision ?? (sameBranch ? container?.headSeq : undefined) ?? null;
            if (sameBranch && history && history.headSeq === result.revision) {
              setContainerHistory({ ...history, branch }, targetProject);
            } else {
              setContainerHistory({
                branch,
                headSeq: result.revision,
                previousSeq,
                canRollback: previousSeq !== null && previousSeq < result.revision,
                oplogLen: (sameBranch ? history?.oplogLen ?? 0 : 0) + Number(previousSeq !== result.revision),
              }, targetProject);
            }
          }
          remoteKcl = result.kcl;
        }
        if (getStore().state.preview !== currentPreview) return;

        const meta =
          pendingPreviewMetaRef.current?.previewBranch === currentPreview.previewBranch
            ? pendingPreviewMetaRef.current
            : null;
        pendingPreviewMetaRef.current = null;

        const committedRevision = dispatchSemanticCommand(
          { op: "commit_preview" },
          t("common.workbenchDocument.mergePreview", { branch: currentPreview.previewBranch }),
        );
        if (remoteKcl && remoteKcl.trim() && remoteKcl !== getStore().state.kclSource) {
          dispatchSemanticCommand(
            { op: "load_kcl_document", source: remoteKcl, recordHistory: false },
            t("common.workbenchDocument.syncMergedKcl", { branch: currentPreview.previewBranch }),
          );
        }
        const nextRevision = getStore().state.revision;
        sourceRevisionRef.current = nextRevision;
        cancelInFlightDocumentOps();
        if (meta?.previewModel && committedRevision !== undefined) {
          setPreview({ revision: nextRevision, backend, model: meta.previewModel });
        } else {
          setPreview(undefined);
        }
        if (meta?.materialId) {
          const preset = MATERIAL_PRESETS.find((item) => item.id === meta.materialId);
          if (preset) setSelectedMaterial(preset);
        }
        attachCommittedPreviewRevision(meta?.runId, committedRevision);
        onTelemetry?.onPreviewDecision?.("accept");
        notify({
          level: "success",
          title: t("common.workbenchDocument.previewMerged", { branch: currentPreview.previewBranch }),
          detail: currentPreview.planSummary,
          source: t("workbench.layout.preset.ai.shortLabel"),
          action: localizedSourceUndoAction(committedRevision),
        });
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        const traceId = traceIdFrom(err);
        notify({
          level: "error",
          title: t("common.workbenchDocument.previewMergeFailed"),
          detail: message,
          source: t("workbench.layout.preset.ai.shortLabel"),
          ...(traceId ? { traceId } : {}),
        });
      } finally {
        setPreviewActionPending(false);
      }
    });
  }, [
    activeProjectPath,
    attachCommittedPreviewRevision,
    backend,
    cancelInFlightDocumentOps,
    dispatchSemanticCommand,
    enqueueContainerWrite,
    getStore,
    notify,
    onTelemetry,
    previewActionPending,
    setContainerHistory,
    setSelectedMaterial,
  ]);

  const handleDiscardPreview = useCallback(async () => {
    const currentPreview = getStore().state.preview;
    if (!currentPreview || previewActionPending) return;
    setPreviewActionPending(true);
    cancelActiveExports();
    try {
      const targetProject = currentPreview.projectPath ?? activeProjectPath;
      if (
        targetProject &&
        backend.discardPreviewBranch &&
        currentPreview.previewBranch &&
        currentPreview.previewBranch !== "main"
      ) {
        await backend.discardPreviewBranch({
          projectPath: targetProject,
          branchName: currentPreview.previewBranch,
          branchRevision: currentPreview.branchRevision,
          mainRevision: currentPreview.mainRevision,
        });
      }
      if (getStore().state.preview !== currentPreview) return;
      cancelActiveExports();
      pendingPreviewMetaRef.current = null;
      clearDrawingDiffBundle();
      dispatchSemanticCommand({ op: "discard_preview" }, t("common.workbenchDocument.discardPreview", { branch: currentPreview.previewBranch }));
      sourceRevisionRef.current = getStore().state.revision;
      onTelemetry?.onPreviewDecision?.("discard");
      notify({
        level: "info",
        title: t("common.workbenchDocument.previewDiscarded", { branch: currentPreview.previewBranch }),
        detail: t("common.workbenchDocument.previewDiscardedDetail"),
        source: t("workbench.layout.preset.ai.shortLabel"),
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      const traceId = traceIdFrom(err);
      notify({
        level: "error",
        title: t("common.workbenchDocument.previewDiscardFailed"),
        detail: message,
        source: t("workbench.layout.preset.ai.shortLabel"),
        ...(traceId ? { traceId } : {}),
      });
    } finally {
      setPreviewActionPending(false);
    }
  }, [
    activeProjectPath,
    backend,
    cancelActiveExports,
    clearDrawingDiffBundle,
    dispatchSemanticCommand,
    getStore,
    notify,
    onTelemetry,
    previewActionPending,
  ]);

  const hasUnsavedEdits = savedSource !== null && (kclSource !== savedSource ||
    (session.graphAuthoritative && session.graphIr !== savedGraphRef.current));

  const handleUndo = useCallback(() => {
    const undoContainer = backend.undoAicadContainer;
    if (
      shouldUndoContainerHistory(containerHistory, { hasUnsavedEdits, baselineHeadSeq }) &&
      documentProjectPath &&
      typeof undoContainer === "function"
    ) {
      if (containerUndoInFlight.current) return;
      containerUndoInFlight.current = true;
      const startEpoch = documentEpochRef.current;
      const startDocumentId = activeDocumentIdRef.current;
      const startRevision = getStore().state.revision;
      cancelActiveExports();
      void (async () => {
        try {
          const state = getStore().state;
          const container = containerHeadRef.current;
          const expectedBranch = container?.history?.branch ?? state.preview?.returnBranch ?? state.activeBranch;
          const undone = await undoContainer({
            projectPath: documentProjectPath,
            expectedBranch,
            expectedSeq: container?.headSeq,
          });
          const currentRevision = getStore().state.revision;
          const applied = applyContainerUndoResult({
            snapshot: { documentEpoch: startEpoch, documentId: startDocumentId, startRevision },
            current: {
              documentEpoch: documentEpochRef.current,
              activeDocumentId: activeDocumentIdRef.current,
              revision: currentRevision,
            },
            undone,
            onApply: (result) => {
              setContainerHistory(result.history, result.projectPath, result.savedRevision);
              if (result.documentId) {
                activeDocumentIdRef.current = result.documentId;
              }
              applySourceUpdate(result.source, {
                summary: t("common.workbenchDocument.undoModelHistory"), recordHistory: false, replaceDocument: true, graph: result.graph,
              });
              savedGraphRef.current = getStore().state.graphIr;
              setSavedSource(result.source);
              pendingPreviewMetaRef.current = null;
              cancelInFlightDocumentOps();
              sourceRevisionRef.current = getStore().state.revision;
              setPreview(undefined);
            },
            onTelemetry,
          });
          if (!applied) {
            return;
          }
          notify({ level: "info", title: t("common.workbenchDocument.modelHistoryUndone"), detail: undone.projectPath, source: t("commands.category.edit") });
        } catch (error) {
          if (documentEpochRef.current !== startEpoch) return;
          const detail = error instanceof Error ? error.message : String(error);
          notify({ level: "error", title: t("common.workbenchDocument.undoHistoryFailed"), detail, source: t("commands.category.edit") });
        } finally {
          containerUndoInFlight.current = false;
        }
      })();
      return;
    }
    const entry = undo();
    if (!entry) return;
    pendingPreviewMetaRef.current = null;
    markDrawingDiffStale();
    setRenderedSavedSheetState(null);
    cancelInFlightDocumentOps();
    sourceRevisionRef.current = getStore().state.revision;
    setPreview(undefined);
    onTelemetry?.onUndo?.();
    notify({ level: "info", title: t("common.workbenchDocument.undone", { summary: entry.summary }), source: t("commands.category.edit") });
  }, [applySourceUpdate, backend, baselineHeadSeq, cancelInFlightDocumentOps, containerHistory, documentProjectPath, getStore, hasUnsavedEdits, markDrawingDiffStale, notify, onTelemetry, setContainerHistory, undo]);

  const handleRedo = useCallback(() => {
    const entry = redo();
    if (!entry) return;
    pendingPreviewMetaRef.current = null;
    markDrawingDiffStale();
    setRenderedSavedSheetState(null);
    cancelInFlightDocumentOps();
    sourceRevisionRef.current = getStore().state.revision;
    setPreview(undefined);
    notify({ level: "info", title: t("common.workbenchDocument.redone", { summary: entry.summary }), source: t("commands.category.edit") });
  }, [cancelInFlightDocumentOps, getStore, markDrawingDiffStale, notify, redo]);

  const handleCommitKclSource = useCallback(
    (nextSource: string, summary: string) => {
      if (sourceRevisionRef.current !== revision) return;
      const undoRevision = applySourceUpdate(nextSource, { summary });
      notify({
        level: "success",
        title: summary,
        source: t("common.workbenchDocument.writeBack"),
        action: localizedSourceUndoAction(undoRevision),
      });
    },
    [revision, applySourceUpdate, notify],
  );

  const handleOffsetHole = useCallback(
    async (scene: typeof evaluated.sceneMesh, handle: HoleOffsetHandle, deltaMm: number) => {
      if (holeOffsetRequest.current) return;
      const selection = selectedTarget;
      const isCurrent = () =>
        sourceRevisionRef.current === revision && selectedTargetRef.current === selection;
      const staleMessage = t("common.workbenchDocument.holeDragStale");
      if (
        !isCurrent() ||
        scene !== evaluated.sceneMesh ||
        !scene.hole_offsets?.includes(handle) ||
        selection?.kind !== "face" ||
        selection.face.face_id !== handle.face_id ||
        !scene.faces.includes(selection.face)
      ) {
        notify({ level: "warning", title: staleMessage, source: t("common.workbenchDocument.holeEdit") });
        return;
      }

      let command;
      try {
        command = holeRadiusCommand(handle.face_id, handle.radius_mm, deltaMm);
      } catch (err) {
        const message = err instanceof SessionCommandError ? err.message : err instanceof Error ? err.message : String(err);
        notify({ level: "error", title: t("common.workbenchDocument.holeEditFailed"), detail: message, source: t("common.workbenchDocument.holeEdit") });
        return;
      }
      if (!command) return;

      const abort = new AbortController();
      holeOffsetRequest.current = abort;
      setHoleOffsetPending(true);
      try {
        const candidate = dispatchSessionCommand(getStore(), command).state.kclSource;
        const compiledModel = await backend.compile(
          { fileName: documentFileName, source: candidate },
          abort.signal,
        );
        if (abort.signal.aborted) return;
        if (!isCurrent()) {
          notify({ level: "warning", title: staleMessage, source: t("common.workbenchDocument.holeEdit") });
          return;
        }
        const hasCompiledGeometry =
          Boolean(compiledModel.compactScene && compiledModel.compactScene.instances.length > 0) ||
          compiledModel.sceneMesh.faces.length > 0;
        if (compiledModel.diagnostics.status !== "ok" || !hasCompiledGeometry) {
          const firstError = compiledModel.diagnostics.diagnostics.find((item) => item.severity === "error");
          throw new Error(
            firstError
              ? formatCompilerDiagnostic(firstError, activeLocale)
              : t("common.workbenchDocument.noValidCompile"),
          );
        }
        holeOffsetRequest.current = null;
        const radius = Number((handle.radius_mm + deltaMm).toPrecision(6));
        const summary = t("common.workbenchDocument.holeRadiusChange", { radius });
        const undoRevision = dispatchSemanticCommand(command, summary);
        if (undoRevision !== undefined) {
          markDrawingDiffStale();
          setRenderedSavedSheetState(null);
          sourceRevisionRef.current = getStore().state.revision;
          setPreview({ revision: undoRevision, backend, model: compiledModel });
          onTelemetry?.onEditMutation?.();
        }
        notify({
          level: "success",
          title: t("common.workbenchDocument.holeRadiusUpdated", { radius }),
          source: t("common.workbenchDocument.holeEdit"),
          action: localizedSourceUndoAction(undoRevision),
        });
      } catch (err) {
        if (!abort.signal.aborted) {
          const message = err instanceof Error ? err.message : String(err);
          const traceId = traceIdFrom(err);
          notify({
            level: "error",
            title: t("common.workbenchDocument.holeEditFailed"),
            detail: isCurrent() ? message : staleMessage,
            source: t("common.workbenchDocument.holeEdit"),
            ...(traceId ? { traceId } : {}),
          });
        }
      } finally {
        setHoleOffsetPending(false);
        if (holeOffsetRequest.current === abort) holeOffsetRequest.current = null;
      }
    },
    [activeLocale, backend, dispatchSemanticCommand, evaluated.sceneMesh, getStore, markDrawingDiffStale, notify, onTelemetry, revision, selectedTarget, selectedTargetRef],
  );

  const handleApplyQuickFeature = useCallback(
    (featureKind: QuickFeatureKind, explicitSizeMm?: number) => {
      const applyGate = canApplyQuickFeature({
        diagnosticsStatus: evaluated.diagnostics.status,
        showingLastAccepted,
        transportError: Boolean(transportError),
        compilePending: compilePending || compiling,
        displayedRevision: currentCompile?.revision,
        sourceRevision: revision,
      });
      if (!applyGate.ok) {
        notify({
          level: "warning",
          title: t("common.workbenchAction.featureUnavailable"),
          detail: applyGate.reason,
          source: t("common.workbenchAction.quickModeling"),
        });
        return;
      }
      const targetId = selectedQuickFeatureTargetId(selectedTarget);
      if (!targetId) {
        notify({
          level: "warning",
          title: t("common.workbenchAction.featureUnavailable"),
          detail: MISSING_TARGET_REASON,
          source: t("common.workbenchAction.quickModeling"),
        });
        return;
      }
      const parsedSize = explicitSizeMm ?? (parseEngineeringNumber(quickParamInput, {
        locale: activeLocale,
        decimalSeparator: activeDecimalSeparator,
        allowUnitSuffix: true,
      }) ?? Number.NaN);
      const { nextSource, summary } = applyFaceQuickFeatureToKcl(
        kclSource,
        targetId,
        featureKind,
        Number.isFinite(parsedSize) && parsedSize > 0 ? parsedSize : undefined,
      );
      if (nextSource === kclSource) {
        notify({
          level: "warning",
          title: t("common.workbenchAction.featureUnavailable"),
          detail: MISSING_TARGET_REASON,
          source: t("common.workbenchAction.quickModeling"),
        });
        return;
      }
      const undoRevision = applySourceUpdate(nextSource, { summary });
      if (undoRevision !== undefined) {
        pendingQuickFeature.current = { revision: undoRevision, summary };
      }
    },
    [
      activeDecimalSeparator,
      activeLocale,
      applySourceUpdate,
      compilePending,
      compiling,
      currentCompile?.revision,
      evaluated.diagnostics.status,
      kclSource,
      notify,
      quickParamInput,
      revision,
      selectedTarget,
      showingLastAccepted,
      transportError,
    ],
  );

  const handleExportCommand = useCallback(
    async (kind: ExportKind, options?: { allowNonAuthoritativePreview?: boolean }) => {
      if (!canExport || !model) {
        notify({ level: "warning", title: t("common.workbenchDocument.cannotExport"), detail: t("common.workbenchDocument.cannotExportDetail"), source: t("commands.command.export") });
        return;
      }
      if (showingLastAccepted) {
        notify({
          level: "warning",
          title: t("common.workbenchDocument.lastGoodModel"),
          detail: t("common.workbenchDocument.lastGoodModelDetail"),
          source: t("commands.command.export"),
        });
        return;
      }
      if (
        kind === "step" &&
        model.diagnostics.metrics.kernel_authoritative === false &&
        !options?.allowNonAuthoritativePreview
      ) {
        setPendingPreviewExport("step");
        return;
      }
      if (exportRequest.current || sourceRevisionRef.current !== revision || compileKeyRef.current !== compileKey) {
        return;
      }
      const abort = new AbortController();
      exportRequest.current = abort;
      setExporting(kind);
      const expectedCompileKey = compileKey;
      const startedAt = Date.now();
      try {
        const output = await exportWorkbenchModel(
          backend,
          kind,
          { fileName: documentFileName, source: compileSource },
          model,
          abort.signal,
          {
            allowNonAuthoritativePreview: options?.allowNonAuthoritativePreview,
            ...(kind === "pdf" ? { drawingStandard, locale, pdfFontMode } : {}),
          },
        );
        if (
          (abort.signal.aborted && backend.kind !== "tauri") ||
          sourceRevisionRef.current !== revision ||
          compileKeyRef.current !== expectedCompileKey
        ) {
          return;
        }
        onTelemetry?.onInterop?.({
          kind: "export",
          format: kind,
          durationMs: Date.now() - startedAt,
          cancelled: false,
        });
        if (output.download) {
          triggerDownload(output.download.filename, output.download.content, output.download.mimeType);
        }
        setExportState({ revision, backend, message: output.message });
        notify({ level: "success", title: output.message, source: t("commands.command.export") });
      } catch (err) {
        const cancelled = reportExportErrorTelemetry({
          err,
          aborted: abort.signal.aborted,
          format: kind,
          durationMs: Date.now() - startedAt,
          onTelemetry,
        });
        if (abort.signal.aborted && !isExportDiscardError(err)) return;
        if (cancelled) {
          const message = t("common.workbenchAction.exportCancelled");
          setExportState({ revision, backend, message });
          notify({ level: "info", title: message, source: t("commands.command.export") });
          return;
        }
        const message = err instanceof Error ? err.message : String(err);
        const traceId = traceIdFrom(err) ?? model.traceId;
        setExportState({ revision, backend, message });
        notify({
          level: "error",
          title: t("common.workbenchDocument.exportFailed", { format: kind.toUpperCase() }),
          detail: message,
          source: t("commands.command.export"),
          ...(traceId ? { traceId } : {}),
        });
      } finally {
        exportRequest.current = null;
        setExporting(undefined);
      }
    },
    [backend, canExport, compileKey, compileSource, documentFileName, drawingStandard, locale, model, notify, onTelemetry, pdfFontMode, revision, showingLastAccepted],
  );

  const studioExportRef = useRef(handleExportCommand);
  studioExportRef.current = handleExportCommand;
  useEffect(() => registerStudioExtendedExport?.((kind) => { void studioExportRef.current(kind); }), [registerStudioExtendedExport]);

  const handleRenderSavedSheet = useCallback(
    async (sheetId: string) => {
      const targetProjectPath = documentProjectPath ?? activeProjectPath;
      if (!targetProjectPath) {
        notify({
          level: "warning",
          title: t("common.workbenchDocument.projectNotOpen"),
          detail: t("common.workbenchDocument.projectBeforeDrawing"),
          source: t("workbench.tab.drawing"),
        });
        return;
      }
      renderSavedSheetRequest.current?.abort();
      const abort = new AbortController();
      renderSavedSheetRequest.current = abort;
      setRenderingSavedSheet(true);
      const expectedRevision = revision;
      const expectedCompileKey = compileKey;
      try {
        let sheet: AssociativeDrawingSheetData;
        if (backend.kind === "tauri" && isTauriRuntime()) {
          const client = createDesktopIpcClient();
          if (typeof client.renderProjectDrawingSheet !== "function") {
            throw new Error(t("common.workbenchDocument.renderIpcUnsupported"));
          }
          const result = await client.renderProjectDrawingSheet(
            { projectPath: targetProjectPath, sheetId },
            abort.signal,
          );
          sheet = sheetDataFromRenderedPayload(sheetId, result);
        } else {
          const traceId = createTraceId();
          const response = await fetch("/api/project/render-drawing", {
            method: "POST",
            headers: {
              "Content-Type": "application/json",
              "x-trace-id": traceId,
            },
            body: JSON.stringify({ projectPath: targetProjectPath, sheetId }),
            signal: abort.signal,
          });
          const payload = (await response.json().catch(() => null)) as Record<string, unknown> | null;
          if (!response.ok || !payload || typeof payload.svg !== "string") {
            const errMsg =
              (payload && typeof payload.error === "string" && payload.error) ||
              (payload && typeof payload.message === "string" && payload.message) ||
              t("common.workbenchDocument.renderDrawingHttpError", { status: response.status });
            throw new Error(errMsg);
          }
          const meta =
            payload.sheet_metadata && typeof payload.sheet_metadata === "object" && !Array.isArray(payload.sheet_metadata)
              ? (payload.sheet_metadata as Record<string, unknown>)
              : {};
          sheet = sheetDataFromRenderedPayload(sheetId, {
            ...meta,
            svg: payload.svg,
            sheet_id: typeof payload.sheet_id === "string" ? payload.sheet_id : sheetId,
          });
        }
        if (
          abort.signal.aborted ||
          sourceRevisionRef.current !== expectedRevision ||
          compileKeyRef.current !== expectedCompileKey
        ) {
          return;
        }
        setAutoDraftSheetState(null);
        setRenderedSavedSheetState({
          projectPath: targetProjectPath,
          revision: expectedRevision,
          compileKey: expectedCompileKey,
          sheet,
        });
        notify({
          level: "success",
          title: t("common.workbenchDocument.drawingRendered", { id: sheet.sheetId }),
          source: t("workbench.tab.drawing"),
        });
      } catch (err) {
        if (abort.signal.aborted) return;
        notify({
          level: "error",
          title: t("common.workbenchDocument.renderSavedDrawingFailed"),
          detail: err instanceof Error ? err.message : String(err),
          source: t("workbench.tab.drawing"),
        });
      } finally {
        if (renderSavedSheetRequest.current === abort) {
          renderSavedSheetRequest.current = null;
          setRenderingSavedSheet(false);
        }
      }
    },
    [activeProjectPath, backend.kind, compileKey, documentProjectPath, notify, revision],
  );

  const runAutoDraftOrRefresh = useCallback(
    async ({ drawingStandard: override, ...options }: {
      readonly drawingStandard?: DrawingStandardId;
      readonly dimLevel?: AutoDimDetailLevel;
      readonly autoSection?: boolean;
      readonly flatPatternMode?: FlatPatternDrawingMode;
      readonly assemblyBalloons?: boolean;
      readonly existingDrawingJson?: string;
    }) => {
      autoDraftRequest.current?.abort();
      const abort = new AbortController();
      autoDraftRequest.current = abort;
      setAutoDraftingSheet(true);
      const expectedEpoch = documentEpochRef.current;
      const expectedRevision = revision;
      const expectedCompileKey = compileKey;
      const isRefresh = Boolean(options.existingDrawingJson?.trim());
      try {
        if (!backend.autoDraftDrawingSheet) {
          throw new Error(t("common.workbenchDocument.autoDraftIpcUnsupported"));
        }
        const selectedStandard = override ?? drawingStandard;
        const effectiveStandard = selectedStandard && locale
          ? resolveDrawingStandardForLocale(selectedStandard, locale)
          : selectedStandard;
        const result = await backend.autoDraftDrawingSheet({
          ...options,
          source: compileSource,
          fileName: documentFileName,
          traceId: createTraceId(),
          drawingStandard: isRefresh || effectiveStandard === "auto" ? undefined : effectiveStandard,
          locale: isRefresh ? undefined : locale,
          pdfFontMode,
        }, abort.signal);
        const sheet = sheetDataFromRenderedPayload(result.sheet_id || "auto_sheet", result);
        if (
          abort.signal.aborted ||
          documentEpochRef.current !== expectedEpoch ||
          sourceRevisionRef.current !== expectedRevision ||
          compileKeyRef.current !== expectedCompileKey
        ) {
          return;
        }
        setRenderedSavedSheetState(null);
        setAutoDraftSheetState({
          documentEpoch: expectedEpoch,
          revision: expectedRevision,
          compileKey: expectedCompileKey,
          sheet,
        });
        const total = sheet.dimensions.length;
        notify({
          level: "success",
          title: isRefresh ? t("common.workbenchDocument.drawingRefreshed", { count: total }) : t("common.workbenchDocument.drawingGenerated", { count: total }),
          source: t("workbench.tab.drawing"),
        });
      } catch (err) {
        if (abort.signal.aborted) return;
        notify({
          level: "error",
          title: isRefresh ? t("common.workbenchDocument.refreshAnnotationsFailed") : t("common.workbenchDocument.autoAnnotationsFailed"),
          detail: err instanceof Error ? err.message : String(err),
          source: t("workbench.tab.drawing"),
        });
      } finally {
        if (autoDraftRequest.current === abort) {
          autoDraftRequest.current = null;
          setAutoDraftingSheet(false);
        }
      }
    },
    [backend, compileKey, compileSource, documentFileName, drawingStandard, locale, notify, pdfFontMode, revision],
  );

  const handleAutoDraftDrawing = useCallback(
    (options: {
      readonly dimLevel: AutoDimDetailLevel;
      readonly autoSection: boolean;
      readonly drawingStandard?: DrawingStandardId;
      readonly flatPatternMode?: FlatPatternDrawingMode;
      readonly assemblyBalloons?: boolean;
    }) => runAutoDraftOrRefresh(options),
    [runAutoDraftOrRefresh],
  );

  const handleRefreshDrawing = useCallback(
    (drawingJson: string) => runAutoDraftOrRefresh({ existingDrawingJson: drawingJson }),
    [runAutoDraftOrRefresh],
  );

  const handleToggleDimensionLock = useCallback(
    (dimensionId: string, nextLock: DimLayoutLock) => {
      const currentJson = renderedSavedSheet?.drawingJson;
      if (!currentJson) return;
      const updatedJson = applyDimensionLockToDrawingJson(currentJson, dimensionId, nextLock);
      if (!updatedJson) {
        notify({
          level: "warning",
          title: t("common.workbenchDocument.dimensionLockUnsupported"),
          detail: t("common.workbenchDocument.dimensionMissingTopology", { id: dimensionId }),
          source: t("workbench.tab.drawing"),
        });
        return;
      }
      return runAutoDraftOrRefresh({ existingDrawingJson: updatedJson });
    },
    [notify, renderedSavedSheet?.drawingJson, runAutoDraftOrRefresh],
  );

  const handleAiGenerate = useCallback(
    (
      prompt: string,
      material: string,
      manufacturingMethod: string,
      options?: AiRequestOptions,
      contextLabel?: string,
    ) => generateAi(applySourceUpdate, prompt, material, manufacturingMethod, options, contextLabel),
    [generateAi, applySourceUpdate],
  );

  const handleLoadKclFile = useCallback(async (file: File) => {
    sourceFileRead.current?.abort();
    const read = new AbortController();
    sourceFileRead.current = read;
    const startedAt = Date.now();
    try {
      if (!/\.kcl$/i.test(file.name)) throw new Error(t("common.workbenchDocument.chooseKcl"));
      const source = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer());
      if (read.signal.aborted) return;
      if (documentProjectPath && backend.liveAttach) {
        await backend.liveAttach.closeDocument(documentProjectPath);
        if (read.signal.aborted) return;
      }
      const summary = t("common.workbenchDocument.loadFile", { name: file.name });
      documentEpochRef.current += 1;
      activeDocumentIdRef.current = null;
      latestSaveRequestIdRef.current = null;
      cancelInFlightDocumentOps();
      setDocumentFileName(file.name);
      setDocumentProjectPath(null);
      setActiveProjectPath(null);
      clearDrawingDiffBundle();
      setContainerHistory(null);
      setBaselineHeadSeq(null);
      setSavedSource(source);
      applySourceUpdate(source, { summary, replaceDocument: true });
      onSourceLoaded("source");
      onTelemetry?.onInterop?.({
        kind: "import",
        format: "kcl",
        durationMs: Date.now() - startedAt,
        cancelled: false,
      });
      notify({ level: "success", title: summary, source: t("workbench.ribbon.file") });
    } catch (error) {
      if (read.signal.aborted) return;
      const detail = error instanceof TypeError ? t("common.workbenchDocument.kclEncoding") : error instanceof Error ? error.message : String(error);
      notify({ level: "error", title: t("common.workbenchDocument.kclLoadFailed"), detail, source: t("workbench.ribbon.file") });
    } finally {
      if (sourceFileRead.current === read) sourceFileRead.current = null;
    }
  }, [applySourceUpdate, backend, cancelInFlightDocumentOps, clearDrawingDiffBundle, documentProjectPath, notify, onSourceLoaded, onTelemetry, setActiveProjectPath, setContainerHistory]);

  const handleDownloadSource = useCallback(() => {
    const kclName = documentFileName.toLowerCase().endsWith(".kcl")
      ? documentFileName
      : `${documentFileName.replace(/\.aicad$/i, "")}.kcl`;
    triggerDownload(kclName, kclSource, "text/plain;charset=utf-8");
    onTelemetry?.onInterop?.({ kind: "export", format: "kcl", durationMs: 0, cancelled: false });
  }, [documentFileName, kclSource, onTelemetry]);

  const applyOpenedAicadDocument = useCallback((
    opened: Awaited<ReturnType<NonNullable<WorkbenchBackend["importAicadDocument"]>>>,
    options: {
      readonly fallbackFileName: string;
      readonly startedAt: number;
      readonly extraNoticeDetail?: string;
    },
  ) => {
    const fileName = `${aicadProjectName(opened.projectName || options.fallbackFileName)}.aicad`;
    documentEpochRef.current += 1;
    activeDocumentIdRef.current = opened.documentId ?? opened.projectPath;
    latestSaveRequestIdRef.current = null;
    cancelInFlightDocumentOps();
    setDocumentFileName(fileName);
    setDocumentProjectPath(opened.projectPath);
    setActiveProjectPath(opened.projectPath);
    clearDrawingDiffBundle();
    setContainerHistory(opened.history ?? null, opened.projectPath, opened.savedRevision);
    setBaselineHeadSeq(opened.history?.headSeq ?? opened.savedRevision ?? null);
    setSavedSource(opened.source);
    savedDocumentKindRef.current = opened.documentKind;
    if (opened.documentKind) {
      onDocumentKindLoaded?.(opened.documentKind);
    }
    applySourceUpdate(opened.source, { summary: t("common.workbenchDocument.openFile", { name: fileName }), replaceDocument: true, graph: opened.graph });
    savedGraphRef.current = getStore().state.graphIr;
    if (opened.documentKind !== "assembly") {
      onSourceLoaded("source");
    }
    onTelemetry?.onInterop?.({
      kind: "import",
      format: "aicad",
      durationMs: Date.now() - options.startedAt,
      cancelled: false,
    });
    const detail = options.extraNoticeDetail
      ? t("common.project.noticeWithDetail", { title: opened.projectPath, detail: options.extraNoticeDetail })
      : opened.projectPath;
    notify({ level: "success", title: t("common.workbenchDocument.fileOpened", { name: fileName }), detail, source: t("workbench.ribbon.file") });
  }, [applySourceUpdate, cancelInFlightDocumentOps, clearDrawingDiffBundle, getStore, notify, onDocumentKindLoaded, onSourceLoaded, onTelemetry, setActiveProjectPath, setContainerHistory]);

  const handleLoadAicadFile = useCallback(async (
    file: File,
    options?: { readonly extraNoticeDetail?: string },
  ): Promise<boolean> => {
    sourceFileRead.current?.abort();
    const read = new AbortController();
    sourceFileRead.current = read;
    const startedAt = Date.now();
    try {
      if (!isAicadFileName(file.name)) throw new Error(t("common.workbenchDocument.chooseAicad"));
      if (typeof backend.importAicadDocument !== "function") {
        throw new Error(t("common.workbenchDocument.openRequiresService"));
      }
      const bytes = await file.arrayBuffer();
      if (read.signal.aborted) return false;
      const opened = await backend.importAicadDocument(file.name, bytesToBase64(bytes));
      if (read.signal.aborted) return false;
      applyOpenedAicadDocument(opened, {
        fallbackFileName: file.name,
        startedAt,
        ...(options?.extraNoticeDetail ? { extraNoticeDetail: options.extraNoticeDetail } : {}),
      });
      return true;
    } catch (error) {
      if (read.signal.aborted) return false;
      const detail = error instanceof Error ? error.message : String(error);
      notify({ level: "error", title: t("common.workbenchDocument.openFailed"), detail, source: t("workbench.ribbon.file") });
      return false;
    } finally {
      if (sourceFileRead.current === read) sourceFileRead.current = null;
    }
  }, [applyOpenedAicadDocument, backend, notify]);

  const handleLoadDroppedAicad = useCallback(async (
    dropId: string,
    options?: { readonly fallbackFileName?: string; readonly extraNoticeDetail?: string },
  ): Promise<boolean> => {
    sourceFileRead.current?.abort();
    const read = new AbortController();
    sourceFileRead.current = read;
    const startedAt = Date.now();
    try {
      if (typeof backend.importDroppedAicadDocument !== "function") {
        throw new Error(t("common.workbenchDocument.openDropRequiresDesktop"));
      }
      const opened = await backend.importDroppedAicadDocument(dropId);
      if (read.signal.aborted) return false;
      applyOpenedAicadDocument(opened, {
        fallbackFileName: options?.fallbackFileName ?? "model.aicad",
        startedAt,
        ...(options?.extraNoticeDetail ? { extraNoticeDetail: options.extraNoticeDetail } : {}),
      });
      return true;
    } catch (error) {
      if (read.signal.aborted) return false;
      const detail = error instanceof Error ? error.message : String(error);
      notify({ level: "error", title: t("common.workbenchDocument.openFailed"), detail, source: t("workbench.ribbon.file") });
      return false;
    } finally {
      if (sourceFileRead.current === read) sourceFileRead.current = null;
    }
  }, [applyOpenedAicadDocument, backend, notify]);

  const handleSaveAicadProject = useCallback((documentKind?: "part" | "assembly"): Promise<string | null> => {
    const saveAicadDocument = backend.saveAicadDocument;
    if (typeof saveAicadDocument !== "function") {
      notify({
        level: "error",
        title: t("common.workbenchDocument.saveFailed"),
        detail: t("common.workbenchDocument.saveRequiresService"),
        source: t("workbench.ribbon.file"),
      });
      return Promise.resolve(null);
    }
    const startEpoch = documentEpochRef.current;
    const requestId = createSaveRequestId();
    const runTask = async (): Promise<string | null> => {
      if (documentEpochRef.current !== startEpoch) {
        return null;
      }
      latestSaveRequestIdRef.current = requestId;
      const startedAt = Date.now();
      const currentState = getStore().state;
      const startRevision = currentState.revision;
      const startSource = currentState.kclSource;
      const startGraph = currentState.graphIr;
      const startDocumentId = activeDocumentIdRef.current;
      try {
        const projectName = aicadProjectName(documentFileName);
        // A queued save must use the last completed write, not the React state captured when it was queued.
        const container = containerHeadRef.current;
        const projectPath = container?.path ?? documentProjectPath ?? activeProjectPath ?? defaultAicadPath(documentFileName);
        const expectedBranch = container?.history?.branch ?? currentState.preview?.returnBranch ?? currentState.activeBranch;
        const saved = await saveAicadDocument({
          projectPath,
          projectName,
          source: startSource,
          requestId,
          clientRevision: startRevision,
          expectedBranch,
          expectedSeq: container?.headSeq,
          ...(startDocumentId ? { documentId: startDocumentId } : {}),
          ...(currentState.graphAuthoritative && startGraph ? { graph: startGraph } : {}),
          ...(documentKind ? { documentKind } : {}),
        });
        const latestState = getStore().state;
        const disposition = classifySaveCompletion(
          {
            requestId,
            documentEpoch: startEpoch,
            documentId: startDocumentId,
            startRevision,
            startSource,
          },
          {
            latestRequestId: latestSaveRequestIdRef.current,
            documentEpoch: documentEpochRef.current,
            activeDocumentId: activeDocumentIdRef.current,
            revision: latestState.revision,
            kclSource: latestState.kclSource,
          },
          {
            echoedRequestId: saved.requestId,
            savedDocumentId: saved.documentId,
            savedRevision: saved.savedRevision,
          },
        );
        if (disposition === "ignore_stale") {
          return null;
        }
        const fileName = `${aicadProjectName(saved.projectName)}.aicad`;
        savedDocumentKindRef.current = saved.documentKind ?? documentKind;
        activeDocumentIdRef.current = saved.documentId ?? saved.projectPath;
        setDocumentFileName(fileName);
        setDocumentProjectPath(saved.projectPath);
        setActiveProjectPath(saved.projectPath);
        setContainerHistory(saved.history ?? null, saved.projectPath, saved.savedRevision);
        setBaselineHeadSeq((prev) => prev ?? saved.history?.previousSeq ?? saved.history?.headSeq ?? saved.savedRevision ?? null);
        const nextSavedSource = saved.source ?? startSource;
        if (saved.contentsBase64 !== undefined) {
          triggerDownload(fileName, base64ToUint8Array(saved.contentsBase64), "application/octet-stream");
        }
        if (disposition === "apply_baseline_preserve_edits") {
          // Compare edits to what was submitted, not to a regenerated representation of it.
          savedGraphRef.current = startGraph;
          setSavedSource(startSource);
          emitSaveCompletionInteropTelemetry({
            disposition,
            durationMs: Date.now() - startedAt,
            onTelemetry,
          });
          notify({
            level: "info",
            title: t("common.workbenchDocument.savedWithEdits", { name: fileName }),
            detail: saved.projectPath,
            source: t("workbench.ribbon.file"),
          });
          return saved.projectPath;
        }
        savedGraphRef.current = saved.graph ?? startGraph;
        setSavedSource(nextSavedSource);
        if ((saved.source !== undefined && saved.source !== startSource) || saved.graph !== undefined) {
          if (saved.graph !== undefined) {
            dispatchSemanticCommand(
              { op: "load_kcl_document", source: nextSavedSource, graph: saved.graph, recordHistory: false },
              t("common.workbenchDocument.saveSync", { name: fileName }),
            );
          } else {
            dispatchSemanticCommand(
              { op: "sync_kcl_view", source: nextSavedSource, recordHistory: false },
              t("common.workbenchDocument.saveSync", { name: fileName }),
            );
          }
          sourceRevisionRef.current = getStore().state.revision;
        }
        markProjectSaved();
        if (saved.documentKind) {
          onDocumentKindLoaded?.(saved.documentKind);
        }
        emitSaveCompletionInteropTelemetry({
          disposition,
          durationMs: Date.now() - startedAt,
          onTelemetry,
        });
        notify({
          level: "success",
          title: t("common.workbenchDocument.fileSaved", { name: fileName }),
          detail: saved.projectPath,
          source: t("workbench.ribbon.file"),
        });
        return saved.projectPath;
      } catch (error) {
        if (
          latestSaveRequestIdRef.current !== requestId ||
          documentEpochRef.current !== startEpoch
        ) {
          return null;
        }
        const rawDetail = error instanceof Error ? error.message : String(error);
        const isOffline = error instanceof WorkbenchUnavailableError || /404|Not found/i.test(rawDetail);
        const detail = isOffline
          ? t("common.workbenchDocument.saveOffline")
          : rawDetail;
        notify({ level: "error", title: t("common.workbenchDocument.saveFailed"), detail, source: t("workbench.ribbon.file") });
        return null;
      }
    };
    return enqueueContainerWrite(runTask);
  }, [
    activeProjectPath,
    backend,
    dispatchSemanticCommand,
    documentFileName,
    documentProjectPath,
    enqueueContainerWrite,
    getStore,
    markProjectSaved,
    notify,
    onDocumentKindLoaded,
    onTelemetry,
    setActiveProjectPath,
    setContainerHistory,
  ]);

  const desktopOpenRef = useRef<(pending: PendingOpenProject, signal: AbortSignal) => Promise<void>>(async () => {});
  desktopOpenRef.current = async (pending, signal) => {
    if (!backend.openAicadDocument) throw new Error(t("common.workbenchDocument.openPathUnsupported"));
    if (pending.path === documentProjectPath) return;
    const epoch = documentEpochRef.current;
    const isSameDocument = () => documentEpochRef.current === epoch;
    const fileName = pending.path.split(/[\\/]/).at(-1) || "model.aicad";
    const proceed = await confirmDesktopProjectSwitch({
      signal,
      hasUnsavedEdits: () => {
        const state = getStore().state;
        return state.kclSource !== (savedSourceRef.current ?? initialSourceRef.current) ||
          (Boolean(state.graphAuthoritative) && state.graphIr !== savedGraphRef.current);
      },
      isSameDocument,
      confirm: () => confirmDesktopOpen?.(fileName) ?? Promise.resolve("cancel"),
      save: () => handleSaveAicadProject(savedDocumentKindRef.current),
    });
    if (!proceed) return;
    sourceFileRead.current?.abort();
    const read = new AbortController();
    sourceFileRead.current = read;
    const startedAt = Date.now();
    const startRevision = getStore().state.revision;
    try {
      const opened = await backend.openAicadDocument({ projectPath: pending.path });
      if (signal.aborted || read.signal.aborted || !isSameDocument()) return;
      if (getStore().state.revision !== startRevision) {
        notify({ level: "warning", title: t("common.workbenchDocument.openCancelled"), source: t("workbench.ribbon.file") });
        return;
      }
      applyOpenedAicadDocument(opened, { fallbackFileName: fileName, startedAt });
    } catch (error) {
      if (!read.signal.aborted && isSameDocument()) throw error;
    } finally {
      if (sourceFileRead.current === read) sourceFileRead.current = null;
    }
  };
  const desktopOpenErrorRef = useRef(notify);
  desktopOpenErrorRef.current = notify;
  useEffect(() => {
    if (backend.kind !== "tauri" || !isTauriRuntime()) return;
    return subscribeDesktopProjectOpens(createDesktopIpcClient(), (pending, signal) => desktopOpenRef.current(pending, signal), () => {
      desktopOpenErrorRef.current({ level: "error", title: t("common.workbenchDocument.openDesktopFailed"), source: t("workbench.ribbon.file") });
    });
  }, [backend]);

  const canUndo = sessionCanUndo || shouldUndoContainerHistory(containerHistory, { hasUnsavedEdits, baselineHeadSeq });

  return {
    kclSource,
    activeSource: compileSource,
    revision,
    designContract,
    verificationReport,
    handleVerify,
    dispatchSemanticCommand,
    sourceRevisionRef,
    sourceFileInput,
    applySourceUpdate,
    canUndo,
    canRedo,
    model,
    evaluated,
    compiling,
    compilePending,
    currentCompileRevision: activePreview ? revision : currentCompile?.revision,
    showingLastAccepted,
    transportError,
    isAssembly,
    canExport,
    exporting,
    currentExport,
    errorCount,
    statusErrorCount,
    holeOffsetPending,
    handleUndo,
    handleRedo,
    handleCommitPreview,
    handleDiscardPreview,
    previewActionPending,
    previewDisplayMode,
    showingCandidatePreview,
    canPreviewCandidate,
    togglePreviewDisplayMode,
    handleCommitKclSource,
    handleOffsetHole,
    handleApplyQuickFeature,
    handleExportCommand,
    handleLoadKclFile,
    handleDownloadSource,
    handleLoadAicadFile,
    handleLoadDroppedAicad,
    handleSaveAicadProject,
    documentFileName,
    documentProjectPath,
    setDocumentFileName: async (name: string) => {
      try {
        if (documentProjectPath && backend.liveAttach) {
          await backend.liveAttach.closeDocument(documentProjectPath);
        }
      } catch (error) {
        notify({ level: "error", title: t("common.workbenchDocument.liveDisconnectFailed"), detail: String(error), source: t("workbench.ribbon.file") });
        return false;
      }
      documentEpochRef.current += 1;
      activeDocumentIdRef.current = null;
      latestSaveRequestIdRef.current = null;
      cancelInFlightDocumentOps();
      setDocumentFileName(name);
      setDocumentProjectPath(null);
      setActiveProjectPath(null);
      clearDrawingDiffBundle();
      setRenderedSavedSheetState(null);
      setAutoDraftSheetState(null);
      setContainerHistory(null);
      setBaselineHeadSeq(null);
      setSavedSource(null);
      return true;
    },
    aicadFileInput,
    pendingPreviewExport,
    confirmPreviewExport: () => {
      const kind = pendingPreviewExport;
      setPendingPreviewExport(null);
      if (kind) void handleExportCommand(kind, { allowNonAuthoritativePreview: true });
    },
    cancelPreviewExport: () => setPendingPreviewExport(null),

    aiConfigStatus,
    aiProfiles,
    activeAiProfileId,
    aiProfileStorage,
    handleSaveAiProfiles,
    handleSelectAiProfile,
    handleResetAiProfiles,
    handleTestAiConnection,
    aiGenerating,
    aiFeedback,
    aiUndoRevision,
    aiProgressSteps,
    aiThread,
    drawingDiffBundle,
    diffBundleStale,
    markDrawingDiffStale,
    savedDrawingSheetIds,
    renderedSavedSheet,
    renderingSavedSheet,
    handleRenderSavedSheet,
    autoDraftingSheet,
    autoDraftStale,
    handleAutoDraftDrawing,
    handleRefreshDrawing,
    handleToggleDimensionLock,
    clearRenderedSavedSheet: () => {
      setRenderedSavedSheetState(null);
      setAutoDraftSheetState(null);
    },
    handleClearAiThread,
    handleCancelAi,
    handleAiGenerate,
  };
}
