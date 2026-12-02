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
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { experimentalTracksEnabled } from "../../core/session/experimentalTracks.ts";
import type { CommandSource } from "../../core/observe/telemetryCollector.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { CustomTitleBar } from "./CustomTitleBar.tsx";
import { getExportDisabledReason } from "./FileBackstage.tsx";
import type { LiveAttachControl } from "./SettingsModal.tsx";

export type RibbonTabId = PersistedRibbonTab | "sketch" | "drawing";

export interface RibbonTabMeta {
  readonly id: RibbonTabId;
  readonly label: string;
  readonly contextual?: "sketch" | "drawing";
}

const RIBBON_TABS = ["model", "assembly", "analysis", "annotate", "view", "tools", "ai"] as const satisfies readonly PersistedRibbonTab[];

type Translate = ReturnType<typeof useI18n>["t"];

function getRibbonDisabledReason(commandId: string, context: CommandContext, t: Translate): string | undefined {
  switch (commandId) {
    case "panel.openAssembly":
      return t("workbench.ribbon.disabled.assemblyTree");
    case "view.toggleExplode":
      return t("workbench.ribbon.disabled.multiPartAssembly");
    case "display.isolate":
      return t("workbench.ribbon.disabled.selectToIsolate");
    case "display.toggleTranslucent":
      return t("workbench.ribbon.disabled.selectToAdjustOpacity");
    case "display.hideSelected":
      return t("workbench.ribbon.disabled.selectToHide");
    case "analysis.verify":
      return t("workbench.ribbon.disabled.resolveAiPreview");
    case "view.normalTo":
      return t("workbench.ribbon.disabled.selectPlane");
    case "dashboard.confirm":
      return t(context.activeDashboardKind ? "workbench.ribbon.disabled.checkSketch" : "workbench.ribbon.disabled.noFeature");
    default:
      return getExportDisabledReason(commandId, context, t);
  }
}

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
  const { t, formatNumber } = useI18n();
  const cmd = commandMap.get(commandId);
  const enabled = cmd ? isCommandEnabled(cmd, context) : true;
  const active = cmd?.isActive?.(context) ?? false;
  const shortcut = cmd?.shortcut;
  const details = t(`workbench.ribbon.tooltip.${commandId}`, {
    shortcut: shortcut ? ` (${shortcut})` : "",
    ...(commandId === "view.rotateLeft" || commandId === "view.rotateRight" ? { angle: formatNumber(90) } : {}),
  });
  const reason = enabled ? undefined : getRibbonDisabledReason(commandId, context, t);
  const tooltip = reason ? `${details} · ${reason}` : details;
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
  const { t, formatNumber } = useI18n();
  const rightAngle = formatNumber(90);
  const perspective = context.projection === "perspective";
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
    ...RIBBON_TABS.map((id) => ({ id, label: t(`workbench.ribbon.tab.${id}`) })),
    ...(sketchActive ? [{ id: "sketch" as const, label: t("workbench.ribbon.tab.sketch"), contextual: "sketch" as const }] : []),
    ...(drawingActive ? [{ id: "drawing" as const, label: t("workbench.ribbon.drawing2d"), contextual: "drawing" as const }] : []),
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
            title={t("workbench.ribbon.fileTooltip")}
            onClick={onOpenFileBackstage}
          >
            <CadIcon name="fileMenu" size={13} />
            <span>{t("workbench.ribbon.file")}</span>
          </button>

          <WorkbenchTabs
            prefix="ribbon"
            label={t("workbench.ribbon.tabList")}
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
          title={t(expanded ? "workbench.ribbon.collapseTooltip" : "workbench.ribbon.expandTooltip")}
          aria-label={t(expanded ? "workbench.ribbon.collapse" : "workbench.ribbon.expand")}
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
          <RibbonGroup label={t("workbench.ribbon.group.sketchDatum")}>
            {btn("model.sketch", t("workbench.ribbon.button.sketch"), "sketch", { variant: "primary" })}
            <RibbonStack>
              {btn("model.sketch.xy", t("workbench.ribbon.button.xyPlane"), "datumPlane", { size: "compact" })}
              {btn("model.sketch.xz", t("workbench.ribbon.button.xzPlane"), "datumPlane", { size: "compact" })}
            </RibbonStack>
            {btn("model.importProfileImage", t("workbench.ribbon.button.importProfile"), "assetImport")}
          </RibbonGroup>

          <RibbonGroup label={t("workbench.ribbon.group.solidFeatures")}>
            {btn("model.extrude", t("workbench.ribbon.button.extrude"), "extrude")}
            {btn("model.revolve", t("workbench.ribbon.button.revolve"), "revolve")}
            <RibbonStack>
              {btn("model.sweep", t("workbench.ribbon.button.sweep"), "sweep", { size: "compact" })}
              {btn("model.loft", t("workbench.ribbon.button.loft"), "loft", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("model.primitiveBox", t("workbench.ribbon.button.box"), "boxPrimitive", { size: "compact" })}
              {btn("model.primitiveCylinder", t("workbench.ribbon.button.cylinder"), "cylinderPrimitive", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>

          <RibbonGroup label={t("workbench.ribbon.group.datumPosition")}>
            <RibbonStack>
              {btn("model.datumPoint", t("workbench.ribbon.button.datumPoint"), "datumPoint", { size: "compact" })}
              {btn("model.datumFrame", t("workbench.ribbon.button.datumFrame"), "datumFrame", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("model.datumPlane", t("workbench.ribbon.button.datumPlane"), "datumPlane", { size: "compact" })}
              {btn("model.curve3d", t("workbench.ribbon.button.curve3d"), "sweep", { size: "compact" })}
            </RibbonStack>
            {btn("model.transformSolid", t("workbench.ribbon.button.moveSolid"), "transformSolid")}
          </RibbonGroup>

          <RibbonGroup label={t("workbench.ribbon.group.detailing")}>
            {btn("model.throughHole", t("workbench.ribbon.button.hole"), "throughHole")}
            {btn("model.counterboreHole", t("workbench.ribbon.button.counterbore"), "counterbore")}
            {btn("model.filletEdges", t("workbench.ribbon.button.fillet"), "fillet")}
            {btn("model.chamferEdges", t("workbench.ribbon.button.chamfer"), "chamfer")}
            <RibbonStack>
              {btn("model.shell", t("workbench.ribbon.button.shell"), "shell", { size: "compact" })}
              {btn("model.draft", t("workbench.ribbon.button.draft"), "draft", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>

          <RibbonGroup label={t("workbench.ribbon.group.patternEdit")}>
            {btn("model.pattern", t("workbench.ribbon.button.pattern"), "pattern")}
            <RibbonStack>
              {btn("model.mirror", t("workbench.ribbon.button.mirror"), "mirror", { size: "compact" })}
              {btn("model.boolean", t("workbench.ribbon.button.boolean"), "booleanOp", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("model.directEdit", t("workbench.ribbon.button.directEdit"), "directEdit", { size: "compact" })}
              {btn("model.regenerate", t("workbench.ribbon.button.regenerate"), "refresh", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>

          {showExperimental ? (
            <RibbonGroup label={t("workbench.ribbon.group.experimental")}>
              {btn("experimental.subd", t("workbench.ribbon.button.subd"), "cube")}
              {btn("experimental.tpms", t("workbench.ribbon.button.tpms"), "cube")}
              {btn("experimental.gpuSlang", t("workbench.ribbon.button.gpuSlang"), "cube")}
            </RibbonGroup>
          ) : null}
        </WorkbenchTabPanel>

        {/* 2. 装配 (Assembly) */}
        <WorkbenchTabPanel prefix="ribbon" id="assembly" active={activeTab === "assembly"} className="ribbon-panel">
          <RibbonGroup label={t("workbench.ribbon.group.assembly")}>
            {btn("file.importAsset", t("workbench.ribbon.button.importModel"), "assetImport", { variant: "primary" })}
            {btn("panel.openAssembly", t("workbench.ribbon.button.assemblyTree"), "assembly")}
            {btn("assembly.addMate", t("workbench.ribbon.button.mate"), "mate")}
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.assemblyView")}>
            {btn("view.toggleExplode", t("workbench.ribbon.button.explode"), "explode")}
            <RibbonStack>
              {btn("display.isolate", t("workbench.ribbon.button.isolate"), "isolate", { size: "compact" })}
              {btn("display.toggleTranslucent", t("workbench.ribbon.button.translucent"), "translucent", { size: "compact" })}
            </RibbonStack>
            {btn("display.showAll", t("workbench.ribbon.button.showAll"), "eye")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 3. 检查 (Analysis) */}
        <WorkbenchTabPanel prefix="ribbon" id="analysis" active={activeTab === "analysis"} className="ribbon-panel">
          <RibbonGroup label={t("workbench.ribbon.group.measurement")}>
            {btn("inspect.measureCircle", t("workbench.ribbon.button.circleDistance"), "measureCircle")}
            {btn("inspect.measureFace", t("workbench.ribbon.button.faceDistance"), "measureFace")}
            {btn("inspect.clearMeasurement", t("workbench.ribbon.button.clearMeasurement"), "trash")}
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.modelChecks")}>
            {btn("analysis.verify", t("workbench.ribbon.button.runChecks"), "shieldCheck", { variant: "primary" })}
            {btn("analysis.addAssertion", t("workbench.ribbon.button.addRule"), "assertGate")}
            {btn("panel.openChecks", t("workbench.ribbon.button.issues"), "shieldCheck")}
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.sectionProperties")}>
            {btn("view.toggleSectionCut", t("workbench.ribbon.button.sectionView"), "sectionCut")}
            {btn("view.toggleKeepInBox", t("workbench.ribbon.button.keepInBox"), "boundingBox")}
            {btn("panel.openProperties", t("workbench.ribbon.button.massProperties"), "properties")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 4. 出图 (Annotate & Drawing) */}
        <WorkbenchTabPanel prefix="ribbon" id="annotate" active={activeTab === "annotate"} className="ribbon-panel">
          <RibbonGroup label={t("workbench.ribbon.drawing2d")}>
            {btn("view.modeDrawing", t("workbench.ribbon.button.enterDrawing"), "drawing2d", { variant: "primary" })}
            <RibbonStack>
              {btn("export.drawing", t("workbench.ribbon.button.exportDrawing"), "drawing2d", { size: "compact" })}
              {btn("export.dxf", t("workbench.ribbon.button.exportDxf"), "export", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.annotations")}>
            {btn("annotate.tagTopology", t("workbench.ribbon.button.tagFaces"), "tag")}
            {btn("export.step", t("workbench.ribbon.button.exportStep"), "export")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 5. 视图 (View) */}
        <WorkbenchTabPanel prefix="ribbon" id="view" active={activeTab === "view"} className="ribbon-panel is-dense-tab">
          <RibbonGroup label={t("workbench.ribbon.group.viewControls")}>
            <RibbonStack>
              {btn("view.preset.iso", t("workbench.ribbon.button.iso"), "viewIso", { size: "compact" })}
              {btn(
                "display.toggleProjection",
                t(perspective ? "workbench.ribbon.button.perspective" : "workbench.ribbon.button.orthographic"),
                perspective ? "perspective" : "orthographic",
                { size: "compact" },
              )}
            </RibbonStack>
            <RibbonStack>
              {btn("view.preset.front", t("workbench.ribbon.button.front"), "viewFront", { size: "compact" })}
              {btn("view.preset.back", t("workbench.ribbon.button.back"), "viewFront", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.preset.top", t("workbench.ribbon.button.top"), "viewTop", { size: "compact" })}
              {btn("view.preset.bottom", t("workbench.ribbon.button.bottom"), "viewTop", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.preset.right", t("workbench.ribbon.button.right"), "viewRight", { size: "compact" })}
              {btn("view.preset.left", t("workbench.ribbon.button.left"), "viewRight", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.fit", t("workbench.ribbon.button.fit"), "fitView", { size: "compact" })}
              {btn("view.normalTo", t("workbench.ribbon.button.normalTo"), "normalTo", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.zoomIn", t("workbench.ribbon.button.zoomIn"), "zoomIn", { size: "compact" })}
              {btn("view.zoomOut", t("workbench.ribbon.button.zoomOut"), "zoomOut", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.rotateLeft", t("workbench.ribbon.button.rotateLeft", { angle: rightAngle }), "rotateLeft", { size: "compact" })}
              {btn("view.rotateRight", t("workbench.ribbon.button.rotateRight", { angle: rightAngle }), "rotateRight", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.appearance")}>
            <RibbonStack>
              {btn("display.style.shadedEdges", t("workbench.ribbon.button.shadedEdges"), "cube", { size: "compact" })}
              {btn("display.style.shaded", t("workbench.ribbon.button.shaded"), "shaded", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("display.style.translucent", t("workbench.ribbon.button.translucent"), "translucent", { size: "compact" })}
              {btn("display.style.wireframe", t("workbench.ribbon.button.wireframe"), "wireframe", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("display.style.hlr", t("workbench.ribbon.button.hiddenLines"), "drawing2d", { size: "compact" })}
              {btn("view.toggleKeepInBox", t("workbench.ribbon.button.bounds"), "boundingBox", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.toggleSectionCut", t("workbench.ribbon.button.section"), "sectionCut", { size: "compact" })}
              {btn("view.toggleExplode", t("workbench.ribbon.button.explode"), "explode", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("display.hideSelected", t("workbench.ribbon.button.hideSelected"), "eyeOff", { size: "compact" })}
              {btn("display.showAll", t("workbench.ribbon.button.showAll"), "eye", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("view.mode3d", t("workbench.ribbon.button.view3d"), "view3d", { size: "compact" })}
              {btn("view.modeDrawing", t("workbench.ribbon.drawing2d"), "drawing2d", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.workspace")}>
            <RibbonStack>
              {btn("layout.preset.standard", t("workbench.ribbon.button.standardLayout"), "layout", { size: "compact" })}
              {btn("layout.preset.code", t("workbench.ribbon.button.codeLayout"), "code", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("layout.preset.ai", t("workbench.ribbon.button.aiLayout"), "sparkles", { size: "compact" })}
              {btn("layout.toggleZen", t("workbench.ribbon.button.zen"), "maximize", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("layout.toggleLeft", t("workbench.ribbon.button.leftPanel"), "sidebarLeft", { size: "compact" })}
              {btn("layout.toggleRight", t("workbench.ribbon.button.rightPanel"), "sidebarRight", { size: "compact" })}
            </RibbonStack>
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 6. 代码与工具 (Tools) */}
        <WorkbenchTabPanel prefix="ribbon" id="tools" active={activeTab === "tools"} className="ribbon-panel">
          <RibbonGroup label={t("workbench.ribbon.group.sourceParameters")}>
            {btn("panel.openSource", t("workbench.ribbon.button.viewSource"), "code", { variant: "primary" })}
            <RibbonStack>
              {btn("source.focusSelection", t("workbench.ribbon.button.findCode"), "code", { size: "compact" })}
              {btn("file.loadSource", t("workbench.ribbon.button.importScript"), "assetImport", { size: "compact" })}
            </RibbonStack>
            <RibbonStack>
              {btn("file.downloadSource", t("workbench.ribbon.button.downloadSource"), "export", { size: "compact" })}
              {btn("panel.openProperties", t("workbench.ribbon.button.parameters"), "properties", { size: "compact" })}
            </RibbonStack>
            {btn("panel.openChecks", t("workbench.ribbon.button.designRules"), "shieldCheck")}
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.quickTools")}>
            {btn("command.openPalette", t("workbench.ribbon.button.searchCommands"), "command")}
            {btn("prefs.openSettings", t("workbench.ribbon.button.settings"), "settings")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* 7. AI 助手 (AI Studio) */}
        <WorkbenchTabPanel prefix="ribbon" id="ai" active={activeTab === "ai"} className="ribbon-panel">
          <RibbonGroup label={t("workbench.ribbon.group.aiModeling")}>
            {btn("ai.openGenerate", t("workbench.ribbon.button.aiGenerate"), "sparkles", { variant: "ai" })}
            {btn("ai.openEdit", t("workbench.ribbon.button.aiEdit"), "sparkles", { variant: "ai" })}
            {btn("ai.inlinePrompt", t("workbench.ribbon.button.inlineAi"), "sparkles")}
          </RibbonGroup>
          <RibbonGroup label={t("workbench.ribbon.group.aiTasks")}>
            {btn("ai.editSelected", t("workbench.ribbon.button.editSelection"), "sparkles")}
            {btn("ai.cancel", t("workbench.ribbon.button.stopAi"), "close")}
          </RibbonGroup>
        </WorkbenchTabPanel>

        {/* Contextual Tab A: Sketch */}
        {sketchActive && (
          <WorkbenchTabPanel prefix="ribbon" id="sketch" active={activeTab === "sketch"} className="ribbon-panel">
            <RibbonGroup label={t("workbench.ribbon.group.sketchView")}>
              {btn("view.normalTo", t("workbench.ribbon.button.sketchNormal"), "normalTo", { variant: "sketch" })}
            </RibbonGroup>
            <RibbonGroup label={t("workbench.ribbon.group.sketchDraw")}>
              {btn("sketch.addRect", t("workbench.ribbon.button.rectangle"), "boxPrimitive")}
              {btn("sketch.addCircle", t("workbench.ribbon.button.circle"), "measureCircle")}
              <RibbonStack>
                {btn("sketch.addLine", t("workbench.ribbon.button.line"), "wireframe", { size: "compact" })}
                {btn("sketch.addArc", t("workbench.ribbon.button.arc"), "fillet", { size: "compact" })}
              </RibbonStack>
            </RibbonGroup>
            <RibbonGroup label={t("workbench.ribbon.group.sketchConstraints")}>
              <RibbonStack>
                {btn("sketch.constrainHorizontal", t("workbench.ribbon.button.horizontalVertical"), "flip", { size: "compact" })}
                {btn("sketch.constrainDimension", t("workbench.ribbon.button.dimension"), "measureFace", { size: "compact" })}
              </RibbonStack>
            </RibbonGroup>
            <RibbonGroup label={t("workbench.ribbon.group.sketchFinish")}>
              {btn("dashboard.confirm", t("workbench.ribbon.button.finishSketch"), "check", { variant: "primary" })}
              {btn("dashboard.cancel", t("workbench.ribbon.button.cancel"), "close")}
            </RibbonGroup>
          </WorkbenchTabPanel>
        )}

        {/* Contextual Tab B: 2D Drawing */}
        {drawingActive && (
          <WorkbenchTabPanel prefix="ribbon" id="drawing" active={activeTab === "drawing"} className="ribbon-panel">
            <RibbonGroup label={t("workbench.ribbon.group.modelView")}>
              {btn("view.mode3d", t("workbench.ribbon.button.returnToModel"), "view3d", { variant: "primary" })}
            </RibbonGroup>
            <RibbonGroup label={t("workbench.ribbon.group.drawingExport")}>
              {btn("export.drawing", t("workbench.ribbon.button.exportDrawing"), "drawing2d")}
              {btn("export.dxf", t("workbench.ribbon.button.exportDxf"), "export")}
            </RibbonGroup>
          </WorkbenchTabPanel>
        )}
      </div>
    </header>
  );
}
