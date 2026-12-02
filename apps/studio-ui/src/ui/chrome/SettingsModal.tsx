import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  formatDisplayNumber,
  LOCALE_OPTIONS,
  type DecimalSeparatorMode,
  type DrawingStandardId,
  type I18nMessageKey,
  type LocalePreference,
  type SupportedLocale,
} from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { getCommandCategoryLabel, isImeComposingEvent, type CommandDefinition } from "../../core/commands/commandRegistry.ts";
import { getStudioI18nEngine } from "../../core/i18n/catalog.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap.ts";
import {
  DEFAULT_WORKBENCH_UI_PREFS,
  loadWorkbenchUiPrefs,
  normalizeShortcut,
  resolveShortcutOverrides,
  shortcutFromKeyboardEvent,
  updateWorkbenchUiPrefs,
  type PersistedPdfFontMode,
  type WorkbenchControlPrefs,
} from "../../core/layout/workbenchPrefsStore.ts";
import {
  DEFAULT_FONT_PREFS,
  FONT_SCALE_OPTIONS,
  MONO_FONT_PRESETS,
  UI_FONT_PRESETS,
  resolveMonoFontFamily,
  resolveUiFontFamily,
  sanitizeFontFamilyName,
  type FontPrefs,
} from "../../core/layout/fontPrefs.ts";
import {
  ROLE_PRESETS,
  type InspectorDockSide,
  type LayoutPreset,
  type ThemeMode,
} from "../../core/layout/layoutStore.ts";
import {
  NAVIGATION_PRESETS,
  RADIAL_MENU_SLOTS,
  SELECTION_INTENT_OPTIONS,
  resolveRadialMenuSlots,
  type NavigationPresetId,
  type SelectionIntentRule,
} from "../../core/viewport/navigationPreset.ts";
import type { DesktopUpdaterController, DesktopUpdaterState } from "../../hooks/useDesktopUpdater.ts";
import { McpSetupSection } from "../../features/ai-assistant/McpSetupSection.tsx";
import {
  applySequencedPrivacyPatch,
  type ClearLocalLogsResult,
  type ExportBundleResult,
  type ExportSummaryResult,
  type LocalLogStats,
  type OptimisticPrivacyToggles,
  type PrivacySettingsPatch,
  type PrivacySettingsState,
  type TelemetryRunMode,
  type TelemetrySamplePreview,
  type WorkbenchBackend,
} from "../../sync/workbenchBackend.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { getNavigationPresetMessageId, getRuntimeBadgeLabel } from "./CommandStatusBar.tsx";

export type SettingsTabId =
  | "appearance"
  | "navigation"
  | "workspace"
  | "ai"
  | "privacy"
  | "advanced"
  | "about";

export interface LiveAttachControl {
  readonly supported: boolean;
  readonly attached: boolean;
  readonly busy: boolean;
  readonly error: string | null;
  readonly projectPath: string | null;
  readonly toggle: () => Promise<void>;
  readonly saveAndStart?: () => Promise<void>;
}

export interface SettingsMenuItemDef {
  readonly commandId: string;
  readonly label: string;
  readonly description: string;
  readonly icon: CadIconName;
  readonly section: "primary" | "advanced" | "meta";
  readonly showUpdateBadge?: boolean;
}

type SettingsTranslate = ReturnType<typeof useI18n>["t"];
type SettingsFormatNumber = ReturnType<typeof useI18n>["formatNumber"];
type SettingsMessage = {
  readonly key: string;
  readonly params?: Parameters<SettingsTranslate>[1];
};

const SETTINGS_MENU_DEFINITIONS = [
  {
    id: "appearance",
    commandId: "prefs.openAppearance",
    icon: "typeFont",
    section: "primary",
  },
  {
    id: "navigation",
    commandId: "prefs.openNavigation",
    icon: "mouse",
    section: "primary",
  },
  {
    id: "workspace",
    commandId: "prefs.openWorkspace",
    icon: "layout",
    section: "primary",
  },
  {
    id: "ai",
    commandId: "prefs.openAiSettings",
    icon: "sparkles",
    section: "primary",
  },
  {
    id: "advanced",
    commandId: "prefs.openAdvanced",
    icon: "settings",
    section: "advanced",
  },
  {
    id: "privacy",
    commandId: "prefs.openPrivacy",
    icon: "shieldCheck",
    section: "advanced",
  },
  {
    id: "quickStart",
    commandId: "help.quickstart",
    icon: "sparkles",
    section: "meta",
  },
  {
    id: "shortcuts",
    commandId: "help.shortcuts",
    icon: "keyboard",
    section: "meta",
  },
  {
    id: "about",
    commandId: "prefs.openAbout",
    icon: "info",
    section: "meta",
    showUpdateBadge: true,
  },
] as const satisfies readonly (Omit<SettingsMenuItemDef, "label" | "description"> & { readonly id: string })[];

export function getSettingsMenuItems(t: SettingsTranslate): readonly SettingsMenuItemDef[] {
  return SETTINGS_MENU_DEFINITIONS.map(({ id, ...item }) => ({
    ...item,
    label: t(`workbench.settings.menu.${id}.label`),
    description: t(`workbench.settings.menu.${id}.description`),
  }));
}

// Existing consumers keep the original Chinese labels, regardless of the active locale.
export const SETTINGS_MENU_ITEMS = getSettingsMenuItems(getStudioI18nEngine("zh-CN", { pseudo: false }).t);

interface SettingsNavItem {
  readonly id: SettingsTabId;
  readonly icon: CadIconName;
}

const SETTINGS_TABS: readonly SettingsNavItem[] = [
  { id: "appearance", icon: "typeFont" },
  { id: "navigation", icon: "mouse" },
  { id: "workspace", icon: "layout" },
  { id: "ai", icon: "sparkles" },
  { id: "privacy", icon: "shieldCheck" },
  { id: "advanced", icon: "settings" },
  { id: "about", icon: "info" },
] as const;

function formatSettingsBytes(
  bytes: number,
  t: SettingsTranslate,
  formatNumber: SettingsFormatNumber,
  compact = false,
): string {
  const sizeInBytes = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  if (sizeInBytes < 1024) {
    return t(compact ? "workbench.settings.units.bytesShort" : "workbench.settings.units.bytes", {
      size: formatNumber(Math.trunc(sizeInBytes)),
    });
  }
  const inMegabytes = sizeInBytes >= 1024 * 1024;
  const digits = (inMegabytes ? 2 : 1) - Number(compact);
  return t(inMegabytes ? "workbench.settings.units.megabytes" : "workbench.settings.units.kilobytes", {
    size: formatNumber(sizeInBytes / (inMegabytes ? 1024 * 1024 : 1024), {
      minimumFractionDigits: digits,
      maximumFractionDigits: digits,
    }),
  });
}

function getUpdaterMessage(state: DesktopUpdaterState, i18n: ReturnType<typeof useI18n>): string {
  const { t, formatNumber, resolvedLocale, pseudo } = i18n;
  // Keep the controller's Chinese detail and pass through unstructured errors in any language.
  if ((resolvedLocale === "zh-CN" && !pseudo) || state.status === "error") return state.message;

  switch (state.status) {
    case "unsupported":
      return t("workbench.settings.updater.webMessage");
    case "idle":
      return state.currentVersion
        ? t("workbench.settings.updater.enabledMessage", { version: state.currentVersion })
        : t("workbench.settings.updater.checkPrompt");
    case "checking":
      return t("workbench.settings.updater.checkingMessage");
    case "available":
      return t("workbench.settings.updater.availableMessage", {
        current: state.currentVersion, available: state.availableVersion ?? "",
      });
    case "up_to_date":
      return t("workbench.settings.updater.upToDateMessage", { version: state.currentVersion });
    case "unconfigured":
      return t("workbench.settings.updater.unconfiguredMessage");
    case "suppressed":
      return t("workbench.settings.updater.suppressedMessage");
    case "installed":
      return t("workbench.settings.updater.installedMessage");
    case "downloading": {
      if (state.progressPercent === 100) return t("workbench.settings.updater.verifying");
      if (!state.downloadedBytes) return t("workbench.settings.updater.startingDownload");
      const downloaded = formatSettingsBytes(state.downloadedBytes, t, formatNumber, true);
      const size = state.totalBytes
        ? t("workbench.settings.updater.byteProgress", {
          downloaded, total: formatSettingsBytes(state.totalBytes, t, formatNumber, true),
        })
        : downloaded;
      return state.progressPercent === null
        ? t("workbench.settings.updater.downloading", { size })
        : t("workbench.settings.updater.downloadingPercent", { percent: formatNumber(state.progressPercent), size });
    }
  }
}

