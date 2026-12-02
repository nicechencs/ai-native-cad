import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useStudioModalFocus } from "../../ui/chrome/StudioOverlays.tsx";
import type {
  AiConfigStatus,
  AiPresetId,
  AiProfile,
  AiProfileDraftInput,
  AiProvider,
  AiTestConnectionPayload,
  AiTestConnectionResult,
} from "../../types/scene.ts";
import { CadIcon } from "../../ui/icons/CadIcons.tsx";
import {
  getAiProviderPresets,
  createProfileFromPreset,
  getPresetById,
} from "./aiConfigStore.ts";

interface ProfileDraft extends AiProfileDraftInput {
  readonly hasSavedKey: boolean;
  readonly savedKeyMask: string;
  readonly updatedAt?: string;
}

export interface AiSettingsModalProps {
  readonly open: boolean;
  readonly profiles: readonly AiProfile[];
  readonly activeProfileId: string | null;
  readonly storageKind: "server-file" | "browser-local";
  readonly envStatus?: AiConfigStatus | null;
  readonly onClose: () => void;
  readonly onSave: (payload: {
    readonly activeProfileId: string | null;
    readonly profiles: readonly AiProfileDraftInput[];
  }) => Promise<boolean>;
  readonly onResetAll: () => Promise<void>;
  readonly onTestConnection?: (payload: AiTestConnectionPayload) => Promise<AiTestConnectionResult>;
}

function toDraft(profile: AiProfile): ProfileDraft {
  return {
    id: profile.id,
    name: profile.name,
    preset: profile.preset,
    provider: profile.provider,
    model: profile.model,
    baseUrl: profile.baseUrl,
    apiKey: "",
    clearApiKey: false,
    hasSavedKey: profile.hasApiKey,
    savedKeyMask: profile.apiKeyMask,
    enableVlm: profile.enableVlm,
    fewShotK: profile.fewShotK,
    updatedAt: profile.updatedAt,
  };
}

