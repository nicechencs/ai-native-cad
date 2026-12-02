import { useRef } from "react";
import { createPortal } from "react-dom";
import { getNavigationPresetMessageId, useStudioModalFocus } from "./StudioOverlays.tsx";
import {
  getNavigationPresets,
  type NavigationPresetId,
} from "../../core/viewport/navigationPreset.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { getAiStarterPrompts } from "../../features/ai-assistant/aiDiff.ts";
import type { AiGenerateMode } from "../../types/scene.ts";
import { CadIcon } from "../icons/CadIcons.tsx";

export interface QuickStartModalProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly navigationPreset: NavigationPresetId;
  readonly onChangeNavigationPreset: (preset: NavigationPresetId) => void;
  readonly aiReady: boolean;
  readonly onOpenAiSettings: () => void;
  readonly onTryStarterPrompt: (prompt: string, mode: AiGenerateMode) => void;
  readonly onOpenMcpSetup: () => void;
  readonly liveAttached?: boolean;
  readonly pythonAvailable?: boolean;
}

/**
 * Non-blocking 3-step beginner quick-start wizard.
 * Only opens when explicitly requested by the user (command palette, settings menu, or AI panel button).
 */
export function QuickStartModal({
  open,
  onClose,
  navigationPreset,
  onChangeNavigationPreset,
  aiReady,
  onOpenAiSettings,
  onTryStarterPrompt,
  onOpenMcpSetup,
  liveAttached = false,
  pythonAvailable,
}: QuickStartModalProps) {
  const { t, formatNumber, pseudo, resolvedLocale } = useI18n();
  const dialogRef = useRef<HTMLDivElement>(null);
  useStudioModalFocus({ open, dialogRef, onEscape: onClose });

  if (!open || typeof document === "undefined") return null;

  const navigationPresets = getNavigationPresets(resolvedLocale);
  const orderedPresets = [
    ...navigationPresets.filter((p) => p.id === "web-trackpad"),
    ...navigationPresets.filter((p) => p.id !== "web-trackpad"),
  ];
  const starterPrompts = getAiStarterPrompts(resolvedLocale);

  return createPortal(
    <div
      className="modal-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        className="quickstart-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("workbench.quickStart.title")}
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="sparkles" size={16} />
            <h2>{t("workbench.quickStart.heading", { count: formatNumber(3) })}</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label={t("workbench.quickStart.close")}
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="quickstart-body">
          {/* Step 1: Mouse navigation */}
          <section className="quickstart-step">
            <div className="quickstart-step-head">
              <span className="quickstart-step-num">{formatNumber(1)}</span>
              <div>
                <h3>{t("workbench.quickStart.mouseHeading")}</h3>
                <p>{t("workbench.quickStart.mouseDescription")}</p>
              </div>
            </div>
            <div className="quickstart-nav-grid" role="group" aria-label={t("workbench.quickStart.mouseAria")}>
              {orderedPresets.map((preset) => {
                const key = getNavigationPresetMessageId(preset.id);
                const active = navigationPreset === preset.id;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    className={`quickstart-nav-card${active ? " is-active" : ""}`}
                    aria-pressed={active}
                    onClick={() => onChangeNavigationPreset(preset.id)}
                  >
                    <div className="quickstart-nav-head">
                      <strong>{t(`workbench.quickStart.preset.${key}`)}</strong>
                      {active && <span className="mini-badge is-ok">{t("workbench.quickStart.activePreset")}</span>}
                    </div>
                    <span>{t("workbench.quickStart.mouseGestures", {
                      orbit: t(`workbench.navigation.preset.${key}.orbit`),
                      pan: t(`workbench.navigation.preset.${key}.pan`),
                    })}</span>
                  </button>
                );
              })}
            </div>
          </section>

          {/* Step 2: AI modeling */}
          <section className="quickstart-step">
            <div className="quickstart-step-head">
              <span className="quickstart-step-num">{formatNumber(2)}</span>
              <div>
                <h3>{t("workbench.quickStart.aiHeading")}</h3>
                <p>{t("workbench.quickStart.aiDescription")}</p>
              </div>
            </div>

            <div className="quickstart-ai-grid">
              <div className="quickstart-ai-card">
                <div className="quickstart-ai-card-head">
                  <strong>{t("workbench.quickStart.aiBuiltIn")}</strong>
                  <div className="quickstart-badges">
                    <span className={`mini-badge${aiReady ? " is-ok" : ""}`}>
                      {t(aiReady ? "workbench.quickStart.keyReady" : "workbench.quickStart.keyMissing")}
                    </span>
                    {pythonAvailable !== undefined && (
                      <span className={`mini-badge${pythonAvailable ? " is-ok" : ""}`}>
                        {t(pythonAvailable ? "workbench.quickStart.pythonReady" : "workbench.quickStart.pythonMissing")}
                      </span>
                    )}
                  </div>
                </div>
                <p>{t("workbench.quickStart.aiBuiltInDescription")}</p>

                <div className="quickstart-starter-list">
                  <span className="quickstart-sub-label">{t("workbench.quickStart.starters")}</span>
                  <div className="quickstart-starter-btns">
                    {starterPrompts.slice(0, 3).map((starter) => (
                      <button
                        key={starter.id}
                        type="button"
                        className="btn-secondary quickstart-starter-btn"
                        onClick={() => {
                          onClose();
                          const prompt = pseudo ? starter.prompt : t(`workbench.quickStart.starter.${starter.id}.prompt`);
                          onTryStarterPrompt(prompt, starter.mode);
                        }}
                      >
                        <CadIcon name="sparkles" size={12} />
                        <span>{t(`workbench.quickStart.starter.${starter.id}.title`)}</span>
                      </button>
                    ))}
                  </div>
                </div>

                <div className="quickstart-card-actions">
                  <button
                    type="button"
                    className={aiReady ? "btn-secondary" : "btn-primary"}
                    onClick={() => {
                      onClose();
                      onOpenAiSettings();
                    }}
                  >
                    <CadIcon name="settings" size={13} />
                    <span>{t(aiReady ? "workbench.quickStart.manageKey" : "workbench.quickStart.configureKey")}</span>
                  </button>
                </div>
              </div>

              <div className="quickstart-ai-card">
                <div className="quickstart-ai-card-head">
                  <strong>{t("workbench.quickStart.aiExternal")}</strong>
                  <span className={`mini-badge${liveAttached ? " is-ok" : ""}`}>
                    {t(liveAttached ? "workbench.quickStart.liveConnected" : "workbench.quickStart.liveOptional")}
                  </span>
                </div>
                <p>
                  {t("workbench.quickStart.aiExternalDescription", { extension: ".aicad" })}
                </p>
                <div className="quickstart-card-actions">
                  <button
                    type="button"
                    className="btn-primary"
                    onClick={() => {
                      onClose();
                      onOpenMcpSetup();
                    }}
                  >
                    <CadIcon name="code" size={13} />
                    <span>{t("workbench.quickStart.configureExternal")}</span>
                  </button>
                </div>
              </div>
            </div>
          </section>

          {/* Step 3: 3 essential tips */}
          <section className="quickstart-step">
            <div className="quickstart-step-head">
              <span className="quickstart-step-num">{formatNumber(3)}</span>
              <div>
                <h3>{t("workbench.quickStart.tipsHeading", { count: formatNumber(3) })}</h3>
              </div>
            </div>
            <ul className="quickstart-tips-list">
              <li>
                <kbd>Alt + A</kbd>
                <span>{t("workbench.quickStart.tipInline")}</span>
              </li>
              <li>
                <kbd>Ctrl + Shift + A</kbd>
                <span>{t("workbench.quickStart.tipToggleAi")}</span>
              </li>
              <li>
                <kbd>{t("workbench.quickStart.exportPath")}</kbd>
                <span>{t("workbench.quickStart.tipExport")}</span>
              </li>
            </ul>
          </section>
        </div>

        <div className="quickstart-footer">
          <button type="button" className="btn-primary" onClick={onClose}>
            {t("workbench.quickStart.start")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
