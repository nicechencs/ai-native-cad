import type { DrawingStandardId } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../../core/i18n/catalog.ts";
/**
 * Camera, filters, and health for one associative drawing sheet.
 *
 * The host owns the sheet SVG and the dimension rows. This module only
 * decides what the preview shows. It imports neither React nor the DOM,
 * so Node can test every transition directly.
 *
 * Status names follow `DimensionStatus` in `cad-render`:
 * `resolved` is `Resolved`, `dangling` is `Dangling`.
 * `ambiguous` is the dangling case whose anchor matched more than one face or edge.
 */

import type {
  AutoDimDetailLevel,
  AutoDimReportDto,
  AutoDimSectionSuggestionDto,
  DimLayoutLock,
  DimOriginKind,
  FlatPatternDrawingMode,
  RefreshDrawingReportDto,
} from "../../../../../packages/workbench-shared/src/projectTypes.ts";

export type {
  AutoDimDetailLevel,
  AutoDimReportDto,
  AutoDimSectionSuggestionDto,
  DimLayoutLock,
  DimOriginKind,
  FlatPatternDrawingMode,
  RefreshDrawingReportDto,
};

/** Projected view on a drawing sheet. `section_aa` is the A-A section. */
export type DrawingViewKind =
  | "front" | "top" | "right" | "iso" | "section_aa"
  | "left" | "bottom" | "back" | "auxiliary"
  | "half_section" | "stepped_section" | "local_section" | "removed_section" | "detail"
  | "flat_pattern";

/** Whether a callout is still tied to the current 3D model. */
export type DimensionBindingStatus = "resolved" | "dangling" | "ambiguous";

/** One projected/section/detail view instance on a drawing sheet. */
export interface DrawingViewInstance {
  readonly id: string;
  readonly kind: DrawingViewKind;
  readonly label: string;
}

/** One dimension or GD&T callout after the host has measured it. */
export interface DrawingDimensionItem {
  readonly id: string;
  readonly label: string;
  readonly nominalMm: number;
  /** Tolerance or GD&T frame text, for example `±0.05` or `⌖ ⌀0.02`. */
  readonly toleranceText: string;
  readonly status: DimensionBindingStatus;
  readonly topoRefId: string;
  readonly view: DrawingViewKind;
  readonly viewId?: string;
  readonly origin?: DimOriginKind;
  readonly layoutLock?: DimLayoutLock;
}

/** Sheet payload the preview can render without calling the kernel. */
export interface AssociativeDrawingSheetData {
  readonly sheetId: string;
  readonly title: string;
  /** Human scale label, for example `1:2`. */
  readonly scaleLabel: string;
  /** Vector sheet markup from the associative drawing renderer. */
  readonly svgMarkup: string;
  readonly views: readonly DrawingViewKind[];
  readonly viewInstances?: readonly { readonly id: string; readonly kind: DrawingViewKind; readonly label: string }[];
  readonly dimensions: readonly DrawingDimensionItem[];
  readonly summaryNotes?: readonly string[];
  readonly titleBlockMeta?: Readonly<Record<string, string>>;
  /** Serialized `GbtDrawingDocument` JSON enabling associative refresh and lock persistence. */
  readonly drawingJson?: string;
  /** Structured quality/coverage report from the latest auto-dimensioning pass. */
  readonly autoDimReport?: AutoDimReportDto;
  /** Structured summary from the latest associative refresh pass. */
  readonly refreshReport?: RefreshDrawingReportDto;
}

/** Active view filter: `"all"`, a `DrawingViewKind`, or a specific `viewInstances` ID. */
export type DrawingActiveView = DrawingViewKind | "all" | (string & {});

/** Camera and inspector filters for one open sheet. */
export interface DrawingViewerState {
  readonly activeView: DrawingActiveView;
  readonly zoom: number;
  readonly panX: number;
  readonly panY: number;
  readonly selectedDimensionId: string | null;
  readonly showOnlyDangling: boolean;
}

/** Smallest scale the sheet camera will apply. */
export const MIN_DRAWING_ZOOM = 0.25;

