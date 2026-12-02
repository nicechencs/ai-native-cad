import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { INITIAL_DEMO_KCL, MATERIAL_PRESETS, NEW_ASSEMBLY_KCL, NEW_PART_KCL } from "../data/demoWorkbenchState.ts";
import { parameterFromDimension, type WorkbenchSessionCommand } from "../core/session/engineeringSession.ts";
import { workbenchCommandsToCadApi } from "../core/session/cadApiAdapter.ts";
import { isTauriRuntime } from "../../../desktop/src/ipcBridge.ts";
import {
  LOCALE_OPTIONS,
  resolveDrawingStandardForLocale,
  resolveLocale,
  type DecimalSeparatorMode,
  type DrawingStandardId,
  type LocalePreference,
  type SupportedLocale,
} from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../core/i18n/catalog.ts";
import { I18nProvider, useI18n } from "../core/i18n/i18nContext.tsx";
import { materialIdInSource, sourceWithMaterial } from "../sync/materialAnnotation.ts";
import {
  buildBrowserDragOverlay,
  buildDesktopDragOverlay,
  classifyBrowserFileDrop,
  classifyDesktopFileDrop,
  hasFileDragPayload,
  subscribeDesktopFileDrop,
  type FileDropOverlayState,
} from "../sync/fileDrop.ts";
import type { WorkbenchBackend, WorkbenchModel } from "../sync/workbenchBackend.ts";
import type { CadApiSemanticCommand, DatumPlane } from "../types/apiCommands.ts";
import type { CanonicalGraph } from "../types/graphIr.ts";
import type { AiGenerateMode, FaceMesh, SceneMeshPayload, Vec3 } from "../types/scene.ts";
import { applyQuickSketchConstraint, nextSketchEntityId, type SketchTool } from "../features/sketch/sketchCanvasModel.ts";
import {
  clearNotificationLogs,
  countUnreadNotifications,
  createInitialNotificationState,
  dismissToast,
  markAllLogsRead,
  pushNotification,
  type PushNotificationInput,
} from "../core/notifications/notificationStore.ts";
import {
  applyPresetToPrefs,
  clampLeftWidth,
  clampRightWidth,
  DEFAULT_LAYOUT_PREFS,
  enforceResponsiveDockBudget,
  loadLayoutPrefs,
  saveLayoutPrefs,
  toggleInspectorLeftSide,
  toggleSwapDocks,
  type InspectorDockSide,
  type LayoutPreset,
} from "../core/layout/layoutStore.ts";
import {
  applyFontPrefsToDocument,
  DEFAULT_FONT_PREFS,
  type FontPrefs,
} from "../core/layout/fontPrefs.ts";
import {
  DEFAULT_WORKBENCH_UI_PREFS,
  loadWorkbenchUiPrefs,
  updateWorkbenchUiPrefs,
  type PersistedLeftTab,
  type PersistedPdfFontMode,
  type PersistedRightTab,
  type WorkbenchControlPrefs,
} from "../core/layout/workbenchPrefsStore.ts";
import {
  experimentalTracksEnabled,
  setExperimentalTracksEnabled,
} from "../core/session/experimentalTracks.ts";
import {
  buildFeatureCueText,
  buildFeatureExecutionPlan,
  createFeatureDashboardDraft,
  FEATURE_DASHBOARD_META,
  syncFeatureDashboardGraph,
  type FeatureDashboardDraft,
  type FeatureDashboardKind,
} from "../core/modeling/featureDashboardModel.ts";
import { collectSemanticTags } from "../core/viewport/displayState.ts";
import { SessionChangePreviewCard } from "../features/ai-assistant/ChangePreviewCard.tsx";
import { ViewportChangePreviewBar } from "../features/ai-assistant/ViewportChangePreviewBar.tsx";
import { InlinePointPromptPopover } from "../features/ai-assistant/InlinePointPromptPopover.tsx";
import { AiAssistantPanel } from "../features/ai-assistant/AiAssistantPanel.tsx";
import { buildLlmConfigFromProfile, resolveActiveAiStatus } from "../features/ai-assistant/aiConfigStore.ts";
import { FeatureDashboard } from "../features/modeling/FeatureDashboard.tsx";
import type { AuthoritativeDrawingExport } from "../features/drawing/svgToPdf.ts";
import { ExportDeliverablesModal } from "../features/export/ExportDeliverablesModal.tsx";
import { AssetImportModal, buildOpenShellPreviewSource } from "../features/asset-import/AssetImportModal.tsx";
import { ProfileImportModal } from "../features/profile-import/ProfileImportModal.tsx";
import { ValidationVerifyProvider } from "../features/validation/ValidationPanel.tsx";
import { useDesktopUpdater } from "../hooks/useDesktopUpdater.ts";
import { useEngineeringSession } from "../hooks/useEngineeringSession.ts";
import { useWorkbenchCommands } from "../hooks/useWorkbenchCommands.ts";
import { localizedSourceUndoAction, useWorkbenchDocument } from "../hooks/useWorkbenchDocument.ts";
import { useWorkbenchViewport } from "../hooks/useWorkbenchViewport.ts";
import { canApplyQuickFeature, clearRefsOnSourceRevision, isKclDressupDashboardKind } from "../hooks/quickFeatureApplyPolicy.ts";
import { createCancellableArtifactExport } from "../utils/studioHelpers.ts";
import { makePlanePick } from "../utils/viewportMeasurement.ts";
import { RibbonBar } from "../ui/chrome/RibbonBar.tsx";
import { FileBackstage } from "../ui/chrome/FileBackstage.tsx";
import type { BackstageSection } from "../ui/chrome/FileBackstage.tsx";
import { SettingsModal, type LiveAttachControl, type SettingsTabId } from "../ui/chrome/SettingsModal.tsx";
import { QuickStartModal } from "../ui/chrome/QuickStartModal.tsx";
import { TopBorderBar } from "../ui/chrome/TopBorderBar.tsx";
import { CommandPalette } from "../ui/chrome/CommandPalette.tsx";
import { CommandStatusBar, getNavigationPresetMessageId } from "../ui/chrome/CommandStatusBar.tsx";
import { NotificationDrawer, ToastStack } from "../ui/chrome/NotificationCenter.tsx";
import { ConfirmDialog, ContextMenu, ShortcutsModal } from "../ui/chrome/StudioOverlays.tsx";
import { DockPanel, ActivityBar, type DockTabItem } from "../ui/chrome/DockPanel.tsx";
import { CadIcon } from "../ui/icons/CadIcons.tsx";
import { ViewportHudOverlay } from "../features/viewport/ViewportHudOverlay.tsx";
import {
  evaluateRenderBackendTelemetry,
  type ViewportRenderBackendStatus,
} from "../features/viewport/cms2ViewportAdapter.ts";
import { createTelemetryCollector } from "../core/observe/telemetryCollector.ts";
import { setSharedUiErrorDiagnosticListener } from "../core/observe/uiErrorReporter.ts";
import { CenterViewport } from "./CenterViewport.tsx";
import { LeftPanel, useAssemblyTreeMount, useFeatureTreeMount } from "./LeftPanel.tsx";
import { RightPanel } from "./RightPanel.tsx";
import { TraceIdChip } from "./TraceIdChip.tsx";
import { WorkbenchTabPanel } from "./WorkbenchTabs.tsx";

function dashboardFaceDefaults(
  draft: FeatureDashboardDraft,
  face: FaceMesh | undefined,
  graph: CanonicalGraph | null | undefined,
  units: SceneMeshPayload["units"],
  allowHolePlacement: boolean,
): FeatureDashboardDraft {
  if (!face) return draft;
  const solid = face.component_id ? graph?.nodes[face.component_id] : undefined;
  if (draft.kind === "sketch" && solid?.output_type === "solid") {
    return { ...draft, targetSolidNodeId: solid.id };
  }
  if (draft.kind !== "hole" || !allowHolePlacement || face.surface_type !== "plane") return draft;
  const center: [number, number, number] = [0, 0, 0];
  const count = face.vertices.length / 3;
  if (count < 3) return draft;
  for (let i = 0; i < face.vertices.length; i += 3) {
    for (const axis of [0, 1, 2] as const) center[axis] += face.vertices[i + axis] / count;
  }
  const plane = makePlanePick(face, center, units);
  if (!plane) return draft;
  const [nx, ny, nz] = plane.normal;
  // Orient the triangle normal to agree with stored outward face normals when available.
  let orientation = 0;
  for (let i = 0; i + 2 < face.normals.length; i += 3) {
    orientation += nx * face.normals[i] + ny * face.normals[i + 1] + nz * face.normals[i + 2];
  }
  const inward = orientation < 0 ? 1 : -1;
  const scale = units === "m" ? 1000 : units === "in" ? 25.4 : 1;
  const holeOriginMm: Vec3 = [plane.point[0] * scale, plane.point[1] * scale, plane.point[2] * scale];
  const holeAxis: Vec3 = [nx * inward, ny * inward, nz * inward];
  return { ...draft, holeOriginMm, holeAxis };
}

const GENERIC_GRAPH_PART_NAME_RE = /^(?:row|graph)_\d+$/i;
function parseContractPartNameFromKcl(kclSource: string): string | null {
  const match = /@meta\([^\n]*\bcontract_json\s*=\s*"((?:\\.|[^"\\])*)"/.exec(kclSource);
  if (!match?.[1]) return null;
  try {
    const unescaped = JSON.parse(`"${match[1]}"`) as string;
    const parsed = JSON.parse(unescaped) as { readonly part_name?: unknown };
    if (typeof parsed.part_name === "string" && parsed.part_name.trim().length > 0) {
      return parsed.part_name.trim();
    }
  } catch {
    return null;
  }
  return null;
}

export function resolveSemanticPartName(
  scenePartName: string,
  contractPartName: string | undefined,
  kclSource: string,
): string {
  const trimmed = scenePartName.trim();
  if (trimmed && !GENERIC_GRAPH_PART_NAME_RE.test(trimmed)) {
    return trimmed;
  }
  const fromContract = contractPartName?.trim();
  if (fromContract) return fromContract;
  const fromMeta = parseContractPartNameFromKcl(kclSource);
  if (fromMeta) return fromMeta;
  return scenePartName;
}

export function WorkbenchLocaleProvider({ children }: { readonly children: ReactNode }) {
  const [initialUiPrefs] = useState(loadWorkbenchUiPrefs);
  const [localePreference, setLocalePreference] = useState<LocalePreference>(initialUiPrefs.locale);
  const [decimalSeparator, setDecimalSeparator] = useState<DecimalSeparatorMode>(initialUiPrefs.decimalSeparator);
  const [defaultDrawingStandard, setDefaultDrawingStandard] = useState<DrawingStandardId>(initialUiPrefs.defaultDrawingStandard);
  const resolvedLocale = resolveLocale(localePreference, typeof navigator !== "undefined" ? navigator.languages : undefined, "en");

  useEffect(() => {
    updateWorkbenchUiPrefs({ locale: localePreference, decimalSeparator, defaultDrawingStandard });
  }, [localePreference, decimalSeparator, defaultDrawingStandard]);

  return (
    <I18nProvider
      localePreference={localePreference}
      resolvedLocale={resolvedLocale}
      decimalSeparator={decimalSeparator}
      defaultDrawingStandard={defaultDrawingStandard}
      onChangeLocalePreference={setLocalePreference}
      onChangeDecimalSeparator={setDecimalSeparator}
      onChangeDefaultDrawingStandard={setDefaultDrawingStandard}
    >
      {children}
    </I18nProvider>
  );
}

