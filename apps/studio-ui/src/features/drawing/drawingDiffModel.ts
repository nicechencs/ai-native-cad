import { translateStudio } from "../../core/i18n/catalog.ts";
/**
 * Pure state and summary logic for overlaying 2D reference drawing geometry on
 * 3D associative HLR views and reviewing per-dimension deviations.
 *
 * Kept free of React/DOM imports so Node unit tests exercise all math directly.
 */

import { sanitizeDrawingSvg } from "./drawingSheetModel.ts";

type DrawingLocale = NonNullable<Parameters<typeof translateStudio>[2]>;

export type DiffVerdict = "pass" | "fail" | "unknown";

export interface DrawingDiffDimensionItem {
  readonly id: string;
  readonly label: string;
  readonly view: string;
  readonly expectedMm: number;
  readonly measuredMm: number;
  readonly toleranceMm: number;
  readonly status: DiffVerdict;
  readonly featureId?: string;
}

export interface DrawingDiffOverlayInput {
  readonly referenceSvgMarkup: string;
  readonly meanChamferError?: number;
  readonly p95HausdorffError?: number;
  readonly dimensions: readonly DrawingDiffDimensionItem[];
}

export interface DrawingDiffOverlayState {
  readonly enabled: boolean;
  readonly opacity: number;
  readonly showOnlyFailed: boolean;
  readonly selectedDiffId: string | null;
}

export interface DrawingDiffSummary {
  readonly total: number;
  readonly passed: number;
  readonly failed: number;
  readonly unknown: number;
  readonly maxAbsDeviationMm: number;
  readonly allPassed: boolean;
}

export const MIN_OVERLAY_OPACITY = 0.1;
export const MAX_OVERLAY_OPACITY = 0.9;
export const DEFAULT_OVERLAY_OPACITY = 0.45;

export function createInitialDiffOverlayState(
  enabled = true,
  opacity = DEFAULT_OVERLAY_OPACITY,
): DrawingDiffOverlayState {
  return {
    enabled,
    opacity: clampOpacity(opacity),
    showOnlyFailed: false,
    selectedDiffId: null,
  };
}

export function clampOpacity(raw: number): number {
  if (!Number.isFinite(raw)) return DEFAULT_OVERLAY_OPACITY;
  const clamped = Math.min(MAX_OVERLAY_OPACITY, Math.max(MIN_OVERLAY_OPACITY, raw));
  return Math.round(clamped * 100) / 100;
}

export function toggleDiffOverlay(state: DrawingDiffOverlayState): DrawingDiffOverlayState {
  return { ...state, enabled: !state.enabled };
}

export function setDiffOverlayOpacity(
  state: DrawingDiffOverlayState,
  opacity: number,
): DrawingDiffOverlayState {
  const nextOpacity = clampOpacity(opacity);
  if (nextOpacity === state.opacity) return state;
  return { ...state, opacity: nextOpacity };
}

export function toggleShowOnlyFailedDiffs(state: DrawingDiffOverlayState): DrawingDiffOverlayState {
  return { ...state, showOnlyFailed: !state.showOnlyFailed };
}

export function selectDiffDimension(
  state: DrawingDiffOverlayState,
  diffId: string | null,
): DrawingDiffOverlayState {
  if (state.selectedDiffId === diffId) return state;
  return { ...state, selectedDiffId: diffId };
}

export function computeDeviationMm(item: DrawingDiffDimensionItem): number {
  if (!Number.isFinite(item.measuredMm) || !Number.isFinite(item.expectedMm)) return Number.NaN;
  return item.measuredMm - item.expectedMm;
}

export function summarizeDiffOverlay(
  dimensions: readonly DrawingDiffDimensionItem[],
): DrawingDiffSummary {
  let passed = 0;
  let failed = 0;
  let unknown = 0;
  let maxAbsDeviationMm = 0;

  for (const item of dimensions) {
    if (item.status === "pass") passed += 1;
    else if (item.status === "fail") failed += 1;
    else unknown += 1;

    const delta = computeDeviationMm(item);
    if (Number.isFinite(delta)) {
      maxAbsDeviationMm = Math.max(maxAbsDeviationMm, Math.abs(delta));
    }
  }

  return {
    total: dimensions.length,
    passed,
    failed,
    unknown,
    maxAbsDeviationMm: Math.round(maxAbsDeviationMm * 1000) / 1000,
    allPassed: dimensions.length > 0 && failed === 0 && unknown === 0,
  };
}

