import { useI18n } from "../../core/i18n/i18nContext.tsx";
import {
  SELECTION_FILTER_OPTIONS,
  type SelectionFilterMode,
} from "../../core/viewport/displayState.ts";
import {
  SELECTION_INTENT_OPTIONS,
  type SelectionIntentRule,
} from "../../core/viewport/navigationPreset.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";

export interface TopBorderBarProps {
  readonly selectionFilter: SelectionFilterMode;
  readonly onChangeSelectionFilter: (mode: SelectionFilterMode) => void;
  readonly selectionIntent: SelectionIntentRule;
  readonly onChangeSelectionIntent: (intent: SelectionIntentRule) => void;
  readonly cueText: string;
  readonly cueTone?: "idle" | "active" | "sketch" | "warn";
  readonly selectedCount: number;
  readonly selectionSummary?: string | null;
  readonly onClearSelection: () => void;
  readonly onTriggerInlineAi: () => void;
  readonly hasPreview: boolean;
  readonly previewBranch?: string | null;
  readonly onFocusPreview?: () => void;
}

function filterIcon(mode: SelectionFilterMode): CadIconName {
  switch (mode) {
    case "all":
      return "filterAll";
    case "face":
      return "filterFace";
    case "edge":
      return "filterEdge";
    case "body":
      return "filterBody";
  }
}

/**
 * Siemens NX inspired Top Border Bar & Cue Line (30px fixed strip directly above the workspace).
 * Keeps Selection Filter, Selection Intent rules, and real-time step prompts permanently accessible
 * without obstructing the 3D canvas.
 */
export function TopBorderBar({
  selectionFilter,
  onChangeSelectionFilter,
  selectionIntent,
  onChangeSelectionIntent,
  cueText,
  cueTone = "idle",
  selectedCount,
  selectionSummary,
  onClearSelection,
  onTriggerInlineAi,
  hasPreview,
  previewBranch,
  onFocusPreview,
}: TopBorderBarProps) {
  const { t, formatNumber } = useI18n();
  const selectionCount = t("workbench.topBorder.selectionCount", { count: formatNumber(selectedCount) });
  return (
    <div className="studio-top-border-bar" role="region" aria-label={t("workbench.topBorder.region")}>
      <div className="tbb-left">
        <div className="tbb-filter-group" role="group" aria-label={t("workbench.topBorder.filters")}>
          {SELECTION_FILTER_OPTIONS.map((opt) => {
            const active = selectionFilter === opt.id;
            return (
              <button
                key={opt.id}
                type="button"
                className={`tbb-filter-btn${active ? " is-active" : ""}`}
                aria-pressed={active}
                title={t("workbench.topBorder.filterTooltip", {
                  label: t(`workbench.topBorder.filter.${opt.id}.label`),
                  shortcut: opt.shortcut,
                  description: t(`workbench.topBorder.filter.${opt.id}.description`),
                })}
                onClick={() => onChangeSelectionFilter(opt.id)}
              >
                <CadIcon name={filterIcon(opt.id)} size={12} />
                <span>{t(`workbench.topBorder.filter.${opt.id}.shortLabel`)}</span>
              </button>
            );
          })}
        </div>

        <div className="tbb-divider" aria-hidden="true" />

        <label className="tbb-intent-wrap" title={t("workbench.topBorder.intentTooltip")}>
          <span className="tbb-intent-label">{t("workbench.topBorder.intent")}</span>
          <select
            className="tbb-intent-select"
            aria-label={t("workbench.topBorder.intentAria")}
            value={selectionIntent}
            onChange={(event) => onChangeSelectionIntent(event.target.value as SelectionIntentRule)}
          >
            {SELECTION_INTENT_OPTIONS.map((opt) => (
              <option key={opt.id} value={opt.id} title={t(`workbench.topBorder.rule.${opt.id}.description`)}>
                {t(`workbench.topBorder.rule.${opt.id}.label`)}
              </option>
            ))}
          </select>
        </label>
      </div>

      <div className={`tbb-cue-line is-${cueTone}`} role="status" aria-live="polite">
        <CadIcon
          name={cueTone === "sketch" ? "sketch" : cueTone === "warn" ? "warning" : cueTone === "active" ? "info" : "mouse"}
          size={12}
        />
        <span className="tbb-cue-text">{cueText}</span>
      </div>

      <div className="tbb-right">
        {selectedCount > 0 && (
          <div className="tbb-selection-pill">
            <span className="tbb-selection-count" title={selectionSummary ?? undefined}>
              {selectionSummary
                ? t("workbench.topBorder.selectionSummary", { countLabel: selectionCount, summary: selectionSummary })
                : selectionCount}
            </span>
            <button
              type="button"
              className="tbb-pill-clear"
              title={t("workbench.topBorder.clearTooltip")}
              aria-label={t("workbench.topBorder.clear")}
              onClick={onClearSelection}
            >
              <CadIcon name="close" size={11} />
            </button>
          </div>
        )}

        <button
          type="button"
          className={`tbb-ai-pill${selectedCount > 0 ? " is-context" : ""}`}
          title={t("workbench.topBorder.aiTooltip", { shortcut: "Alt+A" })}
          onClick={onTriggerInlineAi}
        >
          <CadIcon name="sparkles" size={12} />
          <span>{t(selectedCount > 0 ? "workbench.topBorder.aiSelection" : "workbench.topBorder.aiQuickEdit")}</span>
        </button>

        {hasPreview && (
          <button
            type="button"
            className="tbb-preview-pill"
            title={t("workbench.topBorder.previewTooltip")}
            onClick={onFocusPreview}
          >
            <CadIcon name="sparkles" size={12} />
            <span>{t("workbench.topBorder.preview", { branch: previewBranch ?? t("workbench.topBorder.previewFallback") })}</span>
          </button>
        )}
      </div>
    </div>
  );
}