export function WorkbenchLayout({
  backend,
  activeProjectPath = null,
  mountedCadpackPath = null,
  onOpenCadpack,
}: {
  readonly backend: WorkbenchBackend;
  readonly activeProjectPath?: string | null;
  readonly mountedCadpackPath?: string | null;
  readonly onOpenCadpack?: (assetPath: string) => void;
}) {
  const {
    graphIr,
    activeBranch,
    selectedNodeId,
    selectedNodeIds,
    selectedTopoRefs,
    preview: changePreview,
    featureRollback,
    getStore,
    applySemanticCommands,
    registerExportCanceller,
  } = useEngineeringSession();
  const featureTree = useFeatureTreeMount();
  const assemblyPreview = useAssemblyTreeMount()?.assemblyPreview;
  const [initialUiPrefs] = useState(loadWorkbenchUiPrefs);
  const {
    t, localePreference, resolvedLocale, decimalSeparator, defaultDrawingStandard,
    setLocalePreference, setDecimalSeparator, setDefaultDrawingStandard,
  } = useI18n();
  const drawingStandard = resolveDrawingStandardForLocale(defaultDrawingStandard, resolvedLocale);
  const [pdfFontMode, setPdfFontMode] = useState(initialUiPrefs.pdfFontMode);
  const handleChangePdfFontMode = useCallback((mode: PersistedPdfFontMode) => {
    setPdfFontMode(mode);
    updateWorkbenchUiPrefs({ pdfFontMode: mode });
  }, []);
  const previousLocaleRef = useRef(resolvedLocale);
  const [localeAnnouncement, setLocaleAnnouncement] = useState("");
  useEffect(() => {
    if (previousLocaleRef.current === resolvedLocale) return;
    previousLocaleRef.current = resolvedLocale;
    const meta = LOCALE_OPTIONS.find((item) => item.code === resolvedLocale);
    setLocaleAnnouncement(t("common.localeSwitched", { language: meta?.nativeLabel ?? resolvedLocale }));
  }, [resolvedLocale, t]);
  const [layoutPrefs, setLayoutPrefs] = useState(loadLayoutPrefs);
  const [leftTab, setLeftTab] = useState<PersistedLeftTab>(initialUiPrefs.leftTab);
  const [rightTab, setRightTab] = useState<PersistedRightTab>(initialUiPrefs.rightTab);
  const [fileBackstageOpen, setFileBackstageOpen] = useState(false);
  const [fileBackstageSection, setFileBackstageSection] = useState<BackstageSection>("document");
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTabId>("appearance");
  const [quickStartOpen, setQuickStartOpen] = useState(false);
  const [ribbonExpanded, setRibbonExpanded] = useState(initialUiPrefs.ribbonExpanded);
  const [experimentalEnabled, setExperimentalEnabled] = useState(() => experimentalTracksEnabled());
  const [attachedProject, setAttachedProject] = useState<string | null>(null);
  const [attachBusy, setAttachBusy] = useState(false);
  const [attachError, setAttachError] = useState<string | null>(null);
  const [fontPrefs, setFontPrefs] = useState<FontPrefs>(() => ({
    uiFontPreset: initialUiPrefs.uiFontPreset,
    customUiFont: initialUiPrefs.customUiFont,
    monoFontPreset: initialUiPrefs.monoFontPreset,
    customMonoFont: initialUiPrefs.customMonoFont,
    fontScale: initialUiPrefs.fontScale,
  }));
  const [controlPrefs, setControlPrefs] = useState<WorkbenchControlPrefs>(() => ({
    shortcutOverrides: initialUiPrefs.shortcutOverrides ?? DEFAULT_WORKBENCH_UI_PREFS.shortcutOverrides,
    radialMenuOverrides: initialUiPrefs.radialMenuOverrides ?? DEFAULT_WORKBENCH_UI_PREFS.radialMenuOverrides,
  }));
  const [inlineAiOpen, setInlineAiOpen] = useState(false);
  const [profileImportOpen, setProfileImportOpen] = useState(false);
  const [assetImportOpen, setAssetImportOpen] = useState(false);
  const [exportModalOpen, setExportModalOpen] = useState(false);
  const [verifying, setVerifying] = useState(false);
  const verificationInFlight = useRef(false);
  const [compileAttempt, setCompileAttempt] = useState(0);
  const regeneration = useRef<{
    backend: WorkbenchBackend;
    revision: number;
    nextSeq: number;
    fileName: string;
    attempt: number;
  } | null>(null);
  const [explicitDocumentKind, setExplicitDocumentKind] = useState<"part" | "assembly" | null>(null);
  const [activeDashboard, setActiveDashboard] = useState<FeatureDashboardDraft | null>(null);

  useEffect(() => {
    saveLayoutPrefs(layoutPrefs);
    if (typeof document !== "undefined") {
      document.documentElement.dataset.theme = layoutPrefs.theme;
    }
  }, [layoutPrefs]);

  useEffect(() => {
    applyFontPrefsToDocument(fontPrefs, undefined, resolvedLocale);
    updateWorkbenchUiPrefs(fontPrefs);
  }, [fontPrefs, resolvedLocale]);

  useEffect(() => {
    updateWorkbenchUiPrefs(controlPrefs);
  }, [controlPrefs]);

  const handleChangeControlPrefs = useCallback((patch: Partial<WorkbenchControlPrefs>) => {
    setControlPrefs((prev) => ({ ...prev, ...patch }));
  }, []);

  const handleChangeFontPrefs = useCallback((patch: Partial<FontPrefs>) => {
    setFontPrefs((prev) => ({ ...prev, ...patch }));
  }, []);

  const handleResetFontPrefs = useCallback(() => {
    setFontPrefs(DEFAULT_FONT_PREFS);
  }, []);

  const openFileBackstageAt = useCallback((section: BackstageSection) => {
    setFileBackstageSection(section);
    setFileBackstageOpen(true);
  }, []);

  const openSettingsAt = useCallback((tab: SettingsTabId = "appearance") => {
    setFileBackstageOpen(false);
    setSettingsTab(tab);
    setSettingsOpen(true);
  }, []);

  const handleOpenAiSettings = useCallback(() => {
    setFileBackstageOpen(false);
    setSettingsOpen(false);
    window.dispatchEvent(new Event("aicad:open-ai-settings"));
  }, []);

  const handleChangeRibbonExpanded = useCallback((next: boolean) => {
    setRibbonExpanded(next);
    updateWorkbenchUiPrefs({ ribbonExpanded: next });
  }, []);

  const handleToggleRibbonExpanded = useCallback(() => {
    setRibbonExpanded((prev) => {
      const next = !prev;
      updateWorkbenchUiPrefs({ ribbonExpanded: next });
      return next;
    });
  }, []);

  const handleChangeInspectorDockSide = useCallback((side: InspectorDockSide) => {
    setLayoutPrefs((prev) => {
      if (side === "left") {
        return {
          ...prev,
          inspectorDockSide: "left",
          leftOpen: prev.rightOpen ? false : prev.leftOpen,
        };
      }
      return {
        ...prev,
        inspectorDockSide: side,
      };
    });
  }, []);

  const toggleFileMenu = useCallback(() => {
    setFileBackstageOpen((open) => (open && fileBackstageSection === "document" ? false : true));
    setFileBackstageSection("document");
  }, [fileBackstageSection]);

  const openLeftDock = useCallback((tab: PersistedLeftTab) => {
    setLeftTab(tab);
    setLayoutPrefs((prev) => {
      const opened = prev.leftOpen
        ? (prev.inspectorDockSide === "left" ? { ...prev, rightOpen: false } : prev)
        : {
            ...prev,
            leftOpen: true,
            ...(prev.inspectorDockSide === "left" ? { rightOpen: false } : {}),
          };
      const vw = typeof window !== "undefined" ? window.innerWidth : 1440;
      return enforceResponsiveDockBudget(opened, vw, "left");
    });
  }, []);

  const openRightDock = useCallback((tab: PersistedRightTab) => {
    setRightTab(tab);
    setLayoutPrefs((prev) => {
      const opened = prev.rightOpen
        ? (prev.inspectorDockSide === "left" ? { ...prev, leftOpen: false } : prev)
        : {
            ...prev,
            rightOpen: true,
            ...(prev.inspectorDockSide === "left" ? { leftOpen: false } : {}),
          };
      const vw = typeof window !== "undefined" ? window.innerWidth : 1440;
      return enforceResponsiveDockBudget(opened, vw, "right");
    });
  }, []);

  const applyLayoutPreset = useCallback((preset: LayoutPreset) => {
    setLayoutPrefs((prev) => applyPresetToPrefs(prev, preset));
    if (preset === "code") setLeftTab("source");
    if (preset === "ai") setRightTab("ai");
  }, []);

  const [notifications, setNotifications] = useState(createInitialNotificationState);
  const notify = useCallback((input: PushNotificationInput) => {
    setNotifications((prev) => pushNotification(prev, input).state);
  }, []);
  const desktopUpdater = useDesktopUpdater(backend, notify);

  const viewport = useWorkbenchViewport(initialUiPrefs, notify);
  const {
    viewportRef, viewportTab, setViewportTab, measurementMode, setMeasurementMode, showKeepInBox,
    displayState, savedDisplayStates, cameraOrientation, setCameraOrientation, sectionCut, setSectionCut,
    explodeFactor, setExplodeFactor, quickParamInput, selectedMaterial, setSelectedMaterial,
    selectedComponentId, setSelectedComponentId, selectionFilter, setSelectionFilter,
    selectionIntent, setSelectionIntent, navigationPreset, setNavigationPreset,
    highlightedSpan, highlightLabel, selectedTarget, selectedTargets, setSelectedTarget, setSelectedTargets,
    handleFocusAstSpan, handleChangeVisualStyle, handleToggleProjection, handleToggleCategory, handleResetCategories,
    handleApplyDisplayPreset, handleToggleEntityHidden, handleToggleEntityTranslucent, handleIsolateEntity,
    handleExitIsolate, handleShowAllEntities, handleClearAllOverrides, handleSaveDisplayState,
    handleRestoreDisplayState, handleDeleteDisplayState, handleSelectSemanticFilter,
  } = viewport;

  const [aiGenMode, setAiGenMode] = useState<AiGenerateMode>(initialUiPrefs.aiGenMode);
  useEffect(() => {
    updateWorkbenchUiPrefs({
      leftTab,
      rightTab,
      viewportTab,
      showKeepInBox,
      sectionCut,
      quickParamInput,
      materialId: selectedMaterial.id,
      aiGenMode,
      navigationPreset,
      selectionIntent,
    });
  }, [leftTab, rightTab, viewportTab, showKeepInBox, sectionCut, quickParamInput, selectedMaterial.id, aiGenMode, navigationPreset, selectionIntent]);

  const handleDocumentKindLoaded = useCallback(
    (kind: "part" | "assembly") => {
      setExplicitDocumentKind(kind);
      if (kind === "assembly") {
        openLeftDock("assembly");
      }
    },
    [openLeftDock],
  );

  const artifactExport = useMemo(() => createCancellableArtifactExport(backend), [backend]);
  useEffect(() => {
    return registerExportCanceller(() => {
      artifactExport.cancelExport();
    });
  }, [artifactExport, registerExportCanceller]);
  // A fresh backend binding invalidates the document's cached compile for the same revision.
  const { documentBackend, projectedSource } = useMemo(() => {
    const projectedSource = new WeakMap<WorkbenchModel, string>();
    const compileGraph = backend.compileGraph;
    const documentBackend: WorkbenchBackend = {
      ...backend,
      exportArtifact: artifactExport.exportArtifact,
      ...(compileGraph && {
        async compileGraph(request, signal) {
          const result = await compileGraph.call(backend, request, signal);
          projectedSource.set(result.model, result.kcl);
          return result;
        },
      }),
    };
    return { documentBackend, projectedSource };
  }, [backend, artifactExport, compileAttempt]);
  const telemetryCollector = useMemo(
    () =>
      createTelemetryCollector({
        submitTelemetryRollup: backend.submitTelemetryRollup
          ? (payload, flushOptions) => backend.submitTelemetryRollup!(payload, flushOptions)
          : undefined,
      }),
    [backend],
  );
  const documentTelemetry = useMemo(
    () => ({
      onAiRun: (event: {
        readonly mode: "generate" | "edit";
        readonly pointSelected: boolean;
        readonly repairRounds?: number;
        readonly verdict?: string;
      }) => telemetryCollector.recordAiRun(event),
      onPreviewDecision: (decision: "accept" | "discard") =>
        telemetryCollector.recordAiPreviewDecision(decision),
      onVerifyVerdict: (verdict: string) =>
        telemetryCollector.recordVerificationVerdict(verdict),
      onInterop: (event: {
        readonly kind: "import" | "export";
        readonly format: string;
        readonly durationMs: number;
        readonly cancelled: boolean;
      }) => telemetryCollector.recordInterop(event),
      onEditMutation: () => telemetryCollector.recordEditMutation(),
      onUndo: () => telemetryCollector.recordUndo(),
    }),
    [telemetryCollector],
  );
  const documentState = useWorkbenchDocument(
    documentBackend,
    notify,
    viewport,
    openLeftDock,
    activeProjectPath,
    handleDocumentKindLoaded,
    documentTelemetry,
    { drawingStandard, locale: resolvedLocale, pdfFontMode },
  );
  const {
    kclSource, activeSource, revision, designContract, verificationReport, handleVerify, dispatchSemanticCommand,
    sourceRevisionRef, sourceFileInput, applySourceUpdate, canUndo,
    model, evaluated, compiling, compilePending, currentCompileRevision, showingLastAccepted, transportError, isAssembly, canExport, exporting, currentExport,
    errorCount, statusErrorCount, holeOffsetPending, handleUndo, handleCommitPreview, handleDiscardPreview, previewActionPending,
    showingCandidatePreview, canPreviewCandidate, togglePreviewDisplayMode,
    handleOffsetHole, handleLoadKclFile, handleLoadAicadFile, handleLoadDroppedAicad, handleSaveAicadProject, documentFileName, documentProjectPath, setDocumentFileName, aicadFileInput,
    pendingPreviewExport, confirmPreviewExport, cancelPreviewExport,
    aiConfigStatus, aiProfiles, activeAiProfileId, aiProfileStorage,
    handleSaveAiProfiles, handleSelectAiProfile, handleResetAiProfiles, handleTestAiConnection,
    aiGenerating, aiFeedback, aiUndoRevision, aiProgressSteps, aiThread, drawingDiffBundle, diffBundleStale,
    markDrawingDiffStale, savedDrawingSheetIds, renderedSavedSheet, renderingSavedSheet, handleRenderSavedSheet,
    autoDraftingSheet, autoDraftStale, handleAutoDraftDrawing, handleRefreshDrawing, handleToggleDimensionLock,
    clearRenderedSavedSheet, handleClearAiThread,
    handleCancelAi, handleAiGenerate,
  } = documentState;
  const activeAiProfile = aiProfiles.find((profile) => profile.id === activeAiProfileId) ?? null;

  useEffect(() => {
    if (!backend.getPrivacySettings) return;
    let cancelled = false;
    void backend
      .getPrivacySettings()
      .then((state) => {
        if (!cancelled) {
          telemetryCollector.applyPrivacyState(state);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [backend, telemetryCollector]);

  useEffect(() => {
    setSharedUiErrorDiagnosticListener((level, code) => {
      telemetryCollector.recordDiagnosticEvent(level, code);
    });
    return () => {
      setSharedUiErrorDiagnosticListener(undefined);
    };
  }, [telemetryCollector]);

  useEffect(() => {
    telemetryCollector.setPreferencesSnapshot({
      mouse_preset: navigationPreset,
      selection_rule: selectionIntent,
      layout_preset: layoutPrefs.activeRole,
      theme: layoutPrefs.theme,
      custom_shortcut_commands: Object.keys(controlPrefs.shortcutOverrides),
      radial_menu_commands: Object.values(controlPrefs.radialMenuOverrides).filter(
        (value): value is string => typeof value === "string" && value.length > 0,
      ),
    });
  }, [
    controlPrefs.radialMenuOverrides,
    controlPrefs.shortcutOverrides,
    layoutPrefs.activeRole,
    layoutPrefs.theme,
    navigationPreset,
    selectionIntent,
    telemetryCollector,
  ]);

  useEffect(() => {
    const metrics = evaluated.diagnostics.metrics;
    const components =
      evaluated.sceneMesh.components?.length ?? evaluated.compactScene?.instances.length ?? 0;
    telemetryCollector.setModelScale({
      faces: metrics.face_count,
      edges: metrics.edge_count,
      components,
    });
    telemetryCollector.setEnvironment({
      occtAvailable: Boolean(metrics.kernel_authoritative),
    });
  }, [
    evaluated.compactScene?.instances.length,
    evaluated.diagnostics.metrics.edge_count,
    evaluated.diagnostics.metrics.face_count,
    evaluated.diagnostics.metrics.kernel_authoritative,
    evaluated.sceneMesh.components?.length,
    telemetryCollector,
  ]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const rhythmTimer = window.setInterval(() => {
      telemetryCollector.tickRhythm();
    }, 60_000);
    const flushTimer = window.setInterval(() => {
      void telemetryCollector.flush();
    }, 30_000);
    const handleFlush = () => {
      void telemetryCollector.flush({ keepalive: true });
    };
    window.addEventListener("pagehide", handleFlush);
    window.addEventListener("beforeunload", handleFlush);
    return () => {
      window.clearInterval(rhythmTimer);
      window.clearInterval(flushTimer);
      window.removeEventListener("pagehide", handleFlush);
      window.removeEventListener("beforeunload", handleFlush);
      void telemetryCollector.flush();
    };
  }, [telemetryCollector]);

  const lastGpuFallbackKeyRef = useRef<string | null>(null);
  const handleRenderBackendChange = useCallback(
    (status: ViewportRenderBackendStatus) => {
      const decision = evaluateRenderBackendTelemetry(status, lastGpuFallbackKeyRef.current);
      telemetryCollector.setEnvironment({ gpuBackend: decision.gpuBackend });
      lastGpuFallbackKeyRef.current = decision.nextFallbackKey;
      if (decision.emitFallback && decision.logRecord) {
        telemetryCollector.recordGpuFallback();
        void backend.recordUiLog?.(decision.logRecord).catch(() => {});
      }
    },
    [backend, telemetryCollector],
  );
  const buildActiveLlmConfig = useCallback(
    () => buildLlmConfigFromProfile(activeAiProfile, aiProfileStorage),
    [activeAiProfile, aiProfileStorage],
  );

  const handleChangeExperimentalEnabled = useCallback((enabled: boolean) => {
    setExperimentalTracksEnabled(enabled);
    setExperimentalEnabled(enabled);
    notify({
      level: "info",
      title: enabled ? t("common.workbenchLayout.experimentalOn") : t("common.workbenchLayout.experimentalOff"),
      detail: enabled
        ? t("common.workbenchLayout.experimentalOnDetail")
        : t("common.workbenchLayout.experimentalOffDetail"),
      source: t("workbench.settings.title"),
    });
  }, [notify, t]);

  const handleResetAllUiPrefs = useCallback(() => {
    setFontPrefs(DEFAULT_FONT_PREFS);
    setLocalePreference(DEFAULT_WORKBENCH_UI_PREFS.locale);
    setDecimalSeparator(DEFAULT_WORKBENCH_UI_PREFS.decimalSeparator);
    setDefaultDrawingStandard(DEFAULT_WORKBENCH_UI_PREFS.defaultDrawingStandard);
    handleChangePdfFontMode(DEFAULT_WORKBENCH_UI_PREFS.pdfFontMode);
    setControlPrefs({ shortcutOverrides: {}, radialMenuOverrides: {} });
    setLayoutPrefs(DEFAULT_LAYOUT_PREFS);
    setRibbonExpanded(true);
    updateWorkbenchUiPrefs({ ribbonExpanded: true });
    setNavigationPreset("nx-creo");
    setSelectionIntent("single");
    notify({
      level: "info",
      title: t("common.workbenchLayout.prefsRestored"),
      detail: t("common.workbenchLayout.prefsRestoredDetail"),
      source: t("workbench.settings.title"),
    });
  }, [handleChangePdfFontMode, notify, setDecimalSeparator, setDefaultDrawingStandard, setLocalePreference, setNavigationPreset, setSelectionIntent, t]);

  useEffect(() => {
    const annotated = materialIdInSource(kclSource);
    const preset = MATERIAL_PRESETS.find((item) => item.id === annotated);
    if (preset && preset.id !== selectedMaterial.id) setSelectedMaterial(preset);
  }, [kclSource, selectedMaterial.id, setSelectedMaterial]);

  // Sync live 3D selection into active Feature Dashboard collector (Creo Collector behavior)
  useEffect(() => {
    if (!activeDashboard) return;
    const meta = FEATURE_DASHBOARD_META[activeDashboard.kind];
    if (meta.collectorTarget === "none") return;
    const matching = selectedTargets.filter((t) => {
      if (meta.collectorTarget === "face") return t.kind === "face";
      if (meta.collectorTarget === "edge") return t.kind === "edge";
      return true;
    });
    if (matching.length === 0) return;
    const matchingRefs = matching.map((target) => target.kind === "face" ? target.face.face_id : target.edge.edge_id);
    const latest = matching.at(-1);
    const face = currentCompileRevision === revision && !showingLastAccepted && latest?.kind === "face" ? latest.face : undefined;
    setActiveDashboard((prev) => {
      if (!prev || prev.kind !== activeDashboard.kind) return prev;
      const nextRefs = meta.allowsMultipleRefs
        ? Array.from(new Set([...prev.references, ...matchingRefs]))
        : [matchingRefs[matchingRefs.length - 1]];
      if (nextRefs.length === prev.references.length && nextRefs.every((r, i) => r === prev.references[i])) {
        return prev;
      }
      return dashboardFaceDefaults({ ...prev, references: nextRefs }, face, graphIr, evaluated.sceneMesh.units, !isAssembly);
    });
  }, [activeDashboard?.kind, currentCompileRevision, evaluated.sceneMesh.units, graphIr, isAssembly, revision,
    selectedTargets, showingLastAccepted]);

  const dashboardRevisionRef = useRef(revision);
  useEffect(() => {
    const prevRev = dashboardRevisionRef.current;
    if (prevRev === revision) return;
    dashboardRevisionRef.current = revision;
    setActiveDashboard((prev) => clearRefsOnSourceRevision(prev, prevRev, revision));
  }, [revision]);

  useEffect(() => {
    setActiveDashboard((prev) => (prev ? syncFeatureDashboardGraph(prev, graphIr) : prev));
  }, [graphIr]);

  const handleOpenFeatureDashboard = useCallback(
    (
      kind: FeatureDashboardKind,
      options?: {
        readonly holeMode?: FeatureDashboardDraft["holeMode"];
        readonly sizeMm?: number;
        readonly datumPlane?: DatumPlane;
        readonly graph?: CanonicalGraph | null;
      },
    ) => {
      setViewportTab("3d");
      setMeasurementMode(null);
      dashboardRevisionRef.current = revision;
      const meta = FEATURE_DASHBOARD_META[kind];
      const initialTargets = selectedTargets.filter((t) => {
        if (meta.collectorTarget === "face") return t.kind === "face";
        if (meta.collectorTarget === "edge") return t.kind === "edge";
        if (meta.collectorTarget === "none") return false;
        return true;
      });
      const targets = meta.allowsMultipleRefs ? initialTargets : initialTargets.slice(-1);
      const refs = targets.map((target) => target.kind === "face" ? target.face.face_id : target.edge.edge_id);
      const latest = targets.at(-1);
      const face = currentCompileRevision === revision && !showingLastAccepted && latest?.kind === "face" ? latest.face : undefined;
      const graph = options?.graph ?? graphIr;
      const draft = createFeatureDashboardDraft(kind, refs, { ...options, graph });
      setActiveDashboard(dashboardFaceDefaults(draft, face, graph, evaluated.sceneMesh.units, !isAssembly));
    },
    [currentCompileRevision, evaluated.sceneMesh.units, graphIr, isAssembly, revision, selectedTargets,
      setMeasurementMode, setViewportTab, showingLastAccepted],
  );

  const [sketchTool, setSketchTool] = useState<SketchTool>("select");
  const [selectedSketchEntityId, setSelectedSketchEntityId] = useState<string | null>(null);
  useEffect(() => {
    if (activeDashboard?.kind !== "sketch") {
      setSketchTool("select");
      setSelectedSketchEntityId(null);
    }
  }, [activeDashboard?.kind]);

  const onUpdateSketchDraft = useCallback(({ entities, constraints, profiles }: {
    readonly entities: FeatureDashboardDraft["sketchEntities"];
    readonly constraints: FeatureDashboardDraft["sketchConstraints"];
    readonly profiles?: FeatureDashboardDraft["sketchProfiles"];
  }) => {
    setActiveDashboard((prev) => prev?.kind === "sketch"
      ? { ...prev, sketchEntities: entities, sketchConstraints: constraints, sketchProfiles: profiles }
      : prev);
  }, []);

  const liveAttachApi = backend.liveAttach;
  const liveAttachProjectPath = documentProjectPath ?? null;
  const liveAttached = Boolean(liveAttachProjectPath && attachedProject === liveAttachProjectPath);

  const liveAttachQueue = useRef(Promise.resolve());
  const syncLiveCommands = useCallback((commands: readonly CadApiSemanticCommand[]) => {
    if (!liveAttached || !liveAttachApi?.getStatus || !liveAttachApi.applyUiCommands || !commands.length) return;
    const { getStatus, getActiveProject, applyUiCommands } = liveAttachApi;
    liveAttachQueue.current = liveAttachQueue.current.then(async () => {
      if (await getActiveProject() !== liveAttachProjectPath) return;
      const { revision: expectedRevision } = await getStatus();
      await applyUiCommands(expectedRevision, commands);
    }).catch((error: unknown) => {
      notify({ level: "warning", title: t("common.workbenchLayout.liveSyncFailed"),
        detail: error instanceof Error ? error.message : String(error), source: "Live Attach" });
    });
  }, [liveAttachApi, liveAttachProjectPath, liveAttached, notify, t]);

  const applyFeatureHistory = useCallback((commands: readonly WorkbenchSessionCommand[], summary?: string) => {
    const nextRevision = applySemanticCommands(commands, summary);
    if (nextRevision !== undefined) {
      markDrawingDiffStale();
      syncLiveCommands(workbenchCommandsToCadApi(commands));
    }
    return nextRevision;
  }, [applySemanticCommands, markDrawingDiffStale, syncLiveCommands]);

  const commitDashboardDraft = useCallback(
    (keepOpen: boolean) => {
      if (!activeDashboard) return;
      if (model?.origin === "browser-step") {
        notify({
          level: "warning",
          title: t("common.workbenchLayout.stepModelingBlocked"),
          detail: t("common.workbenchLayout.stepModelingBlockedDetail"),
          source: t("workbench.runtime.offlineStep"),
        });
        return;
      }
      try {
        const current = getStore().state;
        if (current.revision !== revision || current.graphIr !== graphIr) {
          throw new Error(t("common.workbenchLayout.staleReference"));
        }
        const plan = buildFeatureExecutionPlan(activeDashboard, kclSource, current.graphIr ?? null);
        const commitGate = isKclDressupDashboardKind(activeDashboard.kind)
          ? canApplyQuickFeature({
              diagnosticsStatus: evaluated.diagnostics.status,
              showingLastAccepted,
              transportError: Boolean(transportError),
              compilePending: compilePending || compiling,
              displayedRevision: currentCompileRevision,
              sourceRevision: current.revision,
            })
          : { ok: true } as const;
        if (!commitGate.ok) {
          notify({
            level: "warning",
            title: t("common.workbenchAction.featureUnavailable"),
            detail: commitGate.reason,
            source: t("common.workbenchAction.quickModeling"),
          });
          return;
        }
        const undoRev = applySemanticCommands([{ op: "apply_graph_patch", patch: plan.graphPatch }], plan.summary);
        if (undoRev === undefined) return;
        markDrawingDiffStale();
        syncLiveCommands([plan.semanticCommand]);
        notify({
          level: "info",
          title: t("common.workbenchLayout.featureSubmitted"),
          detail: plan.summary,
          source: t("workbench.ribbon.tab.model"),
          action: localizedSourceUndoAction(undoRev),
        });
        if (!keepOpen) {
          setActiveDashboard(null);
        } else {
          setActiveDashboard((prev) =>
            prev ? createFeatureDashboardDraft(prev.kind, [], { holeMode: prev.holeMode, datumPlane: prev.datumPlane, graph: getStore().state.graphIr }) : null,
          );
        }
      } catch (error) {
        notify({
          level: "error",
          title: t("common.workbenchLayout.featureSubmissionFailed"),
          detail: error instanceof Error ? error.message : String(error),
          source: t("workbench.ribbon.tab.model"),
        });
      }
    },
    [
      activeDashboard,
      applySemanticCommands,
      compilePending,
      compiling,
      currentCompileRevision,
      evaluated.diagnostics.status,
      getStore,
      graphIr,
      kclSource,
      model?.origin,
      notify,
      markDrawingDiffStale,
      revision,
      showingLastAccepted,
      syncLiveCommands,
      transportError,
      t,
    ],
  );

  const handleSketchQuickAdd = useCallback(
    (action: "rect" | "circle" | "line" | "arc" | "constrain_hv" | "constrain_dim") => {
      setActiveDashboard((prev) => {
        if (!prev || prev.kind !== "sketch") return prev;
        if (action === "rect") {
          return {
            ...prev,
            sketchEntities: [
              ...prev.sketchEntities,
              { kind: "rectangle", id: nextSketchEntityId("rect", prev.sketchEntities), origin_mm: [0, 0], width_mm: 40, height_mm: 30, centered: true },
            ],
          };
        }
        if (action === "circle") {
          return {
            ...prev,
            sketchEntities: [
              ...prev.sketchEntities,
              { kind: "circle", id: nextSketchEntityId("circle", prev.sketchEntities), center_mm: [0, 0], radius_mm: 12 },
            ],
          };
        }
        if (action === "line") {
          return {
            ...prev,
            sketchEntities: [
              ...prev.sketchEntities,
              { kind: "line", id: nextSketchEntityId("line", prev.sketchEntities), start_mm: [0, 0], end_mm: [30, 0] },
            ],
          };
        }
        if (action === "arc") {
          return {
            ...prev,
            sketchEntities: [
              ...prev.sketchEntities,
              { kind: "arc", id: nextSketchEntityId("arc", prev.sketchEntities), center_mm: [0, 0], start_mm: [15, 0], end_mm: [0, 15], ccw: true },
            ],
          };
        }
        const data = { entities: prev.sketchEntities, constraints: prev.sketchConstraints };
        const updated = applyQuickSketchConstraint(data, selectedSketchEntityId ?? data.entities.at(-1)?.id,
          action === "constrain_hv" ? "horizontal" : "dimension");
        return updated === data ? prev : { ...prev, sketchEntities: updated.entities, sketchConstraints: updated.constraints };
      });
    },
    [selectedSketchEntityId],
  );

  const runQuickVerify = useCallback(async () => {
    if (verificationInFlight.current) return;
    verificationInFlight.current = true;
    setVerifying(true);
    try {
      await handleVerify();
    } finally {
      verificationInFlight.current = false;
      setVerifying(false);
    }
  }, [handleVerify]);

  const handleQuickVerify = useCallback(async () => {
    if (!regeneration.current) await runQuickVerify();
  }, [runQuickVerify]);

  const handleRegenerateModel = useCallback(() => {
    if (regeneration.current || verificationInFlight.current) return;
    const current = getStore();
    if (current.state.preview || aiGenerating || exporting || pendingPreviewExport) {
      notify({ level: "warning", title: t("common.workbenchLayout.verifyBusy"), source: t("common.workbenchAction.verify") });
      return;
    }
    const attempt = compileAttempt + 1;
    const revision = current.state.revision;
    regeneration.current = { backend, revision, nextSeq: current.nextSeq, fileName: documentFileName, attempt };
    setCompileAttempt(attempt);
    notify({ level: "info", title: t("common.workbenchLayout.recompiling"), detail: `rev.${revision}`, source: t("common.workbenchAction.verify") });
  }, [aiGenerating, backend, compileAttempt, documentFileName, exporting, getStore, notify, pendingPreviewExport, t]);

  useEffect(() => {
    const request = regeneration.current;
    if (!request || request.attempt !== compileAttempt) return;
    const current = getStore();
    // Graph compilation can update the editor's KCL without creating a history entry.
    const compilerProjectedSource = revision === request.revision + 1 && currentCompileRevision === revision
      && model !== undefined && projectedSource.get(model) === kclSource;
    if (request.backend !== backend || request.fileName !== documentFileName || changePreview
      || current.nextSeq !== request.nextSeq || (request.revision !== revision && !compilerProjectedSource)) {
      regeneration.current = null;
      notify({ level: "info", title: t("common.workbenchLayout.recompileStale"), source: t("common.workbenchAction.verify") });
      return;
    }
    if (compiling || currentCompileRevision !== revision || verificationInFlight.current) return;

    if (transportError || showingLastAccepted || model?.diagnostics.status !== "ok") {
      notify({ level: "warning", title: t("common.workbenchLayout.recompileFailed"), source: t("common.workbenchAction.verify") });
    } else {
      const title = model.origin === "host" ? t("common.workbenchLayout.recompiled") : t("common.workbenchLayout.previewRecompiled");
      notify({ level: "info", title, source: t("common.workbenchAction.verify") });
    }
    void runQuickVerify().finally(() => {
      if (regeneration.current === request) regeneration.current = null;
    });
  }, [backend, changePreview, compileAttempt, compiling, currentCompileRevision, documentFileName,
    getStore, kclSource, model, notify, projectedSource, revision, runQuickVerify, showingLastAccepted, transportError]);

  const handleUpdateParameter = useCallback((name: string, value: number, unit: string) => {
    try {
      const undoRevision = dispatchSemanticCommand({
        op: "upsert_parameter",
        value: parameterFromDimension(name, value, unit),
      });
      if (undoRevision !== undefined) markDrawingDiffStale();
      notify({
        level: "success",
        title: t("common.featureNotice.parameterUpdated", { name }),
        source: t("workbench.panel.parameters"),
        action: localizedSourceUndoAction(undoRevision),
      });
    } catch (error) {
      notify({
        level: "error",
        title: t("common.workbenchLayout.parameterUpdateFailed"),
        detail: error instanceof Error ? error.message : String(error),
        source: t("workbench.panel.parameters"),
      });
    }
  }, [dispatchSemanticCommand, markDrawingDiffStale, notify, t]);

  const handleSelectMaterial = useCallback((material: (typeof MATERIAL_PRESETS)[number]) => {
    setSelectedMaterial(material);
    if (materialIdInSource(kclSource) === material.id) return;
    applySourceUpdate(sourceWithMaterial(kclSource, material.id), { summary: t("common.workbenchLayout.materialChanged", { id: material.id }) });
  }, [applySourceUpdate, kclSource, setSelectedMaterial, t]);

  const handleNewPart = useCallback(async () => {
    if (!(await setDocumentFileName("new_part.aicad"))) return;
    setExplicitDocumentKind("part");
    const undoRevision = applySourceUpdate(NEW_PART_KCL, { summary: t("workbench.backstage.action.file.newPart.label"), replaceDocument: true });
    setSectionCut({ enabled: false, axis: "Z", ratio: 0.55 });
    setExplodeFactor(0);
    setActiveDashboard(null);
    openLeftDock("model");
    notify({
      level: "info",
      title: t("common.workbenchLayout.partCreated"),
      source: t("workbench.ribbon.file"),
      action: localizedSourceUndoAction(undoRevision),
    });
  }, [applySourceUpdate, notify, openLeftDock, setDocumentFileName, setExplodeFactor, setSectionCut, t]);

  const handleNewAssembly = useCallback(async () => {
    if (!(await setDocumentFileName("new_assembly.aicad"))) return;
    setExplicitDocumentKind("assembly");
    const undoRevision = applySourceUpdate(NEW_ASSEMBLY_KCL, { summary: t("workbench.backstage.action.file.newAssembly.label"), replaceDocument: true });
    setSectionCut({ enabled: false, axis: "Z", ratio: 0.55 });
    setExplodeFactor(0);
    setActiveDashboard(null);
    openLeftDock("assembly");
    notify({
      level: "info",
      title: t("common.workbenchLayout.assemblyCreated"),
      source: t("workbench.ribbon.file"),
      action: localizedSourceUndoAction(undoRevision),
    });
  }, [applySourceUpdate, notify, openLeftDock, setDocumentFileName, setExplodeFactor, setSectionCut, t]);

  const isAssemblyDetected =
    isAssembly ||
    (evaluated.sceneMesh.components?.length ?? 0) > 1 ||
    (evaluated.diagnostics.components?.length ?? 0) > 1 ||
    Boolean((documentProjectPath ?? activeProjectPath)?.toLowerCase().endsWith(".cadpack"));

  const documentKind: "part" | "assembly" =
    isAssemblyDetected || explicitDocumentKind === "assembly" ? "assembly" : "part";

  const showAssemblyTab = documentKind === "assembly" || Boolean(mountedCadpackPath);
  const [selectionRevealVersion, setSelectionRevealVersion] = useState(0);
  const handleViewportComponentSelection = useCallback((componentId: string | null) => {
    setSelectedComponentId(componentId);
    if (showAssemblyTab && componentId !== null) {
      openLeftDock("assembly");
      setSelectionRevealVersion((version) => version + 1);
    }
  }, [openLeftDock, setSelectedComponentId, showAssemblyTab]);
  const handleLeftComponentSelection = useCallback((componentId: string | null) => {
    setSelectedComponentId(componentId);
    if (componentId !== selectedComponentId) setSelectedTarget(null);
    if (componentId !== null) setViewportTab("3d");
  }, [selectedComponentId, setSelectedComponentId, setSelectedTarget, setViewportTab]);


  useEffect(() => {
    if (!liveAttachApi || !liveAttachProjectPath) return;
    if (!fileBackstageOpen && !settingsOpen) return;
    let current = true;
    setAttachBusy(true);
    setAttachError(null);
    void liveAttachApi.getActiveProject().then(
      (project) => {
        if (current) setAttachedProject(project);
      },
      (error: unknown) => {
        if (current) setAttachError(String(error));
      },
    ).finally(() => {
      if (current) setAttachBusy(false);
    });
    return () => {
      current = false;
    };
  }, [fileBackstageOpen, liveAttachApi, liveAttachProjectPath, settingsOpen]);

  const toggleLiveAttach = useCallback(async () => {
    if (!liveAttachApi || !liveAttachProjectPath || attachBusy) return;
    setAttachBusy(true);
    setAttachError(null);
    try {
      if (attachedProject === liveAttachProjectPath) {
        await liveAttachApi.stop(liveAttachProjectPath);
        setAttachedProject(null);
        telemetryCollector.recordMcpTool("live_attach_stop");
      } else {
        await liveAttachApi.start(liveAttachProjectPath);
        setAttachedProject(liveAttachProjectPath);
        telemetryCollector.recordMcpTool("live_attach_start");
      }
    } catch (error) {
      setAttachError(String(error));
      setAttachedProject(await liveAttachApi.getActiveProject().catch(() => null));
    } finally {
      setAttachBusy(false);
    }
  }, [attachBusy, attachedProject, liveAttachApi, liveAttachProjectPath]);

  const saveAndStartLiveAttach = useCallback(async () => {
    if (!liveAttachApi || attachBusy) return;
    setAttachBusy(true);
    setAttachError(null);
    try {
      let targetPath = liveAttachProjectPath;
      if (!targetPath) {
        targetPath = await handleSaveAicadProject(documentKind);
      }
      if (!targetPath) return;
      await liveAttachApi.start(targetPath);
      setAttachedProject(targetPath);
      telemetryCollector.recordMcpTool("live_attach_start");
    } catch (error) {
      setAttachError(String(error));
      setAttachedProject(await liveAttachApi.getActiveProject().catch(() => null));
    } finally {
      setAttachBusy(false);
    }
  }, [attachBusy, documentKind, handleSaveAicadProject, liveAttachApi, liveAttachProjectPath]);

  const liveAttachControl = useMemo<LiveAttachControl | undefined>(
    () =>
      liveAttachApi
        ? {
            supported: true,
            attached: liveAttached,
            busy: attachBusy,
            error: attachError,
            projectPath: liveAttachProjectPath,
            toggle: toggleLiveAttach,
            saveAndStart: saveAndStartLiveAttach,
          }
        : undefined,
    [
      attachBusy,
      attachError,
      liveAttachApi,
      liveAttachProjectPath,
      liveAttached,
      saveAndStartLiveAttach,
      toggleLiveAttach,
    ],
  );

  const {
    commandContext, defaultCommands, commands, commandMap, radialMenuSlots,
    executeCommand, handleSubmitCommandLine, contextMenuItems,
    handleViewportContextMenu, paletteOpen, setPaletteOpen, shortcutsOpen, setShortcutsOpen,
    resetConfirmOpen, setResetConfirmOpen, contextMenuPos, setContextMenuPos, aiExternalPrompt,
    setAiExternalPrompt,
  } = useWorkbenchCommands({
    ...controlPrefs,
    backendKind: backend.kind,
    documentState,
    viewport,
    layoutPrefs,
    setLayoutPrefs,
    openLeftDock,
    openRightDock,
    applyLayoutPreset,
    setAiGenMode,
    notify,
    activeDashboard,
    hasPreview: Boolean(changePreview),
    hasAssemblyView: showAssemblyTab,
    documentKind,
    onOpenFeatureDashboard: handleOpenFeatureDashboard,
    onConfirmFeatureDashboard: () => commitDashboardDraft(false),
    onCancelFeatureDashboard: () => setActiveDashboard(null),
    onSketchQuickAdd: handleSketchQuickAdd,
    onOpenFileBackstage: () => openFileBackstageAt("document"),
    onOpenSettings: openSettingsAt,
    onOpenAiSettings: handleOpenAiSettings,
    onOpenQuickStart: () => setQuickStartOpen(true),
    experimentalEnabled,
    onOpenInlineAi: () => setInlineAiOpen(true),
    onRegenerateModel: handleRegenerateModel,
    onQuickVerify: handleQuickVerify,
    buildActiveLlmConfig,
    onOpenProfileImport: () => setProfileImportOpen(true),
    onOpenAssetImport: () => setAssetImportOpen(true),
    onOpenExportModal: () => setExportModalOpen(true),
    onNewPart: () => { void handleNewPart(); },
    onNewAssembly: () => { void handleNewAssembly(); },
    onCommandExecuted: (event) => telemetryCollector.recordCommand(event),
  });

  const [fileDropOverlay, setFileDropOverlay] = useState<FileDropOverlayState | null>(null);
  const dragDepthRef = useRef(0);
  const fileDropHandlersRef = useRef({
    handleLoadDroppedAicad,
    handleLoadAicadFile,
    liveAttachApi,
    notify,
    setContextMenuPos,
    setViewportTab,
  });
  fileDropHandlersRef.current = {
    handleLoadDroppedAicad,
    handleLoadAicadFile,
    liveAttachApi,
    notify,
    setContextMenuPos,
    setViewportTab,
  };

  useEffect(() => {
    let active = true;
    const unsubscribe = subscribeDesktopFileDrop({
      onDragState: (event) => {
        if (!active) return;
        setFileDropOverlay(buildDesktopDragOverlay(event));
      },
      onDrop: (event) => {
        if (!active) return;
        setFileDropOverlay(null);
        setFileBackstageOpen(false);
        const handlers = fileDropHandlersRef.current;
        handlers.setContextMenuPos(null);
        const decision = classifyDesktopFileDrop(event);
        if (decision.kind === "open") {
          void handlers.handleLoadDroppedAicad(decision.dropId, {
            fallbackFileName: decision.primaryFileName,
            extraNoticeDetail: decision.extraNoticeDetail,
          }).then((opened) => {
            if (!active || !opened) return;
            const latest = fileDropHandlersRef.current;
            latest.setViewportTab("3d");
            if (latest.liveAttachApi) {
              void latest.liveAttachApi.getActiveProject().then(
                (project) => {
                  if (active) setAttachedProject(project);
                },
                () => {
                  if (active) setAttachedProject(null);
                },
              );
            }
          });
        } else if (decision.kind === "unsupported") {
          handlers.notify({
            level: "warning",
            title: decision.title,
            detail: decision.detail,
            source: translateStudio("workbench.ribbon.file"),
          });
        }
      },
    });
    return () => {
      active = false;
      unsubscribe();
    };
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") return;
    let active = true;
    const tauri = isTauriRuntime();

    const handleDragEnter = (event: DragEvent) => {
      if (!hasFileDragPayload(event.dataTransfer)) return;
      event.preventDefault();
      if (tauri) return;
      dragDepthRef.current += 1;
      setFileDropOverlay(buildBrowserDragOverlay());
    };

    const handleDragOver = (event: DragEvent) => {
      if (!hasFileDragPayload(event.dataTransfer)) return;
      event.preventDefault();
      if (event.dataTransfer) {
        event.dataTransfer.dropEffect = "copy";
      }
    };

    const handleDragLeave = (event: DragEvent) => {
      if (!hasFileDragPayload(event.dataTransfer)) return;
      event.preventDefault();
      if (tauri) return;
      dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
      if (dragDepthRef.current === 0) {
        setFileDropOverlay(null);
      }
    };

    const handleDrop = (event: DragEvent) => {
      if (!hasFileDragPayload(event.dataTransfer)) return;
      event.preventDefault();
      dragDepthRef.current = 0;
      if (tauri) return;
      setFileDropOverlay(null);
      setFileBackstageOpen(false);
      const handlers = fileDropHandlersRef.current;
      handlers.setContextMenuPos(null);
      const decision = classifyBrowserFileDrop(Array.from(event.dataTransfer?.files ?? []));
      if (decision.kind === "open") {
        void handlers.handleLoadAicadFile(decision.file, {
          extraNoticeDetail: decision.extraNoticeDetail,
        }).then((opened) => {
          if (active && opened) {
            fileDropHandlersRef.current.setViewportTab("3d");
          }
        });
      } else if (decision.kind === "unsupported") {
        handlers.notify({
          level: "warning",
          title: decision.title,
          detail: decision.detail,
          source: translateStudio("workbench.ribbon.file"),
        });
      }
    };

    const handleWindowBlur = () => {
      dragDepthRef.current = 0;
      setFileDropOverlay(null);
    };

    window.addEventListener("dragenter", handleDragEnter);
    window.addEventListener("dragover", handleDragOver);
    window.addEventListener("dragleave", handleDragLeave);
    window.addEventListener("drop", handleDrop);
    window.addEventListener("blur", handleWindowBlur);
    return () => {
      active = false;
      window.removeEventListener("dragenter", handleDragEnter);
      window.removeEventListener("dragover", handleDragOver);
      window.removeEventListener("dragleave", handleDragLeave);
      window.removeEventListener("drop", handleDrop);
      window.removeEventListener("blur", handleWindowBlur);
    };
  }, []);

  const focusedAssemblyPreview = viewportTab === "3d" && showAssemblyTab && selectedComponentId !== null &&
    assemblyPreview?.scene.faces[0]?.component_id === selectedComponentId ? assemblyPreview : null;
  const loadAuthoritativeDrawingSvg = useCallback(async (signal: AbortSignal) => {
    if (model?.origin !== "host") return null;
    const output = await documentBackend.exportArtifact("drawing", { fileName: documentFileName, source: activeSource },
      model, signal, { allowNonAuthoritativePreview: false });
    const content = output.download?.content;
    const text = content instanceof Uint8Array ? new TextDecoder().decode(content) : content;
    // An Analytic/fallback SVG can be generated successfully but is not HLR.
    return typeof text === "string" && /class="hlr-visible"/.test(text) ? text : null;
  }, [activeSource, documentBackend, documentFileName, model]);
  const exportAuthoritativeDrawingPdf = useCallback<NonNullable<AuthoritativeDrawingExport["exportAuthoritativeDrawingPdf"]>>(async (signal, options) => {
    if (model?.origin !== "host") throw new Error(t("common.workbenchLayout.nativeDrawingUnavailable"));
    const pdfOptions = options as (typeof options & {
      readonly drawingJson?: string;
      readonly drawingStandard?: DrawingStandardId;
    }) | undefined;
    const effectiveLocale = pdfOptions?.locale ?? resolvedLocale;
    const requestedStandard = pdfOptions?.drawingStandard ?? defaultDrawingStandard;
    const effectiveStandard = requestedStandard === "auto"
      ? resolveDrawingStandardForLocale("auto", effectiveLocale as SupportedLocale)
      : requestedStandard;
    const exportOptions: Parameters<typeof documentBackend.exportArtifact>[4] & { readonly drawingJson?: string } = {
      allowNonAuthoritativePreview: false,
      drawingStandard: effectiveStandard,
      locale: effectiveLocale,
      pdfFontMode: pdfOptions?.fontMode ?? pdfFontMode,
      ...(pdfOptions?.drawingJson !== undefined ? { drawingJson: pdfOptions.drawingJson } : {}),
    };
    const output = await documentBackend.exportArtifact("pdf", { fileName: documentFileName, source: activeSource },
      model, signal, exportOptions);
    if (!signal.aborted) notify({ level: "success", title: t("common.workbenchLayout.drawingPdfExported"), detail: output.message, source: t("commands.command.export") });
  }, [activeSource, defaultDrawingStandard, documentBackend, documentFileName, model, notify, pdfFontMode, resolvedLocale, t]);

  const availableSemanticTags = useMemo(
    () => collectSemanticTags(evaluated.sceneMesh, evaluated.compactScene),
    [evaluated.compactScene, evaluated.sceneMesh],
  );

  useEffect(() => {
    if (!showAssemblyTab && leftTab === "assembly") {
      setLeftTab("model");
    }
  }, [leftTab, showAssemblyTab]);

  // Unified Left Resource Bar tabs (Model | contextual Assembly | Checks | Source)
  const leftDockTabs: readonly DockTabItem<PersistedLeftTab>[] = useMemo(
    () => [
      { id: "model", label: t("workbench.panel.modelTree"), icon: "cube" },
      ...(showAssemblyTab
        ? [
            {
              id: "assembly" as const,
              label: t("workbench.dock.assemblyTree"),
              icon: "assembly" as const,
              badge: evaluated.sceneMesh.components?.length || undefined,
            },
          ]
        : []),
      {
        id: "checks",
        label: t("workbench.panel.diagnostics"),
        icon: "shieldCheck",
        badge: errorCount > 0 ? errorCount : undefined,
        accent: errorCount > 0 ? "error" : undefined,
      },
      { id: "source", label: t("workbench.dock.source"), icon: "code" },
    ],
    [errorCount, evaluated.sceneMesh.components?.length, showAssemblyTab, t],
  );

  // Right On-Demand Tool Rail tabs (2 focused entries: AI Copilot | Unified Inspector)
  const rightDockTabs: readonly DockTabItem<PersistedRightTab>[] = useMemo(
    () => [
      {
        id: "ai",
        label: t("workbench.dock.aiAssistant"),
        icon: "sparkles",
        accent: "ai",
        badge: changePreview ? t("workbench.dock.preview") : undefined,
      },
      { id: "properties", label: t("workbench.panel.properties"), icon: "properties" },
    ],
    [changePreview, t],
  );

  const runtimeBadge =
    model?.origin === "demo"
      ? t("workbench.runtime.demo")
      : model?.origin === "browser-step"
        ? t("workbench.runtime.offlineStep")
        : backend.kind === "tauri"
          ? t("common.workbenchLayout.nativeRuntime")
          : t("workbench.runtime.localService");

  const runtimeTone: "host" | "demo" | "native" =
    model?.origin === "demo" || model?.origin === "browser-step"
      ? "demo"
      : backend.kind === "tauri"
        ? "native"
        : "host";

  const activeModeLabel =
    activeDashboard
      ? FEATURE_DASHBOARD_META[activeDashboard.kind].title
      : measurementMode === "circle"
        ? t("common.workbenchLayout.circleMeasure")
        : measurementMode === "face"
          ? t("common.workbenchLayout.faceMeasure")
          : sectionCut.enabled
            ? t("common.workbenchLayout.sectionAxis", { axis: sectionCut.axis })
            : null;

  // Dynamic NX-style Cue Line prompt
  const cueLine = useMemo(() => {
    if (activeDashboard) {
      return {
        text: buildFeatureCueText(activeDashboard, resolvedLocale),
        tone: activeDashboard.kind === "sketch" ? ("sketch" as const) : ("active" as const),
      };
    }
    if (measurementMode === "circle") {
      return { text: t("common.workbenchLayout.circleMeasureCue"), tone: "active" as const };
    }
    if (measurementMode === "face") {
      return { text: t("common.workbenchLayout.faceMeasureCue"), tone: "active" as const };
    }
    if (changePreview) {
      return { text: t("common.workbenchLayout.aiPreviewCue", { branch: changePreview.previewBranch }), tone: "warn" as const };
    }
    if (selectedTargets.length > 0) {
      const primary = selectedTargets[selectedTargets.length - 1];
      return {
        text: selectedTargets.length > 1
          ? t("common.workbenchLayout.multipleSelectionCue", { count: selectedTargets.length })
          : t(primary.kind === "face" ? "common.workbenchLayout.faceSelectedCue" : "common.workbenchLayout.edgeSelectedCue"),
        tone: "active" as const,
      };
    }
    return {
      text: t(`workbench.navigation.preset.${getNavigationPresetMessageId(navigationPreset)}.idle`),
      tone: "idle" as const,
    };
  }, [activeDashboard, changePreview, measurementMode, navigationPreset, resolvedLocale, selectedTargets, t]);

  const activeSelectionTopoRefs = useMemo(() => {
    const refs = [...selectedTargets].reverse().map((item) =>
      item.kind === "face" ? item.face.face_id : item.edge.edge_id,
    );
    return Array.from(new Set([...refs, ...selectedTopoRefs]));
  }, [selectedTargets, selectedTopoRefs]);

  const activeSelectionNodeIds = useMemo(() => {
    if (selectedTargets.length === 0) return selectedNodeIds;
    // The visible model may be older than the source while a compile is pending or failed.
    if (currentCompileRevision !== revision || showingLastAccepted) return [];
    const owners = evaluated.sceneMesh.topo_node_ids;
    const id = activeSelectionTopoRefs[0];
    return owners && Object.hasOwn(owners, id) ? [owners[id]] : [];
  }, [activeSelectionTopoRefs, currentCompileRevision, evaluated.sceneMesh.topo_node_ids, revision,
    selectedNodeIds, selectedTargets.length, showingLastAccepted]);

  useEffect(() => {
    if (!liveAttached || !liveAttachApi?.updateSelection) return;
    const timer = window.setTimeout(() => {
      void liveAttachApi.updateSelection?.(activeSelectionTopoRefs, activeSelectionNodeIds).catch(() => {});
    }, 50);
    return () => {
      window.clearTimeout(timer);
    };
  }, [activeSelectionNodeIds, activeSelectionTopoRefs, liveAttachApi, liveAttached]);

  const aiSummary = useMemo(() => {
    const resolved = resolveActiveAiStatus(activeAiProfile, aiConfigStatus, aiProfileStorage, resolvedLocale);
    return {
      activeName: activeAiProfile?.name ?? t("common.workbenchLayout.defaultAiProfile"),
      modelLabel: resolved.label,
      ready: resolved.ready,
      storageLabel: aiProfileStorage === "server-file" ? t("ai.settings.secureStorage") : t("ai.settings.browserStorage"),
    };
  }, [activeAiProfile, aiConfigStatus, aiProfileStorage, resolvedLocale, t]);

  const selectionSummaryText = useMemo(() => {
    if (selectedTargets.length === 0) return null;
    const first = selectedTargets[selectedTargets.length - 1];
    return first.kind === "face" ? first.face.face_id : first.edge.edge_id;
  }, [selectedTargets]);

  const unreadCount = countUnreadNotifications(notifications);

  const inspectorDockSide = layoutPrefs.inspectorDockSide;
  const workspaceSideClass =
    inspectorDockSide === "left"
      ? " is-inspector-left"
      : inspectorDockSide === "swap"
        ? " is-docks-swapped"
        : "";
  const leftDockVisualSide = inspectorDockSide === "swap" ? "right" : "left";
  const rightDockVisualSide = inspectorDockSide === "right" ? "right" : "left";
  const secondaryLeftItems = inspectorDockSide === "left" ? rightDockTabs : undefined;

  const handleSelectSecondaryLeft = useCallback(
    (id: string) => {
      const targetTab = id as PersistedRightTab;
      if (layoutPrefs.rightOpen && rightTab === targetTab) {
        setLayoutPrefs((prev) => ({ ...prev, rightOpen: false }));
      } else {
        openRightDock(targetTab);
      }
    },
    [layoutPrefs.rightOpen, openRightDock, rightTab],
  );

  const leftRailFooterAction =
    inspectorDockSide === "left" ? (
      <button
        type="button"
        className="activity-btn activity-dock-switch-btn"
        title={t("common.workbenchLayout.dockRightHint")}
        aria-label={t("common.workbenchLayout.dockRightHint")}
        onClick={() => setLayoutPrefs((prev) => toggleInspectorLeftSide(prev))}
      >
        <CadIcon name="sidebarRight" size={16} />
        <span className="activity-label">{t("common.workbenchLayout.dockRight")}</span>
      </button>
    ) : undefined;

  const rightRailFooterAction = (
    <button
      type="button"
      className="activity-btn activity-dock-switch-btn"
      title={inspectorDockSide === "swap" ? t("common.workbenchLayout.dockMergeLeftHint") : t("common.workbenchLayout.dockLeftHint")}
      aria-label={inspectorDockSide === "swap" ? t("common.workbenchLayout.dockMergeLeftHint") : t("common.workbenchLayout.dockLeftHint")}
      onClick={() => setLayoutPrefs((prev) => toggleInspectorLeftSide(prev))}
    >
      <CadIcon name="sidebarLeft" size={16} />
      <span className="activity-label">{inspectorDockSide === "swap" ? t("common.workbenchLayout.dockMergeLeft") : t("common.workbenchLayout.dockLeft")}</span>
    </button>
  );

  const leftDockHeaderActions = (
    <button
      type="button"
      className={`icon-ghost-btn${inspectorDockSide === "swap" ? " is-active" : ""}`}
      onClick={() => setLayoutPrefs((prev) => toggleSwapDocks(prev))}
      title={inspectorDockSide === "swap" ? t("common.workbenchLayout.dockRestoreHint") : t("common.workbenchLayout.dockSwapHint")}
      aria-label={inspectorDockSide === "swap" ? t("common.workbenchLayout.dockRestoreHint") : t("common.workbenchLayout.dockSwapHint")}
    >
      <CadIcon name="flip" size={13} />
    </button>
  );

  const rightDockHeaderActions = (
    <>
      <button
        type="button"
        className={`icon-ghost-btn${inspectorDockSide === "left" ? " is-active" : ""}`}
        onClick={() => setLayoutPrefs((prev) => toggleInspectorLeftSide(prev))}
        title={inspectorDockSide === "left" ? t("common.workbenchLayout.inspectorRightHint") : t("common.workbenchLayout.inspectorLeftHint")}
        aria-label={inspectorDockSide === "left" ? t("common.workbenchLayout.inspectorRightHint") : t("common.workbenchLayout.inspectorLeftHint")}
      >
        <CadIcon name={inspectorDockSide === "left" ? "sidebarRight" : "sidebarLeft"} size={13} />
      </button>
      <button
        type="button"
        className={`icon-ghost-btn${inspectorDockSide === "swap" ? " is-active" : ""}`}
        onClick={() => setLayoutPrefs((prev) => toggleSwapDocks(prev))}
        title={inspectorDockSide === "swap" ? t("common.workbenchLayout.dockRestoreHint") : t("common.workbenchLayout.dockSwapTreeHint")}
        aria-label={inspectorDockSide === "swap" ? t("common.workbenchLayout.dockRestoreHint") : t("common.workbenchLayout.dockSwapTreeHint")}
      >
        <CadIcon name="flip" size={13} />
      </button>
    </>
  );

  const semanticPartName = useMemo(
    () => resolveSemanticPartName(evaluated.sceneMesh.part_name, designContract?.part_name, kclSource),
    [designContract?.part_name, evaluated.sceneMesh.part_name, kclSource],
  );

  const workbench = (
    <div className="studio-shell">
      <div aria-live="polite" className="sr-only">{localeAnnouncement}</div>
      <input
        ref={sourceFileInput}
        type="file"
        accept=".kcl"
        hidden
        onChange={(event) => {
          const file = event.currentTarget.files?.[0];
          event.currentTarget.value = "";
          if (file) void handleLoadKclFile(file);
        }}
      />
      <input
        ref={aicadFileInput}
        type="file"
        accept=".aicad,application/octet-stream"
        hidden
        onChange={(event) => {
          const file = event.currentTarget.files?.[0];
          event.currentTarget.value = "";
          if (file) void documentState.handleLoadAicadFile?.(file);
        }}
      />

      {/* Zone 1 & 2: Custom Title Bar + Task-Oriented Ribbon */}
      <RibbonBar
        commandMap={commandMap}
        context={commandContext}
        onExecute={(id, source) => executeCommand(id, undefined, source ?? "ribbon")}
        onOpenFileBackstage={toggleFileMenu}
        fileMenuOpen={fileBackstageOpen}
        hasAppUpdate={desktopUpdater.state.status === "available"}
        liveAttachControl={liveAttachControl}
        experimentalEnabled={experimentalEnabled}
        ribbonExpanded={ribbonExpanded}
        onToggleRibbonExpanded={handleToggleRibbonExpanded}
        documentName={documentFileName}
        partName={semanticPartName}
        documentKind={documentKind}
        activeBranch={activeBranch}
        compiling={compiling}
        hasError={evaluated.diagnostics.status === "error" || Boolean(transportError)}
        runtimeBadge={runtimeBadge}
        runtimeTone={runtimeTone}
        theme={layoutPrefs.theme}
        activeRole={layoutPrefs.activeRole}
        onApplyPreset={applyLayoutPreset}
        sketchActive={activeDashboard?.kind === "sketch"}
        drawingActive={viewportTab === "drawing"}
      />

      {/* Zone 3: NX Top Border Selection Bar & Cue Line */}
      <TopBorderBar
        selectionFilter={selectionFilter}
        onChangeSelectionFilter={(mode) => {
          setViewportTab("3d");
          setSelectionFilter(mode);
        }}
        selectionIntent={selectionIntent}
        onChangeSelectionIntent={setSelectionIntent}
        cueText={cueLine.text}
        cueTone={cueLine.tone}
        selectedCount={selectedTargets.length}
        selectionSummary={selectionSummaryText}
        onClearSelection={() => executeCommand("selection.clear", undefined, "top_border_bar")}
        onTriggerInlineAi={() => setInlineAiOpen(true)}
        hasPreview={Boolean(changePreview)}
        previewBranch={changePreview?.previewBranch}
        onFocusPreview={() => openRightDock("ai")}
      />

      {/* Main Workspace: Zone 4 (Left Resource Bar) + Zone 5 (Center Viewport) + Zone 6 (Right On-Demand Drawer & Rail) */}
      <div className={`studio-workspace${workspaceSideClass}`}>
        <ActivityBar
          side="left"
          visualSide={leftDockVisualSide}
          ariaLabel={t("workbench.dock.leftRail")}
          items={leftDockTabs}
          activeId={leftTab}
          panelOpen={layoutPrefs.leftOpen}
          onSelect={(id) => {
            if (layoutPrefs.leftOpen && leftTab === id) {
              setLayoutPrefs((prev) => ({ ...prev, leftOpen: false }));
            } else {
              openLeftDock(id);
            }
          }}
          secondaryItems={secondaryLeftItems}
          activeSecondaryId={rightTab}
          secondaryOpen={layoutPrefs.rightOpen}
          onSelectSecondary={handleSelectSecondaryLeft}
          footerAction={leftRailFooterAction}
        />

        <DockPanel
          side="left"
          visualSide={leftDockVisualSide}
          open={layoutPrefs.leftOpen}
          pinned={layoutPrefs.leftPinned}
          onTogglePin={() => setLayoutPrefs((prev) => ({ ...prev, leftPinned: !prev.leftPinned }))}
          width={layoutPrefs.leftWidth}
          tabs={leftDockTabs}
          activeTab={leftTab}
          onSelectTab={setLeftTab}
          onResize={(w) => setLayoutPrefs((prev) => ({ ...prev, leftWidth: clampLeftWidth(w) }))}
          onClose={() => setLayoutPrefs((prev) => ({ ...prev, leftOpen: false }))}
          extraHeaderActions={leftDockHeaderActions}
        >
          <LeftPanel
            embedded
            activeTab={leftTab}
            onSelectTab={(tab) => {
              if (tab === "ai") openRightDock("ai");
              else setLeftTab(tab);
            }}
            aiGenMode={aiGenMode}
            onSelectAiMode={setAiGenMode}
            sceneMesh={evaluated.sceneMesh}
            compactScene={evaluated.compactScene ?? null}
            selectedTarget={selectedTarget}
            onSelectTarget={(target) => {
              setSelectedTarget(target);
              setSelectedComponentId((target.kind === "face" ? target.face.component_id : target.edge.component_id) ?? null);
              if (target.kind === "face") {
                handleFocusAstSpan(target.face.ast_span, t("drawing.viewport.selection.focusFace", { id: target.face.face_id }));
              } else {
                handleFocusAstSpan(target.edge.ast_span, t("drawing.viewport.selection.focusEdge", { id: target.edge.edge_id }));
              }
            }}
            contract={designContract}
            verificationReport={verificationReport}
            diagnosticsReport={evaluated.diagnostics}
            traceId={model?.traceId}
            kclSource={kclSource}
            analyzeLsp={backend.analyzeLsp}
            highlightedSpan={highlightedSpan}
            highlightLabel={highlightLabel}
            onChangeSource={(next) => applySourceUpdate(next, { intent: "edit", replaceDocument: true })}
            onSelectSpan={handleFocusAstSpan}
            displayState={displayState}
            onApplyFeatureCommands={applyFeatureHistory}
            featureRollback={featureRollback}
            selectedComponentId={selectedComponentId}
            selectionRevealVersion={selectionRevealVersion}
            onSelectComponent={handleLeftComponentSelection}
            onToggleEntityHidden={handleToggleEntityHidden}
            onToggleEntityTranslucent={handleToggleEntityTranslucent}
            onIsolateEntity={handleIsolateEntity}
            onShowAllEntities={handleShowAllEntities}
            onStartSketchOnDatum={(plane) => handleOpenFeatureDashboard("sketch", { datumPlane: plane })}
            onImportKcl={() => executeCommand("file.loadSource", undefined, "left_panel")}
            onExportKcl={() => executeCommand("file.downloadSource", undefined, "left_panel")}
            onAiRepairNode={(nodeId, reason, failedRefs) => {
              setAiGenMode("edit");
              openRightDock("ai");
              void handleAiGenerate(
                t("common.workbenchLayout.repairRollback", { id: nodeId, reason }),
                selectedMaterial.id,
                "CNC_3AXIS_MILLING",
                {
                  mode: "edit",
                  llm: buildActiveLlmConfig(),
                  selectedNodeIds: [nodeId],
                  selectedTopoRefs: failedRefs,
                },
                t("common.workbenchLayout.repairNode", { id: nodeId }),
              );
            }}
          />
        </DockPanel>

        <div className="studio-viewport-host">
          {transportError && (
            <div className="transport-error-banner" role="alert">
              <strong>{transportError.code}</strong>
              <span>{transportError.message}</span>
              <TraceIdChip traceId={transportError.traceId} />
            </div>
          )}
          <CenterViewport
            ref={viewportRef}
            theme={layoutPrefs.theme}
            viewportTab={viewportTab}
            onSelectViewportTab={setViewportTab}
            measurementMode={measurementMode}
            onExitMeasurement={() => setMeasurementMode(null)}
            showKeepInBox={showKeepInBox && !!model && model.diagnostics.status === "ok" && !model.transportError}
            displayState={displayState}
            selectionFilter={selectionFilter}
            selectionIntent={selectionIntent}
            navigationPreset={navigationPreset}
            onCameraOrientationChange={setCameraOrientation}
            sectionCut={sectionCut}
            explodeFactor={explodeFactor}
            isAssembly={isAssembly || Boolean(focusedAssemblyPreview)}
            kclSource={kclSource}
            sceneMesh={focusedAssemblyPreview?.scene ?? evaluated.sceneMesh}
            graphIr={graphIr}
            compactScene={focusedAssemblyPreview ? null : evaluated.compactScene ?? null}
            loadAuthoritativeDrawingSvg={backend.kind === "http" && canExport ? loadAuthoritativeDrawingSvg : undefined}
            exportAuthoritativeDrawingPdf={backend.kind === "tauri" && canExport ? exportAuthoritativeDrawingPdf : undefined}
            onRegisterExportCancel={registerExportCanceller}
            changePreview={changePreview}
            keepInBbox={designContract?.keep_in_bbox_mm ?? null}
            metrics={evaluated.diagnostics.metrics}
            selectedFeatureNodeId={selectedNodeId}
            onSelectFeatureNode={(nodeId) =>
              dispatchSemanticCommand({ op: "select", nodeId, nodeIds: [nodeId], topoRefs: [] })
            }
            selectedComponentId={selectedComponentId}
            onSelectComponent={handleViewportComponentSelection}
            selectedTarget={selectedTarget}
            onSelectTarget={setSelectedTarget}
            selectedTargets={selectedTargets}
            onChangeSelectedTargets={setSelectedTargets}
            onUpdateParameter={handleUpdateParameter}
            onOffsetHole={handleOffsetHole}
            holeOffsetPending={holeOffsetPending}
            onFocusAstSpan={handleFocusAstSpan}
            onViewportContextMenu={handleViewportContextMenu}
            onConfirmActiveTool={() => commitDashboardDraft(false)}
            onExecuteViewportCommand={(id, source, args) => executeCommand(id, args, source ?? "radial_menu")}
            onRenderBackendChange={handleRenderBackendChange}
            dashboardActive={Boolean(activeDashboard)}
            sketchCanvas={activeDashboard?.kind === "sketch" ? {
              entities: activeDashboard.sketchEntities,
              constraints: activeDashboard.sketchConstraints,
              profiles: activeDashboard.sketchProfiles,
              tool: sketchTool,
              onToolChange: setSketchTool,
              onSelectionChange: setSelectedSketchEntityId,
              onChange: onUpdateSketchDraft,
            } : null}
            radialMenuSlots={radialMenuSlots}
            drawingDiffBundle={drawingDiffBundle}
            diffBundleStale={diffBundleStale}
            savedDrawingSheetIds={savedDrawingSheetIds}
            savedDrawingSheet={renderedSavedSheet}
            renderingSavedSheet={renderingSavedSheet}
            onRenderSavedSheet={handleRenderSavedSheet}
            onExitSavedSheet={clearRenderedSavedSheet}
            autoDraftingSheet={autoDraftingSheet}
            autoDraftStale={autoDraftStale}
            drawingStandard={defaultDrawingStandard}
            pdfFontMode={pdfFontMode}
            onAutoDraftDrawing={handleAutoDraftDrawing}
            onRefreshDrawing={handleRefreshDrawing}
            onToggleDimensionLock={handleToggleDimensionLock}
            onRequestFixDimension={(item, prompt) => {
              if (diffBundleStale) return;
              setAiGenMode("edit");
              openRightDock("ai");
              void handleAiGenerate(
                prompt,
                selectedMaterial.id,
                "CNC_3AXIS_MILLING",
                {
                  mode: "edit",
                  llm: buildActiveLlmConfig(),
                  ...(item.featureId ? { selectedNodeIds: [item.featureId] } : {}),
                },
                t("common.workbenchLayout.correctDimension", { name: item.label || item.id }),
              );
            }}
            topViewportOverlay={
              <div className="viewport-contextual-stack">
                <ViewportChangePreviewBar
                  busy={previewActionPending}
                  showingCandidatePreview={showingCandidatePreview}
                  canPreviewCandidate={canPreviewCandidate}
                  onTogglePreviewDisplayMode={togglePreviewDisplayMode}
                  onCommit={handleCommitPreview}
                  onDiscard={handleDiscardPreview}
                />
                <FeatureDashboard
                  draft={activeDashboard}
                  offlineStepPreview={model?.origin === "browser-step"}
                  onChange={setActiveDashboard}
                  onApply={() => commitDashboardDraft(true)}
                  onConfirm={() => commitDashboardDraft(false)}
                  onCancel={() => setActiveDashboard(null)}
                  onRemoveReference={(refId) =>
                    setActiveDashboard((prev) =>
                      prev ? { ...prev, references: prev.references.filter((r) => r !== refId) } : null,
                    )
                  }
                  onClearReferences={() =>
                    setActiveDashboard((prev) => (prev ? { ...prev, references: [] } : null))
                  }
                />
                <InlinePointPromptPopover
                  open={inlineAiOpen}
                  selectedTopoRefs={activeSelectionTopoRefs}
                  selectedNodeIds={activeSelectionNodeIds}
                  busy={aiGenerating}
                  onSubmit={(promptText) => {
                    setAiGenMode("edit");
                    void handleAiGenerate(
                      promptText,
                      selectedMaterial.id,
                      "CNC_3AXIS_MILLING",
                      {
                        mode: "edit",
                        llm: buildActiveLlmConfig(),
                        selectedTopoRefs: activeSelectionTopoRefs,
                        selectedNodeIds: activeSelectionNodeIds,
                      },
                      activeSelectionTopoRefs.length > 0 ? t("common.workbenchLayout.selectionContext", { id: activeSelectionTopoRefs[0] }) : undefined,
                    );
                  }}
                  onOpenFullCopilot={() => openRightDock("ai")}
                  onClose={() => setInlineAiOpen(false)}
                />
              </div>
            }
            hudOverlay={
              <ViewportHudOverlay
                viewportTab={viewportTab}
                onApplyPreset={(preset) => {
                  setViewportTab("3d");
                  viewportRef.current?.applyPreset(preset);
                }}
                onFitView={() => {
                  setViewportTab("3d");
                  viewportRef.current?.fitToView();
                }}
                onNormalToSelection={() => {
                  setViewportTab("3d");
                  viewportRef.current?.normalToSelection();
                }}
                onZoomBy={(factor) => {
                  setViewportTab("3d");
                  viewportRef.current?.zoomBy(factor);
                }}
                onRotateStep={(deltaYaw) => {
                  setViewportTab("3d");
                  viewportRef.current?.rotateStep(deltaYaw);
                }}
                onOrbitBy={(deltaYaw, deltaPitch) => {
                  viewportRef.current?.orbitBy(deltaYaw, deltaPitch);
                }}
                cameraOrientation={cameraOrientation}
                displayState={displayState}
                onChangeVisualStyle={handleChangeVisualStyle}
                onToggleProjection={handleToggleProjection}
                onToggleCategory={handleToggleCategory}
                onResetCategories={handleResetCategories}
                onApplyDisplayPreset={handleApplyDisplayPreset}
                savedDisplayStates={savedDisplayStates}
                onSaveDisplayState={handleSaveDisplayState}
                onRestoreDisplayState={handleRestoreDisplayState}
                onDeleteDisplayState={handleDeleteDisplayState}
                availableSemanticTags={availableSemanticTags}
                onSelectSemanticFilter={handleSelectSemanticFilter}
                onExitIsolate={handleExitIsolate}
                onShowAllEntities={handleShowAllEntities}
                onClearAllOverrides={handleClearAllOverrides}
                selectedTarget={selectedTarget}
                measurementMode={measurementMode}
                onExitMeasurement={() => setMeasurementMode(null)}
                sectionCut={sectionCut}
                onChangeSectionCut={setSectionCut}
                isAssembly={isAssembly}
                explodeFactor={explodeFactor}
                onChangeExplodeFactor={setExplodeFactor}
                onExecuteCommand={(id) => executeCommand(id, undefined, "hud_overlay")}
              />
            }
          />

          <ToastStack
            toasts={notifications.toasts}
            sourceRevision={revision}
            onDismiss={(id) => setNotifications((prev) => dismissToast(prev, id))}
            onExecuteCommand={(id, expectedRevision) => {
              if (expectedRevision === undefined || expectedRevision === sourceRevisionRef.current) {
                executeCommand(id, undefined, "toast");
              }
            }}
          />
        </div>

        <DockPanel
          side="right"
          visualSide={rightDockVisualSide}
          open={layoutPrefs.rightOpen}
          keepMounted
          hideHeaderTabs
          width={layoutPrefs.rightWidth}
          tabs={rightDockTabs}
          activeTab={rightTab}
          onSelectTab={setRightTab}
          onResize={(w) => setLayoutPrefs((prev) => ({ ...prev, rightWidth: clampRightWidth(w) }))}
          onClose={() => setLayoutPrefs((prev) => ({ ...prev, rightOpen: false }))}
          extraHeaderActions={rightDockHeaderActions}
        >
          <SessionChangePreviewCard
            busy={previewActionPending}
            showingCandidatePreview={showingCandidatePreview}
            canPreviewCandidate={canPreviewCandidate}
            onTogglePreviewDisplayMode={togglePreviewDisplayMode}
            onCommit={handleCommitPreview}
            onDiscard={handleDiscardPreview}
          />
          <WorkbenchTabPanel prefix="right" id="ai" active={rightTab === "ai"} className="workbench-ai-tabpanel">
            <AiAssistantPanel
              mode={aiGenMode}
              onSelectMode={setAiGenMode}
              externalPrompt={aiExternalPrompt}
              onGenerate={handleAiGenerate}
              onCancel={handleCancelAi}
              onUndoLast={() => {
                if (aiUndoRevision === sourceRevisionRef.current) handleUndo();
              }}
              canUndo={aiUndoRevision === revision && canUndo}
              currentRevision={revision}
              configStatus={aiConfigStatus}
              profiles={aiProfiles}
              activeProfileId={activeAiProfileId}
              storageKind={aiProfileStorage}
              onSaveProfiles={handleSaveAiProfiles}
              onSelectProfile={handleSelectAiProfile}
              onResetProfiles={handleResetAiProfiles}
              onTestConnection={handleTestAiConnection}
              generating={aiGenerating}
              feedback={aiFeedback}
              progressSteps={aiProgressSteps}
              thread={aiThread}
              onClearThread={handleClearAiThread}
              selectedTarget={selectedTarget}
              selectedTopoRefs={activeSelectionTopoRefs}
              selectedNodeIds={activeSelectionNodeIds}
              selectedMaterial={selectedMaterial}
              onSelectMaterial={handleSelectMaterial}
              onOpenQuickStart={() => setQuickStartOpen(true)}
              onOpenMcpSetup={() => openSettingsAt("advanced")}
              navigationPreset={navigationPreset}
              onChangeNavigationPreset={setNavigationPreset}
            />
          </WorkbenchTabPanel>
          <RightPanel
            embedded
            activeTab={rightTab === "ai" ? null : rightTab}
            onSelectTab={setRightTab}
            compilePending={compilePending}
            contract={designContract}
            verificationReport={verificationReport}
            diagnosticsReport={evaluated.diagnostics}
            sceneMesh={evaluated.sceneMesh}
            compactScene={evaluated.compactScene ?? null}
            selectedMaterial={selectedMaterial}
            onSelectMaterial={handleSelectMaterial}
            selectedTarget={selectedTarget}
            selectedCount={selectedTargets.length}
            graphIr={graphIr}
            selectedNodeId={selectedNodeId}
            onRenameNode={featureTree?.onRenameNode ?? ((nodeId, name) =>
              dispatchSemanticCommand({ op: "rename_node", nodeId, name }))}
            onSetNodeSuppressed={featureTree?.onSetNodeSuppressed ?? ((nodeId, suppressed) =>
              dispatchSemanticCommand({ op: "set_node_suppressed", nodeId, suppressed }))}
            onUpsertParameter={featureTree?.onUpsertParameter ?? ((value) =>
              dispatchSemanticCommand({ op: "upsert_parameter", value }))}
            onEmitGraphPatch={featureTree?.onEmitGraphPatch ?? ((patch) =>
              applySemanticCommands([{ op: "apply_graph_patch", patch }], patch.description))}
            onFocusSource={() => executeCommand("source.focusSelection", undefined, "right_panel")}
            onTagSelected={() => executeCommand("annotate.tagTopology", undefined, "right_panel")}
            onJumpToViolation={(target) => {
              dispatchSemanticCommand({
                op: "select",
                nodeId: target.nodeId,
                nodeIds: target.nodeId ? [target.nodeId] : [],
                topoRefs: target.topoRef ? [target.topoRef] : [],
              });
            }}
          />
        </DockPanel>

        {/* Slim Right On-Demand Tool Rail (hidden when AI/Inspector is merged into left rail) */}
        {inspectorDockSide !== "left" && (
          <ActivityBar
            side="right"
            visualSide={rightDockVisualSide}
            ariaLabel={t("workbench.dock.rightRail")}
            items={rightDockTabs}
            activeId={rightTab}
            panelOpen={layoutPrefs.rightOpen}
            onSelect={(id) => {
              if (layoutPrefs.rightOpen && rightTab === id) {
                setLayoutPrefs((prev) => ({ ...prev, rightOpen: false }));
              } else {
                openRightDock(id);
              }
            }}
            footerAction={rightRailFooterAction}
          />
        )}
      </div>

      {/* Zone 7: Bottom Command Line + Navigation Preset + OCCT/Watertight Status Bar */}
      <CommandStatusBar
        viewportTab={viewportTab}
        onSelectViewportTab={setViewportTab}
        onSubmitCommandLine={handleSubmitCommandLine}
        compiling={compiling}
        statusOk={evaluated.diagnostics.status === "ok" && !transportError}
        errorCount={statusErrorCount}
        watertight={evaluated.diagnostics.metrics.watertight}
        openEdgeCount={evaluated.diagnostics.metrics.open_edge_count}
        faceCount={evaluated.diagnostics.metrics.face_count}
        edgeCount={evaluated.diagnostics.metrics.edge_count}
        compileTimeMs={evaluated.diagnostics.metrics.compile_time_ms}
        runtimeBadge={runtimeBadge}
        activeModeLabel={activeModeLabel}
        onExitActiveMode={() => {
          if (activeDashboard) setActiveDashboard(null);
          else if (measurementMode) setMeasurementMode(null);
          else if (sectionCut.enabled) setSectionCut((cut) => ({ ...cut, enabled: false }));
        }}
        unreadNotifications={unreadCount}
        onToggleNotifications={() =>
          setNotifications((prev) => {
            const nextOpen = !prev.drawerOpen;
            return nextOpen ? { ...markAllLogsRead(prev), drawerOpen: true } : { ...prev, drawerOpen: false };
          })
        }
        units={evaluated.sceneMesh.units || "mm"}
        onOpenDiagnostics={() => openLeftDock("checks")}
        kernelAuthoritative={evaluated.diagnostics.metrics.kernel_authoritative}
        kernelBackend={evaluated.diagnostics.metrics.kernel_backend}
        kernelFallbackReason={evaluated.diagnostics.metrics.kernel_fallback_reason}
        navigationPreset={navigationPreset}
        onChangeNavigationPreset={setNavigationPreset}
        onRegenerate={handleRegenerateModel}
      />

      <FileBackstage
        open={fileBackstageOpen}
        initialSection={fileBackstageSection}
        onClose={() => setFileBackstageOpen(false)}
        documentName={documentFileName}
        partName={semanticPartName}
        activeBranch={activeBranch}
        activeProjectPath={documentProjectPath ?? activeProjectPath}
        liveAttachControl={liveAttachControl}
        commandMap={commandMap}
        context={commandContext}
        onExecute={(id) => executeCommand(id, undefined, "file_backstage")}
        selectedMaterial={selectedMaterial}
        onSelectMaterial={handleSelectMaterial}
        units={evaluated.sceneMesh.units || "mm"}
        updater={desktopUpdater}
      />

      <SettingsModal
        open={settingsOpen}
        initialTab={settingsTab}
        onClose={() => setSettingsOpen(false)}
        theme={layoutPrefs.theme}
        onSelectTheme={(theme) => setLayoutPrefs((prev) => ({ ...prev, theme }))}
        fontPrefs={fontPrefs}
        onChangeFontPrefs={handleChangeFontPrefs}
        onResetFontPrefs={handleResetFontPrefs}
        localePreference={localePreference}
        resolvedLocale={resolvedLocale}
        decimalSeparator={decimalSeparator}
        defaultDrawingStandard={defaultDrawingStandard}
        pdfFontMode={pdfFontMode}
        onChangeLocalePreference={setLocalePreference}
        onChangeDecimalSeparator={setDecimalSeparator}
        onChangeDefaultDrawingStandard={setDefaultDrawingStandard}
        onChangePdfFontMode={handleChangePdfFontMode}
        defaultCommands={defaultCommands}
        {...controlPrefs}
        onChangeControlPrefs={handleChangeControlPrefs}
        navigationPreset={navigationPreset}
        onChangeNavigationPreset={setNavigationPreset}
        selectionIntent={selectionIntent}
        onChangeSelectionIntent={setSelectionIntent}
        activeRole={layoutPrefs.activeRole}
        onApplyPreset={applyLayoutPreset}
        inspectorDockSide={layoutPrefs.inspectorDockSide}
        onChangeInspectorDockSide={handleChangeInspectorDockSide}
        ribbonExpanded={ribbonExpanded}
        onChangeRibbonExpanded={handleChangeRibbonExpanded}
        aiSummary={aiSummary}
        onOpenAiSettings={handleOpenAiSettings}
        backend={backend}
        liveAttachControl={liveAttachControl}
        experimentalEnabled={experimentalEnabled}
        onChangeExperimentalEnabled={handleChangeExperimentalEnabled}
        onResetAllUiPrefs={handleResetAllUiPrefs}
        onOpenShortcuts={() => executeCommand("help.shortcuts", undefined, "settings")}
        onOpenQuickStart={() => setQuickStartOpen(true)}
        updater={desktopUpdater}
        runtimeBadge={runtimeBadge}
        onPrivacySettingsChanged={(state) => telemetryCollector.applyPrivacyState(state)}
        onFlushTelemetryNow={async () => {
          await telemetryCollector.flush();
        }}
        onMcpTelemetry={(toolToken) => telemetryCollector.recordMcpTool(toolToken)}
      />

      <QuickStartModal
        open={quickStartOpen}
        onClose={() => setQuickStartOpen(false)}
        navigationPreset={navigationPreset}
        onChangeNavigationPreset={setNavigationPreset}
        aiReady={aiSummary.ready}
        onOpenAiSettings={handleOpenAiSettings}
        onTryStarterPrompt={(starterPrompt, starterMode) => {
          setQuickStartOpen(false);
          setAiGenMode(starterMode);
          setAiExternalPrompt({ text: starterPrompt, seq: Date.now() });
          openRightDock("ai");
        }}
        onOpenMcpSetup={() => {
          setQuickStartOpen(false);
          openSettingsAt("advanced");
        }}
        liveAttached={liveAttached}
      />

      <NotificationDrawer
        open={notifications.drawerOpen}
        logs={notifications.logs}
        onClose={() => setNotifications((prev) => ({ ...prev, drawerOpen: false }))}
        onClear={() => setNotifications((prev) => clearNotificationLogs(prev))}
      />

      <CommandPalette
        open={paletteOpen}
        commands={commands}
        context={commandContext}
        graphIr={graphIr}
        onSelectNode={(nodeId) =>
          dispatchSemanticCommand({ op: "select", nodeId, nodeIds: [nodeId], topoRefs: [] })
        }
        onClose={() => setPaletteOpen(false)}
        onExecute={(id) => executeCommand(id, undefined, "command_palette")}
      />

      <ContextMenu
        position={contextMenuPos}
        title={
          selectedTarget?.kind === "face"
            ? t("common.workbenchLayout.contextFace", { id: selectedTarget.face.face_id })
            : selectedTarget?.kind === "edge"
              ? t("common.workbenchLayout.contextEdge", { id: selectedTarget.edge.edge_id })
              : t("common.workbenchLayout.viewportContext")
        }
        items={contextMenuItems}
        onClose={() => setContextMenuPos(null)}
      />

      <ConfirmDialog
        open={resetConfirmOpen}
        title={t("commands.action.file.resetDemo.title")}
        description={t("common.workbenchLayout.resetDemoDescription")}
        confirmLabel={t("common.workbenchLayout.restoreDemo")}
        onConfirm={async () => {
          setResetConfirmOpen(false);
          if (!await setDocumentFileName("model.kcl")) return;
          setExplicitDocumentKind("part");
          const undoRevision = applySourceUpdate(INITIAL_DEMO_KCL, { intent: "reset" });
          setSelectedMaterial(MATERIAL_PRESETS[0]);
          setSectionCut({ enabled: false, axis: "Z", ratio: 0.55 });
          setExplodeFactor(0);
          setActiveDashboard(null);
          notify({
            level: "info",
            title: t("common.workbenchLayout.demoRestored"),
            source: t("workbench.ribbon.file"),
            action: localizedSourceUndoAction(undoRevision),
          });
        }}
        onCancel={() => setResetConfirmOpen(false)}
      />

      <ConfirmDialog
        open={pendingPreviewExport === "step"}
        title={t("common.workbenchLayout.previewStepTitle")}
        description={t("common.workbenchLayout.previewStepDescription")}
        confirmLabel={t("common.workbenchLayout.previewStepConfirm")}
        cancelLabel={t("common.cancel")}
        onConfirm={() => confirmPreviewExport()}
        onCancel={() => cancelPreviewExport()}
      />

      <ShortcutsModal
        open={shortcutsOpen}
        commands={commands}
        radialMenuSlots={radialMenuSlots}
        onClose={() => setShortcutsOpen(false)}
      />

      <ExportDeliverablesModal
        open={exportModalOpen}
        onClose={() => setExportModalOpen(false)}
        onExport={(kind) => executeCommand(`export.${kind}`, undefined, "export_modal")}
        onCancelExport={artifactExport.cancelExport}
        pdfFontMode={pdfFontMode}
        onChangePdfFontMode={handleChangePdfFontMode}
        backendKind={backend.kind}
        canExport={canExport}
        compilePending={compilePending}
        showingLastAccepted={showingLastAccepted}
        hostModel={commandContext.isHostBackend}
        busyFormat={exporting}
        exportMessage={currentExport?.message}
        diagnosticsReport={evaluated.diagnostics}
        sceneMesh={evaluated.sceneMesh}
        compactScene={evaluated.compactScene ?? null}
      />

      <AssetImportModal
        open={assetImportOpen}
        backend={backend}
        onClose={() => setAssetImportOpen(false)}
        onImportTelemetry={(format, durationMs, cancelled) =>
          telemetryCollector.recordInterop({ kind: "import", format, durationMs, cancelled })
        }
        onOpenCadpack={(asset) => {
          onOpenCadpack?.(asset.path);
          setAssetImportOpen(false);
          openLeftDock("assembly");
        }}
        onInsert={(asset, options) => {
          const nextSource = options?.previewOpenShell
            ? (asset.previewSource ?? buildOpenShellPreviewSource(asset.path))
            : asset.source;
          if (kclSource.trim() && kclSource !== nextSource && !window.confirm(t("common.workbenchLayout.replaceWithImport"))) return;
          applySourceUpdate(nextSource, { summary: t("common.workbenchLayout.importModel", { name: asset.name }) });
          setAssetImportOpen(false);
          openLeftDock("source");
        }}
      />

      <ProfileImportModal
        open={profileImportOpen}
        theme={layoutPrefs.theme}
        defaultMaterial={selectedMaterial.id}
        onClose={() => setProfileImportOpen(false)}
        onImportTelemetry={(format, durationMs, cancelled) =>
          telemetryCollector.recordInterop({ kind: "import", format, durationMs, cancelled })
        }
        onGenerate={(kcl, result) => {
          const undoRev = applySourceUpdate(kcl, { replaceDocument: true, intent: "profile-import" });
          setProfileImportOpen(false);
          notify({
            level: "success",
            title: t("common.workbenchLayout.profileGenerated", { name: result.partName }),
            detail: t("common.workbenchLayout.profileLoops", { loops: result.outerLoops.length, holes: result.circleHoles.length }),
            source: t("workbench.ribbon.tab.model"),
            action: localizedSourceUndoAction(undoRev),
          });
        }}
      />

      {fileDropOverlay && (
        <div
          className={`file-drop-overlay${fileDropOverlay.mode === "unsupported" ? " is-unsupported" : ""}`}
          role="status"
          aria-live="polite"
        >
          <div className="file-drop-card">
            <div className="file-drop-icon">
              <CadIcon name={fileDropOverlay.mode === "unsupported" ? "warning" : "cube"} size={30} />
            </div>
            <div className="file-drop-title">{fileDropOverlay.title}</div>
            <div className="file-drop-detail">{fileDropOverlay.detail}</div>
          </div>
        </div>
      )}
    </div>
  );

  return (
    <ValidationVerifyProvider onRunVerify={handleQuickVerify} verifying={verifying}>
      {workbench}
    </ValidationVerifyProvider>
  );
}
