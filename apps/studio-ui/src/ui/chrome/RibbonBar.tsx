import { useEffect, useState, type ReactNode } from "react";
import {
  isCommandEnabled,
  type CommandContext,
  type CommandDefinition,
} from "../../core/commands/commandRegistry.ts";
import {
  type LayoutPreset,
  type ThemeMode,
} from "../../core/layout/layoutStore.ts";
import {
  loadWorkbenchUiPrefs,
  updateWorkbenchUiPrefs,
  type PersistedRibbonTab,
} from "../../core/layout/workbenchPrefsStore.ts";
import { WorkbenchTabPanel, WorkbenchTabs } from "../../components/WorkbenchTabs.tsx";
import { experimentalTracksEnabled } from "../../core/session/experimentalTracks.ts";
import type { CommandSource } from "../../core/observe/telemetryCollector.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { CustomTitleBar } from "./CustomTitleBar.tsx";
import type { LiveAttachControl } from "./SettingsModal.tsx";

export type RibbonTabId = PersistedRibbonTab | "sketch" | "drawing";

export interface RibbonTabMeta {
  readonly id: RibbonTabId;
  readonly label: string;
  readonly contextual?: "sketch" | "drawing";
}

export const RIBBON_TABS: readonly RibbonTabMeta[] = [
  { id: "model", label: "建模" },
  { id: "assembly", label: "装配" },
  { id: "analysis", label: "检查" },
  { id: "annotate", label: "出图" },
  { id: "view", label: "视图" },
  { id: "tools", label: "代码与工具" },
  { id: "ai", label: "AI 助手" },
] as const;

export interface RibbonBarProps {
  readonly commandMap: ReadonlyMap<string, CommandDefinition>;
  readonly context: CommandContext;
  readonly onExecute: (commandId: string, source?: CommandSource) => void;
  readonly onOpenFileBackstage: () => void;
  readonly fileMenuOpen?: boolean;
  readonly hasAppUpdate?: boolean;
  readonly liveAttachControl?: LiveAttachControl;
  readonly experimentalEnabled?: boolean;
  readonly ribbonExpanded?: boolean;
  readonly onToggleRibbonExpanded?: () => void;
  readonly documentName: string;
  readonly partName: string;
  readonly documentKind?: "part" | "assembly";
  readonly activeBranch: string;
  readonly compiling: boolean;
  readonly hasError: boolean;
  readonly runtimeBadge?: string;
  readonly runtimeTone?: "host" | "demo" | "native";
  readonly theme: ThemeMode;
  readonly activeRole: LayoutPreset;
  readonly onApplyPreset: (preset: LayoutPreset) => void;
  readonly sketchActive?: boolean;
  readonly drawingActive?: boolean;
}

interface RibbonCommandButtonProps {
  readonly commandId: string;
  readonly label: string;
  readonly icon: CadIconName;
  readonly size?: "large" | "compact";
  readonly variant?: "default" | "primary" | "ai" | "sketch";
  readonly commandMap: ReadonlyMap<string, CommandDefinition>;
  readonly context: CommandContext;
  readonly onExecute: (commandId: string, source?: CommandSource) => void;
}

function RibbonCommandButton({
  commandId,
  label,
  icon,
  size = "large",
  variant = "default",
  commandMap,
  context,
  onExecute,
}: RibbonCommandButtonProps) {
  const cmd = commandMap.get(commandId);
  const enabled = cmd ? isCommandEnabled(cmd, context) : true;
  const active = cmd?.isActive?.(context) ?? false;
  const shortcut = cmd?.shortcut;
  const desc = cmd?.description ? ` · ${cmd.description}` : "";
  const tooltip = cmd
    ? `${cmd.title}${shortcut ? ` (${shortcut})` : ""}${!enabled && cmd.disabledReason ? ` · ${cmd.disabledReason(context)}` : desc}`
    : label;
  const ariaKeyShortcuts = shortcut ? shortcut.replace(/\bCtrl\b/gi, "Control") : undefined;

  const variantClass =
    variant === "ai"
      ? " ribbon-btn-ai"
      : variant === "primary"
        ? " ribbon-btn-primary"
        : variant === "sketch"
          ? " ribbon-btn-sketch"
          : "";

  return (
    <button
      type="button"
      className={`ribbon-btn ribbon-btn-${size}${variantClass}${active ? " is-active" : ""}`}
      disabled={!enabled}
      aria-pressed={cmd?.isActive ? active : undefined}
      aria-keyshortcuts={ariaKeyShortcuts}
      title={tooltip}
      onClick={() => onExecute(commandId, "ribbon")}
    >
      <CadIcon name={icon} size={size === "large" ? 18 : 14} />
      <span className="ribbon-btn-label">{label}</span>
    </button>
  );
}

