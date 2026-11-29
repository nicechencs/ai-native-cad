import { useCallback, useEffect, useMemo, useState, type Dispatch, type MouseEvent as ReactMouseEvent, type SetStateAction } from "react";
import { focusWorkbenchTab } from "../components/WorkbenchTabs.tsx";
import { experimentalTracksEnabled } from "../core/session/experimentalTracks.ts";
import { parseCommandLine } from "../core/commands/commandLineParser.ts";
import { isCommandEnabled, matchesKeyboardEvent, type CommandContext, type CommandDefinition } from "../core/commands/commandRegistry.ts";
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
  const defaultCommands: readonly CommandDefinition[] = useMemo(
    () => [
      // 文件 (File Backstage)
      {
        id: "file.openBackstage",
        title: "打开文件后台菜单 (File)",
        category: "文件",
        ribbonPath: "文件",
        keywords: ["file", "backstage", "文件"],
        icon: "fileMenu",
        execute: onOpenFileBackstage,
      },
      {
        id: "file.newPart",
        title: "新建零件 (.aicad)",
        description: "创建一个新的单零件参数化工程文档（支持撤销）。",
        category: "文件",
        ribbonPath: "文件",
        keywords: ["new", "part", "aicad", "新建", "零件"],
        icon: "cube",
        execute: () => onNewPart?.(),
      },
      {
        id: "file.newAssembly",
        title: "新建装配体 (.aicad)",
        description: "创建一个新的多组件装配体工程并启用装配树（支持撤销）。",
        category: "文件",
        ribbonPath: "文件",
        keywords: ["new", "assembly", "component", "aicad", "新建", "装配", "组件"],
        icon: "assembly",
        execute: () => onNewAssembly?.(),
      },
      {
        id: "file.openAicad",
        title: "打开项目 (.aicad)…",
        category: "文件",
        ribbonPath: "文件",
        keywords: ["open", "aicad", "工程", "项目", "project"],
        icon: "fileMenu",
        execute: () => documentState.aicadFileInput?.current?.click(),
      },
      {
        id: "file.saveAicad",
        title: "保存项目 (.aicad)",
        category: "文件",
        ribbonPath: "文件",
        keywords: ["save", "aicad", "工程", "项目", "project"],
        icon: "save",
        shortcut: "Ctrl+S",
        scope: "global",
        execute: () => { void documentState.handleSaveAicadProject?.(documentKind); },
      },
      {
        id: "file.loadSource",
        title: "导入建模脚本 (.kcl)…",
        description: "将本地 KCL 脚本导入当前工程文档，可撤销。",
        category: "文件",
        ribbonPath: "文件 › 导入文件",
        keywords: ["import", "open", "kcl", "脚本", "源码"],
        icon: "code",
        execute: () => sourceFileInput.current?.click(),
      },
      {
        id: "file.downloadSource",
        title: "导出建模脚本 (.kcl)",
        category: "文件",
        ribbonPath: "文件 › 导出文件",
        keywords: ["export", "download", "kcl", "脚本", "源码"],
        icon: "code",
        execute: handleDownloadSource,
      },
      {
        id: "file.importAsset",
        title: "导入 3D 模型…",
        category: "文件",
        ribbonPath: "装配 › 零件装配",
        keywords: ["import", "step", "stl", "3mf", "obj", "gltf", "资产", "3d", "模型"],
        icon: "assetImport",
        shortcut: "Ctrl+I",
        scope: "global",
        execute: () => onOpenAssetImport?.(),
      },
      {
        id: "file.resetDemo",
        title: "重置演示模型",
        category: "文件",
        ribbonPath: "文件 › 样板库",
        keywords: ["reset", "demo", "初始化"],
        icon: "refresh",
        execute: () => setResetConfirmOpen(true),
      },
      {
        id: "export.step",
        title: "导出 STEP AP242",
        category: "文件",
        ribbonPath: "出图 › 标注与 3D 交付",
        keywords: ["step", "stp", "export", "brep", "pmi"],
        icon: "export",
        shortcut: "Ctrl+Shift+E",
        scope: "global",
        when: (ctx) => ctx.canExport && ctx.isHostBackend && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? "已有导出任务正在运行" : !ctx.canExport ? "请先编译包含有效几何的模型" : "需要本地编译服务支持 STEP 导出",
        execute: () => handleExportCommand("step"),
      },
      {
        id: "export.dxf",
        title: "导出 DXF",
        category: "文件",
        ribbonPath: "出图 › 2D 工程图",
        keywords: ["dxf", "export", "切割"],
        icon: "export",
        when: (ctx) => ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? "已有导出任务正在运行" : "请先编译包含有效几何的模型",
        execute: () => handleExportCommand("dxf"),
      },
      {
        id: "export.drawing",
        title: "导出 2D 工程图 SVG",
        category: "文件",
        ribbonPath: "出图 › 2D 工程图",
        keywords: ["svg", "drawing", "工程图"],
        icon: "drawing2d",
        when: (ctx) => ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? "已有导出任务正在运行" : "请先编译包含有效几何的模型",
        execute: () => handleExportCommand("drawing"),
      },
      {
        id: "export.pdf",
        title: "导出 2D 工程图 PDF",
        category: "文件",
        ribbonPath: "文件 › 导出文件 › 导出交付件",
        keywords: ["pdf", "drawing", "工程图"],
        icon: "drawing2d",
        when: (ctx) => backendKind === "tauri" && ctx.isHostBackend && ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? "已有导出任务正在运行" : backendKind !== "tauri" ? "请在工程图视图下载 PDF" : "请先使用本地编译服务编译包含有效几何的模型",
        execute: () => handleExportCommand("pdf"),
      },
      {
        id: "export.3mf",
        title: "导出 3MF",
        category: "文件",
        ribbonPath: "文件 › 导出文件",
        keywords: ["3mf", "mesh", "print", "export", "3d打印"],
        icon: "export",
        when: (ctx) => ctx.canExport && ctx.isHostBackend && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? "已有导出任务正在运行" : !ctx.canExport ? "请先编译包含有效几何的模型" : "需要本地编译服务支持 3MF 导出",
        execute: () => handleExportCommand("3mf"),
      },
      {
        id: "export.mesh",
        title: "导出 Scene-Mesh JSON",
        category: "文件",
        ribbonPath: "文件 › 导出文件",
        keywords: ["mesh", "json", "网格"],
        icon: "export",
        when: (ctx) => ctx.canExport && !ctx.exporting,
        disabledReason: (ctx) => ctx.exporting ? "已有导出任务正在运行" : "请先编译包含有效几何的模型",
        execute: () => handleExportCommand("mesh"),
      },

      // 编辑与再生
      {
        id: "edit.undo",
        title: "撤销",
        category: "编辑",
        ribbonPath: "快速访问工具栏",
        keywords: ["undo", "撤回"],
        icon: "undo",
        shortcut: "Ctrl+Z",
        scope: "global",
        when: (ctx) => ctx.canUndo,
        disabledReason: () => "暂无可撤销的历史步骤",
        execute: handleUndo,
      },
      {
        id: "edit.redo",
        title: "重做",
        category: "编辑",
        ribbonPath: "快速访问工具栏",
        keywords: ["redo", "恢复"],
        icon: "redo",
        shortcut: "Ctrl+Y",
        scope: "global",
        when: (ctx) => ctx.canRedo,
        disabledReason: () => "暂无可重做的历史步骤",
        execute: handleRedo,
      },
      {
        id: "model.regenerate",
        title: "重新生成与校验",
        description: "重新计算模型并更新质量检查结果。",
        category: "建模",
        ribbonPath: "建模 › 阵列与编辑",
        keywords: ["regen", "regenerate", "rebuild", "validate", "再生", "重建", "验证", "重新生成"],
        icon: "refresh",
        shortcut: "Ctrl+G",
        scope: "global",
        execute: onRegenerateModel,
      },
      {
        id: "selection.clear",
        title: "退出仪表板 / 清除选择",
        category: "编辑",
        keywords: ["clear", "deselect", "esc", "cancel"],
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
        title: "选择过滤器：全部几何",
        category: "编辑",
        ribbonPath: "Top Border Bar › 选择过滤器",
        keywords: ["filter", "select", "all", "选择过滤", "全部"],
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
        title: "选择过滤器：仅选面",
        category: "编辑",
        ribbonPath: "Top Border Bar › 选择过滤器",
        keywords: ["filter", "select", "face", "选择过滤", "仅面"],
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
        title: "选择过滤器：仅选边",
        category: "编辑",
        ribbonPath: "Top Border Bar › 选择过滤器",
        keywords: ["filter", "select", "edge", "选择过滤", "仅边"],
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
        title: "选择过滤器：仅选实体组件",
        category: "编辑",
        ribbonPath: "Top Border Bar › 选择过滤器",
        keywords: ["filter", "select", "body", "component", "选择过滤", "实体"],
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
        title: "定位到对应代码行",
        category: "编辑",
        ribbonPath: "代码与工具 › 源码与参数",
        keywords: ["source", "ast", "code", "定位"],
        icon: "code",
        shortcut: "F12",
        scope: "global",
        when: (ctx) => ctx.hasSelection,
        execute: () => {
          if (selectedTarget?.kind === "face") {
            handleFocusAstSpan(selectedTarget.face.ast_span, `面: ${selectedTarget.face.face_id}`);
          } else if (selectedTarget?.kind === "edge") {
            handleFocusAstSpan(selectedTarget.edge.ast_span, `边: ${selectedTarget.edge.edge_id}`);
          }
          openLeftDock("source");
          window.requestAnimationFrame(() => focusWorkbenchTab("left", "source"));
        },
      },

      // 建模特征
      {
        id: "model.sketch",
        title: "新建草图",
        description: "在选中平面或默认平面上绘制 2D 轮廓。",
        category: "草图",
        ribbonPath: "建模 › 草图与基准",
        keywords: ["sketch", "2d", "gcs", "草图"],
        aliases: ["s", "sketch"],
        icon: "sketch",
        shortcut: "S",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "sketch",
        execute: () => onOpenFeatureDashboard("sketch", { graph: graphIr }),
      },
      {
        id: "model.importProfileImage",
        title: "导入 2D 截面图片",
        description: "从 PNG/JPG/SVG 图片提取轮廓并拉伸生成 3D 零件。",
        category: "草图",
        ribbonPath: "建模 › 草图与基准",
        keywords: ["import", "profile", "image", "png", "svg", "2d", "截面", "型材", "导入"],
        icon: "assetImport",
        execute: () => onOpenProfileImport?.(),
      },
      {
        id: "model.sketch.xy",
        title: "在 XY 平面画草图",
        category: "草图",
        ribbonPath: "建模 › 草图与基准",
        keywords: ["sketch", "xy", "datum", "基准面"],
        icon: "datumPlane",
        execute: () => onOpenFeatureDashboard("sketch", { datumPlane: "xy" }),
      },
      {
        id: "model.sketch.xz",
        title: "在 XZ 平面画草图",
        category: "草图",
        ribbonPath: "建模 › 草图与基准",
        keywords: ["sketch", "xz", "datum", "基准面"],
        icon: "datumPlane",
        execute: () => onOpenFeatureDashboard("sketch", { datumPlane: "xz" }),
      },
      {
        id: "model.extrude",
        title: "拉伸",
        description: "将平面轮廓拉伸成实体或从现有模型切除材料。",
        category: "建模",
        ribbonPath: "建模 › 基础造型",
        keywords: ["extrude", "pad", "boss", "拉伸"],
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
        title: "旋转",
        description: "将截面轮廓绕轴旋转生成圆柱或回转零件。",
        category: "建模",
        ribbonPath: "建模 › 基础造型",
        keywords: ["revolve", "lathe", "旋转"],
        aliases: ["r", "rev"],
        icon: "revolve",
        shortcut: "R",
        scope: "viewport",
        isActive: (ctx) => ctx.activeDashboardKind === "revolve",
        execute: () => onOpenFeatureDashboard("revolve"),
      },
      {
        id: "model.sweep",
        title: "扫掠",
        description: "沿草图或坐标折线路径扫掠闭合截面。",
        category: "建模",
        ribbonPath: "建模 › 基础造型",
        keywords: ["sweep", "扫掠"],
        icon: "sweep",
        isActive: (ctx) => ctx.activeDashboardKind === "sweep",
        execute: () => onOpenFeatureDashboard("sweep", { graph: graphIr }),
      },
      {
        id: "model.loft",
        title: "放样",
        description: "连接依序选择的两个或多个截面草图。",
        category: "建模",
        ribbonPath: "建模 › 基础造型",
        keywords: ["loft", "放样"],
        icon: "loft",
        isActive: (ctx) => ctx.activeDashboardKind === "loft",
        execute: () => onOpenFeatureDashboard("loft", { graph: graphIr }),
      },
      {
        id: "model.datumPoint",
        title: "基准点",
        description: "在全局或指定坐标系内创建基准点。",
        category: "建模",
        ribbonPath: "建模 › 基准与位置",
        keywords: ["datum point", "datum_point", "基准点"],
        icon: "datumPoint",
        isActive: (ctx) => ctx.activeDashboardKind === "datum_point",
        execute: () => onOpenFeatureDashboard("datum_point", { graph: graphIr }),
      },
      {
        id: "model.datumFrame",
        title: "基准坐标系",
        description: "以原点和旋转角定义一个基准坐标系。",
        category: "建模",
        ribbonPath: "建模 › 基准与位置",
        keywords: ["datum frame", "datum_frame", "基准坐标系"],
        icon: "datumFrame",
        isActive: (ctx) => ctx.activeDashboardKind === "datum_frame",
        execute: () => onOpenFeatureDashboard("datum_frame", { graph: graphIr }),
      },
      {
        id: "model.datumPlane",
        title: "基准参考面",
        description: "基于坐标系偏移、三点或曲线法向创建参考平面。",
        category: "建模",
        ribbonPath: "建模 › 基准与位置",
        keywords: ["datum plane", "datum_plane", "参考面", "基准面"],
        icon: "datumPlane",
        isActive: (ctx) => ctx.activeDashboardKind === "datum_plane",
        execute: () => onOpenFeatureDashboard("datum_plane", { graph: graphIr }),
      },
      {
        id: "model.curve3d",
        title: "3D 空间曲线",
        description: "通过有序 3D 基准点序列生成空间插值样条曲线。",
        category: "建模",
        ribbonPath: "建模 › 基准与位置",
        keywords: ["curve_3d", "spline_3d", "spline3d", "空间样条", "3D曲线"],
        icon: "sweep",
        isActive: (ctx) => ctx.activeDashboardKind === "curve_3d",
        execute: () => onOpenFeatureDashboard("curve_3d", { graph: graphIr }),
      },
      {
        id: "model.transformSolid",
        title: "移动实体",
        description: "平移、旋转或按坐标系移动实体。",
        category: "建模",
        ribbonPath: "建模 › 基准与位置",
        keywords: ["transform", "transform_solid", "移动实体"],
        icon: "transformSolid",
        isActive: (ctx) => ctx.activeDashboardKind === "transform_solid",
        execute: () => onOpenFeatureDashboard("transform_solid", { graph: graphIr }),
      },
      {
        id: "model.primitiveBox",
        title: "创建长方体",
        description: "直接输入长、宽、高快速创建长方体。",
        category: "建模",
        ribbonPath: "建模 › 基础造型",
        keywords: ["box", "block", "primitive", "长方体"],
        icon: "boxPrimitive",
        isActive: (ctx) => ctx.activeDashboardKind === "primitive_box",
        execute: () => onOpenFeatureDashboard("primitive_box"),
      },
      {
        id: "model.primitiveCylinder",
        title: "创建圆柱体",
        description: "直接输入直径和高度快速创建圆柱体。",
        category: "建模",
        ribbonPath: "建模 › 基础造型",
        keywords: ["cylinder", "cyl", "primitive", "圆柱"],
        icon: "cylinderPrimitive",
        isActive: (ctx) => ctx.activeDashboardKind === "primitive_cylinder",
        execute: () => onOpenFeatureDashboard("primitive_cylinder"),
      },
      {
        id: "model.throughHole",
        title: "打孔 / 标准螺丝孔",
        description: "在选中平面上打通孔、盲孔或标准规格孔。",
        category: "建模",
        ribbonPath: "建模 › 打孔与修饰",
        keywords: ["hole", "through", "drill", "iso", "孔", "通孔"],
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
        title: "沉头孔",
        description: "在选中平面上创建带台阶沉头的螺丝安装孔。",
        category: "建模",
        ribbonPath: "建模 › 打孔与修饰",
        keywords: ["counterbore", "cbore", "iso4762", "沉头"],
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
        title: "圆角",
        description: "将选中的棱边打磨成光滑圆弧过渡。",
        category: "建模",
        ribbonPath: "建模 › 打孔与修饰",
        keywords: ["fillet", "round", "倒圆", "圆角"],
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
        title: "倒角",
        description: "将选中的棱边切出斜角边缘。",
        category: "建模",
        ribbonPath: "建模 › 打孔与修饰",
        keywords: ["chamfer", "bevel", "斜角", "倒角"],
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
        title: "抽壳",
        description: "将实体掏空为固定壁厚的薄壁外壳。",
        category: "建模",
        ribbonPath: "建模 › 打孔与修饰",
        keywords: ["shell", "thin", "hollow", "抽壳"],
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
        title: "拔模",
        description: "为侧面添加脱模斜度，便于铸造或注塑脱模。",
        category: "建模",
        ribbonPath: "建模 › 打孔与修饰",
        keywords: ["draft", "taper", "mold", "拔模"],
        icon: "draft",
        isActive: (ctx) => ctx.activeDashboardKind === "draft",
        execute: () => onOpenFeatureDashboard("draft", { graph: graphIr }),
      },
      {
        id: "model.pattern",
        title: "阵列",
        description: "按直线或圆周批量复制特征或零件。",
        category: "建模",
        ribbonPath: "建模 › 阵列与编辑",
        keywords: ["pattern", "array", "polar", "linear", "阵列"],
        icon: "pattern",
        isActive: (ctx) => ctx.activeDashboardKind === "pattern",
        execute: () => onOpenFeatureDashboard("pattern"),
      },
      {
        id: "model.mirror",
        title: "镜像",
        description: "沿基准平面生成对称的几何特征。",
        category: "建模",
        ribbonPath: "建模 › 阵列与编辑",
        keywords: ["mirror", "symmetry", "镜像"],
        icon: "mirror",
        isActive: (ctx) => ctx.activeDashboardKind === "mirror",
        execute: () => onOpenFeatureDashboard("mirror", { graph: graphIr }),
      },
      {
        id: "model.boolean",
        title: "布尔运算",
        description: "将多个实体进行合并、切除或取交集。",
        category: "建模",
        ribbonPath: "建模 › 阵列与编辑",
        keywords: ["boolean", "union", "subtract", "intersect", "布尔"],
        icon: "booleanOp",
        isActive: (ctx) => ctx.activeDashboardKind === "boolean",
        execute: () => onOpenFeatureDashboard("boolean"),
      },
      {
        id: "model.directEdit",
        title: "调整面（推拉 / 移动）",
        description: "直接推拉、移动或删除修补选中的实体表面。",
        category: "建模",
        ribbonPath: "建模 › 阵列与编辑",
        keywords: ["direct", "synchronous", "offset", "move", "同步建模", "偏移面", "调整面"],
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
        title: "草图：添加矩形",
        category: "草图",
        ribbonPath: "草图绘制 › 绘制图形",
        icon: "boxPrimitive",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("rect"),
      },
      {
        id: "sketch.addCircle",
        title: "草图：添加圆",
        category: "草图",
        ribbonPath: "草图绘制 › 绘制图形",
        icon: "measureCircle",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("circle"),
      },
      {
        id: "sketch.addLine",
        title: "草图：添加直线",
        category: "草图",
        ribbonPath: "草图绘制 › 绘制图形",
        icon: "wireframe",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("line"),
      },
      {
        id: "sketch.addArc",
        title: "草图：添加圆弧",
        category: "草图",
        ribbonPath: "草图绘制 › 绘制图形",
        icon: "fillet",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("arc"),
      },
      {
        id: "sketch.constrainHorizontal",
        title: "草图：水平 / 竖直约束",
        category: "草图",
        ribbonPath: "草图绘制 › 添加约束",
        icon: "flip",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("constrain_hv"),
      },
      {
        id: "sketch.constrainDimension",
        title: "草图：添加尺寸约束",
        category: "草图",
        ribbonPath: "草图绘制 › 添加约束",
        icon: "measureFace",
        when: (ctx) => Boolean(ctx.sketchActive),
        execute: () => onSketchQuickAdd("constrain_dim"),
      },
      {
        id: "dashboard.confirm",
        title: "确认并提交当前特征仪表板",
        category: "建模",
        icon: "check",
        when: (ctx) => Boolean(ctx.activeDashboardKind) && !dashboardValidationError,
        disabledReason: () => dashboardValidationError ?? "没有正在编辑的特征",
        execute: onConfirmFeatureDashboard,
      },
      {
        id: "dashboard.cancel",
        title: "取消当前特征仪表板",
        category: "建模",
        icon: "close",
        when: (ctx) => Boolean(ctx.activeDashboardKind),
        execute: onCancelFeatureDashboard,
      },

      // 装配 / 分析 / 标注
      {
        id: "assembly.addMate",
        title: "添加装配配合",
        description: "定义两个零件之间的对齐、贴合或同轴关系。",
        category: "装配",
        ribbonPath: "装配 › 零件装配",
        keywords: ["mate", "assembly", "coincident", "concentric", "配合"],
        icon: "mate",
        isActive: (ctx) => ctx.activeDashboardKind === "mate",
        execute: () => onOpenFeatureDashboard("mate"),
      },
      {
        id: "annotate.tagTopology",
        title: "标记关键面 / 边",
        description: "为配合面或关键孔壁添加名称标记，方便后续检查与识别。",
        category: "标注",
        ribbonPath: "出图 › 标注与 3D 交付",
        keywords: ["tag", "pmi", "semantic", "annotation", "打标", "标注", "标记"],
        icon: "tag",
        isActive: (ctx) => ctx.activeDashboardKind === "tag_topology",
        execute: () => onOpenFeatureDashboard("tag_topology"),
      },
      {
        id: "analysis.verify",
        title: "运行模型质量检查",
        description: "检查尺寸单位、模型是否闭合以及加工可行性。",
        category: "分析",
        ribbonPath: "检查 › 质量检查",
        keywords: ["verify", "验证", "门禁", "检查"],
        icon: "shieldCheck",
        when: (ctx) => !ctx.hasPreview,
        disabledReason: () => "请先确认或放弃当前的 AI 预览修改",
        execute: onQuickVerify,
      },
      {
        id: "analysis.addAssertion",
        title: "添加设计检查规则",
        description: "设置最小壁厚或体积范围等自动检查条件。",
        category: "分析",
        ribbonPath: "检查 › 质量检查",
        keywords: ["assert", "gate", "dfm", "wall", "断言", "门禁", "规则"],
        icon: "assertGate",
        isActive: (ctx) => ctx.activeDashboardKind === "design_assertion",
        execute: () => onOpenFeatureDashboard("design_assertion"),
      },

      // 检查与测量
      {
        id: "inspect.measureCircle",
        title: "测量圆心距",
        category: "分析",
        ribbonPath: "检查 › 尺寸测量",
        keywords: ["measure", "circle", "center", "距离"],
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
        title: "测量面间距",
        category: "分析",
        ribbonPath: "检查 › 尺寸测量",
        keywords: ["measure", "face", "plane", "距离"],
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
        title: "清除当前测量",
        category: "分析",
        ribbonPath: "检查 › 尺寸测量",
        keywords: ["clear", "ruler"],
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
        title: "鼠标习惯：NX / Creo 标准",
        description: "中键旋转 · Shift+中键平移 · 左键点选/框选",
        category: "设置",
        ribbonPath: "文件 › 设置 › 鼠标与操控",
        keywords: ["nx", "creo", "mouse", "navigation", "导航"],
        icon: "mouse",
        isActive: (ctx) => ctx.navigationPreset === "nx-creo",
        execute: () => {
          setNavigationPreset("nx-creo");
          notify({ level: "info", title: "已切换为 NX / Creo 鼠标习惯", detail: "中键旋转 · Shift+中键平移 · 左键点选/框选", source: "操控" });
        },
      },
      {
        id: "nav.preset.solidworks",
        title: "鼠标习惯：SolidWorks",
        description: "中键旋转 · Ctrl+中键平移 · 左键点选/框选",
        category: "设置",
        ribbonPath: "文件 › 设置 › 鼠标与操控",
        keywords: ["solidworks", "sw", "mouse", "navigation"],
        icon: "mouse",
        isActive: (ctx) => ctx.navigationPreset === "solidworks",
        execute: () => {
          setNavigationPreset("solidworks");
          notify({ level: "info", title: "已切换为 SolidWorks 鼠标习惯", detail: "中键旋转 · Ctrl+中键平移 · 左键点选/框选", source: "操控" });
        },
      },
      {
        id: "nav.preset.web",
        title: "鼠标习惯：触控板 / 简易鼠标",
        description: "左键拖动旋转 · Shift+左键或中键平移 · Alt+左键框选",
        category: "设置",
        ribbonPath: "文件 › 设置 › 鼠标与操控",
        keywords: ["web", "trackpad", "touchpad", "触控板"],
        icon: "mouse",
        isActive: (ctx) => ctx.navigationPreset === "web-trackpad",
        execute: () => {
          setNavigationPreset("web-trackpad");
          notify({ level: "info", title: "已切换为触控板 / 简易鼠标模式", detail: "左键拖动旋转 · 中键/Shift 平移 · Alt+左键框选", source: "操控" });
        },
      },

      // 视图
      {
        id: "view.mode3d",
        title: "三维模型视图",
        category: "视图",
        ribbonPath: "视图 › 画面与显示",
        keywords: ["3d", "viewport"],
        icon: "view3d",
        shortcut: "V",
        scope: "viewport",
        isActive: (ctx) => ctx.viewportTab === "3d",
        execute: () => setViewportTab("3d"),
      },
      {
        id: "view.modeDrawing",
        title: "2D 工程图视图",
        category: "视图",
        ribbonPath: "出图 › 2D 工程图",
        keywords: ["2d", "drawing", "svg"],
        icon: "drawing2d",
        shortcut: "Shift+V",
        scope: "viewport",
        isActive: (ctx) => ctx.viewportTab === "drawing",
        execute: () => setViewportTab("drawing"),
      },
      {
        id: "view.preset.iso",
        title: "等轴测视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["iso", "isometric"],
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
        title: "俯视视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["top"],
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
        title: "主视视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["front"],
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
        title: "右视视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["right"],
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
        title: "左视视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["left"],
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
        title: "后视视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["back"],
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
        title: "仰视视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["bottom"],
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
        title: "后等轴测视角",
        category: "视图",
        ribbonPath: "视图 › 标准相机视角",
        keywords: ["iso", "back", "rear", "后等轴测"],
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
        title: "放大视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["zoom", "in", "放大"],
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
        title: "缩小视角",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["zoom", "out", "缩小"],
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
        title: "视角左转 90°",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["rotate", "left", "turn", "左转"],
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
        title: "视角右转 90°",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["rotate", "right", "turn", "右转"],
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
        title: "适应窗口 (Zoom to Fit)",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["fit", "zoom", "center", "适配", "居中"],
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
        title: "正视于选中面 (Normal To)",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["normal", "align", "f8", "正视"],
        icon: "normalTo",
        shortcut: "F8",
        scope: "viewport",
        when: (ctx) => ctx.selectionKind === "face",
        disabledReason: () => "请先在 3D 视口中选择一个平面",
        execute: () => {
          setViewportTab("3d");
          viewportRef.current?.normalToSelection();
        },
      },
      {
        id: "display.cycleStyle",
        title: "切换带边着色 / 半透明透视",
        category: "视图",
        ribbonPath: "径向手势 › 右",
        keywords: ["cycle", "translucent", "shaded", "透视"],
        icon: "translucent",
        execute: handleCycleVisualStyle,
      },
      {
        id: "display.style.shadedEdges",
        title: "显示模式：带边线上色",
        category: "视图",
        ribbonPath: "视图 › 画面与显示",
        keywords: ["shaded", "edges", "style", "带边"],
        icon: "cube",
        isActive: (ctx) => ctx.visualStyle === "shaded-edges",
        execute: () => handleChangeVisualStyle("shaded-edges"),
      },
      {
        id: "display.style.shaded",
        title: "显示模式：无边线上色",
        category: "视图",
        ribbonPath: "视图 › 画面与显示",
        keywords: ["shaded", "smooth", "纯着色"],
        icon: "shaded",
        isActive: (ctx) => ctx.visualStyle === "shaded",
        execute: () => handleChangeVisualStyle("shaded"),
      },
      {
        id: "display.style.translucent",
        title: "显示模式：半透明透视",
        category: "视图",
        ribbonPath: "视图 › 画面与显示",
        keywords: ["translucent", "xray", "ghosted", "半透明"],
        icon: "translucent",
        isActive: (ctx) => ctx.visualStyle === "translucent",
        execute: () => handleChangeVisualStyle("translucent"),
      },
      {
        id: "display.style.wireframe",
        title: "显示模式：纯线框",
        category: "视图",
        ribbonPath: "视图 › 画面与显示",
        keywords: ["wireframe", "lines", "线框"],
        icon: "wireframe",
        isActive: (ctx) => ctx.visualStyle === "wireframe",
        execute: () => handleChangeVisualStyle("wireframe"),
      },
      {
        id: "display.style.hlr",
        title: "显示模式：隐藏线消除 (HLR)",
        category: "视图",
        ribbonPath: "视图 › 画面与显示",
        keywords: ["hlr", "technical", "线稿", "隐藏线"],
        icon: "drawing2d",
        isActive: (ctx) => ctx.visualStyle === "hlr",
        execute: () => handleChangeVisualStyle("hlr"),
      },
      {
        id: "display.toggleProjection",
        title: "切换正交 / 透视投影",
        category: "视图",
        ribbonPath: "视图 › 视角控制",
        keywords: ["projection", "ortho", "perspective", "投影", "正交", "透视"],
        icon: "perspective",
        shortcut: "P",
        scope: "viewport",
        isActive: (ctx) => ctx.projection === "perspective",
        execute: handleToggleProjection,
      },
      {
        id: "display.projection.ortho",
        title: "切换为正交投影",
        category: "视图",
        keywords: ["ortho", "正交"],
        icon: "orthographic",
        isActive: (ctx) => ctx.projection === "orthographic",
        execute: () => {
          setViewportTab("3d");
          setDisplayState((prev) => setProjectionMode(prev, "orthographic"));
        },
      },
      {
        id: "display.projection.perspective",
        title: "切换为透视投影",
        category: "视图",
        keywords: ["perspective", "persp", "透视"],
        icon: "perspective",
        isActive: (ctx) => ctx.projection === "perspective",
        execute: () => {
          setViewportTab("3d");
          setDisplayState((prev) => setProjectionMode(prev, "perspective"));
        },
      },
      {
        id: "display.hideSelected",
        title: "隐藏选中对象",
        category: "视图",
        ribbonPath: "视图 › 画面与显示",
        keywords: ["hide", "visibility", "隐藏"],
        icon: "eyeOff",
        shortcut: "Ctrl+B",
        scope: "viewport",
        when: (ctx) => ctx.hasSelection || selectedComponentId !== null,
        disabledReason: () => "请先选择要隐藏的组件或面",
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
        title: "切换选中对象半透明",
        category: "视图",
        ribbonPath: "装配 › 装配查看",
        keywords: ["translucent", "transparent", "opacity", "半透明"],
        icon: "translucent",
        shortcut: "T",
        scope: "viewport",
        when: (ctx) => ctx.hasSelection || selectedComponentId !== null,
        disabledReason: () => "请先选择要调整透明度的组件或面",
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
        title: "孤立选中对象",
        category: "视图",
        ribbonPath: "装配 › 装配查看",
        keywords: ["isolate", "solo", "孤立"],
        icon: "isolate",
        shortcut: "I",
        scope: "viewport",
        when: (ctx) => ctx.hasSelection || selectedComponentId !== null || Boolean(ctx.isIsolated),
        disabledReason: () => "请先选择要孤立显示的组件或面",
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
        title: "显示全部对象",
        category: "视图",
        ribbonPath: "装配 › 装配查看",
        keywords: ["show", "unhide", "all", "显示全部"],
        icon: "eye",
        shortcut: "Ctrl+Shift+B",
        scope: "viewport",
        execute: handleShowAllEntities,
      },
      {
        id: "display.clearOverrides",
        title: "清除全部局部显示覆写",
        category: "视图",
        keywords: ["reset", "clear", "overrides", "恢复显示"],
        icon: "refresh",
        execute: handleClearAllOverrides,
      },
      {
        id: "view.toggleKeepInBox",
        title: "显示 / 隐藏 Keep-In 包络盒",
        category: "视图",
        ribbonPath: "检查 › 剖切与属性",
        keywords: ["bbox", "box", "envelope", "包络"],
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
        title: "翻转剖切方向",
        category: "视图",
        keywords: ["section", "flip", "翻转剖切"],
        icon: "flip",
        when: (ctx) => ctx.sectionCutEnabled,
        execute: () => {
          setViewportTab("3d");
          setSectionCut((cut) => ({ ...cut, flip: !cut.flip }));
        },
      },
      {
        id: "view.toggleSectionCut",
        title: "开启 / 关闭实时剖切",
        category: "视图",
        ribbonPath: "检查 › 剖切与属性",
        keywords: ["section", "cut", "clip", "剖面"],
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
        title: "设置实时剖切参数",
        category: "视图",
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
        title: "切换装配爆炸视图",
        category: "装配",
        ribbonPath: "装配 › 装配查看",
        keywords: ["explode", "assembly", "爆炸"],
        icon: "explode",
        shortcut: "Shift+E",
        scope: "viewport",
        when: (ctx) => ctx.isAssembly,
        disabledReason: () => "仅多件装配体支持爆炸视图",
        isActive: (ctx) => ctx.explodeActive,
        execute: () => {
          setViewportTab("3d");
          setExplodeFactor((cur) => (cur > 0 ? 0 : 0.6));
        },
      },

      // AI 协作
      {
        id: "ai.inlinePrompt",
        title: "画面内 AI 快捷修改",
        description: "在画面上直接向 AI 描述要修改的位置和要求。",
        category: "AI",
        ribbonPath: "AI 助手 › AI 建模",
        keywords: ["ai", "point", "prompt", "inline", "内联", "快捷"],
        icon: "sparkles",
        shortcut: "Alt+A",
        scope: "global",
        execute: onOpenInlineAi,
      },
      {
        id: "ai.openGenerate",
        title: "AI 新建零件",
        category: "AI",
        ribbonPath: "AI 助手 › AI 建模",
        keywords: ["ai", "generate", "新建"],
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
        title: "AI 修改当前模型",
        category: "AI",
        ribbonPath: "AI 助手 › AI 建模",
        keywords: ["ai", "edit", "修改"],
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
        title: "让 AI 修改选中处",
        category: "AI",
        ribbonPath: "AI 助手 › 任务操作",
        keywords: ["ai", "selected", "face", "edge"],
        icon: "sparkles",
        when: (ctx) => ctx.hasSelection,
        execute: () => {
          setAiGenMode("edit");
          openRightDock("ai");
        },
      },
      {
        id: "ai.cancel",
        title: "停止 AI 生成",
        category: "AI",
        ribbonPath: "AI 助手 › 任务操作",
        icon: "close",
        when: (ctx) => ctx.aiGenerating,
        execute: handleCancelAi,
      },

      // 面板 & 角色布局
      {
        id: "panel.openModelTree",
        title: "打开模型导航器",
        category: "窗口",
        ribbonPath: "左侧资源栏 › 模型树",
        icon: "cube",
        shortcut: "Ctrl+1",
        scope: "global",
        execute: () => openLeftDock("model"),
      },
      {
        id: "panel.openSource",
        title: "打开 KCL 源码视图",
        category: "窗口",
        ribbonPath: "代码与工具 › 源码与参数",
        icon: "code",
        shortcut: "Ctrl+2",
        scope: "global",
        execute: () => openLeftDock("source"),
      },
      {
        id: "panel.openChecks",
        title: "打开 L0-L4 验证与契约",
        category: "窗口",
        ribbonPath: "检查 › 质量检查",
        icon: "shieldCheck",
        shortcut: "Ctrl+3",
        scope: "global",
        execute: () => openLeftDock("checks"),
      },
      {
        id: "panel.openProperties",
        title: "打开属性检查器与参数表",
        category: "窗口",
        ribbonPath: "检查 › 剖切与属性",
        icon: "properties",
        shortcut: "Ctrl+4",
        scope: "global",
        execute: () => openRightDock("properties"),
      },
      {
        id: "panel.openAssembly",
        title: "打开装配导航器与 BOM",
        category: "装配",
        ribbonPath: "装配 › 零件装配",
        icon: "assembly",
        when: (ctx) => Boolean(hasAssemblyView ?? ctx.isAssembly),
        disabledReason: () => "当前为单零件模型，载入装配体后可查看装配树",
        execute: () => openLeftDock("assembly"),
      },
      {
        id: "panel.openExport",
        title: "导出交付件…",
        category: "文件",
        ribbonPath: "文件 › 导出文件",
        icon: "export",
        execute: () => onOpenExportModal?.(),
      },
      {
        id: "layout.toggleLeft",
        title: "切换左侧资源导航栏",
        category: "窗口",
        ribbonPath: "视图 › 工作区",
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
        title: "切换 AI / 属性检查器抽屉",
        category: "窗口",
        ribbonPath: "视图 › 工作区",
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
        title: layoutPrefs.inspectorDockSide === "left" ? "恢复 AI / 属性至右侧" : "将 AI / 属性调至左侧",
        category: "窗口",
        ribbonPath: "文件 › 设置 › 界面与布局",
        keywords: ["dock", "left", "right", "ai", "properties", "左侧", "右侧", "停靠"],
        icon: layoutPrefs.inspectorDockSide === "left" ? "sidebarRight" : "sidebarLeft",
        scope: "global",
        isActive: (ctx) => ctx.inspectorDockSide === "left",
        execute: () => setLayoutPrefs((prev) => toggleInspectorLeftSide(prev)),
      },
      {
        id: "layout.swapDocks",
        title: "左右互换侧边面板",
        category: "窗口",
        ribbonPath: "文件 › 设置 › 界面与布局",
        keywords: ["swap", "dock", "left", "right", "互换", "对调"],
        icon: "flip",
        scope: "global",
        isActive: (ctx) => ctx.inspectorDockSide === "swap",
        execute: () => setLayoutPrefs((prev) => toggleSwapDocks(prev)),
      },
      {
        id: "layout.preset.standard",
        title: "工作角色：机械设计 (NX/Creo)",
        category: "窗口",
        ribbonPath: "视图 › 工作区",
        icon: "layout",
        execute: () => applyLayoutPreset("standard"),
      },
      {
        id: "layout.preset.code",
        title: "工作角色：代码协同 (KCL)",
        category: "窗口",
        ribbonPath: "视图 › 工作区",
        icon: "code",
        execute: () => applyLayoutPreset("code"),
      },
      {
        id: "layout.preset.ai",
        title: "工作角色：AI 创作 (Copilot)",
        category: "窗口",
        ribbonPath: "视图 › 工作区",
        icon: "sparkles",
        execute: () => applyLayoutPreset("ai"),
      },
      {
        id: "layout.toggleZen",
        title: "纯净视口模式 (Zen)",
        category: "窗口",
        ribbonPath: "视图 › 工作区",
        icon: "maximize",
        shortcut: "Ctrl+\\",
        scope: "global",
        isActive: (ctx) => ctx.zenMode,
        execute: () =>
          applyLayoutPreset(!layoutPrefs.leftOpen && !layoutPrefs.rightOpen ? "standard" : "zen"),
      },
      {
        id: "theme.toggle",
        title: layoutPrefs.theme === "dark" ? "切换到浅色蓝图主题" : "切换到深色工业主题",
        category: "设置",
        ribbonPath: "文件 › 设置 › 外观与字体",
        keywords: ["theme", "dark", "light", "主题"],
        icon: layoutPrefs.theme === "dark" ? "sun" : "moon",
        shortcut: "Ctrl+Shift+T",
        scope: "global",
        execute: () =>
          setLayoutPrefs((prev) => ({ ...prev, theme: prev.theme === "dark" ? "light" : "dark" })),
      },
      {
        id: "prefs.openSettings",
        title: "打开设置中心",
        description: "打开外观、鼠标习惯、面板布局、AI 与高级设置。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["settings", "preferences", "config", "设置", "偏好", "配置"],
        icon: "settings",
        shortcut: "Ctrl+,",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("appearance") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openAppearance",
        title: "外观与字体设置",
        description: "修改界面主题、字体、代码字体与全局文字显示大小。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["font", "size", "scale", "appearance", "theme", "字体", "字号", "外观", "主题"],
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
        title: "鼠标与操控习惯设置",
        description: "配置 3D 鼠标键位映射与默认几何连选意图。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["mouse", "navigation", "preset", "nx", "solidworks", "鼠标", "操控", "导航", "连选"],
        icon: "mouse",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("navigation") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openWorkspace",
        title: "界面与面板布局设置",
        description: "调整工作区角色预设、左右停靠位置与工具栏展开状态。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["layout", "dock", "workspace", "ribbon", "布局", "停靠", "工作区"],
        icon: "layout",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("workspace") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openAiSettings",
        title: "AI 模型与密钥配置",
        description: "配置大模型厂商、API Key、视觉审查与参考样本。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["ai", "model", "llm", "api", "key", "密钥", "模型", "配置", "设置"],
        icon: "sparkles",
        scope: "global",
        execute: () => (onOpenAiSettings ? onOpenAiSettings() : openRightDock("ai")),
      },
      {
        id: "prefs.openAdvanced",
        title: "高级与实验功能设置",
        description: "管理本机工具实时连接、SubD/TPMS 实验轨道与偏好重置。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["advanced", "experimental", "subd", "tpms", "live", "attach", "高级", "实验", "连接"],
        icon: "settings",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("advanced") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openAbout",
        title: "软件更新与关于",
        description: "查看当前运行环境、软件版本并检查桌面端自动更新。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["about", "update", "version", "更新", "版本", "关于"],
        icon: "info",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("about") : onOpenFileBackstage()),
      },
      {
        id: "prefs.openPrivacy",
        title: "隐私与诊断设置",
        description: "控制使用习惯统计、崩溃报告、离线/内网运行模式与诊断包导出。",
        category: "设置",
        ribbonPath: "文件 › 设置",
        keywords: ["privacy", "telemetry", "diagnostics", "logs", "airgapped", "隐私", "诊断", "遥测", "日志"],
        icon: "shieldCheck",
        scope: "global",
        execute: () => (onOpenSettings ? onOpenSettings("privacy") : onOpenFileBackstage()),
      },
      {
        id: "command.openPalette",
        title: "搜索命令与模型特征",
        category: "工具",
        ribbonPath: "标题栏 › 搜索",
        keywords: ["palette", "finder", "search", "命令", "搜索"],
        icon: "command",
        shortcut: "Ctrl+K",
        scope: "global",
        execute: () => setPaletteOpen(true),
      },
      {
        id: "help.quickstart",
        title: "新手快速上手向导…",
        description: "3 步配置鼠标习惯、内置 AI 副驾或外部 AI (MCP) 实时协同。",
        category: "帮助",
        ribbonPath: "文件 › 设置",
        keywords: ["quickstart", "guide", "beginner", "tutorial", "新手", "向导", "上手", "教程"],
        icon: "sparkles",
        scope: "global",
        execute: () => onOpenQuickStart?.(),
      },
      {
        id: "help.shortcuts",
        title: "快捷键与命令行指南",
        category: "帮助",
        ribbonPath: "文件 › 设置",
        keywords: ["help", "shortcut", "hotkey", "帮助", "快捷键"],
        icon: "keyboard",
        shortcut: "?",
        scope: "viewport",
        execute: () => setShortcutsOpen(true),
      },
      ...(experimentalEnabled
        ? [
            {
              id: "experimental.subd",
              title: "SubD",
              category: "建模" as const,
              keywords: ["subd", "subdivision", "实验"],
              icon: "cube" as const,
              scope: "viewport" as const,
              when: () => experimentalTracksEnabled(),
              execute: () => notify({ level: "info", title: "SubD 实验轨道已启用", source: "实验" }),
            },
            {
              id: "experimental.tpms",
              title: "TPMS",
              category: "建模" as const,
              keywords: ["tpms", "gyroid", "field", "实验"],
              icon: "cube" as const,
              scope: "viewport" as const,
              when: () => experimentalTracksEnabled(),
              execute: () => notify({ level: "info", title: "TPMS 实验轨道已启用", source: "实验" }),
            },
            {
              id: "experimental.gpuSlang",
              title: "GPU Slang",
              category: "建模" as const,
              keywords: ["gpu", "slang", "实验"],
              icon: "cube" as const,
              scope: "viewport" as const,
              when: () => experimentalTracksEnabled(),
              execute: () => notify({ level: "info", title: "GPU Slang 实验轨道已启用", source: "实验" }),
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
          notify({ level: "warning", title: `${cmd.title}暂不可用`, detail: reason, source: "命令" });
        }
        return;
      }
      void cmd.execute(args);
    },
    [commandContext, commandMap, notify, onCommandExecuted],
  );

  // Global keyboard shortcut dispatcher (scope-aware + secondary industrial aliases)
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.getModifierState("AltGraph")) return;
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
      const parsed = parseCommandLine(raw);
      if (parsed.kind === "empty") return;
      if (parsed.kind === "error") {
        notify({ level: "warning", title: "命令解析提示", detail: parsed.message, source: "命令行" });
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
    [buildActiveLlmConfig, executeCommand, handleAiGenerate, notify, openRightDock, selectedMaterial.id, setAiGenMode],
  );

  const contextMenuItems: readonly ContextMenuItem[] = useMemo(() => {
    const commandItem = (id: string, item: Omit<ContextMenuItem, "shortcut" | "onSelect">): ContextMenuItem => ({
      ...item,
      shortcut: commandMap.get(id)?.shortcut,
      onSelect: () => executeCommand(id, undefined, "context_menu"),
    });
    if (selectedTarget?.kind === "face") {
      return [
        commandItem("model.sketch", { id: "ctx-sketch", label: "在此面新建草图", icon: "sketch" }),
        commandItem("model.throughHole", { id: "ctx-hole", label: "在此面添加孔 / 标准孔…", icon: "throughHole" }),
        commandItem("model.shell", { id: "ctx-shell", label: "以此面为开口抽壳…", icon: "shell" }),
        commandItem("model.directEdit", { id: "ctx-direct", label: "同步偏移 / 移动此面…", icon: "directEdit" }),
        commandItem("view.normalTo", { id: "ctx-normal", label: "正视于此面 (Normal To)", icon: "normalTo", separatorBefore: true }),
        commandItem("display.hideSelected", { id: "ctx-hide", label: "隐藏选中对象", icon: "eyeOff" }),
        commandItem("display.toggleTranslucent", { id: "ctx-trans", label: "切换半透明", icon: "translucent" }),
        commandItem("display.isolate", { id: "ctx-isolate", label: "孤立选中对象", icon: "isolate" }),
        commandItem("annotate.tagTopology", { id: "ctx-tag", label: "添加语义拓扑标签…", icon: "tag", separatorBefore: true }),
        commandItem("inspect.measureFace", { id: "ctx-mface", label: "测量面间距", icon: "measureFace" }),
        commandItem("source.focusSelection", { id: "ctx-src", label: "定位 KCL 源码行", icon: "code" }),
        commandItem("ai.inlinePrompt", { id: "ctx-ai", label: "AI 内联修改此面…", icon: "sparkles" }),
        commandItem("selection.clear", { id: "ctx-clear", label: "清除选择", icon: "close", separatorBefore: true }),
      ];
    }
    if (selectedTarget?.kind === "edge") {
      return [
        commandItem("model.filletEdges", { id: "ctx-fillet", label: "边缘圆角…", icon: "fillet" }),
        commandItem("model.chamferEdges", { id: "ctx-chamfer", label: "边缘倒角…", icon: "chamfer" }),
        commandItem("display.isolate", { id: "ctx-isolate", label: "孤立选中对象", icon: "isolate", separatorBefore: true }),
        commandItem("inspect.measureCircle", { id: "ctx-mcircle", label: "测量圆心距", icon: "measureCircle", separatorBefore: true }),
        commandItem("source.focusSelection", { id: "ctx-src", label: "定位 KCL 源码行", icon: "code" }),
        commandItem("ai.inlinePrompt", { id: "ctx-ai", label: "AI 内联修改此边…", icon: "sparkles" }),
        commandItem("selection.clear", { id: "ctx-clear", label: "清除选择", icon: "close", separatorBefore: true }),
      ];
    }
    return [
      commandItem("view.fit", { id: "ctx-fit", label: "适应窗口 (Zoom to Fit)", icon: "fitView" }),
      commandItem("display.toggleProjection", { id: "ctx-proj", label: displayState.projection === "orthographic" ? "切换为透视投影" : "切换为正交投影", icon: "perspective" }),
      ...(hasActiveDisplayOverrides(displayState)
        ? [commandItem("display.showAll", { id: "ctx-showall", label: "显示全部对象", icon: "eye" })]
        : []),
      commandItem("view.preset.iso", { id: "ctx-iso", label: "等轴测视角", icon: "viewIso", separatorBefore: true }),
      commandItem("view.preset.top", { id: "ctx-top", label: "俯视视角", icon: "viewTop" }),
      commandItem("view.preset.front", { id: "ctx-front", label: "主视视角", icon: "viewFront" }),
      commandItem("view.preset.right", { id: "ctx-right", label: "右视视角", icon: "viewRight" }),
      commandItem("model.sketch", { id: "ctx-sketch", label: "新建 2D 草图", icon: "sketch", separatorBefore: true }),
      commandItem("view.toggleSectionCut", { id: "ctx-sec", label: "切换实时剖切", icon: "sectionCut" }),
      commandItem("ai.inlinePrompt", { id: "ctx-ai", label: "让 AI 修改模型…", icon: "sparkles", separatorBefore: true }),
      commandItem("command.openPalette", { id: "ctx-palette", label: "搜索命令或特征…", icon: "command" }),
    ];
  }, [commandMap, displayState, executeCommand, selectedTarget]);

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