/** Largest scale the sheet camera will apply. */
export const MAX_DRAWING_ZOOM = 8;

const SCRIPT_NAME = "script";

/**
 * Open the whole sheet at 1:1.
 * Dangling callouts stay in the list until the user turns the filter on.
 * `sheet` is part of the call so a new sheet can rebuild this state.
 */
export function createInitialDrawingViewerState(sheet: AssociativeDrawingSheetData): DrawingViewerState {
  // An empty sheet and a sheet with views both start on All.
  // View tabs narrow the dimension list afterwards. They do not crop the SVG.
  const activeView: DrawingViewerState["activeView"] = sheet.views.length === 0 ? "all" : "all";
  return {
    activeView,
    zoom: 1,
    panX: 0,
    panY: 0,
    selectedDimensionId: null,
    showOnlyDangling: false,
  };
}

/**
 * Multiply the current zoom by `factor` and keep the result inside `[0.25, 8]`.
 * A factor that is not a positive finite number leaves the camera unchanged.
 */
export function zoomDrawingViewer(state: DrawingViewerState, factor: number): DrawingViewerState {
  if (!Number.isFinite(factor) || factor <= 0) return state;
  const zoom = clampDrawingZoom(state.zoom * factor);
  if (zoom === state.zoom) return state;
  return { ...state, zoom };
}

/** Move the sheet by a screen-pixel delta. A non-finite axis is ignored. */
export function panDrawingViewer(state: DrawingViewerState, dx: number, dy: number): DrawingViewerState {
  const panX = Number.isFinite(dx) ? state.panX + dx : state.panX;
  const panY = Number.isFinite(dy) ? state.panY + dy : state.panY;
  if (panX === state.panX && panY === state.panY) return state;
  return { ...state, panX, panY };
}

/** Return the camera to 1:1 with no pan. View filters and the selection stay. */
export function resetDrawingView(state: DrawingViewerState): DrawingViewerState {
  if (state.zoom === 1 && state.panX === 0 && state.panY === 0) return state;
  return { ...state, zoom: 1, panX: 0, panY: 0 };
}

/** Count resolved, dangling, and ambiguous callouts. */
export function summarizeDimensionHealth(dimensions: readonly DrawingDimensionItem[]): {
  total: number;
  resolved: number;
  dangling: number;
  ambiguous: number;
  allHealthy: boolean;
} {
  let resolved = 0;
  let dangling = 0;
  let ambiguous = 0;
  for (const dimension of dimensions) {
    switch (dimension.status) {
      case "resolved":
        resolved += 1;
        break;
      case "dangling":
        dangling += 1;
        break;
      case "ambiguous":
        ambiguous += 1;
        break;
      default: {
        const unexpected: never = dimension.status;
        void unexpected;
        break;
      }
    }
  }
  return {
    total: dimensions.length,
    resolved,
    dangling,
    ambiguous,
    allHealthy: dangling === 0 && ambiguous === 0 && resolved === dimensions.length,
  };
}

/**
 * Keep callouts for the active view (matching by `viewId` when `viewInstances` or
 * instance IDs are used, or by `DrawingViewKind` when `viewInstances` is omitted).
 * `showOnlyDangling` keeps rows whose status is `dangling` and hides resolved and ambiguous rows.
 * Input order is preserved.
 */