function RibbonGroup({
  label,
  children,
}: {
  readonly label: string;
  readonly children: ReactNode;
}) {
  return (
    <section className="ribbon-group" role="group" aria-label={label}>
      <div className="ribbon-group-body">{children}</div>
      <span className="ribbon-group-title" aria-hidden="true">
        {label}
      </span>
    </section>
  );
}

function RibbonStack({ children }: { readonly children: ReactNode }) {
  return <div className="ribbon-stack">{children}</div>;
}

export function RibbonBar({
  commandMap,
  context,
  onExecute,
  onOpenFileBackstage,
  fileMenuOpen = false,
  hasAppUpdate = false,
  liveAttachControl,
  experimentalEnabled,
  ribbonExpanded: controlledExpanded,
  onToggleRibbonExpanded,
  documentName,
  partName,
  documentKind = "part",
  activeBranch,
  compiling,
  hasError,
  theme,
  activeRole,
  onApplyPreset,
  sketchActive = false,
  drawingActive = false,
}: RibbonBarProps) {
  const [storedTab, setStoredTab] = useState<PersistedRibbonTab>(() => loadWorkbenchUiPrefs().ribbonTab);
  const [contextualTab, setContextualTab] = useState<"sketch" | "drawing" | null>(null);
  const [localExpanded, setLocalExpanded] = useState(() => loadWorkbenchUiPrefs().ribbonExpanded);
  const expanded = controlledExpanded ?? localExpanded;
  const showExperimental = experimentalEnabled ?? experimentalTracksEnabled();

  useEffect(() => {
    if (sketchActive) {
      setContextualTab("sketch");
      if (controlledExpanded === undefined) setLocalExpanded(true);
    } else if (drawingActive) {
      setContextualTab("drawing");
      if (controlledExpanded === undefined) setLocalExpanded(true);
    } else {
      setContextualTab(null);
    }
  }, [controlledExpanded, sketchActive, drawingActive]);

  const visibleTabs: readonly RibbonTabMeta[] = [
    ...RIBBON_TABS,
    ...(sketchActive ? [{ id: "sketch" as const, label: "草图绘制", contextual: "sketch" as const }] : []),
    ...(drawingActive ? [{ id: "drawing" as const, label: "2D 工程图", contextual: "drawing" as const }] : []),
  ];

  const activeTab: RibbonTabId = contextualTab ?? storedTab;

  const ensureExpanded = () => {
    if (controlledExpanded !== undefined) {
      if (!controlledExpanded) onToggleRibbonExpanded?.();
    } else {
      setLocalExpanded(true);
    }
  };

  const selectRibbonTab = (tab: RibbonTabId) => {
    if (tab === "sketch" || tab === "drawing") {
      setContextualTab(tab);
      ensureExpanded();
      return;
    }
    setContextualTab(null);
    setStoredTab(tab);
    ensureExpanded();
    updateWorkbenchUiPrefs({ ribbonTab: tab, ribbonExpanded: true });
  };

  const toggleExpanded = () => {
    if (controlledExpanded !== undefined) {
      onToggleRibbonExpanded?.();
      return;
    }
    setLocalExpanded((prev) => {
      const next = !prev;
      updateWorkbenchUiPrefs({ ribbonExpanded: next });
      return next;
    });
  };

  const btn = (
    commandId: string,
    label: string,
    icon: CadIconName,
    options?: { readonly size?: "large" | "compact"; readonly variant?: "default" | "primary" | "ai" | "sketch" },
  ) => (
    <RibbonCommandButton
      commandId={commandId}
      label={label}
      icon={icon}
      size={options?.size}
      variant={options?.variant}
      commandMap={commandMap}
      context={context}
      onExecute={onExecute}
    />
  );

  return (
    <header className="studio-ribbon" role="banner">
      <CustomTitleBar
        commandMap={commandMap}
        context={context}
        onExecute={onExecute}
        hasAppUpdate={hasAppUpdate}
        liveAttachControl={liveAttachControl}
        documentName={documentName}
        partName={partName}
        documentKind={documentKind}
        activeBranch={activeBranch}
        compiling={compiling}
        hasError={hasError}
        theme={theme}
        activeRole={activeRole}
        onApplyPreset={onApplyPreset}
      />

      <div
        className="ribbon-tab-row"
        onDoubleClick={(event) => {
          const target = event.target;
          if (
            target === event.currentTarget ||
            (target instanceof Element && target.closest(".ribbon-tab") !== null)
          ) {
            toggleExpanded();
          }
        }}
      >
        <div className="ribbon-tab-nav">
          <button
            type="button"
            className={`ribbon-file-btn${fileMenuOpen ? " is-open" : ""}`}
            aria-haspopup="dialog"
            aria-expanded={fileMenuOpen}
            title="打开文件菜单（新建、打开、保存、导出与偏好设置）"
            onClick={onOpenFileBackstage}
          >
            <CadIcon name="fileMenu" size={13} />
            <span>文件</span>
          </button>

          <WorkbenchTabs
            prefix="ribbon"
            label="功能区标签页"
            tabs={visibleTabs}
            active={activeTab}
            onSelect={selectRibbonTab}
            className="ribbon-tabs"
            tabClassName={(tab, active) =>
              `ribbon-tab${active && expanded ? " is-active" : ""}${tab.id === "ai" ? " is-ai" : ""}${tab.contextual === "sketch" ? " is-contextual-sketch" : ""}${tab.contextual === "drawing" ? " is-contextual-drawing" : ""}`
            }
          />
        </div>

        <button
          type="button"
          className={`icon-ghost-btn ribbon-collapse-btn${expanded ? "" : " is-collapsed"}`}
          aria-controls="studio-ribbon-strip"
          aria-expanded={expanded}
          title={expanded ? "收起工具栏" : "展开工具栏"}
          aria-label={expanded ? "收起功能区" : "展开功能区"}
          onClick={toggleExpanded}
        >
          <CadIcon name="chevronDown" size={14} />
        </button>
      </div>

      <div
        id="studio-ribbon-strip" className="ribbon-command-bar" hidden={!expanded}
        data-dense-tab={activeTab === "view" ? "true" : undefined}
      >
        {/* 1. 建模 (Model) */}
        <WorkbenchTabPanel prefix="ribbon" id="model" active={activeTab === "model"} className="ribbon-panel">
          <RibbonGroup label="草图与基准">
            {btn("model.sketch", "新建草图", "sketch", { variant: "primary" })}
            <RibbonStack>
              {btn("model.sketch.xy", "XY 平面", "datumPlane", { size: "compact" })}
              {btn("model.sketch.xz", "XZ 平面", "datumPlane", { size: "compact" })}
            </RibbonStack>
            {btn("model.importProfileImage", "导入截面", "assetImport")}
          </RibbonGroup>

          <RibbonGroup label="基础造型">
            {btn("model.extrude", "拉伸", "extrude")}
            {btn("model.revolve", "旋转", "revolve")}
            <RibbonStack>
              {btn("model.sweep", "扫掠", "sweep", { size: "compact" })}
              {btn("model.loft", "放样", "loft", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("model.primitiveBox", "长方体", "boxPrimitive", { size: "compact" })}
              {btn("model.primitiveCylinder", "圆柱体", "cylinderPrimitive", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>

          <RibbonGroup label="基准与位置">
            <RibbonStack>
              {btn("model.datumPoint", "基准点", "datumPoint", { size: "compact" })}
              {btn("model.datumFrame", "基准坐标系", "datumFrame", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("model.datumPlane", "参考面", "datumPlane", { size: "compact" })}
              {btn("model.curve3d", "3D 曲线", "sweep", { size: "compact" })}
            </RibbonStack>
            {btn("model.transformSolid", "移动实体", "transformSolid")}
          </RibbonGroup>

          <RibbonGroup label="打孔与修饰">
            {btn("model.throughHole", "通孔 / 标准孔", "throughHole")}
            {btn("model.counterboreHole", "沉头孔", "counterbore")}
            {btn("model.filletEdges", "圆角", "fillet")}
            {btn("model.chamferEdges", "倒角", "chamfer")}
            <RibbonStack>
              {btn("model.shell", "抽壳", "shell", { size: "compact" })}
              {btn("model.draft", "拔模", "draft", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>

          <RibbonGroup label="阵列与编辑">
            {btn("model.pattern", "阵列", "pattern")}
            <RibbonStack>
              {btn("model.mirror", "镜像", "mirror", { size: "compact" })}
              {btn("model.boolean", "布尔运算", "booleanOp", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("model.directEdit", "调整面", "directEdit", { size: "compact" })}
              {btn("model.regenerate", "重新生成", "refresh", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>

          {showExperimental ? (
            <RibbonGroup label="实验功能">
              {btn("experimental.subd", "SubD", "cube")}
              {btn("experimental.tpms", "TPMS", "cube")}
              {btn("experimental.gpuSlang", "GPU Slang", "cube")}
            </RibbonGroup>
          ) : null}
        </WorkbenchTabPanel>

        {/* 2. 装配 (Assembly) */}
        <WorkbenchTabPanel prefix="ribbon" id="assembly" active={activeTab === "assembly"} className="ribbon-panel">
          <RibbonGroup label="零件装配">
            {btn("file.importAsset", "导入 3D 模型", "assetImport", { variant: "primary" })}
            {btn("panel.openAssembly", "装配结构", "assembly")}
            {btn("assembly.addMate", "添加配合", "mate")}
          </RibbonGroup>
          <RibbonGroup label="装配查看">
            {btn("view.toggleExplode", "爆炸视图", "explode")}
            <RibbonStack>
              {btn("display.isolate", "仅看选中", "isolate", { size: "compact" })}
              {btn("display.toggleTranslucent", "半透明", "translucent", { size: "compact" })}
            </RibbonStack>
            {btn("display.showAll", "显示全部", "eye")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 3. 检查 (Analysis) */}
        <WorkbenchTabPanel prefix="ribbon" id="analysis" active={activeTab === "analysis"} className="ribbon-panel">
          <RibbonGroup label="尺寸测量">
            {btn("inspect.measureCircle", "圆心距", "measureCircle")}
            {btn("inspect.measureFace", "面间距", "measureFace")}
            {btn("inspect.clearMeasurement", "清除测量", "trash")}
          </RibbonGroup>
          <RibbonGroup label="质量检查">
            {btn("analysis.verify", "运行检查", "shieldCheck", { variant: "primary" })}
            {btn("analysis.addAssertion", "添加规则", "assertGate")}
            {btn("panel.openChecks", "问题列表", "shieldCheck")}
          </RibbonGroup>
          <RibbonGroup label="剖切与属性">
            {btn("view.toggleSectionCut", "剖切查看", "sectionCut")}
            {btn("view.toggleKeepInBox", "空间范围盒", "boundingBox")}
            {btn("panel.openProperties", "重量与属性", "properties")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 4. 出图 (Annotate & Drawing) */}
        <WorkbenchTabPanel prefix="ribbon" id="annotate" active={activeTab === "annotate"} className="ribbon-panel">
          <RibbonGroup label="2D 工程图">
            {btn("view.modeDrawing", "进入 2D 出图", "drawing2d", { variant: "primary" })}
            <RibbonStack>
              {btn("export.drawing", "导出工程图 SVG", "drawing2d", { size: "compact" })}
              {btn("export.dxf", "导出切割 DXF", "export", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
          <RibbonGroup label="标注与 3D 交付">
            {btn("annotate.tagTopology", "标记关键面", "tag")}
            {btn("export.step", "导出 3D STEP", "export")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 5. 视图 (View) */}
        <WorkbenchTabPanel prefix="ribbon" id="view" active={activeTab === "view"} className="ribbon-panel is-dense-tab">
          <RibbonGroup label="视角控制">
            <RibbonStack>
              {btn("view.preset.iso", "等轴测", "viewIso", { size: "compact" })}
              {btn("display.toggleProjection", context.projection === "perspective" ? "透视投影" : "正交投影", context.projection === "perspective" ? "perspective" : "orthographic", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.preset.front", "主视", "viewFront", { size: "compact" })}
              {btn("view.preset.back", "后视", "viewFront", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.preset.top", "俯视", "viewTop", { size: "compact" })}
              {btn("view.preset.bottom", "仰视", "viewTop", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.preset.right", "右视", "viewRight", { size: "compact" })}
              {btn("view.preset.left", "左视", "viewRight", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.fit", "居中适配", "fitView", { size: "compact" })}
              {btn("view.normalTo", "正视此面", "normalTo", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.zoomIn", "放大", "zoomIn", { size: "compact" })}
              {btn("view.zoomOut", "缩小", "zoomOut", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.rotateLeft", "左转90°", "rotateLeft", { size: "compact" })}
              {btn("view.rotateRight", "右转90°", "rotateRight", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
          <RibbonGroup label="画面与显示">
            <RibbonStack>
              {btn("display.style.shadedEdges", "带边着色", "cube", { size: "compact" })}
              {btn("display.style.shaded", "纯着色", "shaded", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("display.style.translucent", "半透明", "translucent", { size: "compact" })}
              {btn("display.style.wireframe", "线框", "wireframe", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("display.style.hlr", "工程线稿", "drawing2d", { size: "compact" })}
              {btn("view.toggleKeepInBox", "范围盒", "boundingBox", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.toggleSectionCut", "剖切", "sectionCut", { size: "compact" })}
              {btn("view.toggleExplode", "爆炸视图", "explode", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("display.hideSelected", "隐藏选中", "eyeOff", { size: "compact" })}
              {btn("display.showAll", "显示全部", "eye", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.mode3d", "三维视图", "view3d", { size: "compact" })}
              {btn("view.modeDrawing", "2D 工程图", "drawing2d", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
          <RibbonGroup label="工作区">
            <RibbonStack>
              {btn("layout.preset.standard", "标准建模", "layout", { size: "compact" })}
              {btn("layout.preset.code", "代码编辑", "code", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("layout.preset.ai", "AI 辅助", "sparkles", { size: "compact" })}
              {btn("layout.toggleZen", "全屏看图", "maximize", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("layout.toggleLeft", "左侧栏", "sidebarLeft", { size: "compact" })}
              {btn("layout.toggleRight", "右侧栏", "sidebarRight", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 6. 代码与工具 (Tools) */}
        <WorkbenchTabPanel prefix="ribbon" id="tools" active={activeTab === "tools"} className="ribbon-panel">
          <RibbonGroup label="源码与参数">
            {btn("panel.openSource", "查看源码", "code", { variant: "primary" })}
            <RibbonStack>
              {btn("source.focusSelection", "定位代码", "code", { size: "compact" })}
              {btn("file.loadSource", "导入脚本", "assetImport", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("file.downloadSource", "下载源码", "export", { size: "compact" })}
              {btn("panel.openProperties", "参数列表", "properties", { size: "compact" })}
            </RibbonStack>
            {btn("panel.openChecks", "设计规则", "shieldCheck")}
          </RibbonGroup>
          <RibbonGroup label="快捷工具">
            {btn("command.openPalette", "搜索命令", "command")}
            {btn("prefs.openSettings", "设置中心", "settings")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 7. AI 助手 (AI Studio) */}
        <WorkbenchTabPanel prefix="ribbon" id="ai" active={activeTab === "ai"} className="ribbon-panel">
          <RibbonGroup label="AI 建模">
            {btn("ai.openGenerate", "AI 新建零件", "sparkles", { variant: "ai" })}
            {btn("ai.openEdit", "AI 修改当前", "sparkles", { variant: "ai" })}
            {btn("ai.inlinePrompt", "画面快捷修改", "sparkles")}
          </RibbonGroup>
          <RibbonGroup label="任务操作">
            {btn("ai.editSelected", "修改选中处", "sparkles")}
            {btn("ai.cancel", "停止生成", "close")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* Contextual Tab A: Sketch */}
        {sketchActive && (
          <WorkbenchTabPanel prefix="ribbon" id="sketch" active={activeTab === "sketch"} className="ribbon-panel">
            <RibbonGroup label="草图视角">
              {btn("view.normalTo", "正视草图面", "normalTo", { variant: "sketch" })}
            </RibbonGroup>
            <RibbonGroup label="绘制图形">
              {btn("sketch.addRect", "矩形", "boxPrimitive")}
              {btn("sketch.addCircle", "圆", "measureCircle")}
              <RibbonStack>
                {btn("sketch.addLine", "直线", "wireframe", { size: "compact" })}
                {btn("sketch.addArc", "圆弧", "fillet", { size: "compact" })}
              </RibbonStack>
            </RibbonGroup>
            <RibbonGroup label="添加约束">
              <RibbonStack>
                {btn("sketch.constrainHorizontal", "水平 / 竖直", "flip", { size: "compact" })}
                {btn("sketch.constrainDimension", "距离 / 直径", "measureFace", { size: "compact" })}
              </RibbonStack>
            </RibbonGroup>
            <RibbonGroup label="完成草图">
              {btn("dashboard.confirm", "完成草图", "check", { variant: "primary" })}
              {btn("dashboard.cancel", "取消", "close")}
            </RibbonGroup>
          </WorkbenchTabPanel>
        )}

        {/* Contextual Tab B: 2D Drawing */}
        {drawingActive && (
          <WorkbenchTabPanel prefix="ribbon" id="drawing" active={activeTab === "drawing"} className="ribbon-panel">
            <RibbonGroup label="返回视图">
              {btn("view.mode3d", "返回 3D 模型", "view3d", { variant: "primary" })}
            </RibbonGroup>
            <RibbonGroup label="导出图纸">
              {btn("export.drawing", "导出工程图 SVG", "drawing2d")}
              {btn("export.dxf", "导出切割 DXF", "export")}
            </RibbonGroup>
          </WorkbenchTabPanel>
        )}
      </div>
    </header>
  );
}