function triggerBase64ZipDownload(filename: string, base64: string): void {
  if (typeof document === "undefined" || typeof URL === "undefined") return;
  const binary = atob(base64);
  const buffer = new ArrayBuffer(binary.length);
  const bytes = new Uint8Array(buffer);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  const blob = new Blob([bytes], { type: "application/zip" });
  const link = document.createElement("a");
  const url = URL.createObjectURL(blob);
  link.href = url;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function triggerTextDownload(filename: string, text: string, mimeType: string): void {
  if (typeof document === "undefined" || typeof URL === "undefined") return;
  const blob = new Blob([text], { type: mimeType });
  const link = document.createElement("a");
  const url = URL.createObjectURL(blob);
  link.href = url;
  link.download = filename;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

interface PrivacyDiagnosticsTabProps {
  readonly backend?: WorkbenchBackend;
  readonly updater?: DesktopUpdaterController;
  readonly onPrivacySettingsChanged?: (state: PrivacySettingsState) => void;
  readonly onFlushTelemetryNow?: () => Promise<void>;
}

function PrivacyDiagnosticsTab({
  backend,
  updater,
  onPrivacySettingsChanged,
  onFlushTelemetryNow,
}: PrivacyDiagnosticsTabProps) {
  const { t, formatNumber } = useI18n();
  const formatBytes = (bytes: number) => formatSettingsBytes(bytes, t, formatNumber);
  const [privacyState, setPrivacyState] = useState<PrivacySettingsState | null>(null);
  const [logStats, setLogStats] = useState<LocalLogStats | null>(null);
  const [preview, setPreview] = useState<TelemetrySamplePreview | null>(null);
  const [draftMode, setDraftMode] = useState<TelemetryRunMode>("online");
  const [endpointDraft, setEndpointDraft] = useState("");
  const [loading, setLoading] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [statusMsg, setStatusMsg] = useState<SettingsMessage | null>(null);
  const [bundleResult, setBundleResult] = useState<ExportBundleResult | null>(null);
  const [summaryResult, setSummaryResult] = useState<ExportSummaryResult | null>(null);
  const [clearResult, setClearResult] = useState<ClearLocalLogsResult | null>(null);
  const [optimisticToggles, setOptimisticToggles] = useState<OptimisticPrivacyToggles | null>(null);
  const patchSeqRef = useRef(0);

  const loadAll = async (flushFirst = false) => {
    if (!backend?.getPrivacySettings) return;
    setLoading(true);
    setErrorMsg(null);
    try {
      let loadedSettings: PrivacySettingsState | null = null;
      try {
        loadedSettings = await backend.getPrivacySettings();
        setPrivacyState(loadedSettings);
        setDraftMode(loadedSettings.settings.run_mode);
        setEndpointDraft(loadedSettings.settings.endpoint ?? "");
        onPrivacySettingsChanged?.(loadedSettings);
      } catch (error) {
        setErrorMsg(error instanceof Error ? error.message : String(error));
      }

      const isAirgapped =
        loadedSettings?.effective.mode === "airgapped" ||
        loadedSettings?.effective.offline_forced === true;
      if (flushFirst && onFlushTelemetryNow && loadedSettings && !isAirgapped) {
        await onFlushTelemetryNow().catch(() => {});
      }

      const [statsRes, previewRes] = await Promise.allSettled([
        backend.getLocalLogStats ? backend.getLocalLogStats() : Promise.resolve(null),
        backend.previewTelemetrySample ? backend.previewTelemetrySample() : Promise.resolve(null),
      ]);
      if (statsRes.status === "fulfilled") {
        setLogStats(statsRes.value);
      }
      if (previewRes.status === "fulfilled") {
        setPreview(previewRes.value);
      }
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void loadAll(true);
  }, [backend]);

  const applyPatch = async (patch: PrivacySettingsPatch, feedback: SettingsMessage) => {
    if (!backend) return;
    await applySequencedPrivacyPatch(
      {
        seqRef: patchSeqRef,
        backend,
        refreshUpdaterInfo: updater?.refreshInfo,
        setOptimisticToggles,
        setBusyAction,
        setErrorMsg,
        setStatusMsg: (value) => setStatusMsg(value === null ? null : feedback),
        setPrivacyState,
        setDraftMode,
        setEndpointDraft,
        onPrivacySettingsChanged,
        setPreview,
        setLogStats,
      },
      patch,
      feedback.key,
    );
  };

  const handleResetInstallId = async () => {
    if (!backend?.resetInstallId) return;
    setBusyAction("reset-id");
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      const updated = await backend.resetInstallId();
      setPrivacyState(updated);
      onPrivacySettingsChanged?.(updated);
      if (backend.previewTelemetrySample) {
        setPreview(await backend.previewTelemetrySample().catch(() => null));
      }
      setStatusMsg({ key: "workbench.settings.privacy.feedback.installIdReset" });
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    } finally {
      setBusyAction(null);
    }
  };

  const handleRefreshPreview = async () => {
    if (!backend?.previewTelemetrySample) return;
    setBusyAction("preview");
    setErrorMsg(null);
    try {
      const isAirgapped =
        privacyState?.effective.mode === "airgapped" ||
        privacyState?.effective.offline_forced === true;
      if (onFlushTelemetryNow && !isAirgapped) {
        await onFlushTelemetryNow().catch(() => {});
      }
      const nextPreview = await backend.previewTelemetrySample();
      setPreview(nextPreview);
      if (backend.getPrivacySettings) {
        const updated = await backend.getPrivacySettings();
        setPrivacyState(updated);
        onPrivacySettingsChanged?.(updated);
      }
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportBundle = async () => {
    if (!backend?.exportDiagnosticBundle) return;
    setBusyAction("bundle");
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      const res = await backend.exportDiagnosticBundle();
      setBundleResult(res);
      if (res.archive_base64) {
        triggerBase64ZipDownload(res.file_name || "cad-diagnostic-bundle.zip", res.archive_base64);
      }
      setStatusMsg(
        res.output_path
          ? { key: "workbench.settings.privacy.feedback.bundleSaved", params: {
            path: res.output_path, count: formatNumber(res.file_count),
          } }
          : { key: "workbench.settings.privacy.feedback.bundleGenerated", params: {
            filename: res.file_name, count: formatNumber(res.file_count), size: formatBytes(res.total_bytes),
          } },
      );
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportUsageSummary = async () => {
    if (!backend?.exportUsageSummary) return;
    setBusyAction("summary");
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      if (onFlushTelemetryNow) {
        await onFlushTelemetryNow().catch(() => {});
      }
      const res = await backend.exportUsageSummary({
        format: "zip",
        includeArchiveBase64: backend.kind !== "tauri",
      });
      setSummaryResult(res);
      if (!res.output_path && res.archive_base64) {
        triggerBase64ZipDownload("usage-summary.zip", res.archive_base64);
      } else if (!res.output_path && res.usage_summary_json) {
        triggerTextDownload("usage-summary.json", res.usage_summary_json, "application/json;charset=utf-8");
      }
      setStatusMsg(
        res.output_path
          ? { key: "workbench.settings.privacy.feedback.summarySaved", params: {
            path: res.output_path, count: formatNumber(res.sessions_total),
          } }
          : { key: "workbench.settings.privacy.feedback.summaryGenerated", params: {
            count: formatNumber(res.sessions_total), size: formatBytes(res.total_bytes),
          } },
      );
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    } finally {
      setBusyAction(null);
    }
  };

  const handleClearLogs = async () => {
    if (!backend?.clearLocalLogs) return;
    setBusyAction("clear-logs");
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      const res = await backend.clearLocalLogs();
      setClearResult(res);
      if (backend.getLocalLogStats) {
        setLogStats(await backend.getLocalLogStats());
      }
      if (backend.getPrivacySettings) {
        const updated = await backend.getPrivacySettings();
        setPrivacyState(updated);
        onPrivacySettingsChanged?.(updated);
      }
      setStatusMsg({ key: "workbench.settings.privacy.feedback.logsCleared", params: {
        count: formatNumber(res.removed_files), size: formatBytes(res.reclaimed_bytes),
      } });
    } catch (error) {
      setErrorMsg(error instanceof Error ? error.message : String(error));
    } finally {
      setBusyAction(null);
    }
  };

  if (!backend?.getPrivacySettings) {
    return (
      <div className="settings-section">
        <div className="settings-section-head">
          <div>
            <h3>{t("workbench.settings.privacy.title")}</h3>
            <p className="backstage-desc">
              {t("workbench.settings.privacy.staticPreview")}
            </p>
          </div>
        </div>
      </div>
    );
  }

  const effective = privacyState?.effective;
  const settings = privacyState?.settings;
  const showEndpointInput =
    draftMode !== "airgapped" ||
    endpointDraft.trim().length > 0 ||
    Boolean(effective?.endpoint);

  return (
    <div className="settings-section">
      <div className="settings-section-head">
        <div>
          <h3>{t("workbench.settings.privacy.title")}</h3>
          <p className="backstage-desc">
            {t("workbench.settings.privacy.description")}
          </p>
        </div>
      </div>

      {errorMsg && (
        <p className="file-menu-error" role="alert">
          {errorMsg}
        </p>
      )}
      {statusMsg && (
        <p className="privacy-status-banner" role="status">
          {t(statusMsg.key, statusMsg.params)}
        </p>
      )}

      <div className="backstage-font-card">
        <div className="backstage-preset-head">
          <strong>{t("workbench.settings.privacy.collectionTitle")}</strong>
          <span className={`mini-badge${effective?.env_disabled ? " badge-err" : effective?.network_allowed ? " is-ok" : ""}`}>
            {effective?.env_disabled
              ? t("workbench.settings.privacy.envDisabled")
              : effective?.network_allowed
                ? t("workbench.settings.privacy.networkAllowed")
                : t("workbench.settings.privacy.networkDisabled")}
          </span>
        </div>

        <label className="settings-toggle-row">
          <input
            type="checkbox"
            checked={optimisticToggles?.usage_telemetry_enabled ?? settings?.usage_telemetry_enabled ?? false}
            disabled={loading || busyAction !== null || !settings}
            onChange={(event) =>
              void applyPatch(
                { usage_telemetry_enabled: event.currentTarget.checked },
                { key: event.currentTarget.checked
                  ? "workbench.settings.privacy.feedback.usageEnabled"
                  : "workbench.settings.privacy.feedback.usageDisabled" },
              )
            }
          />
          <div>
            <strong>{t("workbench.settings.privacy.usageLabel")}</strong>
            <span>
              {t("workbench.settings.privacy.usageDescription")}
            </span>
          </div>
        </label>

        <label className="settings-toggle-row">
          <input
            type="checkbox"
            checked={optimisticToggles?.crash_report_enabled ?? settings?.crash_report_enabled ?? false}
            disabled={loading || busyAction !== null || !settings}
            onChange={(event) =>
              void applyPatch(
                { crash_report_enabled: event.currentTarget.checked },
                { key: event.currentTarget.checked
                  ? "workbench.settings.privacy.feedback.crashEnabled"
                  : "workbench.settings.privacy.feedback.crashDisabled" },
              )
            }
          />
          <div>
            <strong>{t("workbench.settings.privacy.crashLabel")}</strong>
            <span>
              {t("workbench.settings.privacy.crashDescription")}
            </span>
          </div>
        </label>

        <label className="settings-toggle-row">
          <input
            type="checkbox"
            checked={optimisticToggles?.local_usage_summary_enabled ?? settings?.local_usage_summary_enabled ?? false}
            disabled={loading || busyAction !== null || !settings}
            onChange={(event) =>
              void applyPatch(
                { local_usage_summary_enabled: event.currentTarget.checked },
                { key: event.currentTarget.checked
                  ? "workbench.settings.privacy.feedback.summaryEnabled"
                  : "workbench.settings.privacy.feedback.summaryDisabled" },
              )
            }
          />
          <div>
            <strong>{t("workbench.settings.privacy.summaryLabel")}</strong>
            <span>
              {t("workbench.settings.privacy.summaryDescription")}
            </span>
          </div>
        </label>
      </div>

      <div className="backstage-font-card">
        <div className="backstage-preset-head">
          <strong>{t("workbench.settings.privacy.runModeTitle")}</strong>
          <div className="mcp-status-pills">
            {effective && (
              <span className={`mini-badge${effective.mode === "airgapped" ? "" : " is-ok"}`}>
                {t("workbench.settings.privacy.currentMode", { mode: effective.mode })}
              </span>
            )}
            {effective?.offline_forced && (
              <span className="mini-badge badge-err">{t("workbench.settings.privacy.offlineForced")}</span>
            )}
            {updater?.state.status === "suppressed" && (
              <span className="mini-badge">{t("workbench.settings.privacy.updatesSuppressed")}</span>
            )}
          </div>
        </div>

        <label className="privacy-field-label">
          <span>{t("workbench.settings.privacy.runMode")}</span>
          <select
            aria-label={t("workbench.settings.privacy.runMode")}
            className="select-input"
            value={draftMode}
            disabled={loading || busyAction !== null}
            onChange={(event) => {
              const nextMode = event.currentTarget.value as TelemetryRunMode;
              setDraftMode(nextMode);
              if (nextMode !== "intranet-relay") {
                void applyPatch({ run_mode: nextMode }, {
                  key: "workbench.settings.privacy.feedback.modeChanged",
                  params: { mode: nextMode },
                });
              }
            }}
          >
            <option value="online">{t("workbench.settings.privacy.mode.online", { failures: formatNumber(3) })}</option>
            <option value="intranet-relay">{t("workbench.settings.privacy.mode.intranetRelay")}</option>
            <option value="airgapped">{t("workbench.settings.privacy.mode.airgapped")}</option>
          </select>
        </label>

        {showEndpointInput && (
          <label className="privacy-field-label">
            <span>{draftMode === "intranet-relay" ? t("workbench.settings.privacy.endpointLabel") : t("workbench.settings.privacy.endpointOptionalLabel")}</span>
            <input
              type="url"
              aria-label={t("workbench.settings.privacy.endpointLabel")}
              className="text-input"
              placeholder={t("workbench.settings.privacy.endpointPlaceholder")}
              value={endpointDraft}
              disabled={loading || busyAction !== null}
              onChange={(event) => setEndpointDraft(event.currentTarget.value)}
            />
          </label>
        )}

        <div className="settings-inline-actions">
          <button
            type="button"
            className="btn-primary"
            disabled={loading || busyAction !== null}
            onClick={() => {
              const trimmed = endpointDraft.trim();
              void applyPatch(
                {
                  run_mode: draftMode,
                  ...(trimmed ? { endpoint: trimmed } : { clear_endpoint: true }),
                },
                { key: "workbench.settings.privacy.feedback.saved" },
              );
            }}
          >
            {t("workbench.settings.privacy.save")}
          </button>
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void loadAll(false)}
          >
            <CadIcon name="refresh" size={14} />
            <span>{t("workbench.settings.privacy.refresh")}</span>
          </button>
        </div>

        {privacyState && (
          <dl className="contract-grid compact">
            <div>
              <dt>{t("workbench.settings.privacy.installId")}</dt>
              <dd><code>{privacyState.settings.install_id}</code></dd>
            </div>
            <div>
              <dt>{t("workbench.settings.privacy.breaker")}</dt>
              <dd>
                {t("workbench.settings.privacy.breakerStats", {
                  state: privacyState.breaker_state,
                  failures: formatNumber(privacyState.breaker_consecutive_failures),
                  count: formatNumber(privacyState.spool_file_count),
                  size: formatBytes(privacyState.spool_total_bytes),
                })}
              </dd>
            </div>
            {effective?.endpoint_source === "env" && effective.endpoint && (
              <div>
                <dt>{t("workbench.settings.privacy.environmentEndpoint")}</dt>
                <dd><code>{effective.endpoint}</code></dd>
              </div>
            )}
            {effective?.block_reason && (
              <div>
                <dt>{t("workbench.settings.privacy.blockReason")}</dt>
                <dd>{effective.block_reason}</dd>
              </div>
            )}
          </dl>
        )}

        <div className="settings-inline-actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void handleResetInstallId()}
          >
            {t("workbench.settings.privacy.resetInstallId")}
          </button>
        </div>
      </div>

      <section className="backstage-font-card" role="region" aria-label={t("workbench.settings.privacy.previewLabel")}>
        <div className="backstage-preset-head">
          <strong>{t("workbench.settings.privacy.previewTitle")}</strong>
          <button
            type="button"
            className="pill-btn"
            disabled={loading || busyAction !== null}
            onClick={() => void handleRefreshPreview()}
          >
            <CadIcon name="refresh" size={13} />
            <span>{t("workbench.settings.privacy.refreshPreview")}</span>
          </button>
        </div>
        <p className="backstage-desc" style={{ marginBottom: 0 }}>
          {t("workbench.settings.privacy.previewDescription")}
        </p>
        <pre className="privacy-preview-code">
          <code>
            {preview
              ? JSON.stringify(preview.rollup_envelope, null, 2)
              : loading
                ? t("workbench.settings.privacy.previewLoading")
                : t("workbench.settings.privacy.previewEmpty")}
          </code>
        </pre>
      </section>

      <div className="backstage-font-card">
        <div className="backstage-preset-head">
          <strong>{t("workbench.settings.privacy.exportsTitle")}</strong>
        </div>
        <p className="backstage-desc" style={{ marginBottom: 0 }}>
          {t("workbench.settings.privacy.exportsDescription")}
        </p>
        <div className="settings-inline-actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void handleExportBundle()}
          >
            <CadIcon name="export" size={14} />
            <span>{busyAction === "bundle" ? t("workbench.settings.privacy.packaging") : t("workbench.settings.privacy.exportBundle")}</span>
          </button>
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void handleExportUsageSummary()}
          >
            <CadIcon name="export" size={14} />
            <span>{busyAction === "summary" ? t("workbench.settings.privacy.packaging") : t("workbench.settings.privacy.exportSummary")}</span>
          </button>
        </div>
        {bundleResult && (
          <>
            <p className="backstage-desc" style={{ marginBottom: 0 }}>
              {t("workbench.settings.privacy.latestBundle", {
                filename: bundleResult.file_name,
                count: formatNumber(bundleResult.file_count),
                size: formatBytes(bundleResult.total_bytes),
              })}{bundleResult.output_path ? ` · ${bundleResult.output_path}` : ""}
            </p>
            <details className="privacy-details">
              <summary>{t("workbench.settings.privacy.bundlePreview")}</summary>
              {bundleResult.files.length > 0 && (
                <pre className="privacy-preview-code">
                  <code>{bundleResult.files.join("\n")}</code>
                </pre>
              )}
              <pre className="privacy-preview-code">
                <code>{JSON.stringify(bundleResult.report, null, 2)}</code>
              </pre>
            </details>
          </>
        )}
        {summaryResult?.usage_summary_json && (
          <details className="privacy-details">
            <summary>{t("workbench.settings.privacy.summaryPreview")}</summary>
            <pre className="privacy-preview-code">
              <code>{summaryResult.usage_summary_json}</code>
            </pre>
            {summaryResult.readme_privacy_txt && (
              <pre className="privacy-preview-code">
                <code>{summaryResult.readme_privacy_txt}</code>
              </pre>
            )}
          </details>
        )}
      </div>

      <div className="backstage-font-card">
        <div className="backstage-preset-head">
          <strong>{t("workbench.settings.privacy.logsTitle")}</strong>
          {logStats && (
            <span className="mini-badge">
              {t("workbench.settings.privacy.logTotals", {
                count: formatNumber(logStats.total_files), size: formatBytes(logStats.total_bytes),
              })}
            </span>
          )}
        </div>
        {logStats && (
          <dl className="contract-grid compact">
            <div>
              <dt>{t("workbench.settings.privacy.redactedLogDir")}</dt>
              <dd><code>{logStats.log_dir_sanitized}</code></dd>
            </div>
            <div>
              <dt>{t("workbench.settings.privacy.logDistribution")}</dt>
              <dd>
                {t("workbench.settings.privacy.logDistributionStats", {
                  logs: formatNumber(logStats.log_file_count),
                  ui: formatNumber(logStats.ui_log_file_count),
                  crashes: formatNumber(logStats.crash_file_count),
                  dropped: formatNumber(logStats.dropped_log_events),
                })}
              </dd>
            </div>
          </dl>
        )}
        {clearResult && (
          <p className="backstage-desc" style={{ marginBottom: 0 }}>
            {t("workbench.settings.privacy.logsClearedDetails", {
              removed: formatNumber(clearResult.removed_files),
              truncated: formatNumber(clearResult.truncated_files),
              size: formatBytes(clearResult.reclaimed_bytes),
            })}
          </p>
        )}
        <div className="settings-inline-actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void handleClearLogs()}
          >
            <CadIcon name="trash" size={14} />
            <span>{busyAction === "clear-logs" ? t("workbench.settings.privacy.clearingLogs") : t("workbench.settings.privacy.clearLogs")}</span>
          </button>
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void loadAll(false)}
          >
            <CadIcon name="refresh" size={14} />
            <span>{t("workbench.settings.privacy.refreshLogs")}</span>
          </button>
        </div>
      </div>
    </div>
  );
}