export function filterDrawingDimensions(
  dimensions: readonly DrawingDimensionItem[],
  activeView: DrawingActiveView,
  showOnlyDangling: boolean,
  viewInstances?: readonly DrawingViewInstance[],
): readonly DrawingDimensionItem[] {
  const matchedInstance =
    activeView !== "all" && viewInstances
      ? viewInstances.find((view) => view.id === activeView)
      : undefined;
  const kindInstanceCount = matchedInstance && viewInstances
    ? viewInstances.filter((view) => view.kind === matchedInstance.kind).length
    : 0;
  const hasMatchingViewId =
    activeView !== "all" && !matchedInstance
      ? dimensions.some((dimension) => dimension.viewId === activeView)
      : false;

  return dimensions.filter((dimension) => {
    if (activeView !== "all") {
      if (matchedInstance) {
        if (dimension.viewId !== undefined && dimension.viewId !== "") {
          if (dimension.viewId !== matchedInstance.id) return false;
        } else if (
          dimension.view !== matchedInstance.kind
          || (matchedInstance.id !== matchedInstance.kind && kindInstanceCount > 1)
        ) {
          return false;
        }
      } else if (dimension.viewId !== undefined && dimension.viewId !== "") {
        if (hasMatchingViewId) {
          if (dimension.viewId !== activeView) return false;
        } else if (dimension.viewId !== activeView && dimension.view !== activeView) {
          return false;
        }
      } else if (dimension.view !== activeView) {
        return false;
      }
    }
    if (showOnlyDangling && dimension.status !== "dangling") return false;
    return true;
  });
}

/**
 * Remove active content from a drawing SVG.
 * `<script>` elements and `on…` event attributes are dropped.
 * `javascript:` links are cleared. `orient` on markers is kept, and text nodes are not rewritten.
 */
export function sanitizeDrawingSvg(rawSvg: string): string {
  if (rawSvg === "") return "";
  return stripDangerousAttributes(stripScriptElements(rawSvg));
}

export type DrawingLocale = NonNullable<Parameters<typeof translateStudio>[2]>;

export function translateDrawing(key: string, params: Parameters<typeof translateStudio>[1], locale: DrawingLocale): string {
  return translateStudio(`drawing.${key}`, params, locale);
}

export type DrawingStandardChoice = DrawingStandardId;

const DRAWING_STANDARD_OPTIONS = [
  ["auto", "panel.standardAuto"],
  ["gbt", "panel.standardGbt"],
  ["din_iso", "panel.standardDinIso"],
  ["jis", "panel.standardJis"],
  ["asme", "panel.standardAsme"],
] as const satisfies readonly (readonly [DrawingStandardChoice, string])[];

export function getDrawingStandardOptions(locale: DrawingLocale) {
  return DRAWING_STANDARD_OPTIONS.map(([id, key]) => ({ id, label: translateDrawing(key, undefined, locale) }));
}

const DIM_ORIGIN_KEYS: Readonly<Record<DimOriginKind, string>> = {
  auto_envelope: "drawing.sheet.origin.auto_envelope",
  auto_parametric: "drawing.sheet.origin.auto_parametric",
  auto_brep: "drawing.sheet.origin.auto_brep",
  projected_pmi: "drawing.sheet.origin.projected_pmi",
  manual: "drawing.sheet.origin.manual",
  ai_agent: "drawing.sheet.origin.ai_agent",
};

const DIM_LAYOUT_LOCK_KEYS: Readonly<Record<DimLayoutLock, string>> = {
  unlocked: "drawing.sheet.layout.unlocked",
  text_position_locked: "drawing.sheet.layout.text_position_locked",
  view_locked: "drawing.sheet.layout.view_locked",
  fully_locked: "drawing.sheet.layout.fully_locked",
  suppressed: "drawing.sheet.layout.suppressed",
};

export function formatDimOriginLabel(origin: DimOriginKind | undefined, locale: DrawingLocale = "zh-CN"): string {
  if (!origin) return "";
  const key = DIM_ORIGIN_KEYS[origin];
  return key ? translateStudio(key, undefined, locale) : origin;
}

export function formatDimLayoutLockLabel(lock: DimLayoutLock | undefined, locale: DrawingLocale = "zh-CN"): string {
  if (!lock) return "";
  const key = DIM_LAYOUT_LOCK_KEYS[lock];
  return key ? translateStudio(key, undefined, locale) : lock;
}

export function isDimLocked(lock: DimLayoutLock | undefined): boolean {
  return lock === "fully_locked" || lock === "text_position_locked" || lock === "view_locked";
}

export function isDimSuppressed(lock: DimLayoutLock | undefined): boolean {
  return lock === "suppressed";
}

export function toggleDimLockTarget(current: DimLayoutLock | undefined): DimLayoutLock {
  return isDimLocked(current) ? "unlocked" : "fully_locked";
}

