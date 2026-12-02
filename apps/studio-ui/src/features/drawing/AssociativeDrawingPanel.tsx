/**
 * Preview of one associative drawing sheet, plus the dimension and GD&T list.
 * Zoom, pan, and filters live in `drawingSheetModel` so the view stays easy to test.
 */
import { useCallback, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import {
  MAX_DRAWING_ZOOM,
  MIN_DRAWING_ZOOM,
  createInitialDrawingViewerState,
  filterDrawingDimensions,
  formatDimLayoutLockLabel,
  formatDimOriginLabel,
  getDrawingStandardOptions,
  isDimLocked,
  isDimSuppressed,
  panDrawingViewer,
  resetDrawingView,
  sanitizeDrawingSvg,
  summarizeAutoDimAudit,
  summarizeDimensionHealth,
  summarizeRefreshReport,
  translateDrawing,
  type DrawingLocale,
  toggleDimLockTarget,
  toggleDimSuppressTarget,
  zoomDrawingViewer,
  type AssociativeDrawingSheetData,
  type AutoDimDetailLevel,
  type DimLayoutLock,
  type DimensionBindingStatus,
  type DrawingDimensionItem,
  type DrawingStandardChoice,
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

const VIEW_FILTERS = ["all", "front", "top", "right", "iso", "section_aa"] as const;

const EXTENDED_VIEW_FILTERS: readonly DrawingViewKind[] = [
  "left", "bottom", "back", "auxiliary", "half_section", "stepped_section",
  "local_section", "removed_section", "detail", "flat_pattern",
];

const STATUS_CLASS: Readonly<Record<DimensionBindingStatus, string>> = {
  resolved: "mini-badge is-ok",
  dangling: "status-pill is-error",
  ambiguous: "status-pill is-warn",
};

export interface AssociativeDrawingPanelProps {
  readonly sheet: AssociativeDrawingSheetData | null;
  readonly locale?: DrawingLocale;
  readonly decimalSeparator?: "dot" | "locale";
  readonly drawingStandard?: DrawingStandardChoice;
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
    readonly drawingStandard?: DrawingStandardChoice;
    readonly flatPatternMode?: FlatPatternDrawingMode;
    readonly assemblyBalloons?: boolean;
  }) => void | Promise<void>;
  readonly onRefreshDrawing?: (drawingJson: string) => void | Promise<void>;
  readonly onToggleDimensionLock?: (dimensionId: string, nextLock: DimLayoutLock) => void | Promise<void>;
  readonly onSelectTopoRef?: (topoRefId: string) => void;
  readonly onSelectDiffView?: (viewName: string) => void;
  readonly onExportSvg?: (sheet: AssociativeDrawingSheetData) => void;
  readonly onExportDxf?: (
    sheet: AssociativeDrawingSheetData,
    options?: { readonly drawingStandard?: DrawingStandardChoice },
  ) => void;
  readonly onExportPdf?: (
    svgMarkup: string,
    options?: { readonly drawingStandard?: DrawingStandardChoice },
  ) => void | Promise<void>;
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
  locale = "zh-CN",
  decimalSeparator = "dot",
  drawingStandard = "auto",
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
  const t = useCallback(
    (key: string, params?: Parameters<typeof translateDrawing>[1]) => translateDrawing(key, params, locale),
    [locale],
  );
  const sheetKey = sheet?.sheetId ?? "";
  const [viewer, setViewer] = useState(() => createInitialDrawingViewerState(sheet ?? PLACEHOLDER_SHEET));
  const [diffState, setDiffState] = useState(() => createInitialDiffOverlayState(true));
  const [trackedSheetId, setTrackedSheetId] = useState(sheetKey);
  const [pickedSavedSheetId, setPickedSavedSheetId] = useState<string>("");
  const [autoDimLevel, setAutoDimLevel] = useState<AutoDimDetailLevel>("essential");
  const [drawingStandardOverride, setDrawingStandardOverride] = useState<DrawingStandardChoice>();
  const [trackedDrawingStandard, setTrackedDrawingStandard] = useState(drawingStandard);
  if (trackedDrawingStandard !== drawingStandard) {
    setTrackedDrawingStandard(drawingStandard);
    // Keep sheet following global preference unless user picked an explicit different override.
    if (drawingStandardOverride === drawingStandard) {
      setDrawingStandardOverride(undefined);
    }
  }
  const selectedDrawingStandard = drawingStandardOverride ?? drawingStandard;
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
        { id: "all", label: t("panel.view.all") },
        ...viewInstances.map((instance) => ({
          id: instance.id,
          label: instance.label.trim() || instance.id,
        })),
      ];
    }
    return [...VIEW_FILTERS, ...EXTENDED_VIEW_FILTERS.filter((id) => views.includes(id))].map((id) => ({
      id,
      label: t(`panel.view.${id}`),
    }));
  }, [t, viewInstances, views]);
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
    () => (diffBundle ? summarizeDfmFindings(dfmFindings, diffBundle.dfm_audit?.status, locale) : null),
    [diffBundle, dfmFindings, locale],
  );
  const activeDiffView = diffBundle?.active_view ?? diffBundle?.views[0]?.view_name ?? "";
  const dimensionAudit = diffBundle?.dimension_audit;
  const hasMissingViews = (diffBundle?.missing_views?.length ?? 0) > 0;
  const missingStep = Boolean(dimensionAudit?.missing_step);
  const autoDimAudit = useMemo(
    () => (sheet?.autoDimReport ? summarizeAutoDimAudit(sheet.autoDimReport, locale) : null),
    [sheet?.autoDimReport, locale],
  );
  const refreshAudit = useMemo(
    () => (sheet?.refreshReport ? summarizeRefreshReport(sheet.refreshReport, locale) : null),
    [sheet?.refreshReport, locale],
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
  const title = sheet !== null && sheet.title.trim() !== "" ? sheet.title : t("panel.title");
  const scaleLabel = sheet !== null && sheet.scaleLabel.trim() !== "" ? sheet.scaleLabel : "—";

  return (
    <section className="panel-stack associative-drawing-panel" aria-label={t("panel.region")}>
      <div className="panel-card">
        <header className="panel-card-header" style={headerStyle}>
          <h2 className="panel-card-title" title={sheet?.sheetId || undefined}>{title}</h2>
          <span className="mini-badge">{t("panel.scale", { scale: scaleLabel })}</span>
          <span className={healthClass} role="status" aria-live="polite" title={t("panel.healthTitle", health)}>
            {t("panel.health", health)}
          </span>
          {health.ambiguous > 0 ? (
            <span className="status-pill is-warn">
              {t("panel.ambiguous", { count: formatDrawingNumber(health.ambiguous, locale, decimalSeparator) })}
            </span>
          ) : null}
          <span style={spacerStyle} />
          {onAutoDraftDrawing ? (
            <div style={tierStyle} aria-label={t("panel.autoDimControls")}>
              <select
                aria-label={t("panel.autoDimDetail")}
                className="tool-btn is-compact"
                value={autoDimLevel}
                disabled={autoDrafting}
                onChange={(event) => setAutoDimLevel(event.currentTarget.value as AutoDimDetailLevel)}
              >
                <option value="envelope">{t("panel.envelope")}</option>
                <option value="essential">{t("panel.essential")}</option>
                <option value="full">{t("panel.full")}</option>
              </select>
              <select
                aria-label={t("panel.flatMode")}
                className="tool-btn is-compact"
                value={flatPatternMode}
                disabled={autoDrafting}
                onChange={(event) => setFlatPatternMode(event.currentTarget.value as FlatPatternDrawingMode)}
              >
                <option value="auto">{t("panel.flatAuto")}</option>
                <option value="combined">{t("panel.flatCombined")}</option>
                <option value="flat_only">{t("panel.flatOnly")}</option>
                <option value="disabled">{t("panel.flatDisabled")}</option>
              </select>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11 }}>
                <input
                  type="checkbox"
                  aria-label={t("panel.autoSectionAria")}
                  checked={autoSectionEnabled}
                  disabled={autoDrafting}
                  onChange={(event) => setAutoSectionEnabled(event.currentTarget.checked)}
                />
                <span>{t("panel.autoSection")}</span>
              </label>
              <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11 }}>
                <input
                  type="checkbox"
                  aria-label={t("panel.balloonsAria")}
                  checked={assemblyBalloonsEnabled}
                  disabled={autoDrafting}
                  onChange={(event) => setAssemblyBalloonsEnabled(event.currentTarget.checked)}
                />
                <span>{t("panel.balloons")}</span>
              </label>
              <select
                aria-label={t("panel.standardLabel")}
                className="tool-btn is-compact"
                value={selectedDrawingStandard}
                disabled={autoDrafting}
                onChange={(event) => {
                  const next = event.currentTarget.value as DrawingStandardChoice;
                  setDrawingStandardOverride(next === drawingStandard ? undefined : next);
                }}
              >
                {getDrawingStandardOptions(locale).map(({ id, label }) => (
                  <option key={id} value={id}>{label}</option>
                ))}
              </select>
              <button
                type="button"
                className="tool-btn is-compact"
                disabled={autoDrafting}
                aria-busy={autoDrafting}
                data-auto-draft-trigger="true"
                onClick={() => void onAutoDraftDrawing({
                  dimLevel: autoDimLevel,
                  autoSection: autoSectionEnabled,
                  drawingStandard: selectedDrawingStandard,
                  flatPatternMode,
                  assemblyBalloons: assemblyBalloonsEnabled,
                })}
              >
                {autoDrafting ? t("panel.autoDrafting") : t("panel.autoDraft")}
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
                  {t("panel.refresh")}
                </button>
              ) : null}
              {autoDraftStale ? (
                <span className="status-pill is-warn" role="status" data-auto-draft-stale="true">
                  {t("panel.autoDraftStale")}
                </span>
              ) : null}
              {isShowingSavedSheet && onExitSavedSheet && !onRenderSavedSheet ? (
                <button
                  type="button"
                  className="tool-btn is-compact"
                  onClick={onExitSavedSheet}
                >
                  {t("panel.backToPreview")}
                </button>
              ) : null}
            </div>
          ) : null}
          {onRenderSavedSheet && ((savedSheetIds && savedSheetIds.length > 0) || sheet?.sheetId) ? (
            <div style={tierStyle} aria-label={t("panel.savedDrawings")}>
              {savedSheetIds && savedSheetIds.length > 0 ? (
                <select
                  aria-label={t("panel.savedDrawingsSelect")}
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
                {renderingSavedSheet ? t("panel.rendering") : t("panel.render")}
              </button>
              {isShowingSavedSheet && onExitSavedSheet ? (
                <button
                  type="button"
                  className="tool-btn is-compact"
                  onClick={onExitSavedSheet}
                >
                  {t("panel.backToPreview")}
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
            {t("panel.exportSvg")}
          </button>
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={sheet === null}
            onClick={() => {
              if (sheet) onExportDxf?.(sheet, { drawingStandard: selectedDrawingStandard });
            }}
          >
            {t("panel.exportDxf")}
          </button>
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={!onExportPdf || pdfExporting}
            aria-busy={pdfExporting}
            onClick={() => void onExportPdf?.(svg, { drawingStandard: selectedDrawingStandard })}
          >
            {pdfExporting ? t("panel.exportingPdf") : t("panel.exportPdf")}
          </button>
        </header>

        {autoDimAudit || refreshAudit ? (
          <div aria-label={t("panel.auditAria")} style={toolbarStyle}>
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
                  {t("panel.sectionSuggestion", { label: sectionSuggestions[0]?.label ?? "", count: sectionSuggestions[0]?.exposed_feature_count ?? 0 })}
                </span>
                {onAutoDraftDrawing ? (
                  <button
                    type="button"
                    className="tool-btn is-compact"
                    disabled={autoDrafting}
                    onClick={() => {
                      setAutoSectionEnabled(true);
                      void onAutoDraftDrawing({
                        dimLevel: autoDimLevel,
                        autoSection: true,
                        drawingStandard: selectedDrawingStandard,
                        flatPatternMode,
                        assemblyBalloons: assemblyBalloonsEnabled,
                      });
                    }}
                  >
                    {t("panel.rebuildWithSection")}
                  </button>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : null}

        {titleBlockEntries.length > 0 ? (
          <div aria-label={t("panel.titleBlockAria")} style={tierStyle}>
            {titleBlockEntries.map(([key, value]) => (
              <span key={key} className="mini-badge" data-meta-key={key}>
                {key}: {value}
              </span>
            ))}
          </div>
        ) : null}

        <div style={toolbarStyle}>
          <div role="toolbar" aria-label={t("panel.viewFilter")} style={tierStyle}>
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
          <div role="toolbar" aria-label={t("panel.zoomControls")} style={tierStyle}>
            <button
              type="button"
              className="tool-btn is-compact"
              disabled={viewer.zoom <= MIN_DRAWING_ZOOM}
              onClick={() => setViewer((current) => zoomDrawingViewer(current, ZOOM_OUT_FACTOR))}
            >
              {t("viewport.zoomOut")}
            </button>
            <span className="mini-badge" data-zoom={viewer.zoom}>{formatZoom(viewer.zoom, locale, decimalSeparator)}</span>
            <button
              type="button"
              className="tool-btn is-compact"
              disabled={viewer.zoom >= MAX_DRAWING_ZOOM}
              onClick={() => setViewer((current) => zoomDrawingViewer(current, ZOOM_IN_FACTOR))}
            >
              {t("viewport.zoomIn")}
            </button>
            <button
              type="button"
              className="tool-btn is-compact"
              onClick={() => setViewer((current) => resetDrawingView(current))}
            >
              {t("panel.reset")}
            </button>
          </div>
          {diffOverlay || diffBundle ? (
            <div role="toolbar" aria-label={t("panel.overlayControls")} style={tierStyle}>
              {diffOverlay ? (
                <>
                  <button
                    type="button"
                    className={`mini-badge${diffState.enabled ? " is-ok" : ""}`}
                    aria-pressed={diffState.enabled}
                    onClick={() => setDiffState((current) => toggleDiffOverlay(current))}
                  >
                    {t("panel.overlay")}
                  </button>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11 }}>
                    <span>{t("panel.opacity", { percent: Math.round(diffState.opacity * 100) })}</span>
                    <input
                      type="range"
                      aria-label={t("panel.opacityAria")}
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
                      {t(`panel.bundle.${diffBundle.overall_status}`)}
                    </span>
                  ) : null}
                  {diffBundleStale ? (
                    <span className="status-pill is-warn" role="status" data-diff-stale-badge="true">
                      {t("panel.stale")}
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
                      ? t("panel.missingProjection", { view: formatDiffViewLabel(entry.view_name, locale), status: entry.status })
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
                        {formatDiffViewLabel(entry.view_name, locale)}
                      </button>
                    );
                  })}
                  {hasMissingViews ? (
                    <span className="status-pill is-warn" role="status">
                      {t("panel.missingViews", { views: diffBundle.missing_views!.map((view) => formatDiffViewLabel(view, locale)).join(t("panel.viewSeparator")) })}
                    </span>
                  ) : null}
                  {missingStep ? (
                    <span className="status-pill is-warn" role="status">
                      {t("panel.missingStep")}
                    </span>
                  ) : null}
                  {diffBundle.overall_status === "UNKNOWN" && !hasMissingViews && !missingStep ? (
                    <span className="status-pill is-warn" role="status">
                      {t("panel.insufficientEvidence")}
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
          <p style={emptyStyle}>{t("panel.noSheet")}</p>
        ) : svg.trim() === "" ? (
          <p style={emptyStyle}>{t("panel.noPreview")}</p>
        ) : (
          <div
            aria-label={t("panel.preview")}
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
                  aria-label={t("panel.reference")}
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
          <ul aria-label={t("panel.notes")} style={listStyle}>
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
            <h3 className="panel-card-title">{t("panel.dimensionDiff")}</h3>
            {diffBundleStale ? (
              <span className="status-pill is-warn" role="status" data-diff-stale-badge="true">
                {t("panel.diffStale")}
              </span>
            ) : null}
            {missingStep ? (
              <span className="status-pill is-warn" role="status">
                {t("panel.diffMissingStep")}
              </span>
            ) : diffItems.length === 0 && dimensionAudit?.status === "UNKNOWN" ? (
              <span className="status-pill is-warn" role="status">
                {dimensionAudit.message || t("panel.diffIncomplete")}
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
                {t("panel.diffSummary", {
                  passed: formatDrawingNumber(diffSummary.passed, locale, decimalSeparator),
                  total: formatDrawingNumber(diffSummary.total, locale, decimalSeparator),
                  max: formatDrawingNumber(diffSummary.maxAbsDeviationMm, locale, decimalSeparator, { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
                })}
              </span>
            )}
            <span style={spacerStyle} />
            <button
              type="button"
              className={`tool-btn is-compact${diffState.showOnlyFailed ? " is-active" : ""}`}
              aria-pressed={diffState.showOnlyFailed}
              onClick={() => setDiffState((current) => toggleShowOnlyFailedDiffs(current))}
            >
              {t("panel.failedOnly")}
            </button>
          </header>
          {visibleDiffItems.length === 0 ? (
            <p style={emptyStyle}>
              {diffItems.length === 0
                ? dimensionAudit?.message || (missingStep ? t("panel.diffMissingSolid") : t("panel.noTargets"))
                : t("panel.noFailed")}
            </p>
          ) : (
            <ul aria-label={t("panel.diffList")} style={listStyle}>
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
                        {t("panel.comparison", {
                          expected: formatDrawingNumber(item.expectedMm, locale, decimalSeparator, { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
                          measured: formatDrawingNumber(item.measuredMm, locale, decimalSeparator, { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
                        })}
                      </span>
                      <span className={badgeClass}>
                        {Number.isFinite(delta)
                          ? `${delta >= 0 ? "+" : ""}${formatDrawingNumber(delta, locale, decimalSeparator, { minimumFractionDigits: 2, maximumFractionDigits: 2 })} mm`
                          : "—"}
                      </span>
                    </button>
                    {item.status === "fail" && onRequestFixDimension ? (
                      <button
                        type="button"
                        className="tool-btn is-compact"
                        disabled={diffBundleStale}
                        title={diffBundleStale ? t("panel.fixStale") : undefined}
                        onClick={() => {
                          if (!diffBundleStale) onRequestFixDimension(item, buildAiFixPromptForDimension(item, locale));
                        }}
                      >
                        {t("panel.fix")}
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
          <h3 className="panel-card-title">{t("panel.associativeDimensions")}</h3>
          <span className="mini-badge">{formatDrawingNumber(visibleDimensions.length, locale, decimalSeparator)}</span>
          <button
            type="button"
            className={`tool-btn is-compact${viewer.showOnlyDangling ? " is-active" : ""}`}
            aria-pressed={viewer.showOnlyDangling}
            onClick={() => setViewer((current) => ({ ...current, showOnlyDangling: !current.showOnlyDangling }))}
          >
            {t("panel.danglingOnly")}
          </button>
        </header>
        {visibleDimensions.length === 0 ? (
          <p style={emptyStyle}>
            {dimensions.length === 0 ? t("panel.noDimensions") : t("panel.noMatchingDimensions")}
          </p>
        ) : (
          <ul aria-label={t("panel.dimensionList")} style={listStyle}>
            {visibleDimensions.map((item) => {
              const selected = item.id === viewer.selectedDimensionId;
              const originLabel = formatDimOriginLabel(item.origin, locale);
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
                    <span style={opStyle}>{formatNominalMm(item.nominalMm, locale, decimalSeparator)}</span>
                    <span style={opStyle}>{item.toleranceText.trim() || "—"}</span>
                    {originLabel ? (
                      <span className="mini-badge" data-dim-origin={item.origin}>
                        {originLabel}
                      </span>
                    ) : null}
                    {item.layoutLock && item.layoutLock !== "unlocked" ? (
                      <span className="mini-badge" data-dim-lock-badge={item.layoutLock}>
                        {formatDimLayoutLockLabel(item.layoutLock, locale)}
                      </span>
                    ) : null}
                    <span className={STATUS_CLASS[item.status]}>{t(`panel.binding.${item.status}`)}</span>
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
                        {locked ? t("panel.unlock") : t("panel.lock")}
                      </button>
                      <button
                        type="button"
                        className={`tool-btn is-compact${suppressed ? " is-active" : ""}`}
                        aria-pressed={suppressed}
                        disabled={autoDrafting}
                        data-dim-suppress-toggle={item.id}
                        onClick={() => void onToggleDimensionLock?.(item.id, toggleDimSuppressTarget(item.layoutLock))}
                      >
                        {suppressed ? t("panel.restore") : t("panel.hide")}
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
                    {item.topoRefId || t("panel.noTopoRef")}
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

function formatDrawingNumber(
  value: number,
  locale: DrawingLocale,
  decimalSeparator: "dot" | "locale",
  options?: { readonly minimumFractionDigits?: number; readonly maximumFractionDigits?: number },
): string {
  if (!Number.isFinite(value)) return "—";
  const normalized = Object.is(value, -0) ? 0 : value;
  const formatLocale = decimalSeparator === "locale" ? locale : "en";
  if (options?.maximumFractionDigits !== undefined) {
    return new Intl.NumberFormat(formatLocale, {
      minimumFractionDigits: options.minimumFractionDigits,
      maximumFractionDigits: options.maximumFractionDigits,
      useGrouping: false,
    }).format(normalized);
  }
  return new Intl.NumberFormat(formatLocale, {
    maximumFractionDigits: Number.isInteger(normalized) ? 0 : 15,
    useGrouping: false,
  }).format(normalized);
}

function formatZoom(zoom: number, locale: DrawingLocale, decimalSeparator: "dot" | "locale"): string {
  if (!Number.isFinite(zoom)) return "—";
  return `${formatDrawingNumber(Math.round(zoom * 100), locale, decimalSeparator)}%`;
}

function formatNominalMm(value: number, locale: DrawingLocale, decimalSeparator: "dot" | "locale"): string {
  if (!Number.isFinite(value)) return "—";
  return `${formatDrawingNumber(value, locale, decimalSeparator, { minimumFractionDigits: 2, maximumFractionDigits: 2 })} mm`;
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
