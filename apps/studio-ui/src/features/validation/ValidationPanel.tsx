/**
 * Five-layer tri-state validation panel.
 * Each layer is PASS, FAIL, or UNKNOWN. A failed check can jump to its node or TopoRef.
 */
import { createContext, useContext, useMemo, type ReactNode } from "react";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import type { CanonicalGraph } from "../../types/graphIr.ts";
import type { VerificationReport } from "../../types/verification.ts";
import {
  buildValidationPanelModel,
  verdictClassName,
  type ValidationJumpTarget,
} from "./validationPanelModel.ts";

export interface ValidationVerifyContextValue {
  readonly onRunVerify?: () => void;
  readonly verifying?: boolean;
}

const ValidationVerifyContext = createContext<ValidationVerifyContextValue | null>(null);

export function ValidationVerifyProvider({
  onRunVerify,
  verifying = false,
  children,
}: ValidationVerifyContextValue & { readonly children: ReactNode }) {
  const value = useMemo(() => ({ onRunVerify, verifying }), [onRunVerify, verifying]);
  return <ValidationVerifyContext.Provider value={value}>{children}</ValidationVerifyContext.Provider>;
}

export interface ValidationPanelProps {
  readonly report: VerificationReport;
  readonly graph?: CanonicalGraph | null;
  readonly onJump?: (target: ValidationJumpTarget) => void;
  readonly onRunVerify?: () => void;
  readonly verifying?: boolean;
}

export function ValidationPanel({
  report,
  graph,
  onJump,
  onRunVerify,
  verifying,
}: ValidationPanelProps) {
  const { t, resolvedLocale } = useI18n();
  const model = buildValidationPanelModel(report, resolvedLocale);
  const verifyCtx = useContext(ValidationVerifyContext);
  const runVerify = onRunVerify ?? verifyCtx?.onRunVerify;
  const isVerifying = verifying ?? verifyCtx?.verifying ?? false;

  return (
    <section className="validation-panel" aria-label={t("drawing.validation.region")}>
      <div className="card-header">
        <span className="card-title">{t("drawing.validation.title")}</span>
        <div className="validation-header-actions">
          {runVerify ? (
            <button
              type="button"
              className="pill-btn validation-verify-btn"
              aria-label={t("drawing.validation.runAria")}
              disabled={isVerifying}
              onClick={runVerify}
            >
              {isVerifying ? t("drawing.validation.running") : t("drawing.validation.run")}
            </button>
          ) : null}
          <span className={verdictClassName(model.overall)} data-verdict={model.overall}>
            {t(`drawing.validation.verdict.${model.overall}`)}
          </span>
        </div>
      </div>
      <div className="validation-meta-row">
        <p className="validation-kernel">{t("drawing.validation.kernel", { kernel: model.kernelLabel })}</p>
      </div>
      <ul className="validation-layers" aria-label={t("drawing.validation.layers")}>
        {model.badges.map((badge) => (
          <li key={badge.layer} title={t(`drawing.validation.layer.${badge.layer}`)}>
            <span className="diag-code">{badge.shortLabel}</span>
            <span
              className={verdictClassName(badge.verdict)}
              data-layer={badge.layer}
              data-verdict={badge.verdict}
              data-tone={badge.tone}
              aria-label={t("drawing.validation.layerVerdict", { layer: badge.shortLabel, verdict: t(`drawing.validation.verdict.${badge.verdict}`) })}
            >
              {badge.verdict === "UNKNOWN" ? "—" : t(`drawing.validation.verdict.${badge.verdict}`)}
            </span>
          </li>
        ))}
      </ul>
      {model.jumps.length === 0 ? (
        <p className="workbench-panel-empty">
          {model.overall === "UNKNOWN" ? t("drawing.validation.notRun") : t("drawing.validation.noFailures")}
        </p>
      ) : (
        <ul className="diag-list" aria-label={t("drawing.validation.violations")}>
          {model.jumps.map((jump) => {
            const target = jump.topoRef ?? jump.nodeId;
            const nodeId = jump.nodeId && graph && Object.hasOwn(graph.nodes, jump.nodeId) ? jump.nodeId : null;
            const canJump = Boolean(onJump) && Boolean(jump.topoRef || nodeId);
            return (
              <li key={`${jump.layer}-${jump.code}-${target ?? "none"}`}>
                <button
                  type="button"
                  className="diag-item diag-error"
                  disabled={!canJump}
                  onClick={() => {
                    if (canJump) onJump?.({ ...jump, nodeId });
                  }}
                >
                  <div className="diag-item-top">
                    <span className="diag-code">{jump.code}</span>
                    <span className="diag-loc">{target ?? jump.layer}</span>
                  </div>
                  <div className="diag-msg">{jump.message}</div>
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
