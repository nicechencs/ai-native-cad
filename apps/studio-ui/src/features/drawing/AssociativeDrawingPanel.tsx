/**
 * Preview of one associative drawing sheet, plus the dimension and GD&T list.
 * Zoom, pan, and filters live in `drawingSheetModel` so the view stays easy to test.
 */
import { useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import {
  MAX_DRAWING_ZOOM,
  MIN_DRAWING_ZOOM,
  createInitialDrawingViewerState,
  filterDrawingDimensions,
  formatDimLayoutLockLabel,
  formatDimOriginLabel,
  isDimLocked,
  isDimSuppressed,
  panDrawingViewer,
  resetDrawingView,
  sanitizeDrawingSvg,
  summarizeAutoDimAudit,
  summarizeDimensionHealth,
  summarizeRefreshReport,
  toggleDimLockTarget,
  toggleDimSuppressTarget,
  zoomDrawingViewer,
  type AssociativeDrawingSheetData,
  type AutoDimDetailLevel,
  type DimLayoutLock,
  type DimensionBindingStatus,
  type DrawingDimensionItem,
  type DrawingViewKind,
  type DrawingViewerState,
  type FlatPatternDrawingMode,
} from "./drawingSheetModel.ts";
import {
  MAX_OVERLAY_OPACITY,
  MIN_OVERLAY_OPACITY,
  buildAiFixPromptForDimension,
  computeDeviationMm,
  createInitialDiffOverlayState,
  filterDiffDimensions,
  formatDiffViewLabel,
  sanitizeReferenceOverlaySvg,
  selectDiffDimension,
  setDiffOverlayOpacity,
  summarizeDfmFindings,
  summarizeDiffOverlay,
  toggleDiffOverlay,
  toggleShowOnlyFailedDiffs,
  type DrawingDiffBundleV1,
  type DrawingDiffDimensionItem,
  type DrawingDiffOverlayInput,
  type DrawingDiffViewStatus,
} from "./drawingDiffModel.ts";

const ZOOM_IN_FACTOR = 1.25;
const ZOOM_OUT_FACTOR = 0.8;

const EMPTY_DIMENSIONS: readonly DrawingDimensionItem[] = [];
const EMPTY_VIEWS: readonly DrawingViewKind[] = [];

const PLACEHOLDER_SHEET: AssociativeDrawingSheetData = {
  sheetId: "",
  title: "",
  scaleLabel: "",
  svgMarkup: "",
  views: EMPTY_VIEWS,
  dimensions: EMPTY_DIMENSIONS,
};

const VIEW_FILTERS: readonly { readonly id: DrawingViewerState["activeView"]; readonly label: string }[] = [
  { id: "all", label: "全部" },
  { id: "front", label: "主视" },
  { id: "top", label: "俯视" },
  { id: "right", label: "右视" },
  { id: "iso", label: "轴测" },
  { id: "section_aa", label: "剖面 A-A" },
];

const EXTENDED_VIEW_FILTERS: readonly { readonly id: DrawingViewKind; readonly label: string }[] = [
  { id: "left", label: "左视" },
  { id: "bottom", label: "仰视" },
  { id: "back", label: "后视" },
  { id: "auxiliary", label: "斜视" },
  { id: "half_section", label: "半剖视" },
  { id: "stepped_section", label: "阶梯剖视" },
  { id: "local_section", label: "局部剖视" },
  { id: "removed_section", label: "移出断面" },
  { id: "detail", label: "局部放大" },
  { id: "flat_pattern", label: "展开图" },
];

const STATUS_LABEL: Readonly<Record<DimensionBindingStatus, string>> = {
  resolved: "已关联",
  dangling: "悬空失效",
  ambiguous: "歧义",
};

const STATUS_CLASS: Readonly<Record<DimensionBindingStatus, string>> = {
  resolved: "mini-badge is-ok",
  dangling: "status-pill is-error",
  ambiguous: "status-pill is-warn",
};

export interface AssociativeDrawingPanelProps {
  readonly sheet: AssociativeDrawingSheetData | null;
  readonly diffOverlay?: DrawingDiffOverlayInput | null;
  readonly diffBundle?: DrawingDiffBundleV1 | null;
  readonly diffBundleStale?: boolean;
  readonly savedSheetIds?: readonly string[];
  readonly selectedSavedSheetId?: string | null;
  readonly renderingSavedSheet?: boolean;
  readonly isShowingSavedSheet?: boolean;
  readonly autoDrafting?: boolean;
  readonly autoDraftStale?: boolean;
  readonly onRenderSavedSheet?: (sheetId: string) => void | Promise<void>;
  readonly onExitSavedSheet?: () => void;
  readonly onAutoDraftDrawing?: (options: {
    readonly dimLevel: AutoDimDetailLevel;
    readonly autoSection: boolean;
    readonly flatPatternMode?: FlatPatternDrawingMode;
    readonly assemblyBalloons?: boolean;
  }) => void | Promise<void>;
  readonly onRefreshDrawing?: (drawingJson: string) => void | Promise<void>;
  readonly onToggleDimensionLock?: (dimensionId: string, nextLock: DimLayoutLock) => void | Promise<void>;
  readonly onSelectTopoRef?: (topoRefId: string) => void;
  readonly onSelectDiffView?: (viewName: string) => void;
  readonly onExportSvg?: (sheet: AssociativeDrawingSheetData) => void;
  readonly onExportDxf?: (sheet: AssociativeDrawingSheetData) => void;
  readonly onExportPdf?: (svgMarkup: string) => void | Promise<void>;
  readonly pdfExporting?: boolean;
  readonly onRequestFixDimension?: (item: DrawingDiffDimensionItem, prompt: string) => void;
}

interface DragPoint {
  readonly pointerId: number;
  x: number;
  y: number;
}

export function AssociativeDrawingPanel({
  sheet,
  diffOverlay = null,
  diffBundle = null,
  diffBundleStale = false,
  savedSheetIds,
  selectedSavedSheetId = null,
  renderingSavedSheet = false,
  isShowingSavedSheet = false,
  autoDrafting = false,
  autoDraftStale = false,
  onRenderSavedSheet,
  onExitSavedSheet,
  onAutoDraftDrawing,
  onRefreshDrawing,
  onToggleDimensionLock,
  onSelectTopoRef,
  onSelectDiffView,
  onExportSvg,
  onExportDxf,
  onExportPdf,
  pdfExporting = false,
  onRequestFixDimension,
}: AssociativeDrawingPanelProps) {
  const sheetKey = sheet?.sheetId ?? "";
  const [viewer, setViewer] = useState(() => createInitialDrawingViewerState(sheet ?? PLACEHOLDER_SHEET));
  const [diffState, setDiffState] = useState(() => createInitialDiffOverlayState(true));
  const [trackedSheetId, setTrackedSheetId] = useState(sheetKey);
  const [pickedSavedSheetId, setPickedSavedSheetId] = useState<string>("");
  const [autoDimLevel, setAutoDimLevel] = useState<AutoDimDetailLevel>("essential");
  const [autoSectionEnabled, setAutoSectionEnabled] = useState(false);
  const [flatPatternMode, setFlatPatternMode] = useState<FlatPatternDrawingMode>("auto");
  const [assemblyBalloonsEnabled, setAssemblyBalloonsEnabled] = useState(true);
  const drag = useRef<DragPoint | null>(null);

  if (trackedSheetId !== sheetKey) {
    setTrackedSheetId(sheetKey);
    setViewer(createInitialDrawingViewerState(sheet ?? PLACEHOLDER_SHEET));
  }

  const dimensions = sheet?.dimensions ?? EMPTY_DIMENSIONS;
  const views = sheet?.views ?? EMPTY_VIEWS;
  const viewInstances = sheet?.viewInstances;
  const viewFilters: readonly { readonly id: DrawingViewerState["activeView"]; readonly label: string }[] = useMemo(() => {
    if (viewInstances !== undefined) {
      return [
        { id: "all", label: "全部" },
        ...viewInstances.map((instance) => ({
          id: instance.id,
          label: instance.label.trim() || instance.id,
        })),
      ];
    }
    return [...VIEW_FILTERS, ...EXTENDED_VIEW_FILTERS.filter(({ id }) => views.includes(id))];
  }, [viewInstances, views]);
  const activeView = viewFilters.some(({ id }) => id === viewer.activeView) ? viewer.activeView : "all";
  const health = useMemo(() => summarizeDimensionHealth(dimensions), [dimensions]);
  const visibleDimensions = useMemo(
    () => filterDrawingDimensions(dimensions, activeView, viewer.showOnlyDangling, viewInstances),
    [dimensions, activeView, viewer.showOnlyDangling, viewInstances],
  );
  const effectiveSavedSheetId = useMemo(() => {
    if (!savedSheetIds || savedSheetIds.length === 0) return sheet?.sheetId ?? "";
    if (pickedSavedSheetId && savedSheetIds.includes(pickedSavedSheetId)) return pickedSavedSheetId;
    if (selectedSavedSheetId && savedSheetIds.includes(selectedSavedSheetId)) return selectedSavedSheetId;
    if (sheet?.sheetId && savedSheetIds.includes(sheet.sheetId)) return sheet.sheetId;
    return savedSheetIds[0] ?? "";
  }, [pickedSavedSheetId, savedSheetIds, selectedSavedSheetId, sheet?.sheetId]);
  const titleBlockEntries = useMemo(() => {
    const entries = Object.entries(sheet?.titleBlockMeta ?? {}).filter(
      ([key, value]) => key.trim() !== "" && value.trim() !== "",
    );
    return entries;
  }, [sheet?.titleBlockMeta]);
  const summaryNotes = sheet?.summaryNotes ?? [];
  const svgMarkup = sheet?.svgMarkup ?? "";
  const svg = useMemo(() => sanitizeDrawingSvg(svgMarkup), [svgMarkup]);
  const referenceOverlaySvg = useMemo(
    () => (diffOverlay ? sanitizeReferenceOverlaySvg(diffOverlay.referenceSvgMarkup) : ""),
    [diffOverlay],
  );
  const diffItems = diffOverlay?.dimensions ?? diffBundle?.dimension_audit?.dimensions ?? [];
  const diffSummary = useMemo(() => summarizeDiffOverlay(diffItems), [diffItems]);
  const visibleDiffItems = useMemo(
    () => filterDiffDimensions(diffItems, diffState.showOnlyFailed),
    [diffItems, diffState.showOnlyFailed],
  );
  const dfmFindings = useMemo(
    () => diffBundle?.dfm_audit?.findings ?? diffBundle?.dfm_findings ?? [],
    [diffBundle],
  );
  const dfmSummary = useMemo(
    () => (diffBundle ? summarizeDfmFindings(dfmFindings, diffBundle.dfm_audit?.status) : null),
    [diffBundle, dfmFindings],
  );
  const activeDiffView = diffBundle?.active_view ?? diffBundle?.views[0]?.view_name ?? "";
  const dimensionAudit = diffBundle?.dimension_audit;
  const hasMissingViews = (diffBundle?.missing_views?.length ?? 0) > 0;
  const missingStep = Boolean(dimensionAudit?.missing_step);
  const autoDimAudit = useMemo(
    () => (sheet?.autoDimReport ? summarizeAutoDimAudit(sheet.autoDimReport) : null),
    [sheet?.autoDimReport],
  );
  const refreshAudit = useMemo(
    () => (sheet?.refreshReport ? summarizeRefreshReport(sheet.refreshReport) : null),
    [sheet?.refreshReport],
  );
  const sectionSuggestions = sheet?.autoDimReport?.section_suggestions ?? [];
  const drawingJson = sheet?.drawingJson ?? "";

  const selectDimension = (dimensionId: string) => {
    setViewer((current) => {
      if (current.selectedDimensionId === dimensionId) return current;
      return { ...current, selectedDimensionId: dimensionId };
    });
  };

  const selectTopoRef = (item: DrawingDimensionItem) => {
    selectDimension(item.id);
    if (item.topoRefId.trim() === "") return;
    onSelectTopoRef?.(item.topoRefId);
  };

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    drag.current = { pointerId: event.pointerId, x: event.clientX, y: event.clientY };
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const origin = drag.current;
    if (origin === null || origin.pointerId !== event.pointerId) return;
    const dx = event.clientX - origin.x;
    const dy = event.clientY - origin.y;
    if (dx === 0 && dy === 0) return;
    origin.x = event.clientX;
    origin.y = event.clientY;
    setViewer((current) => panDrawingViewer(current, dx, dy));
  };

  const endDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (drag.current?.pointerId !== event.pointerId) return;
    drag.current = null;
  };

  const healthClass = health.allHealthy
    ? "status-pill is-ok"
    : health.dangling > 0
      ? "status-pill is-error"
      : "status-pill is-warn";
  const title = sheet !== null && sheet.title.trim() !== "" ? sheet.title : "工程图纸";
  const scaleLabel = sheet !== null && sheet.scaleLabel.trim() !== "" ? sheet.scaleLabel : "—";

  return (
    <section className="panel-stack associative-drawing-panel" aria-label="关联工程图">
      <div className="panel-card">
        <header className="panel-card-header" style={headerStyle}>
          <h2 className="panel-card-title" title={sheet?.sheetId || undefined}>{title}</h2>
          <span className="mini-badge">比例 {scaleLabel}</span>
          <span className={healthClass} role="status" aria-live="polite" title={healthTitle(health)}>
            {health.resolved} 已关联 / {health.dangling} 悬空
          </span>
          {health.ambiguous > 0 ? (
            <span className="status-pill is-warn">{health.ambiguous} 歧义</span>
          ) : null}
          <span style={spacerStyle} />
          {onAutoDraftDrawing ? (
            <div style={tierStyle} aria-label="自动标注控制">
              <select
                aria-label="自动标注详细度"
                className="tool-btn is-compact"
                value={autoDimLevel}
                disabled={autoDrafting}
                onChange={(event) => setAutoDimLevel(event.currentTarget.value as AutoDimDetailLevel)}
              >
                <option value="envelope">仅外形</option>
                <option value="essential">核心特征</option>
                <option value="full">全量标注</option>
              </select>
              <select
                aria-label="钣金展开图模式"
                className="tool-btn is-compact"
                value={flatPatternMode}
                disabled={autoDrafting}
                onChange={(event) => setFlatPatternMode(event.currentTarget.value as FlatPatternDrawingMode)}
              >
                <option value="auto">自动展开</option>
                <option value="combined">3D+展开</option>
                <option value="flat_only">仅展开图</option>
                <option value="disabled">关闭展开</option>
              </select>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11 }}>
                <input
                  type="checkbox"
                  aria-label="自动添加剖面 A-A"
                  checked={autoSectionEnabled}
                  disabled={autoDrafting}
                  onChange={(event) => setAutoSectionEnabled(event.currentTarget.checked)}
                />
                <span>自动剖面</span>
              </label>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11 }}>
                <input
                  type="checkbox"
                  aria-label="装配球标与 BOM"
                  checked={assemblyBalloonsEnabled}
                  disabled={autoDrafting}
                  onChange={(event) => setAssemblyBalloonsEnabled(event.currentTarget.checked)}
                />
                <span>球标/BOM</span>
              </label>
              <button
                type="button"
                className="tool-btn is-compact"
                disabled={autoDrafting}
                aria-busy={autoDrafting}
                data-auto-draft-trigger="true"
                onClick={() => void onAutoDraftDrawing({
                  dimLevel: autoDimLevel,
                  autoSection: autoSectionEnabled,
                  flatPatternMode,
                  assemblyBalloons: assemblyBalloonsEnabled,
                })}
              >
                {autoDrafting ? "正在自动标注…" : "自动标注生成"}
              </button>
              {drawingJson && onRefreshDrawing ? (
                <button
                  type="button"
                  className={`tool-btn is-compact${autoDraftStale ? " is-active" : ""}`}
                  disabled={autoDrafting}
                  aria-busy={autoDrafting}
                  data-refresh-drawing-trigger="true"
                  onClick={() => void onRefreshDrawing(drawingJson)}
                >
                  刷新关联标注
                </button>
              ) : null}
              {autoDraftStale ? (
                <span className="status-pill is-warn" role="status" data-auto-draft-stale="true">
                  模型已变更 · 请刷新标注
                </span>
              ) : null}
              {isShowingSavedSheet && onExitSavedSheet && !onRenderSavedSheet ? (
                <button
                  type="button"
                  className="tool-btn is-compact"
                  onClick={onExitSavedSheet}
                >
                  返回实时预览
                </button>
              ) : null}
            </div>
          ) : null}
          {onRenderSavedSheet && ((savedSheetIds && savedSheetIds.length > 0) || sheet?.sheetId) ? (
            <div style={tierStyle} aria-label="已存 GB/T 图纸">
              {savedSheetIds && savedSheetIds.length > 0 ? (
                <select
                  aria-label="选择已存工程图"
                  className="tool-btn is-compact"
                  value={effectiveSavedSheetId}
                  disabled={renderingSavedSheet}
                  onChange={(event) => setPickedSavedSheetId(event.currentTarget.value)}
                >
                  {savedSheetIds.map((id) => (
                    <option key={id} value={id}>{id}</option>
                  ))}
                </select>
              ) : null}
              <button
                type="button"
                className="tool-btn is-compact"
                disabled={renderingSavedSheet || !effectiveSavedSheetId}
                aria-busy={renderingSavedSheet}
                onClick={() => {
                  if (effectiveSavedSheetId) void onRenderSavedSheet(effectiveSavedSheetId);
                }}
              >
                {renderingSavedSheet ? "正在渲染图纸…" : "渲染 GB/T 图纸"}
              </button>
              {isShowingSavedSheet && onExitSavedSheet ? (
                <button
                  type="button"
                  className="tool-btn is-compact"
                  onClick={onExitSavedSheet}
                >
                  返回实时预览
                </button>
              ) : null}
            </div>
          ) : null}
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={sheet === null}
            onClick={() => {
              if (sheet) onExportSvg?.(sheet);
            }}
          >
            导出 SVG
          </button>
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={sheet === null}
            onClick={() => {
              if (sheet) onExportDxf?.(sheet);
            }}
          >
            导出 DXF
          </button>
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={!onExportPdf || pdfExporting}
            aria-busy={pdfExporting}
            onClick={() => void onExportPdf?.(svg)}
          >
            {pdfExporting ? "正在导出 PDF…" : "导出 PDF"}
          </button>
        </header>

        {autoDimAudit || refreshAudit ? (
          <div aria-label="自动标注质量审计" style={toolbarStyle}>
            {autoDimAudit ? (
              <>
                <span
                  className={autoDimAudit.healthy ? "status-pill is-ok" : "status-pill is-warn"}
                  role="status"
                  data-auto-dim-audit={autoDimAudit.healthy ? "ok" : "warn"}
                >
                  {autoDimAudit.label}
                </span>
                {autoDimAudit.breakdownLabel ? (
                  <span className="mini-badge" data-auto-dim-breakdown="true">
                    {autoDimAudit.breakdownLabel}
                  </span>
                ) : null}
              </>
            ) : null}
            {refreshAudit ? (
              <span
                className={refreshAudit.healthy ? "status-pill is-ok" : "status-pill is-error"}
                role="status"
                data-refresh-audit={refreshAudit.healthy ? "ok" : "error"}
              >
                {refreshAudit.label}
              </span>
            ) : null}
            {sectionSuggestions.length > 0 ? (
              <div style={tierStyle} data-section-suggestion="true">
                <span className="status-pill is-warn" title={sectionSuggestions[0]?.reason}>
                  建议剖视 {sectionSuggestions[0]?.label}（暴露 {sectionSuggestions[0]?.exposed_feature_count ?? 0} 处内部特征）
                </span>
                {onAutoDraftDrawing ? (
                  <button
                    type="button"
                    className="tool-btn is-compact"
                    disabled={autoDrafting}
                    onClick={() => {
                      setAutoSectionEnabled(true);
                      void onAutoDraftDrawing({ dimLevel: autoDimLevel, autoSection: true });
                    }}
                  >
                    启用剖面 A-A 重算
                  </button>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : null}

        {titleBlockEntries.length > 0 ? (
          <div aria-label="图纸标题栏信息" style={tierStyle}>
            {titleBlockEntries.map(([key, value]) => (
              <span key={key} className="mini-badge" data-meta-key={key}>
                {key}: {value}
              </span>
            ))}
          </div>
        ) : null}

        <div style={toolbarStyle}>
          <div role="toolbar" aria-label="视图筛选" style={tierStyle}>
            {viewFilters.map((filter) => (
              <button
                key={filter.id}
                type="button"
                className={`mini-badge${activeView === filter.id ? " is-ok" : ""}`}
                aria-pressed={activeView === filter.id}
                data-view-filter={filter.id}
                onClick={() => setViewer((current) => (
                  current.activeView === filter.id ? current : { ...current, activeView: filter.id }
                ))}
                style={tierButtonStyle}
              >
                {filter.label}
              </button>
            ))}
          </div>
          <div role="toolbar" aria-label="图纸缩放与复位" style={tierStyle}>
            <button
              type="button"
              className="tool-btn is-compact"
              disabled={viewer.zoom <= MIN_DRAWING_ZOOM}
              onClick={() => setViewer((current) => zoomDrawingViewer(current, ZOOM_OUT_FACTOR))}
            >
              缩小
            </button>
            <span className="mini-badge" data-zoom={viewer.zoom}>{formatZoom(viewer.zoom)}</span>
            <button
              type="button"
              className="tool-btn is-compact"
              disabled={viewer.zoom >= MAX_DRAWING_ZOOM}
              onClick={() => setViewer((current) => zoomDrawingViewer(current, ZOOM_IN_FACTOR))}
            >
              放大
            </button>
            <button
              type="button"
              className="tool-btn is-compact"
              onClick={() => setViewer((current) => resetDrawingView(current))}
            >
              复位视图
            </button>
          </div>
          {diffOverlay || diffBundle ? (
            <div role="toolbar" aria-label="2D 3D 叠图对比控制" style={tierStyle}>
              {diffOverlay ? (
                <>
                  <button
                    type="button"
                    className={`mini-badge${diffState.enabled ? " is-ok" : ""}`}
                    aria-pressed={diffState.enabled}
                    onClick={() => setDiffState((current) => toggleDiffOverlay(current))}
                  >
                    2D/3D 叠图对比
                  </button>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11 }}>
                    <span>透明度 {Math.round(diffState.opacity * 100)}%</span>
                    <input
                      type="range"
                      aria-label="叠图透明度"
                      min={MIN_OVERLAY_OPACITY}
                      max={MAX_OVERLAY_OPACITY}
                      step={0.05}
                      disabled={!diffState.enabled}
                      value={diffState.opacity}
                      onChange={(event) =>
                        setDiffState((current) => setDiffOverlayOpacity(current, Number(event.target.value)))
                      }
                    />
                  </label>
                </>
              ) : null}
              {diffBundle ? (
                <>
                  {diffBundle.overall_status ? (
                    <span
                      className={diffBundleStale ? "status-pill is-warn" : bundleStatusClass(diffBundle.overall_status)}
                      role="status"
                      data-overall-status={diffBundle.overall_status}
                      data-diff-stale={diffBundleStale ? "true" : undefined}
                    >
                      {bundleStatusLabel(diffBundle.overall_status)}
                    </span>
                  ) : null}
                  {diffBundleStale ? (
                    <span className="status-pill is-warn" role="status" data-diff-stale-badge="true">
                      已过期
                    </span>
                  ) : null}
                  {diffBundle.views.map((entry) => {
                    const isSelected = activeDiffView === entry.view_name;
                    const viewStatusClass =
                      entry.status === "FAIL"
                        ? "status-pill is-error"
                        : entry.status === "PASS"
                          ? "status-pill is-ok"
                          : "status-pill is-warn";
                    const fallbackHint = entry.missing_evidence
                      ? `${entry.view_name}: 缺少投影证据 (${entry.status})`
                      : `${entry.view_name}: ${entry.status}`;
                    return (
                      <button
                        key={entry.view_name}
                        type="button"
                        className={viewStatusClass}
                        aria-pressed={isSelected}
                        data-view-name={entry.view_name}
                        data-status={entry.status}
                        title={entry.remediation || fallbackHint}
                        onClick={() => onSelectDiffView?.(entry.view_name)}
                        style={isSelected ? { ...tierButtonStyle, outline: "1px solid var(--accent-primary)" } : tierButtonStyle}
                      >
                        {formatDiffViewLabel(entry.view_name)}
                      </button>
                    );
                  })}
                  {hasMissingViews ? (
                    <span className="status-pill is-warn" role="status">
                      缺少投影视图: {diffBundle.missing_views!.map(formatDiffViewLabel).join("、")}
                    </span>
                  ) : null}
                  {missingStep ? (
                    <span className="status-pill is-warn" role="status">
                      缺少 STEP B-Rep，无法判定通过
                    </span>
                  ) : null}
                  {diffBundle.overall_status === "UNKNOWN" && !hasMissingViews && !missingStep ? (
                    <span className="status-pill is-warn" role="status">
                      校验证据不足 (UNKNOWN)
                    </span>
                  ) : null}
                  {dfmSummary ? (
                    <span
                      className={dfmBadgeClass(dfmSummary.worstSeverity, dfmSummary.status)}
                      data-dfm-status={dfmSummary.status ?? "LEGACY"}
                      title={dfmFindings
                        .map((item) => `[${item.severity}] ${item.code}: ${item.message}`)
                        .join("\n")}
                    >
                      {dfmSummary.label}
                    </span>
                  ) : null}
                </>
              ) : null}
            </div>
          ) : null}
        </div>

        {sheet === null ? (
          <p style={emptyStyle}>当前未打开工程图纸。</p>
        ) : svg.trim() === "" ? (
          <p style={emptyStyle}>当前图纸暂无矢量预览。</p>
        ) : (
          <div
            aria-label="工程图纸预览区"
            data-sheet-id={sheet.sheetId}
            data-pan-x={viewer.panX}
            data-pan-y={viewer.panY}
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={endDrag}
            onPointerCancel={endDrag}
            onDragStart={(event) => event.preventDefault()}
            style={viewportStyle}
          >
            <div
              style={{ ...sheetFrameStyle(viewer), position: "relative" }}
            >
              <div dangerouslySetInnerHTML={{ __html: svg }} />
              {diffOverlay && diffState.enabled && referenceOverlaySvg.trim() !== "" ? (
                <div
                  aria-label="2D 参考叠图"
                  style={{
                    position: "absolute",
                    inset: 8,
                    opacity: diffState.opacity,
                    pointerEvents: "none",
                    mixBlendMode: "multiply",
                  }}
                  dangerouslySetInnerHTML={{ __html: referenceOverlaySvg }}
                />
              ) : null}
            </div>
          </div>
        )}
        {summaryNotes.length > 0 ? (
          <ul aria-label="技术要求与注释" style={listStyle}>
            {summaryNotes.map((note, idx) => (
              <li key={`${idx}:${note}`} style={opStyle}>
                {note}
              </li>
            ))}
          </ul>
        ) : null}
      </div>

      {diffOverlay || dimensionAudit || diffItems.length > 0 ? (
        <div className="panel-card">
          <header className="panel-card-header" style={headerStyle}>
            <h3 className="panel-card-title">2D/3D 尺寸偏差校验</h3>
            {diffBundleStale ? (
              <span className="status-pill is-warn" role="status" data-diff-stale-badge="true">
                已过期 · 源码已修改，请重新校验
              </span>
            ) : null}
            {missingStep ? (
              <span className="status-pill is-warn" role="status">
                缺少 STEP B-Rep，无法完成尺寸校验
              </span>
            ) : diffItems.length === 0 && dimensionAudit?.status === "UNKNOWN" ? (
              <span className="status-pill is-warn" role="status">
                {dimensionAudit.message || "尺寸校验未完成 (UNKNOWN)"}
              </span>
            ) : (
              <span
                className={
                  diffSummary.failed > 0
                    ? "status-pill is-error"
                    : diffSummary.unknown > 0
                      ? "status-pill is-warn"
                      : "status-pill is-ok"
                }
              >
                {diffSummary.passed}/{diffSummary.total} 合格 · 最大偏差 {diffSummary.maxAbsDeviationMm.toFixed(2)} mm
              </span>
            )}
            <span style={spacerStyle} />
            <button
              type="button"
              className={`tool-btn is-compact${diffState.showOnlyFailed ? " is-active" : ""}`}
              aria-pressed={diffState.showOnlyFailed}
              onClick={() => setDiffState((current) => toggleShowOnlyFailedDiffs(current))}
            >
              仅看超差
            </button>
          </header>
          {visibleDiffItems.length === 0 ? (
            <p style={emptyStyle}>
              {diffItems.length === 0
                ? dimensionAudit?.message || (missingStep ? "缺少 STEP B-Rep 实体，无法完成 2D/3D 尺寸校验。" : "暂无可对比的目标尺寸。")
                : "当前没有超差尺寸。"}
            </p>
          ) : (
            <ul aria-label="尺寸偏差列表" style={listStyle}>
              {visibleDiffItems.map((item) => {
                const delta = computeDeviationMm(item);
                const selected = diffState.selectedDiffId === item.id;
                const badgeClass =
                  item.status === "pass"
                    ? "mini-badge is-ok"
                    : item.status === "fail"
                      ? "status-pill is-error"
                      : "status-pill is-warn";
                return (
                  <li
                    key={item.id}
                    data-diff-id={item.id}
                    data-status={item.status}
                    style={{
                      ...rowStyle,
                      background: selected ? "var(--bg-active)" : "transparent",
                      borderColor: selected ? "var(--accent-primary)" : "var(--border-subtle)",
                    }}
                  >
                    <button
                      type="button"
                      onClick={() => setDiffState((current) => selectDiffDimension(current, item.id))}
                      style={rowMainButtonStyle}
                    >
                      <span style={nameStyle}>{item.label}</span>
                      <span style={opStyle}>
                        目标 {item.expectedMm.toFixed(2)} / 实测 {item.measuredMm.toFixed(2)} mm
                      </span>
                      <span className={badgeClass}>
                        {Number.isFinite(delta) ? `${delta >= 0 ? "+" : ""}${delta.toFixed(2)} mm` : "—"}
                      </span>
                    </button>
                    {item.status === "fail" && onRequestFixDimension ? (
                      <button
                        type="button"
                        className="tool-btn is-compact"
                        disabled={diffBundleStale}
                        title={diffBundleStale ? "源码已修改，当前校验结果已过期，请重新校验后再使用 AI 修正" : undefined}
                        onClick={() => {
                          if (!diffBundleStale) onRequestFixDimension(item, buildAiFixPromptForDimension(item));
                        }}
                      >
                        AI 修正
                      </button>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      ) : null}

      <div className="panel-card">
        <header className="panel-card-header" style={headerStyle}>
          <h3 className="panel-card-title">关联尺寸与形位公差 (GD&T)</h3>
          <span className="mini-badge">{visibleDimensions.length}</span>
          <button
            type="button"
            className={`tool-btn is-compact${viewer.showOnlyDangling ? " is-active" : ""}`}
            aria-pressed={viewer.showOnlyDangling}
            onClick={() => setViewer((current) => ({ ...current, showOnlyDangling: !current.showOnlyDangling }))}
          >
            仅看悬空尺寸
          </button>
        </header>
        {visibleDimensions.length === 0 ? (
          <p style={emptyStyle}>
            {dimensions.length === 0 ? "当前图纸没有标注尺寸。" : "没有符合筛选条件的尺寸。"}
          </p>
        ) : (
          <ul aria-label="关联尺寸列表" style={listStyle}>
            {visibleDimensions.map((item) => {
              const selected = item.id === viewer.selectedDimensionId;
              const originLabel = formatDimOriginLabel(item.origin);
              const locked = isDimLocked(item.layoutLock);
              const suppressed = isDimSuppressed(item.layoutLock);
              const canToggleLock = Boolean(
                drawingJson && onToggleDimensionLock && (item.origin !== undefined || item.layoutLock !== undefined),
              );
              return (
                <li
                  key={item.id}
                  data-dimension-id={item.id}
                  data-status={item.status}
                  data-view={item.view}
                  data-view-id={item.viewId}
                  data-origin={item.origin}
                  data-layout-lock={item.layoutLock}
                  aria-current={selected ? "true" : undefined}
                  style={{
                    ...rowStyle,
                    opacity: suppressed ? 0.55 : 1,
                    background: selected ? "var(--bg-active)" : "transparent",
                    borderColor: selected ? "var(--accent-primary)" : "var(--border-subtle)",
                  }}
                >
                  <button
                    type="button"
                    onClick={() => selectDimension(item.id)}
                    style={rowMainButtonStyle}
                  >
                    <span style={nameStyle}>{item.label || item.id}</span>
                    <span style={opStyle}>{formatNominalMm(item.nominalMm)}</span>
                    <span style={opStyle}>{item.toleranceText.trim() || "—"}</span>
                    {originLabel ? (
                      <span className="mini-badge" data-dim-origin={item.origin}>
                        {originLabel}
                      </span>
                    ) : null}
                    {item.layoutLock && item.layoutLock !== "unlocked" ? (
                      <span className="mini-badge" data-dim-lock-badge={item.layoutLock}>
                        {formatDimLayoutLockLabel(item.layoutLock)}
                      </span>
                    ) : null}
                    <span className={STATUS_CLASS[item.status]}>{STATUS_LABEL[item.status]}</span>
                  </button>
                  {canToggleLock ? (
                    <div style={tierStyle}>
                      <button
                        type="button"
                        className={`tool-btn is-compact${locked ? " is-active" : ""}`}
                        aria-pressed={locked}
                        disabled={autoDrafting}
                        data-dim-lock-toggle={item.id}
                        onClick={() => void onToggleDimensionLock?.(item.id, toggleDimLockTarget(item.layoutLock))}
                      >
                        {locked ? "解锁" : "锁定"}
                      </button>
                      <button
                        type="button"
                        className={`tool-btn is-compact${suppressed ? " is-active" : ""}`}
                        aria-pressed={suppressed}
                        disabled={autoDrafting}
                        data-dim-suppress-toggle={item.id}
                        onClick={() => void onToggleDimensionLock?.(item.id, toggleDimSuppressTarget(item.layoutLock))}
                      >
                        {suppressed ? "恢复" : "隐藏"}
                      </button>
                    </div>
                  ) : null}
                  <button
                    type="button"
                    className="topo-chip"
                    data-topo-ref={item.topoRefId}
                    disabled={item.topoRefId.trim() === ""}
                    onClick={() => selectTopoRef(item)}
                  >
                    {item.topoRefId || "无拓扑引用"}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </section>
  );
}

function bundleStatusClass(status: DrawingDiffViewStatus): string {
  if (status === "PASS") return "status-pill is-ok";
  if (status === "FAIL") return "status-pill is-error";
  return "status-pill is-warn";
}

function bundleStatusLabel(status: DrawingDiffViewStatus): string {
  if (status === "PASS") return "2D/3D 校验: 通过";
  if (status === "FAIL") return "2D/3D 校验: 未通过";
  return "2D/3D 校验: 未知 (UNKNOWN)";
}

function dfmBadgeClass(
  worstSeverity: "none" | "info" | "warning" | "error",
  auditStatus?: DrawingDiffViewStatus,
): string {
  if (auditStatus === "UNKNOWN") return "status-pill is-warn";
  if (auditStatus === "FAIL" || worstSeverity === "error") return "status-pill is-error";
  if (worstSeverity === "warning") return "status-pill is-warn";
  if (auditStatus === "PASS" || worstSeverity === "none") return "mini-badge is-ok";
  return "mini-badge";
}

function healthTitle(health: { resolved: number; dangling: number; ambiguous: number; total: number }): string {
  return `${health.total} total, ${health.resolved} resolved, ${health.dangling} dangling, ${health.ambiguous} ambiguous`;
}

function formatZoom(zoom: number): string {
  if (!Number.isFinite(zoom)) return "—";
  return `${Math.round(zoom * 100)}%`;
}

function formatNominalMm(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return `${value.toFixed(2)} mm`;
}

function sheetFrameStyle(viewer: DrawingViewerState) {
  return {
    transform: `translate(${viewer.panX}px, ${viewer.panY}px) scale(${viewer.zoom})`,
    transformOrigin: "0 0",
    width: "max-content",
    background: "var(--bg-surface)",
    padding: 8,
  } as const;
}

const headerStyle = { flexWrap: "wrap" } as const;
const toolbarStyle = { display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8 } as const;
const tierStyle = { display: "inline-flex", flexWrap: "wrap", gap: 4 } as const;
const tierButtonStyle = { border: 0, cursor: "pointer", font: "inherit" } as const;
const spacerStyle = { flex: "1 1 8px" } as const;
const viewportStyle = {
  position: "relative",
  overflow: "hidden",
  minHeight: 340,
  maxHeight: "min(72vh, 680px)",
  border: "1px solid var(--border-subtle)",
  borderRadius: "var(--radius-md)",
  background: "var(--bg-viewport)",
  cursor: "grab",
  touchAction: "none",
} as const;
const listStyle = {
  listStyle: "none",
  margin: 0,
  padding: 0,
  display: "flex",
  flexDirection: "column",
  gap: 6,
  maxHeight: 360,
  overflow: "auto",
} as const;
const rowStyle = {
  display: "flex",
  flexWrap: "wrap",
  alignItems: "center",
  gap: 6,
  border: "1px solid var(--border-subtle)",
  borderRadius: "var(--radius-sm)",
  padding: "6px 8px",
} as const;
const rowMainButtonStyle = {
  flex: "1 1 180px",
  display: "flex",
  flexWrap: "wrap",
  alignItems: "center",
  gap: 6,
  textAlign: "left",
  border: 0,
  background: "transparent",
  color: "inherit",
  font: "inherit",
  cursor: "pointer",
  padding: 0,
} as const;
const nameStyle = { fontWeight: 600, color: "var(--text-primary)" } as const;
const opStyle = { fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-muted)" } as const;
const emptyStyle = { margin: 0, color: "var(--text-muted)", fontSize: 12 } as const;