const DOCK_SIDE_OPTIONS = ["right", "left", "swap"] as const satisfies readonly InspectorDockSide[];

interface LocalFontDataLike {
  readonly family?: string;
}

interface WindowWithLocalFonts {
  queryLocalFonts?: () => Promise<readonly LocalFontDataLike[]>;
}

interface ControlPrefsEditorProps extends WorkbenchControlPrefs {
  readonly defaultCommands: readonly CommandDefinition[];
  readonly onChangeControlPrefs: (patch: Partial<WorkbenchControlPrefs>) => void;
}

function ControlPrefsEditor({ defaultCommands, shortcutOverrides, radialMenuOverrides, onChangeControlPrefs }: ControlPrefsEditorProps) {
  const { t, resolvedLocale } = useI18n();
  const [commandId, setCommandId] = useState("");
  const [shortcutMessage, setShortcutMessage] = useState<SettingsMessage | null>(null);
  const command = defaultCommands.find((item) => item.id === commandId) ?? defaultCommands[0];
  const activeOverrides = resolveShortcutOverrides(defaultCommands, shortcutOverrides);
  const currentShortcut = command
    ? (Object.hasOwn(activeOverrides, command.id) ? activeOverrides[command.id] : command.shortcut) ?? ""
    : "";
  const radialSlots = resolveRadialMenuSlots(radialMenuOverrides, defaultCommands);

  const changeShortcut = (shortcut: string | undefined) => {
    if (!command) return;
    const next = { ...shortcutOverrides };
    if (shortcut === undefined || shortcut === (command.shortcut ? normalizeShortcut(command.shortcut) : "")) {
      delete next[command.id];
      onChangeControlPrefs({ shortcutOverrides: next });
      setShortcutMessage({ key: "workbench.settings.shortcuts.defaultRestored" });
      return;
    }
    next[command.id] = shortcut;
    const resolved = resolveShortcutOverrides(defaultCommands, next);
    if (!Object.hasOwn(resolved, command.id) || Object.keys(activeOverrides).some((id) => id !== command.id && !Object.hasOwn(resolved, id))) {
      setShortcutMessage({ key: "workbench.settings.shortcuts.conflict" });
      return;
    }
    onChangeControlPrefs({ shortcutOverrides: next });
    setShortcutMessage(shortcut
      ? { key: "workbench.settings.shortcuts.assigned", params: { shortcut } }
      : { key: "workbench.settings.shortcuts.disabled" });
  };

  return (
    <>
      <h4 className="backstage-sub-heading">{t("workbench.settings.shortcuts.title")}</h4>
      <p className="backstage-desc">{t("workbench.settings.shortcuts.description")}</p>
      <div className="settings-inline-actions">
        <select
          aria-label={t("workbench.settings.shortcuts.commandLabel")}
          className="select-input"
          value={command?.id ?? ""}
          onChange={(event) => {
            setCommandId(event.target.value);
            setShortcutMessage(null);
          }}
        >
          {defaultCommands.map((item) => <option key={item.id} value={item.id}>{getCommandCategoryLabel(item.category, resolvedLocale)} · {item.title}</option>)}
        </select>
        <input
          aria-label={t("workbench.settings.shortcuts.inputLabel")}
          className="text-input"
          readOnly
          disabled={!command}
          placeholder={t("workbench.settings.shortcuts.unset")}
          value={currentShortcut}
          onKeyDown={(event) => {
            if (event.key === "Tab") return;
            event.preventDefault();
            event.stopPropagation();
            if (
              event.repeat
              || isImeComposingEvent({
                isComposing: event.nativeEvent.isComposing,
                key: event.key,
                keyCode: event.keyCode,
              })
              || event.getModifierState("AltGraph")
            ) return;
            const shortcut = shortcutFromKeyboardEvent(event);
            if (shortcut) changeShortcut(shortcut);
            else if (!["Control", "Meta", "Shift", "Alt"].includes(event.key)) setShortcutMessage({ key: "workbench.settings.shortcuts.invalid" });
          }}
        />
      </div>
      <p className="backstage-desc">{t("workbench.settings.shortcuts.default", {
        shortcut: command?.shortcut ?? t("workbench.settings.shortcuts.none"),
      })}</p>
      <div className="settings-inline-actions">
        <button type="button" className="btn-secondary" disabled={!currentShortcut} onClick={() => changeShortcut("")}>{t("workbench.settings.shortcuts.disable")}</button>
        <button type="button" className="btn-secondary" disabled={!command || !Object.hasOwn(shortcutOverrides, command.id)} onClick={() => changeShortcut(undefined)}>{t("workbench.settings.shortcuts.restore")}</button>
        <button type="button" className="btn-secondary" disabled={!Object.keys(shortcutOverrides).length} onClick={() => {
          onChangeControlPrefs({ shortcutOverrides: {} });
          setShortcutMessage({ key: "workbench.settings.shortcuts.allRestored" });
        }}>{t("workbench.settings.shortcuts.restoreAll")}</button>
      </div>
      <p role="status" className="backstage-desc">{shortcutMessage && t(shortcutMessage.key, shortcutMessage.params)}</p>

      <h4 className="backstage-sub-heading">{t("workbench.settings.radial.title")}</h4>
      <p className="backstage-desc">{t("workbench.settings.radial.description")}</p>
      <div className="backstage-font-preset-grid">
        {RADIAL_MENU_SLOTS.map((slot, index) => (
          <label key={slot.direction}>
            {t("workbench.settings.radial.direction", {
              label: t(`workbench.settings.radial.direction.${slot.direction}`),
              direction: slot.direction,
            })}
            <select
              className="select-input"
              value={radialSlots[index].commandId}
              onChange={(event) => {
                const next = { ...radialMenuOverrides };
                if (event.target.value === slot.commandId) delete next[slot.direction];
                else next[slot.direction] = event.target.value;
                onChangeControlPrefs({ radialMenuOverrides: next });
              }}
            >
              <option value={slot.commandId}>{t("workbench.settings.radial.default", {
                command: t(`workbench.navigation.radial.${slot.direction}`),
              })}</option>
              {defaultCommands.filter((item) => item.id !== slot.commandId).map((item) => (
                <option key={item.id} value={item.id}>{getCommandCategoryLabel(item.category, resolvedLocale)} · {item.title}</option>
              ))}
            </select>
          </label>
        ))}
      </div>
      <div className="settings-inline-actions">
        <button type="button" className="btn-secondary" disabled={!Object.keys(radialMenuOverrides).length} onClick={() => onChangeControlPrefs({ radialMenuOverrides: {} })}>{t("workbench.settings.radial.restore")}</button>
      </div>
    </>
  );
}

