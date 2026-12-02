import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useState } from "react";
import { useEngineeringSession } from "../../hooks/useEngineeringSession.ts";
import { useLiveAttachPreviewReady } from "../../hooks/useLiveAttachPreview.ts";
import { verdictClassName } from "../validation/validationPanelModel.ts";
import { buildChangePreviewView } from "./changePreviewModel.ts";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";

export interface ViewportChangePreviewBarProps {
  readonly busy?: boolean;
  readonly showingCandidatePreview?: boolean;
  readonly canPreviewCandidate?: boolean;
  readonly onTogglePreviewDisplayMode?: () => void;
  readonly onCommit: () => void | Promise<void>;
  readonly onDiscard: () => void | Promise<void>;
}

/**
 * Viewport-native AI Candidate Branch Review Banner.
 * Surfaces candidate branch diffs and L0–L4 PASS/FAIL/UNKNOWN gates directly above the 3D canvas
 * so engineers can inspect WBOIT visual diffs and confirm/discard even when the right drawer is closed.
 */
export function ViewportChangePreviewBar({
  busy = false,
  showingCandidatePreview = false,
  canPreviewCandidate = false,
  onTogglePreviewDisplayMode,
  onCommit,
  onDiscard,
}: ViewportChangePreviewBarProps) {
  const { t, resolvedLocale } = useI18n();
  useLiveAttachPreviewReady();
  const session = useEngineeringSession();
  const [expanded, setExpanded] = useState(false);

  if (!session.preview) return null;
  const view = buildChangePreviewView(session.preview, resolvedLocale);

  return (
    <section className="viewport-preview-banner" role="region" aria-label={t("ai.preview.viewportLabel")}>
      <div className="vpb-main-row">
        <span className="vpb-title">
          <CadIcon name="sparkles" size={14} />
          <strong>{t("ai.preview.viewportTitle")}</strong>
          <span className="mini-badge">{view.previewBranch}</span>
          {showingCandidatePreview ? (
            <span className="mini-badge is-ok">{t("ai.preview.live3d")}</span>
          ) : canPreviewCandidate ? (
            <span className="mini-badge">{t("ai.preview.comparingOriginal")}</span>
          ) : null}
        </span>
        <span className="vpb-summary" title={view.planSummary}>{view.planSummary}</span>
        <div className="vpb-gates" aria-label={t("ai.preview.viewportGates")}>
          {view.badges.map((badge) => (
            <span
              key={badge.layer}
              className={`vpb-gate-chip ${verdictClassName(badge.verdict)}`}
              title={`${badge.layer}: ${badge.verdict}`}
            >
              {badge.shortLabel}:{badge.verdict}
            </span>
          ))}
        </div>
        <span className="vpb-volume tabular-nums">ΔV {view.volumeLabel}</span>

        <div className="vpb-actions">
          {canPreviewCandidate && onTogglePreviewDisplayMode && (
            <button
              type="button"
              className="fd-btn"
              onClick={onTogglePreviewDisplayMode}
            >
              <CadIcon name="eye" size={12} />
              <span>{showingCandidatePreview ? t("ai.preview.compareOriginal") : t("ai.preview.show3d")}</span>
            </button>
          )}
          <button
            type="button"
            className="fd-btn"
            onClick={() => setExpanded((cur) => !cur)}
          >
            <span>{expanded ? t("ai.preview.hideDiff") : t("ai.preview.showDiff")}</span>
            <CadIcon name="chevronDown" size={11} />
          </button>
          <button
            type="button"
            className="fd-btn is-confirm"
            disabled={busy}
            onClick={() => void onCommit()}
          >
            <CadIcon name="check" size={13} />
            <span>{busy ? t("ai.preview.merging") : t("ai.preview.merge")}</span>
          </button>
          <button
            type="button"
            className="fd-btn is-cancel"
            disabled={busy}
            onClick={() => void onDiscard()}
          >
            <CadIcon name="close" size={13} />
            <span>{t("ai.preview.discard")}</span>
          </button>
        </div>
      </div>

      {expanded && (
        <div className="vpb-diff-drawer">
          <div className="vpb-diff-col">
            <strong>{t("ai.preview.parameterCount", { count: view.parameterLines.length })}</strong>
            {view.parameterLines.length === 0 ? (
              <span className="muted-text">{t("ai.preview.noParametersShort")}</span>
            ) : (
              <ul>
                {view.parameterLines.map((line) => <li key={line}><code>{line}</code></li>)}
              </ul>
            )}
          </div>
          <div className="vpb-diff-col">
            <strong>{t("ai.preview.featureCount", { count: view.featureLines.length })}</strong>
            {view.featureLines.length === 0 ? (
              <span className="muted-text">{t("ai.preview.noFeaturesShort")}</span>
            ) : (
              <ul>
                {view.featureLines.map((line) => <li key={line}>{line}</li>)}
              </ul>
            )}
          </div>
        </div>
      )}
    </section>
  );
}
