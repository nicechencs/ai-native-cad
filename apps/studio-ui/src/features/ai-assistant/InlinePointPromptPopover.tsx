import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useRef, useState } from "react";
import { useStudioModalFocus } from "../../ui/chrome/StudioOverlays.tsx";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";

export interface InlinePointPromptPopoverProps {
  readonly open: boolean;
  readonly selectedTopoRefs: readonly string[];
  readonly selectedNodeIds: readonly string[];
  readonly busy?: boolean;
  readonly onSubmit: (prompt: string) => void;
  readonly onOpenFullCopilot: () => void;
  readonly onClose: () => void;
}

/**
 * Viewport-native Inline Point-and-Prompt bubble (Alt+A / MiniToolbar / Radial SW).
 * Attaches structured TopoRef + NodeId context without forcing the full right AI drawer open.
 */
export function InlinePointPromptPopover({
  open,
  selectedTopoRefs,
  selectedNodeIds,
  busy = false,
  onSubmit,
  onOpenFullCopilot,
  onClose,
}: InlinePointPromptPopoverProps) {
  const { t } = useI18n();
  const [prompt, setPrompt] = useState("");
  const inputRef = useRef<HTMLInputElement>(null);

  const dialogRef = useRef<HTMLDivElement>(null);
  useStudioModalFocus({ open, dialogRef, initialFocusRef: inputRef, onEscape: onClose });

  if (!open) return null;

  const handleSubmit = (event: React.FormEvent) => {
    event.preventDefault();
    const trimmed = prompt.trim();
    if (!trimmed || busy) return;
    onSubmit(trimmed);
    setPrompt("");
    onClose();
  };

  return (
    <div
      ref={dialogRef}
      tabIndex={-1}
      className="inline-ai-popover"
      role="dialog"
      aria-label={t("ai.inline.title")}
      onPointerDown={(event) => event.stopPropagation()}
    >
      <form className="inline-ai-form" onSubmit={handleSubmit}>
        <span className="inline-ai-icon">
          <CadIcon name="sparkles" size={14} />
        </span>
        <div className="inline-ai-body">
          <div className="inline-ai-context">
            {selectedTopoRefs.length > 0 ? (
              <span className="mini-badge">{t("ai.inline.selectedRegions", { ids: selectedTopoRefs.slice(0, 3).join(", ") })}{selectedTopoRefs.length > 3 ? ` +${selectedTopoRefs.length - 3}` : ""}</span>
            ) : selectedNodeIds.length > 0 ? (
              <span className="mini-badge">{t("ai.inline.selectedSteps", { ids: selectedNodeIds.join(", ") })}</span>
            ) : (
              <span className="muted-text">{t("ai.inline.wholePart")}</span>
            )}
          </div>
          <input
            ref={inputRef}
            type="text"
            className="inline-ai-input"
            placeholder={t("ai.inline.placeholder")}
            value={prompt}
            disabled={busy}
            onChange={(event) => setPrompt(event.target.value)}
          />
        </div>
        <button type="submit" className="fd-btn is-confirm" disabled={busy || !prompt.trim()}>
          {busy ? t("ai.inline.running") : t("ai.ai.panel.send")}
        </button>
        <button
          type="button"
          className="icon-ghost-btn"
          title={t("ai.inline.expand")}
          aria-label={t("ai.inline.expand")}
          onClick={() => {
            onClose();
            onOpenFullCopilot();
          }}
        >
          <CadIcon name="sidebarRight" size={14} />
        </button>
        <button
          type="button"
          className="icon-ghost-btn"
          title={t("ai.inline.closeShortcut")}
          aria-label={t("ai.inline.close")}
          onClick={onClose}
        >
          <CadIcon name="close" size={13} />
        </button>
      </form>
    </div>
  );
}