const DRAWING_STANDARD_LABELS = {
  auto: "workbench.settings.language.drawingStandardAuto",
  gbt: "workbench.settings.language.drawingStandardGbt",
  din_iso: "workbench.settings.language.drawingStandardDinIso",
  jis: "workbench.settings.language.drawingStandardJis",
  asme: "workbench.settings.language.drawingStandardAsme",
} as const satisfies Record<DrawingStandardId, I18nMessageKey>;

const PDF_FONT_MODE_LABELS = {
  embed_subset: "workbench.settings.language.pdfFontModeEmbedSubset",
  reference_only: "workbench.settings.language.pdfFontModeReferenceOnly",
  outline_paths: "workbench.settings.language.pdfFontModeOutlinePaths",
} as const satisfies Record<PersistedPdfFontMode, I18nMessageKey>;

export interface SettingsModalProps extends Partial<ControlPrefsEditorProps> {
  readonly open: boolean;
  readonly initialTab?: SettingsTabId;
  readonly onClose: () => void;
  readonly theme: ThemeMode;
  readonly onSelectTheme: (theme: ThemeMode) => void;
  readonly fontPrefs?: FontPrefs;
  readonly onChangeFontPrefs?: (patch: Partial<FontPrefs>) => void;
  readonly onResetFontPrefs?: () => void;
  readonly localePreference?: LocalePreference;
  readonly resolvedLocale?: SupportedLocale;
  readonly decimalSeparator?: DecimalSeparatorMode;
  readonly defaultDrawingStandard?: DrawingStandardId;
  readonly pdfFontMode?: PersistedPdfFontMode;
  readonly onChangePdfFontMode?: (mode: PersistedPdfFontMode) => void;
  readonly onUpdatePrefs?: (patch: { readonly pdfFontMode: PersistedPdfFontMode }) => void;
  readonly onChangeLocalePreference?: (pref: LocalePreference) => void;
  readonly onChangeDecimalSeparator?: (mode: DecimalSeparatorMode) => void;
  readonly onChangeDefaultDrawingStandard?: (std: DrawingStandardId) => void;
  readonly navigationPreset: NavigationPresetId;
  readonly onChangeNavigationPreset: (preset: NavigationPresetId) => void;
  readonly selectionIntent: SelectionIntentRule;
  readonly onChangeSelectionIntent: (intent: SelectionIntentRule) => void;
  readonly activeRole: LayoutPreset;
  readonly onApplyPreset: (preset: LayoutPreset) => void;
  readonly inspectorDockSide: InspectorDockSide;
  readonly onChangeInspectorDockSide: (side: InspectorDockSide) => void;
  readonly ribbonExpanded: boolean;
  readonly onChangeRibbonExpanded: (expanded: boolean) => void;
  readonly aiSummary: {
    readonly activeName: string;
    readonly modelLabel: string;
    readonly ready: boolean;
    readonly storageLabel: string;
  };
  readonly onOpenAiSettings: () => void;
  readonly backend?: WorkbenchBackend;
  readonly liveAttachControl?: LiveAttachControl;
  readonly experimentalEnabled: boolean;
  readonly onChangeExperimentalEnabled: (enabled: boolean) => void;
  readonly onResetAllUiPrefs: () => void;
  readonly onOpenShortcuts: () => void;
  readonly onOpenQuickStart?: () => void;
  readonly updater?: DesktopUpdaterController;
  readonly runtimeBadge?: string;
  readonly onPrivacySettingsChanged?: (state: PrivacySettingsState) => void;
  readonly onFlushTelemetryNow?: () => Promise<void>;
  readonly onMcpTelemetry?: (toolToken: string) => void;
}