export function toggleDimSuppressTarget(current: DimLayoutLock | undefined): DimLayoutLock {
  return isDimSuppressed(current) ? "unlocked" : "suppressed";
}

/**
 * Update `binding.layout_lock` on a specific dimension inside serialized `GbtDrawingDocument` JSON.
 * Returns the updated JSON string, or `null` if the document cannot be parsed or the dimension lacks a binding.
 */
export function applyDimensionLockToDrawingJson(
  drawingJson: string,
  dimensionId: string,
  nextLock: DimLayoutLock,
): string | null {
  if (!drawingJson.trim() || !dimensionId.trim()) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(drawingJson);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const doc = parsed as { explicit_dimensions?: unknown };
  if (!Array.isArray(doc.explicit_dimensions)) return null;
  let updated = false;
  for (const entry of doc.explicit_dimensions) {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) continue;
    const dim = entry as { id?: unknown; binding?: unknown };
    if (dim.id !== dimensionId) continue;
    if (!dim.binding || typeof dim.binding !== "object" || Array.isArray(dim.binding)) {
      return null;
    }
    (dim.binding as Record<string, unknown>).layout_lock = nextLock;
    updated = true;
    break;
  }
  if (!updated) return null;
  return JSON.stringify(doc, null, 2);
}

/** Compact audit summary derived from `AutoDimReportDto`. */
export function summarizeAutoDimAudit(report: AutoDimReportDto, locale: DrawingLocale = "zh-CN"): {
  readonly healthy: boolean;
  readonly label: string;
  readonly breakdownLabel: string;
  readonly sectionSuggestionCount: number;
} {
  const balloonCrossings = report.balloon_crossing_count ?? 0;
  const healthy =
    report.overlap_count === 0
    && report.out_of_sheet_count === 0
    && report.hidden_line_dim_count === 0
    && report.dangling_count === 0
    && balloonCrossings === 0;
  const label = translateStudio("drawing.sheet.audit.summary", {
    total: report.total_generated,
    overlap: report.overlap_count,
    outside: report.out_of_sheet_count,
    hidden: report.hidden_line_dim_count,
  }, locale);
  const parts: string[] = [];
  if (report.envelope_count > 0) parts.push(translateStudio("drawing.sheet.audit.envelope", { count: report.envelope_count }, locale));
  if (report.parametric_count > 0) parts.push(translateStudio("drawing.sheet.audit.parametric", { count: report.parametric_count }, locale));
  if (report.brep_count > 0) parts.push(translateStudio("drawing.sheet.audit.brep", { count: report.brep_count }, locale));
  if (report.pmi_projected_count > 0) parts.push(translateStudio("drawing.sheet.audit.pmi", { count: report.pmi_projected_count }, locale));
  if ((report.bend_line_dim_count ?? 0) > 0) parts.push(translateStudio("drawing.sheet.audit.bendDimensions", { count: report.bend_line_dim_count }, locale));
  if ((report.bend_table_row_count ?? 0) > 0) parts.push(translateStudio("drawing.sheet.audit.bendTable", { count: report.bend_table_row_count }, locale));
  if ((report.bom_item_count ?? 0) > 0) {
    parts.push(translateStudio("drawing.sheet.audit.bom", {
      items: report.bom_item_count,
      balloons: report.balloon_count ?? 0,
      crossings: balloonCrossings,
    }, locale));
  }
  return {
    healthy,
    label,
    breakdownLabel: parts.join(" · "),
    sectionSuggestionCount: report.section_suggestions?.length ?? 0,
  };
}

/** Compact summary derived from `RefreshDrawingReportDto`. */
export function summarizeRefreshReport(report: RefreshDrawingReportDto, locale: DrawingLocale = "zh-CN"): {
  readonly healthy: boolean;
  readonly label: string;
} {
  const danglingTotal = report.dangling + (report.ambiguous ?? 0);
  const parts = [translateStudio("drawing.sheet.refresh.updated", { count: report.updated }, locale)];
  if (report.preserved_locked > 0) parts.push(translateStudio("drawing.sheet.refresh.locked", { count: report.preserved_locked }, locale));
  if (report.suppressed > 0) parts.push(translateStudio("drawing.sheet.refresh.suppressed", { count: report.suppressed }, locale));
  if (danglingTotal > 0) parts.push(translateStudio("drawing.sheet.refresh.dangling", { count: danglingTotal }, locale));
  return {
    healthy: danglingTotal === 0,
    label: translateStudio("drawing.sheet.refresh.summary", { details: parts.join(" · ") }, locale),
  };
}