export function filterDiffDimensions(
  dimensions: readonly DrawingDiffDimensionItem[],
  showOnlyFailed: boolean,
): readonly DrawingDiffDimensionItem[] {
  if (!showOnlyFailed) return dimensions;
  return dimensions.filter((item) => item.status === "fail");
}

export function sanitizeReferenceOverlaySvg(svgMarkup: string): string {
  return sanitizeDrawingSvg(svgMarkup);
}

export function buildAiFixPromptForDimension(
  item: DrawingDiffDimensionItem,
  locale: DrawingLocale = "zh-CN",
): string {
  const delta = computeDeviationMm(item);
  const deltaText = Number.isFinite(delta)
    ? translateStudio("drawing.diff.distance", { value: `${delta >= 0 ? "+" : ""}${delta.toFixed(2)}` }, locale)
    : translateStudio("drawing.diff.unknownDeviation", undefined, locale);
  const feature = item.featureId?.trim();
  const featureHint = feature ? translateStudio("drawing.diff.relatedFeature", { feature }, locale) : "";
  return translateStudio("drawing.diff.fixPrompt", {
    dimension: item.label || item.id,
    featureHint,
    measured: item.measuredMm.toFixed(2),
    expected: item.expectedMm.toFixed(2),
    tolerance: item.toleranceMm.toFixed(2),
    deviation: deltaText,
  }, locale);
}

export type DfmSeverity = "info" | "warning" | "error";

export interface DfmFindingSummary {
  readonly code: string;
  readonly severity: DfmSeverity;
  readonly message: string;
  readonly domain?: string;
}

export type DrawingDiffViewStatus = "PASS" | "FAIL" | "UNKNOWN";

export interface DrawingDiffViewEntry {
  readonly view_name: string;
  readonly status: DrawingDiffViewStatus;
  readonly mean_chamfer_error?: number;
  readonly p95_hausdorff_error?: number;
  readonly aspect_delta?: number;
  readonly pdf_segment_count?: number;
  readonly hlr_segment_count?: number;
  readonly missing_evidence?: boolean;
  readonly remediation?: string;
}

export interface DrawingDiffDimensionAudit {
  readonly status?: string;
  readonly code?: string;
  readonly message?: string;
  readonly checked_count?: number;
  readonly max_abs_error_mm?: number;
  readonly dimensions?: readonly DrawingDiffDimensionItem[];
  readonly failed?: string[];
  readonly missing_step?: boolean;
}

export interface DrawingDiffDfmAudit {
  readonly status: DrawingDiffViewStatus;
  readonly checked_domains?: readonly string[];
  readonly findings?: readonly DfmFindingSummary[];
}

export interface DrawingDiffBundleV1 {
  readonly schema_version: 1;
  readonly part_name: string;
  readonly overall_status?: DrawingDiffViewStatus;
  readonly active_view?: string;
  readonly required_views?: readonly string[];
  readonly missing_views?: readonly string[];
  readonly views: DrawingDiffViewEntry[];
  readonly dimension_audit?: DrawingDiffDimensionAudit;
  readonly dfm_audit?: DrawingDiffDfmAudit;
  readonly dfm_findings?: DfmFindingSummary[];
}

export interface DfmFindingsSummary {
  readonly total: number;
  readonly errorCount: number;
  readonly warningCount: number;
  readonly worstSeverity: "none" | DfmSeverity;
  readonly label: string;
  readonly status?: DrawingDiffViewStatus;
}

const DIFF_VIEW_KEYS: Readonly<Record<string, string>> = {
  front: "drawing.diff.view.front",
  top: "drawing.diff.view.top",
  right: "drawing.diff.view.right",
  left: "drawing.diff.view.left",
  back: "drawing.diff.view.back",
  bottom: "drawing.diff.view.bottom",
  iso: "drawing.diff.view.iso",
};

export function formatDiffViewLabel(viewName: string, locale: DrawingLocale = "zh-CN"): string {
  const name = viewName.trim().toLowerCase();
  return Object.hasOwn(DIFF_VIEW_KEYS, name) ? translateStudio(DIFF_VIEW_KEYS[name], undefined, locale) : viewName;
}

