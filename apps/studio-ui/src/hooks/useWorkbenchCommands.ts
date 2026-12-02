import { useCallback, useEffect, useMemo, useState, type Dispatch, type MouseEvent as ReactMouseEvent, type SetStateAction } from "react";
import { focusWorkbenchTab } from "../components/WorkbenchTabs.tsx";
import { experimentalTracksEnabled } from "../core/session/experimentalTracks.ts";
import { parseCommandLine } from "../core/commands/commandLineParser.ts";
import {
  isCommandEnabled,
  isImeComposingEvent,
  matchesKeyboardEvent,
  type CommandCategoryId,
  type CommandContext,
  type CommandDefinition,
} from "../core/commands/commandRegistry.ts";
import { getActiveStudioLocale, translateStudio } from "../core/i18n/catalog.ts";
import { useI18n } from "../core/i18n/i18nContext.tsx";
import type { CommandSource } from "../core/observe/telemetryCollector.ts";
import {
  toggleInspectorLeftSide,
  toggleSwapDocks,
  type LayoutPreset,
  type WorkbenchLayoutPrefs,
} from "../core/layout/layoutStore.ts";
import {
  DEFAULT_SHORTCUT_ALIASES,
  DEFAULT_WORKBENCH_UI_PREFS,
  resolveShortcutOverrides,
  type PersistedLeftTab,
  type PersistedRightTab,
  type WorkbenchControlPrefs,
} from "../core/layout/workbenchPrefsStore.ts";
import { resolveRadialMenuSlots } from "../core/viewport/navigationPreset.ts";
import { featureDashboardValidationError, type FeatureDashboardDraft, type FeatureDashboardKind } from "../core/modeling/featureDashboardModel.ts";
import { exitIsolate, hasActiveDisplayOverrides, setCategoryVisibility, setProjectionMode } from "../core/viewport/displayState.ts";
import type { DatumPlane } from "../types/apiCommands.ts";
import type { CanonicalGraph } from "../types/graphIr.ts";
import type { WorkbenchBackend } from "../sync/workbenchBackend.ts";
import { useEngineeringSession } from "./useEngineeringSession.ts";
import type { AiGenerateMode, AiLlmConfig, SectionCutState } from "../types/scene.ts";
import type { ContextMenuItem } from "../ui/chrome/StudioOverlays.tsx";
import type { SettingsTabId } from "../ui/chrome/SettingsModal.tsx";
import type { useWorkbenchDocument } from "./useWorkbenchDocument.ts";
import type { useWorkbenchViewport } from "./useWorkbenchViewport.ts";
import type { WorkbenchNotify } from "./workbenchSource.ts";
import { TURN_LEFT_YAW, TURN_RIGHT_YAW } from "../features/viewport/viewOrientation.ts";

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

type WorkbenchCommandDefinition = CommandDefinition & { readonly category: CommandCategoryId };

type CommandDocument = Pick<ReturnType<typeof useWorkbenchDocument>,
  "sourceFileInput" | "handleDownloadSource" | "model" | "isAssembly" | "canExport" | "exporting"
  | "aiGenerating" | "canUndo" | "canRedo" | "handleUndo" | "handleRedo" | "handleExportCommand"
  | "handleApplyQuickFeature" | "handleCancelAi" | "handleAiGenerate"
  | "aicadFileInput" | "handleSaveAicadProject"
>;

type CommandViewport = Pick<ReturnType<typeof useWorkbenchViewport>,
  "selectedTarget" | "selectedTargets" | "setSelectedTarget" | "selectedComponentId" | "selectionFilter" | "setSelectionFilter"
  | "selectionIntent" | "navigationPreset" | "setNavigationPreset"
  | "selectedMaterial" | "viewportTab"
  | "setViewportTab" | "viewportRef" | "measurementMode" | "setMeasurementMode" | "showKeepInBox"
  | "setShowKeepInBox" | "displayState" | "setDisplayState" | "sectionCut" | "setSectionCut"
  | "explodeFactor" | "setExplodeFactor" | "handleFocusAstSpan" | "handleChangeVisualStyle"
  | "handleCycleVisualStyle" | "handleToggleProjection" | "handleToggleEntityHidden"
  | "handleToggleEntityTranslucent" | "handleIsolateEntity" | "handleExitIsolate"
  | "handleShowAllEntities" | "handleClearAllOverrides"
>;

interface WorkbenchCommandOptions extends Partial<WorkbenchControlPrefs> {
  readonly documentState: CommandDocument;
  readonly backendKind?: WorkbenchBackend["kind"];
  readonly viewport: CommandViewport;
  readonly layoutPrefs: WorkbenchLayoutPrefs;
  readonly setLayoutPrefs: Dispatch<SetStateAction<WorkbenchLayoutPrefs>>;
  readonly openLeftDock: (tab: PersistedLeftTab) => void;
  readonly openRightDock: (tab: PersistedRightTab) => void;
  readonly applyLayoutPreset: (preset: LayoutPreset) => void;
  readonly setAiGenMode: (mode: AiGenerateMode) => void;
  readonly notify: WorkbenchNotify;
  readonly activeDashboard: FeatureDashboardDraft | null;
  readonly hasPreview: boolean;
  readonly hasAssemblyView?: boolean;
  readonly documentKind?: "part" | "assembly";
  readonly onOpenFeatureDashboard: (
    kind: FeatureDashboardKind,
    options?: {
      readonly holeMode?: FeatureDashboardDraft["holeMode"];
      readonly sizeMm?: number;
      readonly datumPlane?: DatumPlane;
      readonly graph?: CanonicalGraph | null;
    },
  ) => void;
  readonly onConfirmFeatureDashboard: () => void;
  readonly onCancelFeatureDashboard: () => void;
  readonly onSketchQuickAdd: (kind: "rect" | "circle" | "line" | "arc" | "constrain_hv" | "constrain_dim") => void;
  readonly onOpenFileBackstage: () => void;
  readonly onOpenAppearance?: () => void;
  readonly onOpenSettings?: (tab?: SettingsTabId) => void;
  readonly onOpenAiSettings?: () => void;
  readonly onOpenQuickStart?: () => void;
  readonly experimentalEnabled?: boolean;
  readonly onOpenInlineAi: () => void;
  readonly onRegenerateModel: () => void;
  readonly onQuickVerify: () => Promise<void>;
  readonly buildActiveLlmConfig: () => AiLlmConfig;
  readonly onOpenProfileImport?: () => void;
  readonly onOpenAssetImport?: () => void;
  readonly onOpenExportModal?: () => void;
  readonly onNewPart?: () => void;
  readonly onNewAssembly?: () => void;
  readonly onCommandExecuted?: (event: {
    readonly commandId: string;
    readonly source: CommandSource;
    readonly enabled: boolean;
  }) => void;
}

