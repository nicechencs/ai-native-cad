import { useI18n } from "../../core/i18n/i18nContext.tsx";
/**
 * Change Preview for a candidate branch.
 * Confirm merges the preview. Discard drops it. Both actions are semantic session commands.
 */
import { useEngineeringSession } from "../../hooks/useEngineeringSession.ts";
import { useLiveAttachPreviewReady } from "../../hooks/useLiveAttachPreview.ts";
import type { ChangePreview } from "../../core/session/engineeringSession.ts";
import { verdictClassName } from "../validation/validationPanelModel.ts";
import { buildChangePreviewView } from "./changePreviewModel.ts";

export interface ChangePreviewCardProps {
  readonly preview: ChangePreview;
  readonly busy?: boolean;
  readonly showingCandidatePreview?: boolean;
  readonly canPreviewCandidate?: boolean;
  readonly onTogglePreviewDisplayMode?: () => void;
  readonly onCommit: () => void | Promise<void>;
  readonly onDiscard: () => void | Promise<void>;
}

export function ChangePreviewCard({
  preview,
  busy = false,
  showingCandidatePreview = false,
  canPreviewCandidate = false,
  onTogglePreviewDisplayMode,
  onCommit,
  onDiscard,
}: ChangePreviewCardProps) {
  const { t, resolvedLocale } = useI18n();
  const view = buildChangePreviewView(preview, resolvedLocale);
  return (
    <section className="card change-preview-card" aria-label={t("ai.preview.title")}>
      <div className="card-header">
        <span className="card-title">{t("ai.preview.title")}</span>
        <span className="mini-badge">{view.previewBranch}</span>
        {showingCandidatePreview ? (
          <span className="mini-badge is-ok">{t("ai.preview.live3d")}</span>
        ) : canPreviewCandidate ? (
          <span className="mini-badge">{t("ai.preview.comparingOriginal")}</span>
        ) : null}
        <span className={verdictClassName(view.overall)}>{view.overall}</span>
      </div>
      <p className="contract-summary">{view.planSummary}</p>
      <p className="validation-kernel">{t("ai.preview.kernelVolume", { kernel: view.kernelLabel, volume: view.volumeLabel })}</p>
      <ul className="validation-layers" aria-label={t("ai.preview.gates")}>
        {view.badges.map((badge) => (
          <li key={badge.layer}>
            <span className="diag-code">{badge.shortLabel}</span>
            <span className={verdictClassName(badge.verdict)} data-verdict={badge.verdict}>
              {badge.verdict}
            </span>
          </li>
        ))}
      </ul>
      <h4 className="explain-heading">{t("ai.preview.parameterDiff")}</h4>
      {view.parameterLines.length === 0 ? (
        <p className="workbench-panel-empty">{t("ai.preview.noParameters")}</p>
      ) : (
        <ul className="explain-list" aria-label={t("ai.preview.parameterDiff")}>
          {view.parameterLines.map((line) => <li key={line}><code>{line}</code></li>)}
        </ul>
      )}
      <h4 className="explain-heading">{t("ai.preview.featureDiff")}</h4>
      {view.featureLines.length === 0 ? (
        <p className="workbench-panel-empty">{t("ai.preview.noFeatures")}</p>
      ) : (
        <ul className="explain-list" aria-label={t("ai.preview.featureDiff")}>
          {view.featureLines.map((line) => <li key={line}>{line}</li>)}
        </ul>
      )}
      <div className="pill-group">
        {canPreviewCandidate && onTogglePreviewDisplayMode && (
          <button type="button" className="studio-btn studio-btn-sm" onClick={onTogglePreviewDisplayMode}>
            {showingCandidatePreview ? t("ai.preview.compareOriginal") : t("ai.preview.show3d")}
          </button>
        )}
        <button type="button" className="studio-btn studio-btn-sm" disabled={busy} onClick={() => void onCommit()}>
          {busy ? t("ai.action.working") : t("ai.preview.merge")}
        </button>
        <button type="button" className="studio-btn studio-btn-sm" disabled={busy} onClick={() => void onDiscard()}>
          {t("ai.preview.discard")}
        </button>
      </div>
    </section>
  );
}

export interface SessionChangePreviewCardProps {
  readonly busy?: boolean;
  readonly showingCandidatePreview?: boolean;
  readonly canPreviewCandidate?: boolean;
  readonly onTogglePreviewDisplayMode?: () => void;
  readonly onCommit?: () => void | Promise<void>;
  readonly onDiscard?: () => void | Promise<void>;
}

/** Reads the open preview from the engineering session and dispatches confirm or discard. */
export function SessionChangePreviewCard({
  busy = false,
  showingCandidatePreview,
  canPreviewCandidate,
  onTogglePreviewDisplayMode,
  onCommit,
  onDiscard,
}: SessionChangePreviewCardProps = {}) {
  useLiveAttachPreviewReady();
  const session = useEngineeringSession();
  if (!session.preview) return null;
  return (
    <ChangePreviewCard
      preview={session.preview}
      busy={busy}
      showingCandidatePreview={showingCandidatePreview}
      canPreviewCandidate={canPreviewCandidate}
      onTogglePreviewDisplayMode={onTogglePreviewDisplayMode}
      onCommit={
        onCommit ??
        (() => {
          session.dispatchSemanticCommand({ op: "commit_preview" });
        })
      }
      onDiscard={
        onDiscard ??
        (() => {
          session.dispatchSemanticCommand({ op: "discard_preview" });
        })
      }
    />
  );
}
