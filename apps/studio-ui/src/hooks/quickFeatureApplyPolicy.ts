import { SUPPORTED_LOCALES, type SupportedLocale } from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../core/i18n/catalog.ts";

/**
 * Guardrails determining when the workbench may apply a quick feature to the current
 * KCL source using the current viewport selection.
 *
 * The displayed mesh may be the last accepted solid after a compile error.
 * Selection ids from that mesh must not be written into a different / failing
 * source.
 */
export interface QuickFeatureApplyInput {
  readonly diagnosticsStatus?: string;
  readonly showingLastAccepted: boolean;
  readonly transportError: boolean;
  readonly compilePending?: boolean;
  readonly displayedRevision?: number;
  readonly sourceRevision?: number;
}

export type QuickFeatureRejectReasonCode =
  | "transport_failure"
  | "stale_selection"
  | "pending_compile"
  | "missing_target";

export type QuickFeatureApplyDecision =
  | { readonly ok: true }
  | { readonly ok: false; readonly reason: string };

const REASON_KEYS: Readonly<Record<QuickFeatureRejectReasonCode, string>> = {
  stale_selection: "modeling.quickFeature.staleSelection",
  pending_compile: "modeling.quickFeature.pendingCompile",
  transport_failure: "modeling.quickFeature.transportFailure",
  missing_target: "modeling.quickFeature.missingTarget",
};

const UNAVAILABLE_FEATURE_SUMMARIES = new Set(
  SUPPORTED_LOCALES.map((loc) => translateStudio("common.workbenchAction.featureUnavailable", undefined, loc)),
);

export const MISSING_TARGET_REASON = translateStudio("modeling.quickFeature.missingTarget");

export function getQuickFeatureRejectReason(
  code: QuickFeatureRejectReasonCode,
  locale?: SupportedLocale,
): string {
  return translateStudio(REASON_KEYS[code], undefined, locale);
}

export function canApplyQuickFeatureCode(
  input: QuickFeatureApplyInput,
): { readonly ok: true } | { readonly ok: false; readonly reasonCode: QuickFeatureRejectReasonCode } {
  if (input.transportError) {
    return { ok: false, reasonCode: "transport_failure" };
  }
  if (input.showingLastAccepted || input.diagnosticsStatus === "error") {
    return { ok: false, reasonCode: "stale_selection" };
  }
  if (input.diagnosticsStatus !== "ok") {
    return { ok: false, reasonCode: "stale_selection" };
  }
  const revisionsKnown =
    input.displayedRevision !== undefined && input.sourceRevision !== undefined;
  if (input.compilePending === true || (revisionsKnown && input.displayedRevision !== input.sourceRevision)) {
    return { ok: false, reasonCode: "pending_compile" };
  }
  return { ok: true };
}

export function canApplyQuickFeature(
  input: QuickFeatureApplyInput,
  locale?: SupportedLocale,
): QuickFeatureApplyDecision {
  const decision = canApplyQuickFeatureCode(input);
  return decision.ok
    ? decision
    : { ok: false, reason: getQuickFeatureRejectReason(decision.reasonCode, locale) };
}

export function isKclDressupDashboardKind(kind: string): kind is "hole" | "fillet" | "chamfer" {
  return kind === "hole" || kind === "fillet" || kind === "chamfer";
}

export interface DashboardDressupCommitInput {
  readonly kind: string;
  readonly references: readonly string[];
  readonly isIrSchema: boolean;
  readonly kclSource: string;
  readonly nextKclSource: string | null;
  readonly planSummary: string;
  readonly applicable?: boolean;
  readonly applyInput: QuickFeatureApplyInput;
}

export function evaluateDashboardDressupCommit(
  input: DashboardDressupCommitInput,
  locale?: SupportedLocale,
): QuickFeatureApplyDecision {
  if (!isKclDressupDashboardKind(input.kind)) {
    return { ok: true };
  }
  const gate = canApplyQuickFeature(input.applyInput, locale);
  if (!gate.ok) {
    return gate;
  }
  if (
    (input.isIrSchema && input.references.length === 0)
    || input.nextKclSource === input.kclSource
    || input.applicable === false
    || UNAVAILABLE_FEATURE_SUMMARIES.has(input.planSummary)
  ) {
    return { ok: false, reason: getQuickFeatureRejectReason("missing_target", locale) };
  }
  return { ok: true };
}

export function clearRefsOnSourceRevision<T extends { readonly references: readonly string[] }>(
  draft: T | null,
  prevRevision: number,
  nextRevision: number,
): T | null {
  if (prevRevision === nextRevision || !draft || draft.references.length === 0) {
    return draft;
  }
  return { ...draft, references: [] };
}

export type QuickFeatureSelection =
  | { readonly kind: "face"; readonly face: { readonly face_id?: string } }
  | { readonly kind: "edge"; readonly edge: { readonly edge_id?: string } }
  | null
  | undefined;

/** Only a real current selection may be used. Never invent faces[0] or the first solid. */
export function selectedQuickFeatureTargetId(selectedTarget: QuickFeatureSelection): string | null {
  if (selectedTarget?.kind === "face") {
    const id = selectedTarget.face.face_id?.trim();
    return id ? id : null;
  }
  if (selectedTarget?.kind === "edge") {
    const id = selectedTarget.edge.edge_id?.trim();
    return id ? id : null;
  }
  return null;
}