export function AiSettingsModal({
  open,
  profiles,
  activeProfileId,
  storageKind,
  envStatus,
  onClose,
  onSave,
  onResetAll,
  onTestConnection,
}: AiSettingsModalProps) {
  const { t, resolvedLocale } = useI18n();
  const [drafts, setDrafts] = useState<ProfileDraft[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [activeIdDraft, setActiveIdDraft] = useState<string | null>(null);
  const [showKey, setShowKey] = useState(false);
  const [showNewPresetMenu, setShowNewPresetMenu] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveNotice, setSaveNotice] = useState<{ readonly kind: "ok" | "error"; readonly text: string } | null>(null);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<AiTestConnectionResult | null>(null);

  useEffect(() => {
    if (!open) return;
    const initial =
      profiles.length > 0
        ? profiles.map(toDraft)
        : [toDraft(createProfileFromPreset("openai"))];
    const initialActive =
      activeProfileId && initial.some((item) => item.id === activeProfileId)
        ? activeProfileId
        : (initial[0]?.id ?? null);
    setDrafts(initial);
    setSelectedId(initialActive);
    setActiveIdDraft(initialActive);
    setShowKey(false);
    setShowNewPresetMenu(false);
    setDirty(profiles.length === 0);
    setSaveNotice(null);
    setTestResult(null);
  }, [open, profiles, activeProfileId]);

  const dialogRef = useRef<HTMLDivElement>(null);
  useStudioModalFocus({ open, dialogRef, onEscape: onClose });

  const current = useMemo(
    () => drafts.find((item) => item.id === selectedId) ?? drafts[0] ?? null,
    [drafts, selectedId],
  );

  if (!open) return null;

  const presets = getAiProviderPresets(resolvedLocale);
  const presetInfo = current ? getPresetById(current.preset, resolvedLocale) : presets[0];

  const updateCurrent = (patch: Partial<ProfileDraft>) => {
    if (!current) return;
    setDrafts((prev) =>
      prev.map((item) => (item.id === current.id ? { ...item, ...patch } : item)),
    );
    setDirty(true);
    setSaveNotice(null);
    setTestResult(null);
  };

  const handleAddProfile = (presetId: AiPresetId) => {
    const created = toDraft(
      createProfileFromPreset(
        presetId,
        drafts.map((item) => item.name),
        resolvedLocale,
      ),
    );
    setDrafts((prev) => [...prev, created]);
    setSelectedId(created.id);
    setActiveIdDraft(created.id);
    setShowNewPresetMenu(false);
    setShowKey(false);
    setDirty(true);
    setSaveNotice(null);
    setTestResult(null);
  };

  const handleDeleteProfile = (id: string) => {
    setDrafts((prev) => {
      const next = prev.filter((item) => item.id !== id);
      if (selectedId === id) {
        setSelectedId(next[0]?.id ?? null);
      }
      if (activeIdDraft === id) {
        setActiveIdDraft(next[0]?.id ?? null);
      }
      return next;
    });
    setDirty(true);
    setSaveNotice(null);
    setTestResult(null);
  };

  const handleApplyPresetToCurrent = (presetId: AiPresetId) => {
    const preset = getPresetById(presetId, resolvedLocale);
    updateCurrent({
      preset: preset.id,
      provider: preset.provider,
      baseUrl: preset.defaultBaseUrl,
      model: preset.defaultModel,
    });
  };

  const handleSave = async () => {
    setSaving(true);
    setSaveNotice(null);
    try {
      const ok = await onSave({
        activeProfileId: activeIdDraft,
        profiles: drafts.map((item) => ({
          id: item.id,
          name: item.name,
          preset: item.preset,
          provider: item.provider,
          model: item.model,
          baseUrl: item.baseUrl,
          ...(item.apiKey?.trim() ? { apiKey: item.apiKey.trim() } : {}),
          ...(item.clearApiKey ? { clearApiKey: true } : {}),
          enableVlm: item.enableVlm,
          fewShotK: item.fewShotK,
        })),
      });
      if (ok) {
        setDirty(false);
        setSaveNotice({
          kind: "ok",
          text:
            storageKind === "server-file"
              ? t("ai.settings.savedFile")
              : t("ai.settings.savedBrowser"),
        });
      } else {
        setSaveNotice({ kind: "error", text: t("ai.settings.saveUnavailable") });
      }
    } catch (err) {
      setSaveNotice({
        kind: "error",
        text: err instanceof Error ? err.message : t("ai.settings.saveFailed"),
      });
    } finally {
      setSaving(false);
    }
  };

  const handleTest = async () => {
    if (!current || !onTestConnection) return;
    setTesting(true);
    setTestResult(null);
    try {
      const result = await onTestConnection({
        profileId: current.id,
        provider: current.provider,
        model: current.model || undefined,
        baseUrl: current.baseUrl || undefined,
        ...(current.apiKey?.trim() ? { apiKey: current.apiKey.trim() } : {}),
        ...(current.clearApiKey ? { clearApiKey: true } : {}),
      });
      setTestResult(result);
    } catch (err) {
      setTestResult({
        ok: false,
        provider: current.provider,
        message: err instanceof Error ? err.message : t("ai.settings.testFailed"),
      });
    } finally {
      setTesting(false);
    }
  };

  const handleReset = async () => {
    setSaving(true);
    try {
      await onResetAll();
      setSaveNotice({ kind: "ok", text: t("ai.settings.resetDone") });
    } finally {
      setSaving(false);
    }
  };

  const hasEnvKeyForCurrent =
    current &&
    ((current.provider === "gemini" && Boolean(envStatus?.has_gemini_key)) ||
      (current.provider === "openai" && Boolean(envStatus?.has_openai_key)) ||
      (current.provider === "auto" && Boolean(envStatus?.has_openai_key || envStatus?.has_gemini_key)));

  const keySourceBadge = !current
    ? null
    : current.provider === "template"
      ? { tone: "muted", text: t("ai.settings.keyNotNeeded") }
      : current.apiKey?.trim()
        ? { tone: "warn", text: t("ai.settings.keyUnsaved") }
        : current.hasSavedKey && !current.clearApiKey
          ? { tone: "ok", text: t("ai.settings.keySavedMask", { mask: current.savedKeyMask || "••••" }) }
          : hasEnvKeyForCurrent
            ? { tone: "ok", text: t("ai.settings.keyFromEnvironment") }
            : !presetInfo.requiresApiKey
              ? { tone: "muted", text: t("ai.settings.keyOptionalLocal") }
              : { tone: "warn", text: t("ai.settings.keyMissing") };

  return createPortal(
    <div
      ref={dialogRef}
      tabIndex={-1}
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("ai.settings.title")}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="ai-settings-modal">
        <div className="modal-header ai-settings-header">
          <div className="ai-settings-title-group">
            <CadIcon name="settings" size={16} />
            <strong>{t("ai.settings.title")}</strong>
            <span className={`mini-badge${storageKind === "server-file" ? " is-ok" : ""}`}>
              {storageKind === "server-file"
                ? t("ai.settings.secureStorage")
                : t("ai.settings.browserStorage")}
            </span>
          </div>
          <button type="button" className="icon-ghost-btn" onClick={onClose} aria-label={t("ai.settings.closeLabel")}>
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="ai-settings-body">
          <aside className="ai-settings-sidebar" aria-label={t("ai.settings.profileList")}>
            <div className="ai-settings-sidebar-top">
              <span className="ai-settings-section-label">{t("ai.settings.profileCount", { count: drafts.length })}</span>
              <button
                type="button"
                className="studio-btn studio-btn-sm studio-btn-primary"
                onClick={() => setShowNewPresetMenu((v) => !v)}
              >
                {t("ai.settings.addProfile")}
              </button>
            </div>

            {showNewPresetMenu && (
              <div className="ai-preset-picker" role="menu" aria-label={t("ai.settings.choosePreset")}>
                {presets.map((preset) => (
                  <button
                    key={preset.id}
                    type="button"
                    role="menuitem"
                    className="ai-preset-picker-item"
                    onClick={() => handleAddProfile(preset.id)}
                  >
                    <strong>{preset.label}</strong>
                    <span>{preset.description}</span>
                  </button>
                ))}
              </div>
            )}

            <div className="ai-profile-list">
              {drafts.map((item) => {
                const isSelected = current?.id === item.id;
                const isActive = activeIdDraft === item.id;
                const hasKey = Boolean(item.apiKey?.trim()) || (item.hasSavedKey && !item.clearApiKey);
                return (
                  <div
                    key={item.id}
                    className={`ai-profile-item${isSelected ? " is-selected" : ""}`}
                    onClick={() => {
                      setSelectedId(item.id);
                      setShowKey(false);
                      setTestResult(null);
                    }}
                  >
                    <div className="ai-profile-item-main">
                      <span
                        className={`ai-status-dot ${
                          item.provider === "template"
                            ? "is-muted"
                            : hasKey || item.preset === "ollama"
                              ? "is-ok"
                              : "is-warn"
                        }`}
                      />
                      <div className="ai-profile-item-text">
                        <strong>{item.name || t("ai.settings.untitled")}</strong>
                        <span>{item.model || item.provider}</span>
                      </div>
                    </div>
                    {isActive && <span className="ai-active-pill">{t("ai.settings.active")}</span>}
                  </div>
                );
              })}
            </div>

            <div className="ai-settings-sidebar-footer">
              <button
                type="button"
                className="studio-btn studio-btn-sm"
                onClick={() => void handleReset()}
                disabled={saving}
                title={t("ai.settings.resetHint")}
              >
                <CadIcon name="refresh" size={12} />
                <span>{t("ai.settings.reset")}</span>
              </button>
            </div>
          </aside>

          <div className="ai-settings-editor">
            {current ? (
              <>
                <div className="ai-settings-editor-head">
                  <div className="ai-settings-editor-title">
                    <input
                      type="text"
                      className="studio-input ai-profile-name-input"
                      value={current.name}
                      onChange={(e) => updateCurrent({ name: e.target.value })}
                      placeholder={t("ai.settings.namePlaceholder")}
                      aria-label={t("ai.settings.name")}
                    />
                  </div>
                  <div className="ai-settings-editor-actions">
                    {activeIdDraft !== current.id ? (
                      <button
                        type="button"
                        className="studio-btn studio-btn-sm"
                        onClick={() => {
                          setActiveIdDraft(current.id);
                          setDirty(true);
                        }}
                      >
                        {t("ai.settings.makeActive")}
                      </button>
                    ) : (
                      <span className="mini-badge is-ok">{t("ai.settings.currentDefault")}</span>
                    )}
                    {drafts.length > 1 && (
                      <button
                        type="button"
                        className="icon-ghost-btn"
                        onClick={() => handleDeleteProfile(current.id)}
                        title={t("ai.settings.delete")}
                        aria-label={t("ai.settings.delete")}
                      >
                        <CadIcon name="trash" size={14} />
                      </button>
                    )}
                  </div>
                </div>

                <div className="ai-settings-grid">
                  <label className="field-label">
                    <span>{t("ai.settings.preset")}</span>
                    <select
                      className="studio-select"
                      value={current.preset}
                      onChange={(e) => handleApplyPresetToCurrent(e.target.value as AiPresetId)}
                      aria-label={t("ai.settings.presetLabel")}
                    >
                      {presets.map((preset) => (
                        <option key={preset.id} value={preset.id}>
                          {preset.label}
                        </option>
                      ))}
                    </select>
                  </label>

                  <label className="field-label">
                    <span>{t("ai.settings.provider")}</span>
                    <select
                      className="studio-select"
                      value={current.provider}
                      onChange={(e) => updateCurrent({ provider: e.target.value as AiProvider })}
                      aria-label={t("ai.settings.providerLabel")}
                    >
                      <option value="openai">{t("ai.settings.providerOpenAi")}</option>
                      <option value="gemini">{t("ai.settings.providerGemini")}</option>
                      <option value="auto">{t("ai.settings.providerAuto")}</option>
                      <option value="template">{t("ai.settings.providerTemplate")}</option>
                    </select>
                  </label>
                </div>

                {current.provider !== "template" && (
                  <>
                    <div className="field-label">
                      <span>{t("ai.settings.model")}</span>
                      <input
                        type="text"
                        className="studio-input"
                        value={current.model}
                        onChange={(e) => updateCurrent({ model: e.target.value })}
                        placeholder={
                          current.provider === "gemini"
                            ? envStatus?.gemini_model || "gemini-2.5-flash"
                            : envStatus?.openai_model || "gpt-4o-mini"
                        }
                        aria-label={t("ai.settings.modelLabel")}
                      />
                      {presetInfo.suggestedModels.length > 0 && (
                        <div className="ai-chip-row">
                          {presetInfo.suggestedModels.map((modelName) => (
                            <button
                              key={modelName}
                              type="button"
                              className={`ai-mini-chip${current.model === modelName ? " is-active" : ""}`}
                              onClick={() => updateCurrent({ model: modelName })}
                            >
                              {modelName}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>

                    {current.provider !== "gemini" && (
                      <label className="field-label">
                        <span>{t("ai.settings.baseUrl")}</span>
                        <input
                          type="url"
                          className="studio-input"
                          value={current.baseUrl}
                          onChange={(e) => updateCurrent({ baseUrl: e.target.value })}
                          placeholder={presetInfo.defaultBaseUrl || "https://api.openai.com/v1"}
                          aria-label={t("ai.settings.baseUrlLabel")}
                        />
                      </label>
                    )}

                    <div className="field-label">
                      <div className="ai-field-header">
                        <span>{t("ai.settings.apiKey")}</span>
                        {keySourceBadge && (
                          <span className={`mini-badge${keySourceBadge.tone === "ok" ? " is-ok" : ""}`}>
                            {keySourceBadge.text}
                          </span>
                        )}
                      </div>
                      <div className="ai-key-input-row">
                        <input
                          type={showKey ? "text" : "password"}
                          className="studio-input"
                          autoComplete="off"
                          value={current.apiKey ?? ""}
                          onChange={(e) =>
                            updateCurrent({ apiKey: e.target.value, clearApiKey: false })
                          }
                          placeholder={
                            current.hasSavedKey && !current.clearApiKey
                              ? t("ai.settings.keyReplacePlaceholder", { mask: current.savedKeyMask })
                              : presetInfo.keyPlaceholder
                          }
                          aria-label={t("ai.settings.apiKeyLabel")}
                        />
                        <button
                          type="button"
                          className="studio-btn studio-btn-sm"
                          onClick={() => setShowKey((v) => !v)}
                          title={showKey ? t("ai.settings.hideKey") : t("ai.settings.showKey")}
                          aria-label={showKey ? t("ai.settings.hideKey") : t("ai.settings.showKey")}
                        >
                          <CadIcon name={showKey ? "eyeOff" : "eye"} size={14} />
                        </button>
                        {(current.hasSavedKey || current.apiKey) && !current.clearApiKey && (
                          <button
                            type="button"
                            className="studio-btn studio-btn-sm"
                            onClick={() => updateCurrent({ apiKey: "", clearApiKey: true })}
                            title={t("ai.settings.clearKeyHint")}
                          >
                            {t("ai.settings.clearKey")}
                          </button>
                        )}
                      </div>
                    </div>
                  </>
                )}

                <div className="ai-settings-divider" />

                <div className="ai-settings-grid">
                  <label className="field-label">
                    <span>{t("ai.settings.fewShot")}</span>
                    <select
                      className="studio-select"
                      value={current.fewShotK}
                      onChange={(e) => updateCurrent({ fewShotK: Number(e.target.value) })}
                      aria-label={t("ai.settings.fewShotLabel")}
                    >
                      <option value={0}>{t("ai.settings.fewShotNone")}</option>
                      <option value={1}>1</option>
                      <option value={2}>{t("ai.settings.fewShotRecommended")}</option>
                      <option value={3}>3</option>
                    </select>
                  </label>

                  <div className="field-label ai-checkbox-field">
                    <span>{t("ai.settings.visualGate")}</span>
                    <label className="studio-checkbox">
                      <input
                        type="checkbox"
                        checked={current.enableVlm}
                        onChange={(e) => updateCurrent({ enableVlm: e.target.checked })}
                        aria-label={t("ai.settings.enableVlmLabel")}
                      />
                      <span>{t("ai.settings.enableVlm")}</span>
                    </label>
                  </div>
                </div>

                {testResult && (
                  <div
                    className={`status-callout ai-test-banner ${testResult.ok ? "is-ok" : "is-error"}`}
                    role="status"
                  >
                    <CadIcon name={testResult.ok ? "check" : "error"} size={14} />
                    <span>{testResult.message}</span>
                  </div>
                )}
              </>
            ) : (
              <div className="ai-settings-empty">{t("ai.settings.empty")}</div>
            )}
          </div>
        </div>

        <div className="ai-settings-footer">
          <div className="ai-settings-footer-left">
            {onTestConnection && current && (
              <button
                type="button"
                className="studio-btn"
                disabled={testing || saving}
                onClick={() => void handleTest()}
              >
                {testing ? <CadIcon name="spinner" size={14} /> : <CadIcon name="shieldCheck" size={14} />}
                <span>{testing ? t("ai.settings.testing") : t("ai.settings.test")}</span>
              </button>
            )}
            {saveNotice && (
              <span className={`ai-save-notice ${saveNotice.kind === "ok" ? "is-ok" : "is-error"}`}>
                <CadIcon name={saveNotice.kind === "ok" ? "check" : "error"} size={13} />
                <span>{saveNotice.text}</span>
              </span>
            )}
          </div>
          <div className="ai-settings-footer-right">
            <button type="button" className="studio-btn" onClick={onClose}>
              {t("ai.settings.close")}
            </button>
            <button
              type="button"
              className="studio-btn studio-btn-primary"
              disabled={saving || drafts.length === 0}
              onClick={() => void handleSave()}
            >
              {saving ? (
                <>
                  <CadIcon name="spinner" size={14} />
                  <span>{t("ai.settings.saving")}</span>
                </>
              ) : (
                <>
                  <CadIcon name="check" size={14} />
                  <span>
                    {drafts.length === 0
                      ? t("ai.settings.nothingToSave")
                      : dirty || profiles.length === 0
                        ? t("ai.settings.save")
                        : t("ai.settings.saved")}
                  </span>
                </>
              )}
            </button>
          </div>
        </div>
      </div>
    </div>,
    document.body,
  );
}