function clampDrawingZoom(value: number): number {
  if (!Number.isFinite(value)) return 1;
  if (value < MIN_DRAWING_ZOOM) return MIN_DRAWING_ZOOM;
  if (value > MAX_DRAWING_ZOOM) return MAX_DRAWING_ZOOM;
  return value;
}

function stripScriptElements(source: string): string {
  const lower = source.toLowerCase();
  let cursor = 0;
  let out = "";
  while (cursor < source.length) {
    const open = lower.indexOf("<script", cursor);
    if (open === -1) {
      out += source.slice(cursor);
      break;
    }
    const boundary = lower[open + 7];
    const isScriptTag = boundary === undefined
      || boundary === ">"
      || boundary === "/"
      || /\s/.test(boundary);
    if (!isScriptTag) {
      out += source.slice(cursor, open + 7);
      cursor = open + 7;
      continue;
    }
    out += source.slice(cursor, open);
    const tagEnd = findTagEnd(source, open);
    if (tagEnd === -1) break;
    if (source[tagEnd - 1] === "/") {
      cursor = tagEnd + 1;
      continue;
    }
    const close = findClosingTag(lower, SCRIPT_NAME, tagEnd + 1);
    if (close === -1) break;
    const closeEnd = findTagEnd(source, close);
    cursor = closeEnd === -1 ? source.length : closeEnd + 1;
  }
  return out;
}

function stripDangerousAttributes(source: string): string {
  let cursor = 0;
  let out = "";
  while (cursor < source.length) {
    const open = source.indexOf("<", cursor);
    if (open === -1) {
      out += source.slice(cursor);
      break;
    }
    out += source.slice(cursor, open);
    const end = findTagEnd(source, open);
    if (end === -1) {
      out += source.slice(open);
      break;
    }
    const tag = source.slice(open, end + 1);
    const keepWholeTag = tag.startsWith("</") || tag.startsWith("<!") || tag.startsWith("<?");
    out += keepWholeTag ? tag : cleanStartTag(tag);
    cursor = end + 1;
  }
  return out;
}

function cleanStartTag(tag: string): string {
  const withoutEvents = tag.replace(
    /\s+on(?!ient\b)[a-z][\w:-]*\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'=<>`]+)/gi,
    "",
  );
  return withoutEvents.replace(
    /(\s(?:xlink:href|href)\s*=\s*)(?:"\s*javascript:[^"]*"|'\s*javascript:[^']*'|javascript:[^\s>]*)/gi,
    '$1""',
  );
}

/** Index of the closing tag whose name matches, or -1. The source must already be lower-case. */
function findClosingTag(lowerSource: string, name: string, from: number): number {
  const needle = `</${name}`;
  let cursor = from;
  while (cursor < lowerSource.length) {
    const close = lowerSource.indexOf(needle, cursor);
    if (close === -1) return -1;
    const boundary = lowerSource[close + needle.length];
    if (boundary === undefined || boundary === ">" || boundary === "/" || /\s/.test(boundary)) {
      return close;
    }
    cursor = close + needle.length;
  }
  return -1;
}

/** Index of the `>` that ends the tag starting at `open`, respecting quotes. */
function findTagEnd(source: string, open: number): number {
  let quote: "\"" | "'" | null = null;
  for (let index = open + 1; index < source.length; index += 1) {
    const char = source[index];
    if (quote !== null) {
      if (char === quote) quote = null;
      continue;
    }
    if (char === "\"" || char === "'") {
      quote = char;
      continue;
    }
    if (char === ">") return index;
  }
  return -1;
}