export function useWorkbenchCommands({
  shortcutOverrides = DEFAULT_WORKBENCH_UI_PREFS.shortcutOverrides,
  radialMenuOverrides = DEFAULT_WORKBENCH_UI_PREFS.radialMenuOverrides,
  documentState,
  backendKind,
  viewport,
  layoutPrefs,
  setLayoutPrefs,
  openLeftDock,
  openRightDock,
  applyLayoutPreset,
  setAiGenMode,
  notify,
  activeDashboard,
  hasPreview,
  hasAssemblyView,
  documentKind,
  onOpenFeatureDashboard,
  onConfirmFeatureDashboard,
  onCancelFeatureDashboard,
  onSketchQuickAdd,
  onOpenFileBackstage,
  onOpenAppearance,
  onOpenSettings,
  onOpenAiSettings,
  onOpenQuickStart,
  experimentalEnabled: experimentalEnabledProp,
  onOpenInlineAi,
  onRegenerateModel,
  onQuickVerify,
  buildActiveLlmConfig,
  onOpenProfileImport,
  onOpenAssetImport,
  onOpenExportModal,
  onNewPart,
  onNewAssembly,
  onCommandExecuted,
}: WorkbenchCommandOptions) {
  const { t: contextT, resolvedLocale: contextLocale } = useI18n();
  const [locale, setLocale] = useState(contextLocale);
  // The workbench renders its I18nProvider below this hook. Read its locale after render.
  useEffect(() => {
    const activeLocale = getActiveStudioLocale();
    if (activeLocale !== locale) setLocale(activeLocale);
  });
  const t = useCallback<typeof contextT>(
    (key, params) => locale === contextLocale ? contextT(key, params) : translateStudio(key, params, locale),
    [contextLocale, contextT, locale],
  );
  const searchKeywords = useCallback((key: string) => [...new Set([
    ...translateStudio(key, undefined, "en").split("|"),
    ...t(key).split("|"),
  ])], [t]);
  const { graphIr } = useEngineeringSession();
  const dashboardValidationError = activeDashboard ? featureDashboardValidationError(activeDashboard, graphIr ?? null) : null;
  const {
    sourceFileInput, handleDownloadSource, model, isAssembly, canExport, exporting,
    aiGenerating, canUndo, canRedo, handleUndo, handleRedo, handleExportCommand,
    handleApplyQuickFeature, handleCancelAi, handleAiGenerate,
  } = documentState;
  const {
    selectedTarget, selectedTargets, setSelectedTarget, selectedComponentId, selectionFilter, setSelectionFilter,
    selectionIntent, navigationPreset, setNavigationPreset,
    selectedMaterial, viewportTab,
    setViewportTab, viewportRef, measurementMode, setMeasurementMode, showKeepInBox,
    setShowKeepInBox, displayState, setDisplayState, sectionCut, setSectionCut,
    explodeFactor, setExplodeFactor, handleFocusAstSpan, handleChangeVisualStyle,
    handleCycleVisualStyle, handleToggleProjection, handleToggleEntityHidden, handleToggleEntityTranslucent,
    handleIsolateEntity, handleExitIsolate, handleShowAllEntities, handleClearAllOverrides,
  } = viewport;
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [resetConfirmOpen, setResetConfirmOpen] = useState(false);
  const [contextMenuPos, setContextMenuPos] = useState<{ readonly x: number; readonly y: number } | null>(null);
  const [aiExternalPrompt, setAiExternalPrompt] = useState<{ readonly text: string; readonly seq: number } | null>(null);

  const commandContext: CommandContext = useMemo(
    () => ({
      hasSelection: selectedTarget !== null,
      selectionKind: selectedTarget?.kind ?? null,
      selectionCount: selectedTargets.length,
      viewportTab,
      isAssembly,
      canExport,
      exporting: exporting !== undefined,
      isHostBackend: model?.origin === "host",
      aiGenerating,
      canUndo,
      canRedo,
      hasMeasurement: measurementMode !== null,
      showKeepInBox: showKeepInBox && displayState.categories.keepInBox,
      sectionCutEnabled: sectionCut.enabled,
      explodeActive: explodeFactor > 0,
      leftOpen: layoutPrefs.leftOpen,
      rightOpen: layoutPrefs.rightOpen,
      inspectorDockSide: layoutPrefs.inspectorDockSide,
      zenMode: !layoutPrefs.leftOpen && !layoutPrefs.rightOpen,
      theme: layoutPrefs.theme,
      measurementMode,
      visualStyle: displayState.visualStyle,
      projection: displayState.projection,
      selectionFilter,
      selectionIntent,
      navigationPreset,
      activeDashboardKind: activeDashboard?.kind ?? null,
      sketchActive: activeDashboard?.kind === "sketch",
      hasDisplayOverrides: hasActiveDisplayOverrides(displayState),
      isIsolated: displayState.isolatedIds !== null,
      hasPreview,
    }),
    [
      selectedTarget,
      selectedTargets.length,
      selectionFilter,
      selectionIntent,
      navigationPreset,
      activeDashboard?.kind,
      hasPreview,
      viewportTab,
      isAssembly,
      canExport,
      exporting,
      model?.origin,
      aiGenerating,
      canUndo,
      canRedo,
      measurementMode,
      showKeepInBox,
      displayState,
      sectionCut.enabled,
      explodeFactor,
      layoutPrefs,
    ],
  );

  const experimentalEnabled = experimentalEnabledProp ?? experimentalTracksEnabled();
  const defaultCommands: readonly WorkbenchCommandDefinition[] = useMemo(
    () => [
      // 文件 (File Backstage)
      {
        id: "file.openBackstage",
        title: t("commands.action.file.openBackstage.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.root"),
        keywords: searchKeywords("commands.action.file.openBackstage.keywords"),
        icon: "fileMenu",
        execute: onOpenFileBackstage,
      },
      {
        id: "file.newPart",
        title: t("commands.action.file.newPart.title"),
        description: t("commands.action.file.newPart.description"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.root"),
        keywords: searchKeywords("commands.action.file.newPart.keywords"),
        icon: "cube",
        execute: () => onNewPart?.(),
      },
      {
        id: "file.newAssembly",
        title: t("commands.action.file.newAssembly.title"),
        description: t("commands.action.file.newAssembly.description"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.root"),
        keywords: searchKeywords("commands.action.file.newAssembly.keywords"),
        icon: "assembly",
        execute: () => onNewAssembly?.(),
      },
      {
        id: "file.openAicad",
        title: t("commands.action.file.openAicad.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.root"),
        keywords: searchKeywords("commands.action.file.openAicad.keywords"),
        icon: "fileMenu",
        execute: () => documentState.aicadFileInput?.current?.click(),
      },
      {
        id: "file.saveAicad",
        title: t("commands.action.file.saveAicad.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.root"),
        keywords: searchKeywords("commands.action.file.saveAicad.keywords"),
        icon: "save",
        shortcut: "Ctrl+S",
        scope: "global",
        execute: () => { void documentState.handleSaveAicadProject?.(documentKind); },
      },
      {
        id: "file.loadSource",
        title: t("commands.action.file.loadSource.title"),
        description: t("commands.action.file.loadSource.description"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.import"),
        keywords: searchKeywords("commands.action.file.loadSource.keywords"),
        icon: "code",
        execute: () => sourceFileInput.current?.click(),
      },
      {
        id: "file.downloadSource",
        title: t("commands.action.file.downloadSource.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.export"),
        keywords: searchKeywords("commands.action.file.downloadSource.keywords"),
        icon: "code",
        execute: handleDownloadSource,
      },
      {
        id: "file.importAsset",
        title: t("commands.action.file.importAsset.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.assembly.parts"),
        keywords: searchKeywords("commands.action.file.importAsset.keywords"),
        icon: "assetImport",
        shortcut: "Ctrl+I",
        scope: "global",
        execute: () => onOpenAssetImport?.(),
      },
      {
        id: "file.resetDemo",
        title: t("commands.action.file.resetDemo.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.templates"),
        keywords: searchKeywords("commands.action.file.resetDemo.keywords"),
        icon: "refresh",
        execute: () => setResetConfirmOpen(true),
      },
      {
        id: "export.step",
        title: t("commands.action.export.step.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.drawing.deliverables"),
        keywords: searchKeywords("commands.action.export.step.keywords"),
        icon: "export",
        shortcut: "Ctrl+Shift+E",
        scope: "global",
        when: (ctx) => ctx.canExport && ctx.isHostBackend && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? t("commands.disabled.exportBusy") : !ctx.canExport ? t("commands.disabled.compileModel") : t("commands.disabled.stepBackend"),
        execute: () => handleExportCommand("step"),
      },
      {
        id: "export.dxf",
        title: t("commands.action.export.dxf.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.drawing.sheet"),
        keywords: searchKeywords("commands.action.export.dxf.keywords"),
        icon: "export",
        when: (ctx) => ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? t("commands.disabled.exportBusy") : t("commands.disabled.compileModel"),
        execute: (args) => handleExportCommand("dxf", args as Parameters<typeof handleExportCommand>[1]),
      },
      {
        id: "export.drawing",
        title: t("commands.action.export.drawing.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.drawing.sheet"),
        keywords: searchKeywords("commands.action.export.drawing.keywords"),
        icon: "drawing2d",
        when: (ctx) => ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? t("commands.disabled.exportBusy") : t("commands.disabled.compileModel"),
        execute: (args) => handleExportCommand("drawing", args as Parameters<typeof handleExportCommand>[1]),
      },
      {
        id: "export.pdf",
        title: t("commands.action.export.pdf.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.deliverables"),
        keywords: searchKeywords("commands.action.export.pdf.keywords"),
        icon: "drawing2d",
        when: (ctx) => backendKind === "tauri" && ctx.isHostBackend && ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? t("commands.disabled.exportBusy") : backendKind !== "tauri" ? t("commands.disabled.pdfDrawing") : t("commands.disabled.compileLocalModel"),
        execute: (args) => handleExportCommand("pdf", args as Parameters<typeof handleExportCommand>[1]),
      },
      {
        id: "export.3mf",
        title: t("commands.action.export.threeMf.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.export"),
        keywords: searchKeywords("commands.action.export.threeMf.keywords"),
        icon: "export",
        when: (ctx) => ctx.canExport && ctx.isHostBackend && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? t("commands.disabled.exportBusy") : !ctx.canExport ? t("commands.disabled.compileModel") : t("commands.disabled.threeMfBackend"),
        execute: () => handleExportCommand("3mf"),
      },
      {
        id: "export.mesh",
        title: t("commands.action.export.mesh.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.export"),
        keywords: searchKeywords("commands.action.export.mesh.keywords"),
        icon: "export",
        when: (ctx) => ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? t("commands.disabled.exportBusy") : t("commands.disabled.compileModel"),
        execute: () => handleExportCommand("mesh"),
      },

      // 编辑与再生
      {
        id: "edit.undo",
        title: t("commands.action.edit.undo.title"),
        category: "edit",
        ribbonPath: t("commands.ribbon.quickAccess"),
        keywords: searchKeywords("commands.action.edit.undo.keywords"),
        icon: "undo",
        shortcut: "Ctrl+Z",
        scope: "global",
        when: (ctx) => ctx.canUndo,
        disabledReason: () => t("commands.disabled.nothingToUndo"),
        execute: handleUndo,
      },
      {
        id: "edit.redo",
        title: t("commands.action.edit.redo.title"),
        category: "edit",
        ribbonPath: t("commands.ribbon.quickAccess"),
        keywords: searchKeywords("commands.action.edit.redo.keywords"),
        icon: "redo",
        shortcut: "Ctrl+Y",
        scope: "global",
        when: (ctx) => ctx.canRedo,
        disabledReason: () => t("commands.disabled.nothingToRedo"),
        execute: handleRedo,
      },
      {
        id: "model.regenerate",
        title: t("commands.action.model.regenerate.title"),
        description: t("commands.action.model.regenerate.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.patternEdit"),
        keywords: searchKeywords("commands.action.model.regenerate.keywords"),
        icon: "refresh",
        shortcut: "Ctrl+G",
        scope: "global",
        execute: onRegenerateModel,
      },
      {
        id: "selection.clear",
        title: t("commands.action.selection.clear.title"),
        category: "edit",
        keywords: searchKeywords("commands.action.selection.clear.keywords"),
        icon: "close",
        shortcut: "Esc",
        scope: "global",
        execute: () => {
          if (activeDashboard) {
            onCancelFeatureDashboard();
            return;
          }
          if (measurementMode) {
            setMeasurementMode(null);
            return;
          }
          if (displayState.isolatedIds) {
            setDisplayState((prev) => exitIsolate(prev));
            return;
          }
          setSelectedTarget(null);
          setContextMenuPos(null);
        },
      },
      {
        id: "selection.filter.all",
        title: t("commands.action.selection.filter.all.title"),
        category: "edit",
        ribbonPath: t("commands.ribbon.selectionFilter"),
        keywords: searchKeywords("commands.action.selection.filter.all.keywords"),
        icon: "filterAll",
        shortcut: "Alt+1",
        scope: "viewport",
        isActive: (ctx) => (ctx.selectionFilter ?? "all") === "all",
        execute: () => {
          setViewportTab("3d");
          setSelectionFilter("all");
        },
      },
      {
        id: "selection.filter.face",
        title: t("commands.action.selection.filter.face.title"),
        category: "edit",
        ribbonPath: t("commands.ribbon.selectionFilter"),
        keywords: searchKeywords("commands.action.selection.filter.face.keywords"),
        icon: "filterFace",
        shortcut: "Alt+2",
        scope: "viewport",
        isActive: (ctx) => ctx.selectionFilter === "face",
        execute: () => {
          setViewportTab("3d");
          setSelectionFilter("face");
        },
      },
      {
        id: "selection.filter.edge",
        title: t("commands.action.selection.filter.edge.title"),
        category: "edit",
        ribbonPath: t("commands.ribbon.selectionFilter"),
        keywords: searchKeywords("commands.action.selection.filter.edge.keywords"),
        icon: "filterEdge",
        shortcut: "Alt+3",
        scope: "viewport",
        isActive: (ctx) => ctx.selectionFilter === "edge",
        execute: () => {
          setViewportTab("3d");
          setSelectionFilter("edge");
        },
      },
      {
        id: "selection.filter.body",
        title: t("commands.action.selection.filter.body.title"),
        category: "edit",
        ribbonPath: t("commands.ribbon.selectionFilter"),
        keywords: searchKeywords("commands.action.selection.filter.body.keywords"),
        icon: "filterBody",
        shortcut: "Alt+4",
        scope: "viewport",
        isActive: (ctx) => ctx.selectionFilter === "body",
        execute: () => {
          setViewportTab("3d");
          setSelectionFilter("body");
        },
      },
      {
        id: "source.focusSelection",
        title: t("commands.action.source.focusSelection.title"),
        category: "edit",
        ribbonPath: t("commands.ribbon.source"),
        keywords: searchKeywords("commands.action.source.focusSelection.keywords"),
        icon: "code",
        shortcut: "F12",
        scope: "global",
        when: (ctx) => ctx.hasSelection,
        execute: () => {
          if (selectedTarget?.kind === "face") {
            handleFocusAstSpan(selectedTarget.face.ast_span, `${t("common.rightPanel.faceKind")}: ${selectedTarget.face.face_id}`);
          } else if (selectedTarget?.kind === "edge") {
            handleFocusAstSpan(selectedTarget.edge.ast_span, `${t("common.rightPanel.edgeKind")}: ${selectedTarget.edge.edge_id}`);
          }
          openLeftDock("source");
          window.requestAnimationFrame(() => focusWorkbenchTab("left", "source"));
        },
      },

      // 建模特征
      {
        id: "model.sketch",
        title: t("commands.action.model.sketch.title"),
        description: t("commands.action.model.sketch.description"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.model.sketchDatum"),
        keywords: searchKeywords("commands.action.model.sketch.keywords"),
        aliases: ["s", "sketch"],
        icon: "sketch",
        shortcut: "S",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "sketch",
        execute: () => onOpenFeatureDashboard("sketch", { graph: graphIr }),
      },
      {
        id: "model.importProfileImage",
        title: t("commands.action.model.importProfileImage.title"),
        description: t("commands.action.model.importProfileImage.description"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.model.sketchDatum"),
        keywords: searchKeywords("commands.action.model.importProfileImage.keywords"),
        icon: "assetImport",
        execute: () => onOpenProfileImport?.(),
      },
      {
        id: "model.sketch.xy",
        title: t("commands.action.model.sketch.xy.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.model.sketchDatum"),
        keywords: searchKeywords("commands.action.model.sketch.xy.keywords"),
        icon: "datumPlane",
        execute: () => onOpenFeatureDashboard("sketch", { datumPlane: "xy" }),
      },
      {
        id: "model.sketch.xz",
        title: t("commands.action.model.sketch.xz.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.model.sketchDatum"),
        keywords: searchKeywords("commands.action.model.sketch.xz.keywords"),
        icon: "datumPlane",
        execute: () => onOpenFeatureDashboard("sketch", { datumPlane: "xz" }),
      },
      {
        id: "model.extrude",
        title: t("commands.action.model.extrude.title"),
        description: t("commands.action.model.extrude.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.basic"),
        keywords: searchKeywords("commands.action.model.extrude.keywords"),
        aliases: ["e", "ext", "extrude"],
        icon: "extrude",
        shortcut: "E",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "extrude",
        execute: (args) => {
          const sizeMm = (args as { readonly sizeMm?: number } | undefined)?.sizeMm;
          onOpenFeatureDashboard("extrude", { sizeMm });
        },
      },
      {
        id: "model.revolve",
        title: t("commands.action.model.revolve.title"),
        description: t("commands.action.model.revolve.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.basic"),
        keywords: searchKeywords("commands.action.model.revolve.keywords"),
        aliases: ["r", "rev"],
        icon: "revolve",
        shortcut: "R",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "revolve",
        execute: () => onOpenFeatureDashboard("revolve"),
      },
      {
        id: "model.sweep",
        title: t("commands.action.model.sweep.title"),
        description: t("commands.action.model.sweep.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.basic"),
        keywords: searchKeywords("commands.action.model.sweep.keywords"),
        icon: "sweep",
        isActive: (ctx) => ctx.activeDashboardKind === "sweep",
        execute: () => onOpenFeatureDashboard("sweep", { graph: graphIr }),
      },
      {
        id: "model.loft",
        title: t("commands.action.model.loft.title"),
        description: t("commands.action.model.loft.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.basic"),
        keywords: searchKeywords("commands.action.model.loft.keywords"),
        icon: "loft",
        isActive: (ctx) => ctx.activeDashboardKind === "loft",
        execute: () => onOpenFeatureDashboard("loft", { graph: graphIr }),
      },
      {
        id: "model.datumPoint",
        title: t("commands.action.model.datumPoint.title"),
        description: t("commands.action.model.datumPoint.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.datumPosition"),
        keywords: searchKeywords("commands.action.model.datumPoint.keywords"),
        icon: "datumPoint",
        isActive: (ctx) => ctx.activeDashboardKind === "datum_point",
        execute: () => onOpenFeatureDashboard("datum_point", { graph: graphIr }),
      },
      {
        id: "model.datumFrame",
        title: t("commands.action.model.datumFrame.title"),
        description: t("commands.action.model.datumFrame.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.datumPosition"),
        keywords: searchKeywords("commands.action.model.datumFrame.keywords"),
        icon: "datumFrame",
        isActive: (ctx) => ctx.activeDashboardKind === "datum_frame",
        execute: () => onOpenFeatureDashboard("datum_frame", { graph: graphIr }),
      },
      {
        id: "model.datumPlane",
        title: t("commands.action.model.datumPlane.title"),
        description: t("commands.action.model.datumPlane.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.datumPosition"),
        keywords: searchKeywords("commands.action.model.datumPlane.keywords"),
        icon: "datumPlane",
        isActive: (ctx) => ctx.activeDashboardKind === "datum_plane",
        execute: () => onOpenFeatureDashboard("datum_plane", { graph: graphIr }),
      },
      {
        id: "model.curve3d",
        title: t("commands.action.model.curve3d.title"),
        description: t("commands.action.model.curve3d.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.datumPosition"),
        keywords: searchKeywords("commands.action.model.curve3d.keywords"),
        icon: "sweep",
        isActive: (ctx) => ctx.activeDashboardKind === "curve_3d",
        execute: () => onOpenFeatureDashboard("curve_3d", { graph: graphIr }),
      },
      {
        id: "model.transformSolid",
        title: t("commands.action.model.transformSolid.title"),
        description: t("commands.action.model.transformSolid.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.datumPosition"),
        keywords: searchKeywords("commands.action.model.transformSolid.keywords"),
        icon: "transformSolid",
        isActive: (ctx) => ctx.activeDashboardKind === "transform_solid",
        execute: () => onOpenFeatureDashboard("transform_solid", { graph: graphIr }),
      },
      {
        id: "model.primitiveBox",
        title: t("commands.action.model.primitiveBox.title"),
        description: t("commands.action.model.primitiveBox.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.basic"),
        keywords: searchKeywords("commands.action.model.primitiveBox.keywords"),
        icon: "boxPrimitive",
        isActive: (ctx) => ctx.activeDashboardKind === "primitive_box",
        execute: () => onOpenFeatureDashboard("primitive_box"),
      },
      {
        id: "model.primitiveCylinder",
        title: t("commands.action.model.primitiveCylinder.title"),
        description: t("commands.action.model.primitiveCylinder.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.basic"),
        keywords: searchKeywords("commands.action.model.primitiveCylinder.keywords"),
        icon: "cylinderPrimitive",
        isActive: (ctx) => ctx.activeDashboardKind === "primitive_cylinder",
        execute: () => onOpenFeatureDashboard("primitive_cylinder"),
      },
      {
        id: "model.throughHole",
        title: t("commands.action.model.throughHole.title"),
        description: t("commands.action.model.throughHole.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.holeFinish"),
        keywords: searchKeywords("commands.action.model.throughHole.keywords"),
        aliases: ["h", "hole"],
        icon: "throughHole",
        shortcut: "H",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "hole" && activeDashboard?.holeMode !== "counterbore",
        execute: (args) => {
          const sizeMm = (args as { readonly sizeMm?: number } | undefined)?.sizeMm;
          if (sizeMm !== undefined) {
            handleApplyQuickFeature("through_hole", sizeMm);
          } else {
            onOpenFeatureDashboard("hole", { holeMode: "simple" });
          }
        },
      },
      {
        id: "model.counterboreHole",
        title: t("commands.action.model.counterboreHole.title"),
        description: t("commands.action.model.counterboreHole.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.holeFinish"),
        keywords: searchKeywords("commands.action.model.counterboreHole.keywords"),
        aliases: ["ch", "cbore"],
        icon: "counterbore",
        shortcut: "Shift+H",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "hole" && activeDashboard?.holeMode === "counterbore",
        execute: (args) => {
          const sizeMm = (args as { readonly sizeMm?: number } | undefined)?.sizeMm;
          if (sizeMm !== undefined) {
            handleApplyQuickFeature("counterbore_hole", sizeMm);
          } else {
            onOpenFeatureDashboard("hole", { holeMode: "counterbore" });
          }
        },
      },
      {
        id: "model.filletEdges",
        title: t("commands.action.model.filletEdges.title"),
        description: t("commands.action.model.filletEdges.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.holeFinish"),
        keywords: searchKeywords("commands.action.model.filletEdges.keywords"),
        aliases: ["f", "fillet"],
        icon: "fillet",
        shortcut: "F",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "fillet",
        execute: (args) => {
          const sizeMm = (args as { readonly sizeMm?: number } | undefined)?.sizeMm;
          if (sizeMm !== undefined) {
            handleApplyQuickFeature("fillet_edges", sizeMm);
          } else {
            onOpenFeatureDashboard("fillet");
          }
        },
      },
      {
        id: "model.chamferEdges",
        title: t("commands.action.model.chamferEdges.title"),
        description: t("commands.action.model.chamferEdges.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.holeFinish"),
        keywords: searchKeywords("commands.action.model.chamferEdges.keywords"),
        aliases: ["c", "chamfer"],
        icon: "chamfer",
        shortcut: "C",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "chamfer",
        execute: (args) => {
          const sizeMm = (args as { readonly sizeMm?: number } | undefined)?.sizeMm;
          if (sizeMm !== undefined) {
            handleApplyQuickFeature("chamfer_edges", sizeMm);
          } else {
            onOpenFeatureDashboard("chamfer");
          }
        },
      },
      {
        id: "model.shell",
        title: t("commands.action.model.shell.title"),
        description: t("commands.action.model.shell.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.holeFinish"),
        keywords: searchKeywords("commands.action.model.shell.keywords"),
        icon: "shell",
        shortcut: "L",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "shell",
        execute: (args) => {
          const sizeMm = (args as { readonly sizeMm?: number } | undefined)?.sizeMm;
          onOpenFeatureDashboard("shell", { sizeMm });
        },
      },
      {
        id: "model.draft",
        title: t("commands.action.model.draft.title"),
        description: t("commands.action.model.draft.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.holeFinish"),
        keywords: searchKeywords("commands.action.model.draft.keywords"),
        icon: "draft",
        isActive: (ctx) => ctx.activeDashboardKind === "draft",
        execute: () => onOpenFeatureDashboard("draft", { graph: graphIr }),
      },
      {
        id: "model.pattern",
        title: t("commands.action.model.pattern.title"),
        description: t("commands.action.model.pattern.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.patternEdit"),
        keywords: searchKeywords("commands.action.model.pattern.keywords"),
        icon: "pattern",
        isActive: (ctx) => ctx.activeDashboardKind === "pattern",
        execute: () => onOpenFeatureDashboard("pattern"),
      },
      {
        id: "model.mirror",
        title: t("commands.action.model.mirror.title"),
        description: t("commands.action.model.mirror.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.patternEdit"),
        keywords: searchKeywords("commands.action.model.mirror.keywords"),
        icon: "mirror",
        isActive: (ctx) => ctx.activeDashboardKind === "mirror",
        execute: () => onOpenFeatureDashboard("mirror", { graph: graphIr }),
      },
      {
        id: "model.boolean",
        title: t("commands.action.model.boolean.title"),
        description: t("commands.action.model.boolean.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.patternEdit"),
        keywords: searchKeywords("commands.action.model.boolean.keywords"),
        icon: "booleanOp",
        isActive: (ctx) => ctx.activeDashboardKind === "boolean",
        execute: () => onOpenFeatureDashboard("boolean"),
      },
      {
        id: "model.directEdit",
        title: t("commands.action.model.directEdit.title"),
        description: t("commands.action.model.directEdit.description"),
        category: "model",
        ribbonPath: t("commands.ribbon.model.patternEdit"),
        keywords: searchKeywords("commands.action.model.directEdit.keywords"),
        icon: "directEdit",
        shortcut: "D",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "direct_edit",
        execute: (args) => {
          const sizeMm = (args as { readonly sizeMm?: number } | undefined)?.sizeMm;
          onOpenFeatureDashboard("direct_edit", { sizeMm });
        },
      },

      // 草图上下文命令
      {
        id: "sketch.addRect",
        title: t("commands.action.sketch.addRect.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.sketch.draw"),
        keywords: searchKeywords("commands.action.sketch.addRect.title"),
        icon: "boxPrimitive",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("rect"),
      },
      {
        id: "sketch.addCircle",
        title: t("commands.action.sketch.addCircle.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.sketch.draw"),
        keywords: searchKeywords("commands.action.sketch.addCircle.title"),
        icon: "measureCircle",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("circle"),
      },
      {
        id: "sketch.addLine",
        title: t("commands.action.sketch.addLine.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.sketch.draw"),
        keywords: searchKeywords("commands.action.sketch.addLine.title"),
        icon: "wireframe",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("line"),
      },
      {
        id: "sketch.addArc",
        title: t("commands.action.sketch.addArc.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.sketch.draw"),
        keywords: searchKeywords("commands.action.sketch.addArc.title"),
        icon: "fillet",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("arc"),
      },
      {
        id: "sketch.constrainHorizontal",
        title: t("commands.action.sketch.constrainHorizontal.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.sketch.constrain"),
        keywords: searchKeywords("commands.action.sketch.constrainHorizontal.title"),
        icon: "flip",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("constrain_hv"),
      },
      {
        id: "sketch.constrainDimension",
        title: t("commands.action.sketch.constrainDimension.title"),
        category: "sketch",
        ribbonPath: t("commands.ribbon.sketch.constrain"),
        keywords: searchKeywords("commands.action.sketch.constrainDimension.title"),
        icon: "measureFace",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("constrain_dim"),
      },
      {
        id: "dashboard.confirm",
        title: t("commands.action.dashboard.confirm.title"),
        category: "model",
        keywords: searchKeywords("commands.action.dashboard.confirm.title"),
        icon: "check",
        when: (ctx) => Boolean(ctx.activeDashboardKind) && !dashboardValidationError,
        disabledReason: () => dashboardValidationError ?? t("commands.disabled.noActiveFeature"),
        execute: onConfirmFeatureDashboard,
      },
      {
        id: "dashboard.cancel",
        title: t("commands.action.dashboard.cancel.title"),
        category: "model",
        keywords: searchKeywords("commands.action.dashboard.cancel.title"),
        icon: "close",
        when: (ctx) => Boolean(ctx.activeDashboardKind),
        execute: onCancelFeatureDashboard,
      },

      // 装配 / 分析 / 标注
      {
        id: "assembly.addMate",
        title: t("commands.action.assembly.addMate.title"),
        description: t("commands.action.assembly.addMate.description"),
        category: "assembly",
        ribbonPath: t("commands.ribbon.assembly.parts"),
        keywords: searchKeywords("commands.action.assembly.addMate.keywords"),
        icon: "mate",
        isActive: (ctx) => ctx.activeDashboardKind === "mate",
        execute: () => onOpenFeatureDashboard("mate"),
      },
      {
        id: "annotate.tagTopology",
        title: t("commands.action.annotate.tagTopology.title"),
        description: t("commands.action.annotate.tagTopology.description"),
        category: "annotate",
        ribbonPath: t("commands.ribbon.drawing.deliverables"),
        keywords: searchKeywords("commands.action.annotate.tagTopology.keywords"),
        icon: "tag",
        isActive: (ctx) => ctx.activeDashboardKind === "tag_topology",
        execute: () => onOpenFeatureDashboard("tag_topology"),
      },
      {
        id: "analysis.verify",
        title: t("commands.action.analysis.verify.title"),
        description: t("commands.action.analysis.verify.description"),
        category: "analysis",
        ribbonPath: t("commands.ribbon.check.quality"),
        keywords: searchKeywords("commands.action.analysis.verify.keywords"),
        icon: "shieldCheck",
        when: (ctx) => !ctx.hasPreview,
        disabledReason: () => t("commands.disabled.resolveAiPreview"),
        execute: onQuickVerify,
      },
      {
        id: "analysis.addAssertion",
        title: t("commands.action.analysis.addAssertion.title"),
        description: t("commands.action.analysis.addAssertion.description"),
        category: "analysis",
        ribbonPath: t("commands.ribbon.check.quality"),
        keywords: searchKeywords("commands.action.analysis.addAssertion.keywords"),
        icon: "assertGate",
        isActive: (ctx) => ctx.activeDashboardKind === "design_assertion",
        execute: () => onOpenFeatureDashboard("design_assertion"),
      },

      // 检查与测量
      {
        id: "inspect.measureCircle",
        title: t("commands.action.inspect.measureCircle.title"),
        category: "analysis",
        ribbonPath: t("commands.ribbon.check.measure"),
        keywords: searchKeywords("commands.action.inspect.measureCircle.keywords"),
        icon: "measureCircle",
        shortcut: "M",
        scope: "viewport",
        isActive: (ctx) => ctx.viewportTab === "3d" && ctx.measurementMode === "circle",
        execute: () => {
          setViewportTab("3d");
          setMeasurementMode((cur) => (cur === "circle" ? null : "circle"));
        },
      },
      {
        id: "inspect.measureFace",
        title: t("commands.action.inspect.measureFace.title"),
        category: "analysis",
        ribbonPath: t("commands.ribbon.check.measure"),
        keywords: searchKeywords("commands.action.inspect.measureFace.keywords"),
        icon: "measureFace",
        shortcut: "Shift+M",
        scope: "viewport",
        isActive: (ctx) => ctx.viewportTab === "3d" && ctx.measurementMode === "face",
        execute: () => {
          setViewportTab("3d");
          setMeasurementMode((cur) => (cur === "face" ? null : "face"));
        },
      },
      {
        id: "inspect.clearMeasurement",
        title: t("commands.action.inspect.clearMeasurement.title"),
        category: "analysis",
        ribbonPath: t("commands.ribbon.check.measure"),
        keywords: searchKeywords("commands.action.inspect.clearMeasurement.keywords"),
        icon: "trash",
        when: (ctx) => ctx.hasMeasurement,
        execute: () => {
          viewportRef.current?.clearMeasurement();
          setMeasurementMode(null);
        },
      },

      // 导航键位预设
      {
        id: "nav.preset.nxCreo",
        title: t("commands.action.nav.preset.nxCreo.title"),
        description: t("commands.action.nav.preset.nxCreo.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.navigation"),
        keywords: searchKeywords("commands.action.nav.preset.nxCreo.keywords"),
        icon: "mouse",
        isActive: (ctx) => ctx.navigationPreset === "nx-creo",
        execute: () => {
          setNavigationPreset("nx-creo");
          notify({ level: "info", title: t("commands.notification.navNxCreo"), detail: t("commands.action.nav.preset.nxCreo.description"), source: t("commands.notification.sourceNavigation") });
        },
      },
      {
        id: "nav.preset.solidworks",
        title: t("commands.action.nav.preset.solidworks.title"),
        description: t("commands.action.nav.preset.solidworks.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.navigation"),
        keywords: searchKeywords("commands.action.nav.preset.solidworks.keywords"),
        icon: "mouse",
        isActive: (ctx) => ctx.navigationPreset === "solidworks",
        execute: () => {
          setNavigationPreset("solidworks");
          notify({ level: "info", title: t("commands.notification.navSolidworks"), detail: t("commands.action.nav.preset.solidworks.description"), source: t("commands.notification.sourceNavigation") });
        },
      },
      {
        id: "nav.preset.web",
        title: t("commands.action.nav.preset.web.title"),
        description: t("commands.action.nav.preset.web.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.navigation"),
        keywords: searchKeywords("commands.action.nav.preset.web.keywords"),
        icon: "mouse",
        isActive: (ctx) => ctx.navigationPreset === "web-trackpad",
        execute: () => {
          setNavigationPreset("web-trackpad");
          notify({ level: "info", title: t("commands.notification.navWeb"), detail: t("commands.notification.navWebDetail"), source: t("commands.notification.sourceNavigation") });
        },
      },

      // 视图
      {
        id: "view.mode3d",
        title: t("commands.action.view.mode3d.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.display"),
        keywords: searchKeywords("commands.action.view.mode3d.keywords"),
        icon: "view3d",
        shortcut: "V",
        scope: "viewport",
        isActive: (ctx) => ctx.viewportTab === "3d",
        execute: () => setViewportTab("3d"),
      },
      {
        id: "view.modeDrawing",
        title: t("commands.action.view.modeDrawing.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.drawing.sheet"),
        keywords: searchKeywords("commands.action.view.modeDrawing.keywords"),
        icon: "drawing2d",
        shortcut: "Shift+V",
        scope: "viewport",
        isActive: (ctx) => ctx.viewportTab === "drawing",
        execute: () => setViewportTab("drawing"),
      },
      {
        id: "view.preset.iso",
        title: t("commands.action.view.preset.iso.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.preset.iso.keywords"),
        icon: "viewIso",
        shortcut: "1",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("iso");
        },
      },
      {
        id: "view.preset.top",
        title: t("commands.action.view.preset.top.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.preset.top.keywords"),
        icon: "viewTop",
        shortcut: "2",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("top");
        },
      },
      {
        id: "view.preset.front",
        title: t("commands.action.view.preset.front.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.preset.front.keywords"),
        icon: "viewFront",
        shortcut: "3",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("front");
        },
      },
      {
        id: "view.preset.right",
        title: t("commands.action.view.preset.right.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.preset.right.keywords"),
        icon: "viewRight",
        shortcut: "4",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("right");
        },
      },
      {
        id: "view.preset.left",
        title: t("commands.action.view.preset.left.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.preset.left.keywords"),
        icon: "viewRight",
        shortcut: "5",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("left");
        },
      },
      {
        id: "view.preset.back",
        title: t("commands.action.view.preset.back.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.preset.back.keywords"),
        icon: "viewFront",
        shortcut: "6",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("back");
        },
      },
      {
        id: "view.preset.bottom",
        title: t("commands.action.view.preset.bottom.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.preset.bottom.keywords"),
        icon: "viewTop",
        shortcut: "7",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("bottom");
        },
      },
      {
        id: "view.preset.isoBack",
        title: t("commands.action.view.preset.isoBack.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.standardCamera"),
        keywords: searchKeywords("commands.action.view.preset.isoBack.keywords"),
        icon: "viewIso",
        shortcut: "8",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.applyPreset("iso-back");
        },
      },
      {
        id: "view.zoomIn",
        title: t("commands.action.view.zoomIn.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.zoomIn.keywords"),
        icon: "zoomIn",
        shortcut: "=",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.zoomBy(1.25);
        },
      },
      {
        id: "view.zoomOut",
        title: t("commands.action.view.zoomOut.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.zoomOut.keywords"),
        icon: "zoomOut",
        shortcut: "-",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.zoomBy(0.8);
        },
      },
      {
        id: "view.rotateLeft",
        title: t("commands.action.view.rotateLeft.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.rotateLeft.keywords"),
        icon: "rotateLeft",
        shortcut: "[",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.rotateStep(TURN_LEFT_YAW);
        },
      },
      {
        id: "view.rotateRight",
        title: t("commands.action.view.rotateRight.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.rotateRight.keywords"),
        icon: "rotateRight",
        shortcut: "]",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.rotateStep(TURN_RIGHT_YAW);
        },
      },
      {
        id: "view.fit",
        title: t("commands.action.view.fit.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.fit.keywords"),
        icon: "fitView",
        shortcut: "Home",
        scope: "viewport",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.fitToView();
        },
      },
      {
        id: "view.normalTo",
        title: t("commands.action.view.normalTo.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.view.normalTo.keywords"),
        icon: "normalTo",
        shortcut: "F8",
        scope: "viewport",
        when: (ctx) => ctx.selectionKind === "face",
        disabledReason: () => t("commands.disabled.selectPlane"),
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.normalToSelection();
        },
      },
      {
        id: "display.cycleStyle",
        title: t("commands.action.display.cycleStyle.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.radial.right"),
        keywords: searchKeywords("commands.action.display.cycleStyle.keywords"),
        icon: "translucent",
        execute: handleCycleVisualStyle,
      },
      {
        id: "display.style.shadedEdges",
        title: t("commands.action.display.style.shadedEdges.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.display"),
        keywords: searchKeywords("commands.action.display.style.shadedEdges.keywords"),
        icon: "cube",
        isActive: (ctx) => ctx.visualStyle === "shaded-edges",
        execute: () => handleChangeVisualStyle("shaded-edges"),
      },
      {
        id: "display.style.shaded",
        title: t("commands.action.display.style.shaded.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.display"),
        keywords: searchKeywords("commands.action.display.style.shaded.keywords"),
        icon: "shaded",
        isActive: (ctx) => ctx.visualStyle === "shaded",
        execute: () => handleChangeVisualStyle("shaded"),
      },
      {
        id: "display.style.translucent",
        title: t("commands.action.display.style.translucent.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.display"),
        keywords: searchKeywords("commands.action.display.style.translucent.keywords"),
        icon: "translucent",
        isActive: (ctx) => ctx.visualStyle === "translucent",
        execute: () => handleChangeVisualStyle("translucent"),
      },
      {
        id: "display.style.wireframe",
        title: t("commands.action.display.style.wireframe.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.display"),
        keywords: searchKeywords("commands.action.display.style.wireframe.keywords"),
        icon: "wireframe",
        isActive: (ctx) => ctx.visualStyle === "wireframe",
        execute: () => handleChangeVisualStyle("wireframe"),
      },
      {
        id: "display.style.hlr",
        title: t("commands.action.display.style.hlr.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.display"),
        keywords: searchKeywords("commands.action.display.style.hlr.keywords"),
        icon: "drawing2d",
        isActive: (ctx) => ctx.visualStyle === "hlr",
        execute: () => handleChangeVisualStyle("hlr"),
      },
      {
        id: "display.toggleProjection",
        title: t("commands.action.display.toggleProjection.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.orientation"),
        keywords: searchKeywords("commands.action.display.toggleProjection.keywords"),
        icon: "perspective",
        shortcut: "P",
        scope: "viewport",
        isActive: (ctx) => ctx.projection === "perspective",
        execute: handleToggleProjection,
      },
      {
        id: "display.projection.ortho",
        title: t("commands.action.display.projection.ortho.title"),
        category: "view",
        keywords: searchKeywords("commands.action.display.projection.ortho.keywords"),
        icon: "orthographic",
        isActive: (ctx) => ctx.projection === "orthographic",
        execute: () => {
          setViewportTab("3d");
          setDisplayState((prev) => setProjectionMode(prev, "orthographic"));
        },
      },
      {
        id: "display.projection.perspective",
        title: t("commands.action.display.projection.perspective.title"),
        category: "view",
        keywords: searchKeywords("commands.action.display.projection.perspective.keywords"),
        icon: "perspective",
        isActive: (ctx) => ctx.projection === "perspective",
        execute: () => {
          setViewportTab("3d");
          setDisplayState((prev) => setProjectionMode(prev, "perspective"));
        },
      },
      {
        id: "display.hideSelected",
        title: t("commands.action.display.hideSelected.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.view.display"),
        keywords: searchKeywords("commands.action.display.hideSelected.keywords"),
        icon: "eyeOff",
        shortcut: "Ctrl+B",
        scope: "viewport",
        when: (ctx) => ctx.hasSelection || selectedComponentId !== null,
        disabledReason: () => t("commands.disabled.selectToHide"),
        execute: () => {
          if (selectedTarget?.kind === "face") {
            const compId = selectedTarget.face.component_id;
            if (isAssembly && compId) {
              handleToggleEntityHidden("component", compId);
            } else {
              handleToggleEntityHidden("face", selectedTarget.face.face_id);
            }
            setSelectedTarget(null);
          } else if (selectedTarget?.kind === "edge" && selectedTarget.edge.component_id) {
            handleToggleEntityHidden("component", selectedTarget.edge.component_id);
            setSelectedTarget(null);
          } else if (selectedComponentId) {
            handleToggleEntityHidden("component", selectedComponentId);
          }
        },
      },
      {
        id: "display.toggleTranslucent",
        title: t("commands.action.display.toggleTranslucent.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.assembly.view"),
        keywords: searchKeywords("commands.action.display.toggleTranslucent.keywords"),
        icon: "translucent",
        shortcut: "T",
        scope: "viewport",
        when: (ctx) => ctx.hasSelection || selectedComponentId !== null,
        disabledReason: () => t("commands.disabled.selectForTranslucency"),
        execute: () => {
          if (selectedTarget?.kind === "face") {
            const compId = selectedTarget.face.component_id;
            if (isAssembly && compId) {
              handleToggleEntityTranslucent("component", compId);
            } else {
              handleToggleEntityTranslucent("face", selectedTarget.face.face_id);
            }
          } else if (selectedTarget?.kind === "edge" && selectedTarget.edge.component_id) {
            handleToggleEntityTranslucent("component", selectedTarget.edge.component_id);
          } else if (selectedComponentId) {
            handleToggleEntityTranslucent("component", selectedComponentId);
          }
        },
      },
      {
        id: "display.isolate",
        title: t("commands.action.display.isolate.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.assembly.view"),
        keywords: searchKeywords("commands.action.display.isolate.keywords"),
        icon: "isolate",
        shortcut: "I",
        scope: "viewport",
        when: (ctx) => ctx.hasSelection || selectedComponentId !== null || Boolean(ctx.isIsolated),
        disabledReason: () => t("commands.disabled.selectToIsolate"),
        isActive: (ctx) => Boolean(ctx.isIsolated),
        execute: () => {
          if (selectedTarget?.kind === "face") {
            const id = isAssembly && selectedTarget.face.component_id
              ? selectedTarget.face.component_id
              : selectedTarget.face.face_id;
            handleIsolateEntity(id);
          } else if (selectedTarget?.kind === "edge") {
            const id = selectedTarget.edge.component_id ?? selectedTarget.edge.edge_id;
            handleIsolateEntity(id);
          } else if (selectedComponentId) {
            handleIsolateEntity(selectedComponentId);
          } else {
            handleExitIsolate();
          }
        },
      },
      {
        id: "display.showAll",
        title: t("commands.action.display.showAll.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.assembly.view"),
        keywords: searchKeywords("commands.action.display.showAll.keywords"),
        icon: "eye",
        shortcut: "Ctrl+Shift+B",
        scope: "viewport",
        execute: handleShowAllEntities,
      },
      {
        id: "display.clearOverrides",
        title: t("commands.action.display.clearOverrides.title"),
        category: "view",
        keywords: searchKeywords("commands.action.display.clearOverrides.keywords"),
        icon: "refresh",
        execute: handleClearAllOverrides,
      },
      {
        id: "view.toggleKeepInBox",
        title: t("commands.action.view.toggleKeepInBox.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.check.sectionProperties"),
        keywords: searchKeywords("commands.action.view.toggleKeepInBox.keywords"),
        icon: "boundingBox",
        shortcut: "B",
        scope: "viewport",
        isActive: (ctx) => ctx.showKeepInBox,
        execute: () => {
          setViewportTab("3d");
          setShowKeepInBox((shown) => {
            const next = !shown;
            setDisplayState((prev) => setCategoryVisibility(prev, "keepInBox", next));
            return next;
          });
        },
      },
      {
        id: "view.flipSectionCut",
        title: t("commands.action.view.flipSectionCut.title"),
        category: "view",
        keywords: searchKeywords("commands.action.view.flipSectionCut.keywords"),
        icon: "flip",
        when: (ctx) => ctx.sectionCutEnabled,
        execute: () => {
          setViewportTab("3d");
          setSectionCut((cut) => ({ ...cut, flip: !cut.flip }));
        },
      },
      {
        id: "view.toggleSectionCut",
        title: t("commands.action.view.toggleSectionCut.title"),
        category: "view",
        ribbonPath: t("commands.ribbon.check.sectionProperties"),
        keywords: searchKeywords("commands.action.view.toggleSectionCut.keywords"),
        icon: "sectionCut",
        shortcut: "X",
        scope: "viewport",
        isActive: (ctx) => ctx.sectionCutEnabled,
        execute: () => {
          setViewportTab("3d");
          setSectionCut((cut) => ({ ...cut, enabled: !cut.enabled }));
        },
      },
      {
        id: "view.setSectionCut",
        title: t("commands.action.view.setSectionCut.title"),
        category: "view",
        keywords: searchKeywords("commands.action.view.setSectionCut.title"),
        icon: "sectionCut",
        execute: (args) => {
          const patch = args as Partial<SectionCutState> | undefined;
          setViewportTab("3d");
          setSectionCut((cut) => ({
            enabled: patch?.enabled ?? cut.enabled,
            axis: patch?.axis ?? cut.axis,
            ratio: patch?.ratio ?? cut.ratio,
          }));
        },
      },
      {
        id: "view.toggleExplode",
        title: t("commands.action.view.toggleExplode.title"),
        category: "assembly",
        ribbonPath: t("commands.ribbon.assembly.view"),
        keywords: searchKeywords("commands.action.view.toggleExplode.keywords"),
        icon: "explode",
        shortcut: "Shift+E",
        scope: "viewport",
        when: (ctx) => ctx.isAssembly,
        disabledReason: () => t("commands.disabled.explodeNeedsAssembly"),
        isActive: (ctx) => ctx.explodeActive,
        execute: () => {
          setViewportTab("3d");
          setExplodeFactor((cur) => (cur > 0 ? 0 : 0.6));
        },
      },

      // AI 协作
      {
        id: "ai.inlinePrompt",
        title: t("commands.action.ai.inlinePrompt.title"),
        description: t("commands.action.ai.inlinePrompt.description"),
        category: "ai",
        ribbonPath: t("commands.ribbon.ai.model"),
        keywords: searchKeywords("commands.action.ai.inlinePrompt.keywords"),
        icon: "sparkles",
        shortcut: "Alt+A",
        scope: "global",
        execute: onOpenInlineAi,
      },
      {
        id: "ai.openGenerate",
        title: t("commands.action.ai.openGenerate.title"),
        category: "ai",
        ribbonPath: t("commands.ribbon.ai.model"),
        keywords: searchKeywords("commands.action.ai.openGenerate.keywords"),
        icon: "sparkles",
        shortcut: "Ctrl+Shift+A",
        scope: "global",
        execute: () => {
          setAiGenMode("generate");
          openRightDock("ai");
        },
      },
      {
        id: "ai.openEdit",
        title: t("commands.action.ai.openEdit.title"),
        category: "ai",
        ribbonPath: t("commands.ribbon.ai.model"),
        keywords: searchKeywords("commands.action.ai.openEdit.keywords"),
        icon: "sparkles",
        shortcut: "Ctrl+Shift+M",
        scope: "global",
        execute: () => {
          setAiGenMode("edit");
          openRightDock("ai");
        },
      },
      {
        id: "ai.editSelected",
        title: t("commands.action.ai.editSelected.title"),
        category: "ai",
        ribbonPath: t("commands.ribbon.ai.tasks"),
        keywords: searchKeywords("commands.action.ai.editSelected.keywords"),
        icon: "sparkles",
        when: (ctx) => ctx.hasSelection,
        execute: () => {
          setAiGenMode("edit");
          openRightDock("ai");
        },
      },
      {
        id: "ai.cancel",
        title: t("commands.action.ai.cancel.title"),
        category: "ai",
        ribbonPath: t("commands.ribbon.ai.tasks"),
        keywords: searchKeywords("commands.action.ai.cancel.title"),
        icon: "close",
        when: (ctx) => ctx.aiGenerating,
        execute: handleCancelAi,
      },

      // 面板 & 角色布局
      {
        id: "panel.openModelTree",
        title: t("commands.action.panel.openModelTree.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.window.modelTree"),
        keywords: searchKeywords("commands.action.panel.openModelTree.title"),
        icon: "cube",
        shortcut: "Ctrl+1",
        scope: "global",
        execute: () => openLeftDock("model"),
      },
      {
        id: "panel.openSource",
        title: t("commands.action.panel.openSource.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.source"),
        keywords: searchKeywords("commands.action.panel.openSource.title"),
        icon: "code",
        shortcut: "Ctrl+2",
        scope: "global",
        execute: () => openLeftDock("source"),
      },
      {
        id: "panel.openChecks",
        title: t("commands.action.panel.openChecks.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.check.quality"),
        keywords: searchKeywords("commands.action.panel.openChecks.title"),
        icon: "shieldCheck",
        shortcut: "Ctrl+3",
        scope: "global",
        execute: () => openLeftDock("checks"),
      },
      {
        id: "panel.openProperties",
        title: t("commands.action.panel.openProperties.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.check.sectionProperties"),
        keywords: searchKeywords("commands.action.panel.openProperties.title"),
        icon: "properties",
        shortcut: "Ctrl+4",
        scope: "global",
        execute: () => openRightDock("properties"),
      },
      {
        id: "panel.openAssembly",
        title: t("commands.action.panel.openAssembly.title"),
        category: "assembly",
        ribbonPath: t("commands.ribbon.assembly.parts"),
        keywords: searchKeywords("commands.action.panel.openAssembly.title"),
        icon: "assembly",
        when: (ctx) => Boolean(hasAssemblyView ?? ctx.isAssembly),
        disabledReason: () => t("commands.disabled.assemblyTreeNeedsAssembly"),
        execute: () => openLeftDock("assembly"),
      },
      {
        id: "panel.openExport",
        title: t("commands.action.panel.openExport.title"),
        category: "file",
        ribbonPath: t("commands.ribbon.file.export"),
        keywords: searchKeywords("commands.action.panel.openExport.title"),
        icon: "export",
        execute: () => onOpenExportModal?.(),
      },
      {
        id: "layout.toggleLeft",
        title: t("commands.action.layout.toggleLeft.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.view.workspace"),
        keywords: searchKeywords("commands.action.layout.toggleLeft.title"),
        icon: "sidebarLeft",
        shortcut: "Ctrl+[",
        scope: "global",
        isActive: (ctx) => ctx.leftOpen,
        execute: () =>
          setLayoutPrefs((prev) => {
            const nextLeftOpen = !prev.leftOpen;
            return {
              ...prev,
              leftOpen: nextLeftOpen,
              ...(prev.inspectorDockSide === "left" && nextLeftOpen ? { rightOpen: false } : {}),
            };
          }),
      },
      {
        id: "layout.toggleRight",
        title: t("commands.action.layout.toggleRight.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.view.workspace"),
        keywords: searchKeywords("commands.action.layout.toggleRight.title"),
        icon: "sidebarRight",
        shortcut: "Ctrl+J",
        scope: "global",
        isActive: (ctx) => ctx.rightOpen,
        execute: () =>
          setLayoutPrefs((prev) => {
            const nextRightOpen = !prev.rightOpen;
            return {
              ...prev,
              rightOpen: nextRightOpen,
              ...(prev.inspectorDockSide === "left" && nextRightOpen ? { leftOpen: false } : {}),
            };
          }),
      },
      {
        id: "layout.inspectorLeft",
        title: layoutPrefs.inspectorDockSide === "left" ? t("commands.action.layout.inspectorLeft.title.restoreRight") : t("commands.action.layout.inspectorLeft.title.moveLeft"),
        category: "window",
        ribbonPath: t("commands.ribbon.settings.workspace"),
        keywords: searchKeywords("commands.action.layout.inspectorLeft.keywords"),
        icon: layoutPrefs.inspectorDockSide === "left" ? "sidebarRight" : "sidebarLeft",
        scope: "global",
        isActive: (ctx) => ctx.inspectorDockSide === "left",
        execute: () => setLayoutPrefs((prev) => toggleInspectorLeftSide(prev)),
      },
      {
        id: "layout.swapDocks",
        title: t("commands.action.layout.swapDocks.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.settings.workspace"),
        keywords: searchKeywords("commands.action.layout.swapDocks.keywords"),
        icon: "flip",
        scope: "global",
        isActive: (ctx) => ctx.inspectorDockSide === "swap",
        execute: () => setLayoutPrefs((prev) => toggleSwapDocks(prev)),
      },
      {
        id: "layout.preset.standard",
        title: t("commands.action.layout.preset.standard.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.view.workspace"),
        keywords: searchKeywords("commands.action.layout.preset.standard.title"),
        icon: "layout",
        execute: () => applyLayoutPreset("standard"),
      },
      {
        id: "layout.preset.code",
        title: t("commands.action.layout.preset.code.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.view.workspace"),
        keywords: searchKeywords("commands.action.layout.preset.code.title"),
        icon: "code",
        execute: () => applyLayoutPreset("code"),
      },
      {
        id: "layout.preset.ai",
        title: t("commands.action.layout.preset.ai.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.view.workspace"),
        keywords: searchKeywords("commands.action.layout.preset.ai.title"),
        icon: "sparkles",
        execute: () => applyLayoutPreset("ai"),
      },
      {
        id: "layout.toggleZen",
        title: t("commands.action.layout.toggleZen.title"),
        category: "window",
        ribbonPath: t("commands.ribbon.view.workspace"),
        keywords: searchKeywords("commands.action.layout.toggleZen.title"),
        icon: "maximize",
        shortcut: "Ctrl+\\",
        scope: "global",
        isActive: (ctx) => ctx.zenMode,
        execute: () =>
          applyLayoutPreset(!layoutPrefs.leftOpen && !layoutPrefs.rightOpen ? "standard" : "zen"),
      },
      {
        id: "theme.toggle",
        title: layoutPrefs.theme === "dark" ? t("commands.action.theme.toggle.title.light") : t("commands.action.theme.toggle.title.dark"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.appearance"),
        keywords: searchKeywords("commands.action.theme.toggle.keywords"),
        icon: layoutPrefs.theme === "dark" ? "sun" : "moon",
        shortcut: "Ctrl+Shift+T",
        scope: "global",
        execute: () =>
          setLayoutPrefs((prev) => ({ ...prev, theme: prev.theme === "dark" ? "light" : "dark" })),
      },
      {
        id: "prefs.openSettings",
        title: t("commands.action.prefs.openSettings.title"),
        description: t("commands.action.prefs.openSettings.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openSettings.keywords"),
        icon: "settings",
        shortcut: "Ctrl+,",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("appearance") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openAppearance",
        title: t("commands.action.prefs.openAppearance.title"),
        description: t("commands.action.prefs.openAppearance.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openAppearance.keywords"),
        icon: "typeFont",
        scope: "global",
        execute: () =>
          onOpenSettings
            ? onOpenSettings("appearance")
            : onOpenAppearance
              ? onOpenAppearance()
              : onOpenFileBackstage(),
      },
      {
        id: "prefs.openNavigation",
        title: t("commands.action.prefs.openNavigation.title"),
        description: t("commands.action.prefs.openNavigation.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openNavigation.keywords"),
        icon: "mouse",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("navigation") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openWorkspace",
        title: t("commands.action.prefs.openWorkspace.title"),
        description: t("commands.action.prefs.openWorkspace.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openWorkspace.keywords"),
        icon: "layout",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("workspace") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openAiSettings",
        title: t("commands.action.prefs.openAiSettings.title"),
        description: t("commands.action.prefs.openAiSettings.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openAiSettings.keywords"),
        icon: "sparkles",
        scope: "global",
        execute: () => (onOpenAiSettings ? onOpenAiSettings() : openRightDock("ai")),
      },
      {
        id: "prefs.openAdvanced",
        title: t("commands.action.prefs.openAdvanced.title"),
        description: t("commands.action.prefs.openAdvanced.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openAdvanced.keywords"),
        icon: "settings",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("advanced") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openAbout",
        title: t("commands.action.prefs.openAbout.title"),
        description: t("commands.action.prefs.openAbout.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openAbout.keywords"),
        icon: "info",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("about") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openPrivacy",
        title: t("commands.action.prefs.openPrivacy.title"),
        description: t("commands.action.prefs.openPrivacy.description"),
        category: "settings",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.prefs.openPrivacy.keywords"),
        icon: "shieldCheck",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("privacy") : onOpenFileBackstage()),
      },
      {
        id: "command.openPalette",
        title: t("commands.action.command.openPalette.title"),
        category: "tools",
        ribbonPath: t("commands.ribbon.window.search"),
        keywords: searchKeywords("commands.action.command.openPalette.keywords"),
        icon: "command",
        shortcut: "Ctrl+K",
        scope: "global",
        execute: () => setPaletteOpen(true),
      },
      {
        id: "help.quickstart",
        title: t("commands.action.help.quickstart.title"),
        description: t("commands.action.help.quickstart.description"),
        category: "help",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.help.quickstart.keywords"),
        icon: "sparkles",
        scope: "global",
        execute: () => onOpenQuickStart?.(),
      },
      {
        id: "help.shortcuts",
        title: t("commands.action.help.shortcuts.title"),
        category: "help",
        ribbonPath: t("commands.ribbon.settings.root"),
        keywords: searchKeywords("commands.action.help.shortcuts.keywords"),
        icon: "keyboard",
        shortcut: "?",
        scope: "viewport",
        execute: () => setShortcutsOpen(true),
      },
      ...(experimentalEnabled
        ? [
            {
              id: "experimental.subd",
              title: t("commands.action.experimental.subd.title"),
              category: "model" as const,
              keywords: searchKeywords("commands.action.experimental.subd.keywords"),
              icon: "cube" as const,
              scope: "viewport" as const,
              when: () => experimentalTracksEnabled(),
              execute: () => notify({ level: "info", title: t("commands.notification.subdEnabled"), source: t("commands.notification.sourceExperimental") }),
            },
            {
              id: "experimental.tpms",
              title: t("commands.action.experimental.tpms.title"),
              category: "model" as const,
              keywords: searchKeywords("commands.action.experimental.tpms.keywords"),
              icon: "cube" as const,
              scope: "viewport" as const,
              when: () => experimentalTracksEnabled(),
              execute: () => notify({ level: "info", title: t("commands.notification.tpmsEnabled"), source: t("commands.notification.sourceExperimental") }),
            },
            {
              id: "experimental.gpuSlang",
              title: t("commands.action.experimental.gpuSlang.title"),
              category: "model" as const,
              keywords: searchKeywords("commands.action.experimental.gpuSlang.keywords"),
              icon: "cube" as const,
              scope: "viewport" as const,
              when: () => experimentalTracksEnabled(),
              execute: () => notify({ level: "info", title: t("commands.notification.gpuSlangEnabled"), source: t("commands.notification.sourceExperimental") }),
            },
          ]
        : []),
    ],
    [
      activeDashboard,
      applyLayoutPreset,
      backendKind,
      displayState.isolatedIds,
      experimentalEnabled,
      handleApplyQuickFeature,
      handleCancelAi,
      handleChangeVisualStyle,
      handleClearAllOverrides,
      handleCycleVisualStyle,
      handleDownloadSource,
      handleExitIsolate,
      handleExportCommand,
      handleFocusAstSpan,
      handleIsolateEntity,
      handleRedo,
      handleShowAllEntities,
      handleToggleEntityHidden,
      handleToggleEntityTranslucent,
      handleToggleProjection,
      handleUndo,
      hasAssemblyView,
      documentKind,
      isAssembly,
      layoutPrefs.inspectorDockSide,
      layoutPrefs.leftOpen,
      layoutPrefs.rightOpen,
      layoutPrefs.theme,
      measurementMode,
      notify,
      onCancelFeatureDashboard,
      onConfirmFeatureDashboard,
      dashboardValidationError,
      graphIr,
      onOpenFeatureDashboard,
      onOpenFileBackstage,
      onOpenAppearance,
      onOpenSettings,
      onOpenAiSettings,
      onOpenQuickStart,
      onOpenInlineAi,
      onOpenProfileImport,
      onOpenAssetImport,
      onOpenExportModal,
      onNewPart,
      onNewAssembly,
      onRegenerateModel,
      onQuickVerify,
      onSketchQuickAdd,
      openLeftDock,
      openRightDock,
      selectedComponentId,
      selectedTarget,
      setAiGenMode,
      setDisplayState,
      setExplodeFactor,
      setLayoutPrefs,
      setMeasurementMode,
      setNavigationPreset,
      setSectionCut,
      setSelectedTarget,
      setSelectionFilter,
      setShowKeepInBox,
      setViewportTab,
      sourceFileInput,
      searchKeywords,
      t,
      viewportRef,
    ],
  );

  const activeShortcutOverrides = useMemo(
    () => resolveShortcutOverrides(defaultCommands, shortcutOverrides),
    [defaultCommands, shortcutOverrides],
  );
  const commands = useMemo(() => defaultCommands.map((cmd) => (
    Object.hasOwn(activeShortcutOverrides, cmd.id)
      ? { ...cmd, shortcut: activeShortcutOverrides[cmd.id] || undefined }
      : cmd
  )), [activeShortcutOverrides, defaultCommands]);
  const radialMenuSlots = useMemo(
    () => resolveRadialMenuSlots(radialMenuOverrides, defaultCommands),
    [radialMenuOverrides, defaultCommands],
  );

  const commandMap = useMemo(() => {
    const map = new Map<string, CommandDefinition>();
    for (const cmd of commands) map.set(cmd.id, cmd);
    return map;
  }, [commands]);

  const executeCommand = useCallback(
    (commandId: string, args?: unknown, source: CommandSource = "ui") => {
      const cmd = commandMap.get(commandId);
      if (!cmd) return;
      const enabled = isCommandEnabled(cmd, commandContext);
      onCommandExecuted?.({ commandId, source, enabled });
      if (!enabled) {
        const reason = cmd.disabledReason?.(commandContext);
        if (reason) {
          notify({ level: "warning", title: t("commands.notification.unavailable", { title: cmd.title }), detail: reason, source: t("commands.notification.sourceCommand") });
        }
        return;
      }
      void cmd.execute(args);
    },
    [commandContext, commandMap, notify, onCommandExecuted, t],
  );

  // Global keyboard shortcut dispatcher (scope-aware + secondary industrial aliases)
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || isImeComposingEvent(event)) return;
      const inEditable = isEditableElement(event.target);

      for (const [id, shortcut, allowEditable] of DEFAULT_SHORTCUT_ALIASES) {
        if ((inEditable && !allowEditable) || Object.hasOwn(activeShortcutOverrides, id)) continue;
        if (matchesKeyboardEvent(shortcut, event)) {
          event.preventDefault();
          executeCommand(id, undefined, "shortcut");
          return;
        }
      }

      for (const cmd of commands) {
        if (!cmd.shortcut) continue;
        if (inEditable && cmd.scope !== "global") continue;
        if (inEditable && (cmd.id === "edit.undo" || cmd.id === "edit.redo")) continue;
        if (inEditable && Object.hasOwn(activeShortcutOverrides, cmd.id) && !event.ctrlKey && !event.metaKey) continue;
        if (matchesKeyboardEvent(cmd.shortcut, event)) {
          event.preventDefault();
          executeCommand(cmd.id, undefined, "shortcut");
          return;
        }
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [activeShortcutOverrides, commands, executeCommand]);

  const handleSubmitCommandLine = useCallback(
    (raw: string) => {
      const parsed = parseCommandLine(raw, locale);
      if (parsed.kind === "empty") return;
      if (parsed.kind === "error") {
        notify({ level: "warning", title: t("commands.notification.lineError"), detail: parsed.message, source: t("commands.notification.sourceLine") });
        return;
      }
      if (parsed.kind === "ai") {
        setAiGenMode(parsed.mode);
        setAiExternalPrompt({ text: parsed.prompt, seq: Date.now() });
        openRightDock("ai");
        void handleAiGenerate(parsed.prompt, selectedMaterial.id, "CNC_3AXIS_MILLING", {
          mode: parsed.mode,
          llm: buildActiveLlmConfig(),
        });
        return;
      }
      executeCommand(parsed.commandId, parsed.args, "cmdline");
    },
    [buildActiveLlmConfig, executeCommand, handleAiGenerate, locale, notify, openRightDock, selectedMaterial.id, setAiGenMode, t],
  );

  const contextMenuItems: readonly ContextMenuItem[] = useMemo(() => {
    const commandItem = (id: string, item: Omit<ContextMenuItem, "shortcut" | "onSelect">): ContextMenuItem => ({
      ...item,
      shortcut: commandMap.get(id)?.shortcut,
      onSelect: () => executeCommand(id, undefined, "context_menu"),
    });
    if (selectedTarget?.kind === "face") {
      return [
        commandItem("model.sketch", { id: "ctx-sketch", label: t("workbench.contextMenu.sketchOnFace"), icon: "sketch" }),
        commandItem("model.throughHole", { id: "ctx-hole", label: t("workbench.contextMenu.holeOnFace"), icon: "throughHole" }),
        commandItem("model.shell", { id: "ctx-shell", label: t("workbench.contextMenu.shellOnFace"), icon: "shell" }),
        commandItem("model.directEdit", { id: "ctx-direct", label: t("workbench.contextMenu.directEditFace"), icon: "directEdit" }),
        commandItem("view.normalTo", { id: "ctx-normal", label: t("workbench.contextMenu.normalToFace"), icon: "normalTo", separatorBefore: true }),
        commandItem("display.hideSelected", { id: "ctx-hide", label: t("commands.action.display.hideSelected.title"), icon: "eyeOff" }),
        commandItem("display.toggleTranslucent", { id: "ctx-trans", label: t("workbench.contextMenu.toggleTranslucent"), icon: "translucent" }),
        commandItem("display.isolate", { id: "ctx-isolate", label: t("commands.action.display.isolate.title"), icon: "isolate" }),
        commandItem("annotate.tagTopology", { id: "ctx-tag", label: t("workbench.contextMenu.tagTopology"), icon: "tag", separatorBefore: true }),
        commandItem("inspect.measureFace", { id: "ctx-mface", label: t("commands.action.inspect.measureFace.title"), icon: "measureFace" }),
        commandItem("source.focusSelection", { id: "ctx-src", label: t("workbench.contextMenu.focusSource"), icon: "code" }),
        commandItem("ai.inlinePrompt", { id: "ctx-ai", label: t("workbench.contextMenu.aiEditFace"), icon: "sparkles" }),
        commandItem("selection.clear", { id: "ctx-clear", label: t("workbench.contextMenu.clearSelection"), icon: "close", separatorBefore: true }),
      ];
    }
    if (selectedTarget?.kind === "edge") {
      return [
        commandItem("model.filletEdges", { id: "ctx-fillet", label: t("workbench.contextMenu.filletEdge"), icon: "fillet" }),
        commandItem("model.chamferEdges", { id: "ctx-chamfer", label: t("workbench.contextMenu.chamferEdge"), icon: "chamfer" }),
        commandItem("display.isolate", { id: "ctx-isolate", label: t("commands.action.display.isolate.title"), icon: "isolate", separatorBefore: true }),
        commandItem("inspect.measureCircle", { id: "ctx-mcircle", label: t("commands.action.inspect.measureCircle.title"), icon: "measureCircle", separatorBefore: true }),
        commandItem("source.focusSelection", { id: "ctx-src", label: t("workbench.contextMenu.focusSource"), icon: "code" }),
        commandItem("ai.inlinePrompt", { id: "ctx-ai", label: t("workbench.contextMenu.aiEditEdge"), icon: "sparkles" }),
        commandItem("selection.clear", { id: "ctx-clear", label: t("workbench.contextMenu.clearSelection"), icon: "close", separatorBefore: true }),
      ];
    }
    return [
      commandItem("view.fit", { id: "ctx-fit", label: t("commands.action.view.fit.title"), icon: "fitView" }),
      commandItem("display.toggleProjection", {
        id: "ctx-proj",
        label: displayState.projection === "orthographic"
          ? t("commands.action.display.projection.perspective.title")
          : t("commands.action.display.projection.ortho.title"),
        icon: "perspective",
      }),
      ...(hasActiveDisplayOverrides(displayState)
        ? [commandItem("display.showAll", { id: "ctx-showall", label: t("commands.action.display.showAll.title"), icon: "eye" })]
        : []),
      commandItem("view.preset.iso", { id: "ctx-iso", label: t("commands.action.view.preset.iso.title"), icon: "viewIso", separatorBefore: true }),
      commandItem("view.preset.top", { id: "ctx-top", label: t("commands.action.view.preset.top.title"), icon: "viewTop" }),
      commandItem("view.preset.front", { id: "ctx-front", label: t("commands.action.view.preset.front.title"), icon: "viewFront" }),
      commandItem("view.preset.right", { id: "ctx-right", label: t("commands.action.view.preset.right.title"), icon: "viewRight" }),
      commandItem("model.sketch", { id: "ctx-sketch", label: t("workbench.contextMenu.newSketch2d"), icon: "sketch", separatorBefore: true }),
      commandItem("view.toggleSectionCut", { id: "ctx-sec", label: t("workbench.contextMenu.toggleSection"), icon: "sectionCut" }),
      commandItem("ai.inlinePrompt", { id: "ctx-ai", label: t("workbench.contextMenu.aiEditModel"), icon: "sparkles", separatorBefore: true }),
      commandItem("command.openPalette", { id: "ctx-palette", label: t("workbench.contextMenu.openPalette"), icon: "command" }),
    ];
  }, [commandMap, displayState, executeCommand, selectedTarget, t]);

  const handleViewportContextMenu = useCallback((event: ReactMouseEvent<HTMLCanvasElement>) => {
    setContextMenuPos({ x: event.clientX, y: event.clientY });
  }, []);

  return {
    commandContext,
    defaultCommands,
    commands,
    radialMenuSlots,
    commandMap,
    executeCommand,
    handleSubmitCommandLine,
    contextMenuItems,
    handleViewportContextMenu,
    paletteOpen,
    setPaletteOpen,
    shortcutsOpen,
    setShortcutsOpen,
    resetConfirmOpen,
    setResetConfirmOpen,
    contextMenuPos,
    setContextMenuPos,
    aiExternalPrompt,
    setAiExternalPrompt,
  };
}