/**
 * Dual-pane Settings Center consolidating appearance, mouse/navigation,
 * workspace layout, AI model entry, live-attach/experimental toggles, and updates.
 */
export function SettingsModal({
  open,
  initialTab = "appearance",
  onClose,
  theme,
  onSelectTheme,
  fontPrefs = DEFAULT_FONT_PREFS,
  onChangeFontPrefs,
  onResetFontPrefs,
  localePreference,
  resolvedLocale,
  decimalSeparator,
  defaultDrawingStandard,
  pdfFontMode,
  onChangePdfFontMode,
  onUpdatePrefs = updateWorkbenchUiPrefs,
  onChangeLocalePreference,
  onChangeDecimalSeparator,
  onChangeDefaultDrawingStandard,
  navigationPreset,
  onChangeNavigationPreset,
  selectionIntent,
  onChangeSelectionIntent,
  defaultCommands,
  shortcutOverrides = DEFAULT_WORKBENCH_UI_PREFS.shortcutOverrides,
  radialMenuOverrides = DEFAULT_WORKBENCH_UI_PREFS.radialMenuOverrides,
  onChangeControlPrefs,
  activeRole,
  onApplyPreset,
  inspectorDockSide,
  onChangeInspectorDockSide,
  ribbonExpanded,
  onChangeRibbonExpanded,
  aiSummary,
  onOpenAiSettings,
  backend,
  liveAttachControl,
  experimentalEnabled,
  onChangeExperimentalEnabled,
  onResetAllUiPrefs,
  onOpenShortcuts,
  onOpenQuickStart,
  updater,
  runtimeBadge,
  onPrivacySettingsChanged,
  onFlushTelemetryNow,
  onMcpTelemetry,
}: SettingsModalProps) {
  const i18n = useI18n();
  const { t, formatNumber } = i18n;
  const activeLocale = resolvedLocale ?? i18n.resolvedLocale;
  const activeDecimalSeparator = decimalSeparator ?? i18n.decimalSeparator;
  const setLocalePreference = onChangeLocalePreference ?? i18n.setLocalePreference;
  const setDecimalSeparator = onChangeDecimalSeparator ?? i18n.setDecimalSeparator;
  const setDefaultDrawingStandard = onChangeDefaultDrawingStandard ?? i18n.setDefaultDrawingStandard;
  const [activeTab, setActiveTab] = useState<SettingsTabId>(initialTab);
  const [storedPdfFontMode, setStoredPdfFontMode] = useState(() => loadWorkbenchUiPrefs().pdfFontMode);
  const pdfFontModeHintId = useId();
  const [localFonts, setLocalFonts] = useState<readonly string[]>([]);
  const [loadingFonts, setLoadingFonts] = useState(false);
  const [fontPickError, setFontPickError] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);

  useModalFocusTrap({ open: open && typeof document !== "undefined", dialogRef });

  const canQueryLocalFonts =
    typeof window !== "undefined" &&
    typeof (window as unknown as WindowWithLocalFonts).queryLocalFonts === "function";

  useEffect(() => {
    if (!open) return;
    setActiveTab(initialTab);
  }, [initialTab, open]);

  useEffect(() => {
    if (open && pdfFontMode === undefined) setStoredPdfFontMode(loadWorkbenchUiPrefs().pdfFontMode);
  }, [open, pdfFontMode]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown, { capture: true });
    return () => window.removeEventListener("keydown", handleKeyDown, { capture: true });
  }, [onClose, open]);

  if (!open || typeof document === "undefined") return null;

  const changePdfFontMode = (nextMode: PersistedPdfFontMode) => {
    if (onChangePdfFontMode) {
      onChangePdfFontMode(nextMode);
    } else {
      onUpdatePrefs({ pdfFontMode: nextMode });
    }
    setStoredPdfFontMode(nextMode);
  };

  const handleLoadLocalFonts = async () => {
    if (!canQueryLocalFonts || loadingFonts) return;
    setLoadingFonts(true);
    setFontPickError(false);
    try {
      const api = (window as unknown as WindowWithLocalFonts).queryLocalFonts;
      const items = api ? await api() : [];
      const unique = Array.from(
        new Set(
          items
            .map((item) => sanitizeFontFamilyName(item.family ?? ""))
            .filter((name) => name.length > 0),
        ),
      ).sort((a, b) => a.localeCompare(b, activeLocale));
      setLocalFonts(unique.slice(0, 120));
    } catch {
      setFontPickError(true);
    } finally {
      setLoadingFonts(false);
    }
  };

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
        className="settings-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("workbench.settings.dialog.title")}
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="settings" size={16} />
            <h2>{t("workbench.settings.dialog.title")}</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label={t("workbench.settings.dialog.close")}
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="settings-modal-body">
          <nav className="settings-sidebar" role="tablist" aria-label={t("workbench.settings.dialog.categories")} aria-orientation="vertical">
            {SETTINGS_TABS.map((tab) => {
              const selected = activeTab === tab.id;
              const showBadge = tab.id === "about" && updater?.state.status === "available";
              return (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  className={`settings-nav-item${selected ? " is-active" : ""}`}
                  onClick={() => setActiveTab(tab.id)}
                >
                  <CadIcon name={tab.icon} size={14} />
                  <span>{t(`workbench.settings.tabs.${tab.id}`)}</span>
                  {showBadge && <span className="mini-badge is-ok">{t("workbench.settings.updater.availableBadge")}</span>}
                </button>
              );
            })}
          </nav>

          <div className="settings-content" role="tabpanel" aria-label={t(`workbench.settings.tabs.${activeTab}`)}>
            {activeTab === "appearance" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>{t("workbench.settings.appearance.title")}</h3>
                    <p className="backstage-desc">
                      {t("workbench.settings.appearance.description")}
                    </p>
                  </div>
                </div>

                <div className="settings-theme-grid" role="group" aria-label={t("workbench.settings.appearance.theme.label")}>
                  <button
                    type="button"
                    className={`settings-theme-card${theme === "light" ? " is-active" : ""}`}
                    aria-pressed={theme === "light"}
                    onClick={() => onSelectTheme("light")}
                  >
                    <CadIcon name="sun" size={15} />
                    <div>
                      <strong>{t("workbench.settings.appearance.theme.light.label")}</strong>
                      <span>{t("workbench.settings.appearance.theme.light.description")}</span>
                    </div>
                  </button>
                  <button
                    type="button"
                    className={`settings-theme-card${theme === "dark" ? " is-active" : ""}`}
                    aria-pressed={theme === "dark"}
                    onClick={() => onSelectTheme("dark")}
                  >
                    <CadIcon name="moon" size={15} />
                    <div>
                      <strong>{t("workbench.settings.appearance.theme.dark.label")}</strong>
                      <span>{t("workbench.settings.appearance.theme.dark.description")}</span>
                    </div>
                  </button>
                </div>

                <section className="backstage-font-card" lang={activeLocale} aria-label={t("workbench.settings.language.cardTitle")}>
                  <div className="backstage-preset-head">
                    <strong>{t("workbench.settings.language.cardTitle")}</strong>
                  </div>

                  <label className="backstage-font-section">
                    <span className="backstage-font-label">{t("workbench.settings.language.uiLanguageLabel")}</span>
                    <select
                      className="text-input"
                      data-testid="settings-locale-select"
                      value={localePreference ?? i18n.localePreference}
                      onChange={(event) => setLocalePreference(event.currentTarget.value as LocalePreference)}
                    >
                      <option value="system">{t("workbench.settings.language.systemAuto")}</option>
                      {LOCALE_OPTIONS.map(({ code, nativeLabel }) => (
                        <option key={code} value={code} lang={code}>{nativeLabel}</option>
                      ))}
                    </select>
                  </label>

                  <div className="backstage-font-section" role="group" aria-label={t("workbench.settings.language.decimalSeparatorLabel")}>
                    <span className="backstage-font-label">{t("workbench.settings.language.decimalSeparatorLabel")}</span>
                    <div className="backstage-font-inline-row">
                      <button
                        type="button"
                        className={`backstage-font-chip${activeDecimalSeparator === "dot" ? " is-active" : ""}`}
                        aria-pressed={activeDecimalSeparator === "dot"}
                        onClick={() => setDecimalSeparator("dot")}
                      >
                        <strong>{t("workbench.settings.language.decimalDotOption")}</strong>
                      </button>
                      <button
                        type="button"
                        className={`backstage-font-chip${activeDecimalSeparator === "locale" ? " is-active" : ""}`}
                        aria-pressed={activeDecimalSeparator === "locale"}
                        onClick={() => setDecimalSeparator("locale")}
                      >
                        <strong>{t("workbench.settings.language.decimalLocaleOption", {
                          example: formatDisplayNumber(12.5, { locale: activeLocale, decimalSeparator: "locale" }),
                        })}</strong>
                      </button>
                    </div>
                    <p className="backstage-desc">{t("workbench.settings.language.decimalCoreNote")}</p>
                  </div>

                  <label className="backstage-font-section">
                    <span className="backstage-font-label">{t("workbench.settings.language.drawingStandardLabel")}</span>
                    <select
                      className="text-input"
                      value={defaultDrawingStandard ?? i18n.defaultDrawingStandard}
                      onChange={(event) => setDefaultDrawingStandard(event.currentTarget.value as DrawingStandardId)}
                    >
                      {Object.entries(DRAWING_STANDARD_LABELS).map(([standard, key]) => (
                        <option key={standard} value={standard}>{t(key)}</option>
                      ))}
                    </select>
                  </label>

                  <div className="backstage-font-section">
                    <label className="backstage-font-section">
                      <span className="backstage-font-label">{t("workbench.settings.language.pdfFontModeLabel")}</span>
                      <select
                        className="text-input"
                        value={pdfFontMode ?? storedPdfFontMode}
                        aria-describedby={pdfFontModeHintId}
                        onChange={(event) => changePdfFontMode(event.currentTarget.value as PersistedPdfFontMode)}
                      >
                        {Object.entries(PDF_FONT_MODE_LABELS).map(([mode, key]) => (
                          <option key={mode} value={mode}>{t(key)}</option>
                        ))}
                      </select>
                    </label>
                    <p id={pdfFontModeHintId} className="backstage-desc">{t("workbench.settings.language.pdfFontModeHint")}</p>
                  </div>
                </section>

                <div className="backstage-font-card">
                  <div className="backstage-preset-head">
                    <strong>{t("workbench.settings.appearance.fonts.title")}</strong>
                    {onResetFontPrefs && (
                      <button type="button" className="pill-btn" onClick={onResetFontPrefs}>
                        {t("workbench.settings.appearance.fonts.reset")}
                      </button>
                    )}
                  </div>

                  <div className="backstage-font-section">
                    <span className="backstage-font-label">{t("workbench.settings.appearance.fonts.uiLabel")}</span>
                    <div className="backstage-font-preset-grid">
                      {UI_FONT_PRESETS.map((preset) => {
                        const active = fontPrefs.uiFontPreset === preset.id;
                        const messageId = preset.id === "mono-tech" ? "monoTech" : preset.id;
                        return (
                          <button
                            key={preset.id}
                            type="button"
                            className={`backstage-font-chip${active ? " is-active" : ""}`}
                            aria-pressed={active}
                            onClick={() => onChangeFontPrefs?.({ uiFontPreset: preset.id })}
                          >
                            <strong>{t(`workbench.settings.appearance.fonts.ui.${messageId}.label`)}</strong>
                            <span>{t(`workbench.settings.appearance.fonts.ui.${messageId}.description`)}</span>
                          </button>
                        );
                      })}
                      <button
                        type="button"
                        className={`backstage-font-chip${fontPrefs.uiFontPreset === "custom" ? " is-active" : ""}`}
                        aria-pressed={fontPrefs.uiFontPreset === "custom"}
                        onClick={() => onChangeFontPrefs?.({ uiFontPreset: "custom" })}
                      >
                        <strong>{t("workbench.settings.appearance.fonts.ui.custom.label")}</strong>
                        <span>{t("workbench.settings.appearance.fonts.ui.custom.description")}</span>
                      </button>
                    </div>

                    {fontPrefs.uiFontPreset === "custom" && (
                      <div className="backstage-custom-font-row">
                        <input
                          type="text"
                          className="text-input"
                          aria-label={t("workbench.settings.appearance.fonts.ui.custom.inputLabel")}
                          placeholder={t("workbench.settings.appearance.fonts.ui.custom.placeholder")}
                          value={fontPrefs.customUiFont}
                          onChange={(event) =>
                            onChangeFontPrefs?.({
                              uiFontPreset: "custom",
                              customUiFont: sanitizeFontFamilyName(event.target.value),
                            })
                          }
                        />
                        {canQueryLocalFonts && (
                          <button
                            type="button"
                            className="btn-secondary"
                            disabled={loadingFonts}
                            onClick={() => void handleLoadLocalFonts()}
                          >
                            {loadingFonts ? t("workbench.settings.appearance.fonts.local.loading") : t("workbench.settings.appearance.fonts.local.choose")}
                          </button>
                        )}
                      </div>
                    )}

                    {fontPrefs.uiFontPreset === "custom" && localFonts.length > 0 && (
                      <select
                        className="select-input"
                        aria-label={t("workbench.settings.appearance.fonts.local.selectLabel")}
                        value={fontPrefs.customUiFont}
                        onChange={(event) =>
                          onChangeFontPrefs?.({
                            uiFontPreset: "custom",
                            customUiFont: event.target.value,
                          })
                        }
                      >
                        <option value="">{t("workbench.settings.appearance.fonts.local.selectOption", {
                          count: formatNumber(localFonts.length),
                        })}</option>
                        {localFonts.map((fontName) => (
                          <option key={fontName} value={fontName}>
                            {fontName}
                          </option>
                        ))}
                      </select>
                    )}
                    {fontPickError && <span className="muted-text">{t("workbench.settings.appearance.fonts.local.error")}</span>}
                  </div>

                  <div className="backstage-font-section">
                    <span className="backstage-font-label">{t("workbench.settings.appearance.fonts.monoLabel")}</span>
                    <div className="backstage-font-inline-row">
                      {MONO_FONT_PRESETS.map((preset) => {
                        const active = fontPrefs.monoFontPreset === preset.id;
                        return (
                          <button
                            key={preset.id}
                            type="button"
                            className={`pill-btn${active ? " active" : ""}`}
                            aria-pressed={active}
                            title={t(`workbench.settings.appearance.fonts.mono.${preset.id}.description`)}
                            onClick={() => onChangeFontPrefs?.({ monoFontPreset: preset.id })}
                          >
                            {t(`workbench.settings.appearance.fonts.mono.${preset.id}.label`)}
                          </button>
                        );
                      })}
                      <button
                        type="button"
                        className={`pill-btn${fontPrefs.monoFontPreset === "custom" ? " active" : ""}`}
                        aria-pressed={fontPrefs.monoFontPreset === "custom"}
                        onClick={() => onChangeFontPrefs?.({ monoFontPreset: "custom" })}
                      >
                        {t("workbench.settings.appearance.fonts.mono.custom.label")}
                      </button>
                    </div>

                    {fontPrefs.monoFontPreset === "custom" && (
                      <input
                        type="text"
                        className="text-input"
                        aria-label={t("workbench.settings.appearance.fonts.mono.custom.inputLabel")}
                        placeholder={t("workbench.settings.appearance.fonts.mono.custom.placeholder")}
                        value={fontPrefs.customMonoFont}
                        onChange={(event) =>
                          onChangeFontPrefs?.({
                            monoFontPreset: "custom",
                            customMonoFont: sanitizeFontFamilyName(event.target.value),
                          })
                        }
                      />
                    )}
                  </div>

                  <div className="backstage-font-section">
                    <span className="backstage-font-label">{t("workbench.settings.appearance.fonts.scaleLabel")}</span>
                    <div className="backstage-font-inline-row" role="group" aria-label={t("workbench.settings.appearance.fonts.scaleLabel")}>
                      {FONT_SCALE_OPTIONS.map((opt) => {
                        const active = fontPrefs.fontScale === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            className={`pill-btn${active ? " active" : ""}`}
                            aria-pressed={active}
                            title={t(`workbench.settings.appearance.fonts.scale.${opt.id}.description`,
                              opt.id === "standard" ? { size: formatNumber(13) } : undefined)}
                            onClick={() => onChangeFontPrefs?.({ fontScale: opt.id })}
                          >
                            {t(`workbench.settings.appearance.fonts.scale.${opt.id}.label`)}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <div
                    className="backstage-font-preview"
                    style={{ fontFamily: resolveUiFontFamily(fontPrefs, activeLocale) }}
                  >
                    <span className="backstage-font-preview-title">{t("workbench.settings.appearance.fonts.preview.title")}</span>
                    <div>{t("workbench.settings.appearance.fonts.preview.text", { sample: formatNumber(123) })}</div>
                    <code style={{ fontFamily: resolveMonoFontFamily(fontPrefs) }}>
                      {t("workbench.settings.appearance.fonts.preview.dimensions", {
                        diameter: formatNumber(24.5),
                        radius: formatNumber(3, { minimumFractionDigits: 1 }),
                        width: formatNumber(120),
                        height: formatNumber(80),
                        depth: formatNumber(18),
                        outerDiameter: formatNumber(110),
                      })}
                    </code>
                  </div>
                </div>
              </div>
            )}

            {activeTab === "navigation" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>{t("workbench.settings.navigation.title")}</h3>
                    <p className="backstage-desc">
                      {t("workbench.settings.navigation.description")}
                    </p>
                  </div>
                </div>

                <h4 className="backstage-sub-heading" style={{ marginTop: 0 }}>{t("workbench.settings.navigation.presets")}</h4>
                <div className="backstage-preset-list">
                  {NAVIGATION_PRESETS.map((preset) => {
                    const active = navigationPreset === preset.id;
                    const key = `workbench.navigation.preset.${getNavigationPresetMessageId(preset.id)}`;
                    return (
                      <button
                        key={preset.id}
                        type="button"
                        className={`backstage-preset-card${active ? " is-active" : ""}`}
                        aria-pressed={active}
                        onClick={() => onChangeNavigationPreset(preset.id)}
                      >
                        <div className="backstage-preset-head">
                          <strong>{t(`${key}.label`)}</strong>
                          {active && <span className="mini-badge is-ok">{t("workbench.settings.navigation.current")}</span>}
                        </div>
                        <p>{t(`${key}.description`)}</p>
                        <div className="backstage-preset-hints">
                          <span>{t("workbench.settings.navigation.hint.orbit", { gesture: t(`${key}.orbit`) })}</span>
                          <span>{t("workbench.settings.navigation.hint.pan", { gesture: t(`${key}.pan`) })}</span>
                          <span>{t("workbench.settings.navigation.hint.zoom", { gesture: t(`${key}.zoom`) })}</span>
                          <span>{t("workbench.settings.navigation.hint.select", { gesture: t(`${key}.select`) })}</span>
                        </div>
                      </button>
                    );
                  })}
                </div>

                <h4 className="backstage-sub-heading">{t("workbench.settings.navigation.selectionTitle")}</h4>
                <div className="backstage-font-preset-grid">
                  {SELECTION_INTENT_OPTIONS.map((opt) => {
                    const active = selectionIntent === opt.id;
                    return (
                      <button
                        key={opt.id}
                        type="button"
                        className={`backstage-font-chip${active ? " is-active" : ""}`}
                        aria-pressed={active}
                        onClick={() => onChangeSelectionIntent(opt.id)}
                      >
                        <strong>{t(`workbench.settings.navigation.selection.${opt.id}.label`)}</strong>
                        <span>{t(`workbench.settings.navigation.selection.${opt.id}.description`)}</span>
                      </button>
                    );
                  })}
                </div>

                <div className="settings-inline-actions">
                  <button
                    type="button"
                    className="btn-secondary"
                    onClick={() => {
                      onClose();
                      onOpenShortcuts();
                    }}
                  >
                    <CadIcon name="keyboard" size={14} />
                    <span>{t("workbench.settings.navigation.shortcutGuide")}</span>
                  </button>
                </div>

                {defaultCommands && onChangeControlPrefs && (
                  <ControlPrefsEditor
                    defaultCommands={defaultCommands}
                    shortcutOverrides={shortcutOverrides}
                    radialMenuOverrides={radialMenuOverrides}
                    onChangeControlPrefs={onChangeControlPrefs}
                  />
                )}
              </div>
            )}

            {activeTab === "workspace" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>{t("workbench.settings.workspace.title")}</h3>
                    <p className="backstage-desc">
                      {t("workbench.settings.workspace.description")}
                    </p>
                  </div>
                </div>

                <h4 className="backstage-sub-heading" style={{ marginTop: 0 }}>{t("workbench.settings.workspace.presets")}</h4>
                <div className="backstage-font-preset-grid">
                  {ROLE_PRESETS.map((role) => {
                    const active = activeRole === role.id;
                    return (
                      <button
                        key={role.id}
                        type="button"
                        className={`backstage-font-chip${active ? " is-active" : ""}`}
                        aria-pressed={active}
                        onClick={() => onApplyPreset(role.id)}
                      >
                        <strong>{t(`workbench.layout.preset.${role.id}.label`)}</strong>
                        <span>{t(`workbench.layout.preset.${role.id}.description`)}</span>
                      </button>
                    );
                  })}
                </div>

                <h4 className="backstage-sub-heading">{t("workbench.settings.workspace.dockTitle")}</h4>
                <div className="settings-dock-grid">
                  {DOCK_SIDE_OPTIONS.map((side) => {
                    const active = inspectorDockSide === side;
                    return (
                      <button
                        key={side}
                        type="button"
                        className={`settings-dock-card${active ? " is-active" : ""}`}
                        aria-pressed={active}
                        onClick={() => onChangeInspectorDockSide(side)}
                      >
                        <div className="backstage-preset-head">
                          <strong>{t(`workbench.settings.workspace.dock.${side}.label`)}</strong>
                          {active && <span className="mini-badge is-ok">{t("workbench.settings.workspace.current")}</span>}
                        </div>
                        <span>{t(`workbench.settings.workspace.dock.${side}.description`)}</span>
                      </button>
                    );
                  })}
                </div>

                <h4 className="backstage-sub-heading">{t("workbench.settings.workspace.ribbonTitle")}</h4>
                <label className="settings-toggle-row">
                  <input
                    type="checkbox"
                    checked={ribbonExpanded}
                    onChange={(event) => onChangeRibbonExpanded(event.target.checked)}
                  />
                  <div>
                    <strong>{t("workbench.settings.workspace.ribbonLabel")}</strong>
                    <span>{t("workbench.settings.workspace.ribbonDescription")}</span>
                  </div>
                </label>
              </div>
            )}

            {activeTab === "ai" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>{t("workbench.settings.ai.title")}</h3>
                    <p className="backstage-desc">
                      {t("workbench.settings.ai.description")}
                    </p>
                  </div>
                </div>

                <div className="settings-ai-summary">
                  <div className="backstage-preset-head">
                    <strong>{t("workbench.settings.ai.activeProfile", { name: aiSummary.activeName })}</strong>
                    <span className={`mini-badge${aiSummary.ready ? " is-ok" : ""}`}>
                      {aiSummary.ready ? t("workbench.settings.ai.ready") : t("workbench.settings.ai.notConfigured")}
                    </span>
                  </div>
                  <dl className="contract-grid compact">
                    <div>
                      <dt>{t("workbench.settings.ai.modelStatus")}</dt>
                      <dd>{aiSummary.modelLabel}</dd>
                    </div>
                    <div>
                      <dt>{t("workbench.settings.ai.storage")}</dt>
                      <dd>{aiSummary.storageLabel}</dd>
                    </div>
                  </dl>
                  <div className="settings-inline-actions">
                    <button
                      type="button"
                      className="btn-primary"
                      onClick={() => {
                        onClose();
                        onOpenAiSettings();
                      }}
                    >
                      <CadIcon name="sparkles" size={14} />
                      <span>{t("workbench.settings.ai.open")}</span>
                    </button>
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => setActiveTab("advanced")}
                    >
                      <CadIcon name="code" size={14} />
                      <span>{t("workbench.settings.ai.external")}</span>
                    </button>
                  </div>
                </div>
              </div>
            )}

            {activeTab === "privacy" && (
              <PrivacyDiagnosticsTab
                backend={backend}
                updater={updater}
                onPrivacySettingsChanged={onPrivacySettingsChanged}
                onFlushTelemetryNow={onFlushTelemetryNow}
              />
            )}

            {activeTab === "advanced" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>{t("workbench.settings.advanced.title")}</h3>
                    <p className="backstage-desc">
                      {t("workbench.settings.advanced.description")}
                    </p>
                  </div>
                </div>

                <McpSetupSection
                  backend={backend}
                  liveAttachControl={liveAttachControl}
                  onTelemetryEvent={onMcpTelemetry}
                />

                <div className="backstage-font-card">
                  <div className="backstage-preset-head">
                    <strong>{t("workbench.settings.advanced.experimentalTitle")}</strong>
                    <span className={`mini-badge${experimentalEnabled ? " is-ok" : ""}`}>
                      {experimentalEnabled ? t("workbench.settings.advanced.enabled") : t("workbench.settings.advanced.offByDefault")}
                    </span>
                  </div>
                  <label className="settings-toggle-row">
                    <input
                      type="checkbox"
                      checked={experimentalEnabled}
                      onChange={(event) => onChangeExperimentalEnabled(event.target.checked)}
                    />
                    <div>
                      <strong>{t("workbench.settings.advanced.experimentalLabel")}</strong>
                      <span>{t("workbench.settings.advanced.experimentalDescription")}</span>
                    </div>
                  </label>
                </div>

                <div className="backstage-font-card">
                  <div className="backstage-preset-head">
                    <strong>{t("workbench.settings.advanced.resetTitle")}</strong>
                  </div>
                  <p className="backstage-desc" style={{ marginBottom: 0 }}>
                    {t("workbench.settings.advanced.resetDescription")}
                  </p>
                  <div className="settings-inline-actions">
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => {
                        onResetAllUiPrefs();
                        changePdfFontMode(DEFAULT_WORKBENCH_UI_PREFS.pdfFontMode);
                      }}
                    >
                      <CadIcon name="refresh" size={14} />
                      <span>{t("workbench.settings.advanced.reset")}</span>
                    </button>
                  </div>
                </div>
              </div>
            )}

            {activeTab === "about" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>{t("workbench.settings.about.title")}</h3>
                    <p className="backstage-desc">
                      {t("workbench.settings.about.description")}
                    </p>
                  </div>
                </div>

                <div className="backstage-font-card">
                  <div className="backstage-preset-head">
                    <strong>AI-Native CAD Studio</strong>
                    {runtimeBadge && <span className="mini-badge">{getRuntimeBadgeLabel(runtimeBadge, t)}</span>}
                  </div>
                  <p className="backstage-desc" style={{ marginBottom: 0 }}>
                    {t("workbench.settings.about.productDescription")}
                  </p>
                  <div className="settings-inline-actions">
                    {onOpenQuickStart && (
                      <button
                        type="button"
                        className="btn-secondary"
                        onClick={() => {
                          onClose();
                          onOpenQuickStart();
                        }}
                      >
                        <CadIcon name="sparkles" size={14} />
                        <span>{t("workbench.settings.menu.quickStart.label")}</span>
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => {
                        onClose();
                        onOpenShortcuts();
                      }}
                    >
                      <CadIcon name="keyboard" size={14} />
                      <span>{t("workbench.settings.about.shortcutGuide")}</span>
                    </button>
                  </div>
                </div>

                {updater && (
                  <div className="backstage-updater-card">
                    <div className="backstage-preset-head">
                      <strong>{t("workbench.settings.updater.title")}</strong>
                      <span
                        className={`mini-badge${
                          updater.state.status === "available" || updater.state.status === "installed"
                            ? " is-ok"
                            : updater.state.status === "error"
                              ? " badge-err"
                              : ""
                        }`}
                      >
                        {updater.state.supported
                          ? updater.state.currentVersion
                            ? `v${updater.state.currentVersion}`
                            : t("workbench.settings.updater.desktop")
                          : t("workbench.settings.updater.web")}
                      </span>
                    </div>
                    <p className="backstage-updater-msg">{getUpdaterMessage(updater.state, i18n)}</p>
                    {updater.state.releaseNotes && updater.state.status === "available" && (
                      <pre className="backstage-updater-notes">{updater.state.releaseNotes}</pre>
                    )}
                    {updater.state.status === "downloading" && (
                      <div
                        className="backstage-updater-progress"
                        role="progressbar"
                        aria-valuenow={updater.state.progressPercent ?? 0}
                        aria-valuemin={0}
                        aria-valuemax={100}
                      >
                        <div
                          className="backstage-updater-progress-bar"
                          style={{ width: `${updater.state.progressPercent ?? 15}%` }}
                        />
                      </div>
                    )}
                    <div className="backstage-updater-actions">
                      <button
                        type="button"
                        className="btn-secondary"
                        disabled={!updater.state.supported || updater.state.busy || updater.state.status === "suppressed"}
                        onClick={() => void updater.checkForUpdates()}
                      >
                        {updater.state.status === "checking"
                          ? t("workbench.settings.updater.checking")
                          : updater.state.status === "suppressed"
                            ? t("workbench.settings.updater.suppressed")
                            : t("workbench.settings.updater.check")}
                      </button>
                      {updater.state.status === "available" && (
                        <button
                          type="button"
                          className="btn-primary"
                          disabled={updater.state.busy}
                          onClick={() => void updater.installUpdate()}
                        >
                          {t("workbench.settings.updater.install", { version: updater.state.availableVersion ?? "" })}
                        </button>
                      )}
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>,
    document.body,
  );
}