export function parseDrawingDiffBundleJson(raw: unknown): DrawingDiffBundleV1 | null {
  let candidate: unknown = raw;
  if (typeof raw === "string") {
    try {
      candidate = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  if (!isPlainRecord(candidate)) return null;
  if (candidate.schema_version !== 1) return null;
  if (typeof candidate.part_name !== "string" || candidate.part_name.trim() === "") return null;
  if (!Array.isArray(candidate.views)) return null;

  const views = candidate.views
    .map(coerceDiffViewEntry)
    .filter((entry): entry is DrawingDiffViewEntry => entry !== null);

  const overall_status =
    candidate.overall_status !== undefined ? coerceViewStatus(candidate.overall_status) : undefined;
  const active_view = nonEmptyString(candidate.active_view);
  const required_views = coerceStringArray(candidate.required_views);
  const missing_views = coerceStringArray(candidate.missing_views);
  const dimension_audit = coerceDimensionAudit(candidate.dimension_audit);
  const dfm_audit = coerceDfmAudit(candidate.dfm_audit);
  const dfm_findings = Array.isArray(candidate.dfm_findings)
    ? candidate.dfm_findings
        .map(coerceDfmFinding)
        .filter((item): item is DfmFindingSummary => item !== null)
    : undefined;

  return {
    schema_version: 1,
    part_name: candidate.part_name.trim(),
    ...(overall_status !== undefined ? { overall_status } : {}),
    ...(active_view !== undefined ? { active_view } : {}),
    ...(required_views !== undefined ? { required_views } : {}),
    ...(missing_views !== undefined ? { missing_views } : {}),
    views,
    ...(dimension_audit !== undefined ? { dimension_audit } : {}),
    ...(dfm_audit !== undefined ? { dfm_audit } : {}),
    ...(dfm_findings !== undefined ? { dfm_findings } : {}),
  };
}

export function summarizeDfmFindings(
  findings: readonly DfmFindingSummary[],
  auditStatus?: DrawingDiffViewStatus,
  locale: DrawingLocale = "zh-CN",
): DfmFindingsSummary {
  let errorCount = 0;
  let warningCount = 0;
  for (const item of findings) {
    if (item.severity === "error") errorCount += 1;
    else if (item.severity === "warning") warningCount += 1;
  }
  const total = findings.length;
  const worstSeverity: DfmFindingsSummary["worstSeverity"] =
    total === 0 ? "none" : errorCount > 0 ? "error" : warningCount > 0 ? "warning" : "info";
  const label =
    total === 0 && auditStatus === "UNKNOWN"
      ? translateStudio("drawing.diff.dfmUnchecked", undefined, locale)
      : translateStudio("drawing.diff.dfmCount", { count: total }, locale);
  return {
    total,
    errorCount,
    warningCount,
    worstSeverity,
    label,
    ...(auditStatus !== undefined ? { status: auditStatus } : {}),
  };
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function nonEmptyString(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed === "" ? undefined : trimmed;
}

function finiteNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function coerceStringArray(value: unknown): readonly string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  return value
    .map(nonEmptyString)
    .filter((item): item is string => item !== undefined);
}

function coerceViewStatus(value: unknown): DrawingDiffViewStatus {
  if (typeof value !== "string") return "UNKNOWN";
  const upper = value.trim().toUpperCase();
  if (upper === "PASS") return "PASS";
  if (upper === "FAIL") return "FAIL";
  return "UNKNOWN";
}

function coerceDiffViewEntry(raw: unknown): DrawingDiffViewEntry | null {
  if (!isPlainRecord(raw)) return null;
  const view_name = nonEmptyString(raw.view_name);
  if (view_name === undefined) return null;
  const mean_chamfer_error = finiteNumber(raw.mean_chamfer_error);
  const p95_hausdorff_error = finiteNumber(raw.p95_hausdorff_error);
  const aspect_delta = finiteNumber(raw.aspect_delta);
  const pdf_segment_count = finiteNumber(raw.pdf_segment_count);
  const hlr_segment_count = finiteNumber(raw.hlr_segment_count);
  const missing_evidence = typeof raw.missing_evidence === "boolean" ? raw.missing_evidence : undefined;
  const remediation = nonEmptyString(raw.remediation);
  return {
    view_name,
    status: coerceViewStatus(raw.status),
    ...(mean_chamfer_error !== undefined ? { mean_chamfer_error } : {}),
    ...(p95_hausdorff_error !== undefined ? { p95_hausdorff_error } : {}),
    ...(aspect_delta !== undefined ? { aspect_delta } : {}),
    ...(pdf_segment_count !== undefined ? { pdf_segment_count } : {}),
    ...(hlr_segment_count !== undefined ? { hlr_segment_count } : {}),
    ...(missing_evidence !== undefined ? { missing_evidence } : {}),
    ...(remediation !== undefined ? { remediation } : {}),
  };
}

function coerceDiffVerdict(raw: unknown): DiffVerdict | undefined {
  if (typeof raw !== "string") return undefined;
  const lower = raw.trim().toLowerCase();
  if (lower === "pass") return "pass";
  if (lower === "fail") return "fail";
  if (lower === "unknown") return "unknown";
  return undefined;
}

function coerceDiffDimensionItem(raw: unknown): DrawingDiffDimensionItem | null {
  if (!isPlainRecord(raw)) return null;
  const id = nonEmptyString(raw.id);
  if (id === undefined) return null;
  const expectedMm = finiteNumber(raw.expected_mm) ?? finiteNumber(raw.expectedMm);
  const measuredMm = finiteNumber(raw.measured_mm) ?? finiteNumber(raw.measuredMm);
  if (expectedMm === undefined || measuredMm === undefined) return null;
  const toleranceMm = finiteNumber(raw.tolerance_mm) ?? finiteNumber(raw.toleranceMm) ?? 0;
  const label = nonEmptyString(raw.label) ?? id;
  const view = nonEmptyString(raw.view) ?? "";
  const status: DiffVerdict =
    coerceDiffVerdict(raw.status) ??
    (typeof raw.passed === "boolean" ? (raw.passed ? "pass" : "fail") : "unknown");
  const featureId = nonEmptyString(raw.feature_id) ?? nonEmptyString(raw.featureId);
  return {
    id,
    label,
    view,
    expectedMm,
    measuredMm,
    toleranceMm,
    status,
    ...(featureId !== undefined ? { featureId } : {}),
  };
}

function coerceDimensionAudit(raw: unknown): DrawingDiffDimensionAudit | undefined {
  if (!isPlainRecord(raw)) return undefined;
  const status = nonEmptyString(raw.status);
  const code = nonEmptyString(raw.code);
  const message = nonEmptyString(raw.message);
  const checked_count = finiteNumber(raw.checked_count);
  const max_abs_error_mm = finiteNumber(raw.max_abs_error_mm);
  const dimensions = Array.isArray(raw.dimensions)
    ? raw.dimensions
        .map(coerceDiffDimensionItem)
        .filter((item): item is DrawingDiffDimensionItem => item !== null)
    : undefined;
  const failed = Array.isArray(raw.failed)
    ? raw.failed.filter((item): item is string => typeof item === "string")
    : undefined;
  const missing_step = typeof raw.missing_step === "boolean" ? raw.missing_step : undefined;
  return {
    ...(status !== undefined ? { status } : {}),
    ...(code !== undefined ? { code } : {}),
    ...(message !== undefined ? { message } : {}),
    ...(checked_count !== undefined ? { checked_count } : {}),
    ...(max_abs_error_mm !== undefined ? { max_abs_error_mm } : {}),
    ...(dimensions !== undefined ? { dimensions } : {}),
    ...(failed !== undefined ? { failed } : {}),
    ...(missing_step !== undefined ? { missing_step } : {}),
  };
}

function coerceDfmAudit(raw: unknown): DrawingDiffDfmAudit | undefined {
  if (!isPlainRecord(raw)) return undefined;
  const status = coerceViewStatus(raw.status);
  const checked_domains = coerceStringArray(raw.checked_domains);
  const findings = Array.isArray(raw.findings)
    ? raw.findings
        .map(coerceDfmFinding)
        .filter((item): item is DfmFindingSummary => item !== null)
    : undefined;
  return {
    status,
    ...(checked_domains !== undefined ? { checked_domains } : {}),
    ...(findings !== undefined ? { findings } : {}),
  };
}

function coerceDfmSeverity(value: unknown): DfmSeverity {
  if (typeof value !== "string") return "info";
  const lower = value.trim().toLowerCase();
  if (lower === "error" || lower === "err") return "error";
  if (lower === "warning" || lower === "warn") return "warning";
  return "info";
}

function coerceDfmFinding(raw: unknown): DfmFindingSummary | null {
  if (!isPlainRecord(raw)) return null;
  const code = nonEmptyString(raw.code);
  if (code === undefined) return null;
  const message = typeof raw.message === "string" ? raw.message : "";
  const domain = nonEmptyString(raw.domain);
  return {
    code,
    severity: coerceDfmSeverity(raw.severity),
    message,
    ...(domain !== undefined ? { domain } : {}),
  };
}
