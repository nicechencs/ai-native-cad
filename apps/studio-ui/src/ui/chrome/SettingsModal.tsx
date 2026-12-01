import { useEffect, useRef, useState } from "react";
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
import type { CommandDefinition } from "../../core/commands/commandRegistry.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap.ts";
import {
  DEFAULT_WORKBENCH_UI_PREFS,
  normalizeShortcut,
  resolveShortcutOverrides,
  shortcutFromKeyboardEvent,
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
import type { DesktopUpdaterController } from "../../hooks/useDesktopUpdater.ts";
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

export const SETTINGS_MENU_ITEMS: readonly SettingsMenuItemDef[] = [
  {
    commandId: "prefs.openAppearance",
    label: "外观与字体…",
    description: "主题颜色、界面字体、代码字体与全局字号",
    icon: "typeFont",
    section: "primary",
  },
  {
    commandId: "prefs.openNavigation",
    label: "鼠标与操控习惯…",
    description: "切换 NX / SolidWorks / 触控板鼠标方案与连选规则",
    icon: "mouse",
    section: "primary",
  },
  {
    commandId: "prefs.openWorkspace",
    label: "界面与面板布局…",
    description: "工作区角色预设、左右停靠位置与工具栏默认展开",
    icon: "layout",
    section: "primary",
  },
  {
    commandId: "prefs.openAiSettings",
    label: "AI 模型与密钥配置…",
    description: "配置模型厂商、API Key、视觉审查与参考样本",
    icon: "sparkles",
    section: "primary",
  },
  {
    commandId: "prefs.openAdvanced",
    label: "高级与实验功能…",
    description: "本机工具实时连接、SubD/TPMS 实验开关与偏好重置",
    icon: "settings",
    section: "advanced",
  },
  {
    commandId: "prefs.openPrivacy",
    label: "隐私与诊断…",
    description: "控制使用习惯统计、崩溃报告、离线/内网运行模式与诊断包导出",
    icon: "shieldCheck",
    section: "advanced",
  },
  {
    commandId: "help.quickstart",
    label: "新手快速上手向导…",
    description: "3 步选择鼠标方案、内置 AI 副驾或接入外部 AI (MCP)",
    icon: "sparkles",
    section: "meta",
  },
  {
    commandId: "help.shortcuts",
    label: "快捷键与命令指南",
    description: "查看全部常用快捷键、右键手势与命令行语法",
    icon: "keyboard",
    section: "meta",
  },
  {
    commandId: "prefs.openAbout",
    label: "软件更新与关于…",
    description: "查看当前运行环境、版本号与自动更新",
    icon: "info",
    section: "meta",
    showUpdateBadge: true,
  },
] as const;

interface SettingsNavItem {
  readonly id: SettingsTabId;
  readonly label: string;
  readonly icon: CadIconName;
}

const SETTINGS_TABS: readonly SettingsNavItem[] = [
  { id: "appearance", label: "外观与字体", icon: "typeFont" },
  { id: "navigation", label: "鼠标与操控", icon: "mouse" },
  { id: "workspace", label: "界面与布局", icon: "layout" },
  { id: "ai", label: "AI 模型配置", icon: "sparkles" },
  { id: "privacy", label: "隐私与诊断", icon: "shieldCheck" },
  { id: "advanced", label: "高级与连接", icon: "settings" },
  { id: "about", label: "关于与更新", icon: "info" },
] as const;

function formatPrivacyBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 Bytes";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${Math.trunc(bytes)} Bytes`;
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
  const [privacyState, setPrivacyState] = useState<PrivacySettingsState | null>(null);
  const [logStats, setLogStats] = useState<LocalLogStats | null>(null);
  const [preview, setPreview] = useState<TelemetrySamplePreview | null>(null);
  const [draftMode, setDraftMode] = useState<TelemetryRunMode>("online");
  const [endpointDraft, setEndpointDraft] = useState("");
  const [loading, setLoading] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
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

  const applyPatch = async (patch: PrivacySettingsPatch, feedbackLabel: string) => {
    if (!backend) return;
    await applySequencedPrivacyPatch(
      {
        seqRef: patchSeqRef,
        backend,
        refreshUpdaterInfo: updater?.refreshInfo,
        setOptimisticToggles,
        setBusyAction,
        setErrorMsg,
        setStatusMsg,
        setPrivacyState,
        setDraftMode,
        setEndpointDraft,
        onPrivacySettingsChanged,
        setPreview,
        setLogStats,
      },
      patch,
      feedbackLabel,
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
      setStatusMsg("已重新生成匿名 install_id。");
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
          ? `故障诊断包已导出至 ${res.output_path}（${res.file_count} 个文件）`
          : `已生成故障诊断包 ${res.file_name}（${res.file_count} 个文件，${formatPrivacyBytes(res.total_bytes)}）`,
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
          ? `匿名使用习惯包已导出至 ${res.output_path}（共 ${res.sessions_total} 个会话）`
          : `已生成匿名使用习惯反馈包（共 ${res.sessions_total} 个会话，${formatPrivacyBytes(res.total_bytes)}）`,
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
      setStatusMsg(`已清理本地日志：删除 ${res.removed_files} 个归档文件，释放 ${formatPrivacyBytes(res.reclaimed_bytes)}。`);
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
            <h3>隐私、遥测与诊断</h3>
            <p className="backstage-desc">
              当前处于纯静态预览后端，请连接桌面端或本地开发服务（pnpm dev:server）以管理隐私与诊断通道。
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
          <h3>隐私、遥测与诊断</h3>
          <p className="backstage-desc">
            严格遵循 Opt-in 原则与双通道物理隔离：崩溃日志与匿名使用习惯完全解耦，默认不向任何公网地址发送数据。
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
          {statusMsg}
        </p>
      )}

      <div className="backstage-font-card">
        <div className="backstage-preset-head">
          <strong>数据采集独立开关</strong>
          <span className={`mini-badge${effective?.env_disabled ? " badge-err" : effective?.network_allowed ? " is-ok" : ""}`}>
            {effective?.env_disabled
              ? "环境变量已熔断"
              : effective?.network_allowed
                ? "允许受控上报"
                : "仅本地 / 已停用上报"}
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
                event.currentTarget.checked ? "已开启匿名使用习惯统计。" : "已关闭匿名使用习惯统计。",
              )
            }
          />
          <div>
            <strong>使用习惯统计（默认关闭）</strong>
            <span>
              仅统计命令 ID、触发来源、偏好快照与 AI/导入导出聚合分桶，绝不采集源码、Prompt、文件名、路径或操作时间戳。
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
                event.currentTarget.checked ? "已开启崩溃与错误诊断报告。" : "已关闭崩溃与错误诊断报告。",
              )
            }
          />
          <div>
            <strong>崩溃与错误报告（默认关闭）</strong>
            <span>
              记录前端异常、WebGPU 回退（R010）与脱敏崩溃摘要统计，绝不混入任何模型或使用习惯信息。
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
                event.currentTarget.checked ? "已开启本地纯明文使用摘要。" : "已关闭本地纯明文使用摘要。",
              )
            }
          />
          <div>
            <strong>本地纯明文使用摘要（usage-summary.json）</strong>
            <span>
              仅在本地保存几 KB 人类可读聚合计数表，适合离线审阅与人工导出反馈，不会在联网后自动偷发。
            </span>
          </div>
        </label>
      </div>

      <div className="backstage-font-card">
        <div className="backstage-preset-head">
          <strong>运行模式与内网中继配置</strong>
          <div className="mcp-status-pills">
            {effective && (
              <span className={`mini-badge${effective.mode === "airgapped" ? "" : " is-ok"}`}>
                当前生效：{effective.mode}
              </span>
            )}
            {effective?.offline_forced && (
              <span className="mini-badge badge-err">AICAD_OFFLINE=1 强制离线</span>
            )}
            {updater?.state.status === "suppressed" && (
              <span className="mini-badge">自动更新已抑制</span>
            )}
          </div>
        </div>

        <label className="privacy-field-label">
          <span>运行模式</span>
          <select
            aria-label="运行模式"
            className="select-input"
            value={draftMode}
            disabled={loading || busyAction !== null}
            onChange={(event) => {
              const nextMode = event.currentTarget.value as TelemetryRunMode;
              setDraftMode(nextMode);
              if (nextMode !== "intranet-relay") {
                void applyPatch({ run_mode: nextMode }, `运行模式已切换为 ${nextMode}。`);
              }
            }}
          >
            <option value="online">online（在线 Opt-in · 连续 3 次失败熔断）</option>
            <option value="intranet-relay">intranet-relay（企业内网中继 · 零公网请求）</option>
            <option value="airgapped">airgapped（离线隔离 · 物理零网络 · 不建 Spool）</option>
          </select>
        </label>

        {showEndpointInput && (
          <label className="privacy-field-label">
            <span>{draftMode === "intranet-relay" ? "内网上报地址 (Endpoint)" : "OTLP 上报地址 (Endpoint，可选)"}</span>
            <input
              type="url"
              aria-label="内网上报地址 (Endpoint)"
              className="text-input"
              placeholder="https://telemetry.corp.internal/v1/metrics"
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
                "隐私与运行模式设置已保存。",
              );
            }}
          >
            保存并应用设置
          </button>
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void loadAll(false)}
          >
            <CadIcon name="refresh" size={14} />
            <span>刷新状态</span>
          </button>
        </div>

        {privacyState && (
          <dl className="contract-grid compact">
            <div>
              <dt>匿名 install_id</dt>
              <dd><code>{privacyState.settings.install_id}</code></dd>
            </div>
            <div>
              <dt>熔断器与 Spool</dt>
              <dd>
                {privacyState.breaker_state}（失败 {privacyState.breaker_consecutive_failures} 次） · Spool {privacyState.spool_file_count} 个 ({formatPrivacyBytes(privacyState.spool_total_bytes)})
              </dd>
            </div>
            {effective?.endpoint_source === "env" && effective.endpoint && (
              <div>
                <dt>环境变量 Endpoint</dt>
                <dd><code>{effective.endpoint}</code></dd>
              </div>
            )}
            {effective?.block_reason && (
              <div>
                <dt>拦截/抑制说明</dt>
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
            重置匿名 install_id
          </button>
        </div>
      </div>

      <section className="backstage-font-card" role="region" aria-label="待发样本预览">
        <div className="backstage-preset-head">
          <strong>实时待发样本预览（已脱敏）</strong>
          <button
            type="button"
            className="pill-btn"
            disabled={loading || busyAction !== null}
            onClick={() => void handleRefreshPreview()}
          >
            <CadIcon name="refresh" size={13} />
            <span>刷新待发样本预览</span>
          </button>
        </div>
        <p className="backstage-desc" style={{ marginBottom: 0 }}>
          发送前可完整审阅匿名 Rollup 载荷结构；若处于离线或关闭状态，此样本不会被发送。
        </p>
        <pre className="privacy-preview-code">
          <code>
            {preview
              ? JSON.stringify(preview.rollup_envelope, null, 2)
              : loading
                ? "正在加载样本预览…"
                : "暂无待发样本预览。"}
          </code>
        </pre>
      </section>

      <div className="backstage-font-card">
        <div className="backstage-preset-head">
          <strong>双通道独立导出（故障诊断包 vs 匿名使用习惯包）</strong>
        </div>
        <p className="backstage-desc" style={{ marginBottom: 0 }}>
          两个导出通道在存储与打包逻辑上物理隔离：故障诊断包仅包含脱敏日志、崩溃摘要与硬件/OCCT 体检；使用习惯包仅包含纯明文聚合计数与隐私审计声明。
        </p>
        <div className="settings-inline-actions">
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void handleExportBundle()}
          >
            <CadIcon name="export" size={14} />
            <span>{busyAction === "bundle" ? "正在打包…" : "导出故障诊断包 (.zip)"}</span>
          </button>
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void handleExportUsageSummary()}
          >
            <CadIcon name="export" size={14} />
            <span>{busyAction === "summary" ? "正在打包…" : "导出匿名使用习惯包 (.zip)"}</span>
          </button>
        </div>
        {bundleResult && (
          <>
            <p className="backstage-desc" style={{ marginBottom: 0 }}>
              最近诊断包：{bundleResult.file_name} · {bundleResult.file_count} 个文件 · {formatPrivacyBytes(bundleResult.total_bytes)}
              {bundleResult.output_path ? ` · ${bundleResult.output_path}` : ""}
            </p>
            <details className="privacy-details">
              <summary>查看故障诊断包文件清单与硬件/OCCT 体检预览</summary>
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
            <summary>查看纯明文 usage-summary.json 与 README_PRIVACY.txt 预览</summary>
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
          <strong>本地日志与缓存管理</strong>
          {logStats && (
            <span className="mini-badge">
              {logStats.total_files} 个文件 · {formatPrivacyBytes(logStats.total_bytes)}
            </span>
          )}
        </div>
        {logStats && (
          <dl className="contract-grid compact">
            <div>
              <dt>脱敏日志目录</dt>
              <dd><code>{logStats.log_dir_sanitized}</code></dd>
            </div>
            <div>
              <dt>日志分布 / 丢弃计数</dt>
              <dd>
                本地日志 {logStats.log_file_count}（UI {logStats.ui_log_file_count}）· 崩溃 {logStats.crash_file_count} · 丢弃 {logStats.dropped_log_events} 条
              </dd>
            </div>
          </dl>
        )}
        {clearResult && (
          <p className="backstage-desc" style={{ marginBottom: 0 }}>
            清理结果：删除 {clearResult.removed_files} 个，截断 {clearResult.truncated_files} 个，释放 {formatPrivacyBytes(clearResult.reclaimed_bytes)}。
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
            <span>{busyAction === "clear-logs" ? "清理中…" : "清理本地日志"}</span>
          </button>
          <button
            type="button"
            className="btn-secondary"
            disabled={loading || busyAction !== null}
            onClick={() => void loadAll(false)}
          >
            <CadIcon name="refresh" size={14} />
            <span>刷新本地日志统计</span>
          </button>
        </div>
      </div>
    </div>
  );
}

const DOCK_SIDE_OPTIONS: readonly {
  readonly id: InspectorDockSide;
  readonly label: string;
  readonly description: string;
}[] = [
  {
    id: "right",
    label: "默认左右停靠",
    description: "模型树在左侧，AI 助手与属性检查器在右侧",
  },
  {
    id: "left",
    label: "AI 与属性合并至左栏",
    description: "所有导航与 AI/属性面板集中到左侧轨，右侧留空",
  },
  {
    id: "swap",
    label: "左右侧边栏互换",
    description: "将模型树移到右侧，AI 与属性面板移到左侧",
  },
] as const;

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

const RADIAL_DIRECTION_LABELS = {
  N: "上", NE: "右上", E: "右", SE: "右下", S: "下", SW: "左下", W: "左", NW: "左上",
} as const;

function ControlPrefsEditor({ defaultCommands, shortcutOverrides, radialMenuOverrides, onChangeControlPrefs }: ControlPrefsEditorProps) {
  const [commandId, setCommandId] = useState("");
  const [shortcutMessage, setShortcutMessage] = useState("");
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
      setShortcutMessage("已恢复此命令的默认快捷键。");
      return;
    }
    next[command.id] = shortcut;
    const resolved = resolveShortcutOverrides(defaultCommands, next);
    if (!Object.hasOwn(resolved, command.id) || Object.keys(activeOverrides).some((id) => id !== command.id && !Object.hasOwn(resolved, id))) {
      setShortcutMessage("此快捷键已分配给其他命令，请换一个组合。");
      return;
    }
    onChangeControlPrefs({ shortcutOverrides: next });
    setShortcutMessage(shortcut ? `已设为 ${shortcut}。` : "已停用此命令的快捷键。");
  };

  return (
    <>
      <h4 className="backstage-sub-heading">自定义快捷键</h4>
      <p className="backstage-desc">选择命令，再点击快捷键输入框并按下新按键。更改立即生效。</p>
      <div className="settings-inline-actions">
        <select
          aria-label="要修改快捷键的命令"
          className="select-input"
          value={command?.id ?? ""}
          onChange={(event) => {
            setCommandId(event.target.value);
            setShortcutMessage("");
          }}
        >
          {defaultCommands.map((item) => <option key={item.id} value={item.id}>{item.category} · {item.title}</option>)}
        </select>
        <input
          aria-label="录入新快捷键"
          className="text-input"
          readOnly
          disabled={!command}
          placeholder="未设置"
          value={currentShortcut}
          onKeyDown={(event) => {
            if (event.key === "Tab") return;
            event.preventDefault();
            event.stopPropagation();
            if (event.repeat || event.nativeEvent.isComposing || event.getModifierState("AltGraph")) return;
            const shortcut = shortcutFromKeyboardEvent(event);
            if (shortcut) changeShortcut(shortcut);
            else if (!["Control", "Meta", "Shift", "Alt"].includes(event.key)) setShortcutMessage("无法使用此按键，请换一个组合。");
          }}
        />
      </div>
      <p className="backstage-desc">默认快捷键：{command?.shortcut ?? "无"}</p>
      <div className="settings-inline-actions">
        <button type="button" className="btn-secondary" disabled={!currentShortcut} onClick={() => changeShortcut("")}>停用此快捷键</button>
        <button type="button" className="btn-secondary" disabled={!command || !Object.hasOwn(shortcutOverrides, command.id)} onClick={() => changeShortcut(undefined)}>恢复此快捷键</button>
        <button type="button" className="btn-secondary" disabled={!Object.keys(shortcutOverrides).length} onClick={() => {
          onChangeControlPrefs({ shortcutOverrides: {} });
          setShortcutMessage("已恢复全部默认快捷键。");
        }}>恢复全部快捷键</button>
      </div>
      <p role="status" className="backstage-desc">{shortcutMessage}</p>

      <h4 className="backstage-sub-heading">八向径向菜单</h4>
      <p className="backstage-desc">按住鼠标右键划动，松开后执行该方向的命令。</p>
      <div className="backstage-font-preset-grid">
        {RADIAL_MENU_SLOTS.map((slot, index) => (
          <label key={slot.direction}>
            {RADIAL_DIRECTION_LABELS[slot.direction]}（{slot.direction}）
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
              <option value={slot.commandId}>默认：{slot.label}</option>
              {defaultCommands.filter((item) => item.id !== slot.commandId).map((item) => (
                <option key={item.id} value={item.id}>{item.category} · {item.title}</option>
              ))}
            </select>
          </label>
        ))}
      </div>
      <div className="settings-inline-actions">
        <button type="button" className="btn-secondary" disabled={!Object.keys(radialMenuOverrides).length} onClick={() => onChangeControlPrefs({ radialMenuOverrides: {} })}>恢复默认径向菜单</button>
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
  const { t } = i18n;
  const activeLocale = resolvedLocale ?? i18n.resolvedLocale;
  const activeDecimalSeparator = decimalSeparator ?? i18n.decimalSeparator;
  const setLocalePreference = onChangeLocalePreference ?? i18n.setLocalePreference;
  const setDecimalSeparator = onChangeDecimalSeparator ?? i18n.setDecimalSeparator;
  const setDefaultDrawingStandard = onChangeDefaultDrawingStandard ?? i18n.setDefaultDrawingStandard;
  const [activeTab, setActiveTab] = useState<SettingsTabId>(initialTab);
  const [localFonts, setLocalFonts] = useState<readonly string[]>([]);
  const [loadingFonts, setLoadingFonts] = useState(false);
  const [fontPickError, setFontPickError] = useState<string | null>(null);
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

  const handleLoadLocalFonts = async () => {
    if (!canQueryLocalFonts || loadingFonts) return;
    setLoadingFonts(true);
    setFontPickError(null);
    try {
      const api = (window as unknown as WindowWithLocalFonts).queryLocalFonts;
      const items = api ? await api() : [];
      const unique = Array.from(
        new Set(
          items
            .map((item) => sanitizeFontFamilyName(item.family ?? ""))
            .filter((name) => name.length > 0),
        ),
      ).sort((a, b) => a.localeCompare(b, "zh-CN"));
      setLocalFonts(unique.slice(0, 120));
    } catch {
      setFontPickError("未能读取本机字体列表，可直接手动输入字体名称。");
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
        aria-label="设置中心"
      >
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="settings" size={16} />
            <h2>设置中心</h2>
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label="关闭设置中心"
            onClick={onClose}
          >
            <CadIcon name="close" size={15} />
          </button>
        </div>

        <div className="settings-modal-body">
          <nav className="settings-sidebar" role="tablist" aria-label="设置分类" aria-orientation="vertical">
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
                  <span>{tab.label}</span>
                  {showBadge && <span className="mini-badge is-ok">有更新</span>}
                </button>
              );
            })}
          </nav>

          <div className="settings-content" role="tabpanel" aria-label={SETTINGS_TABS.find((t) => t.id === activeTab)?.label}>
            {activeTab === "appearance" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>界面主题与字体</h3>
                    <p className="backstage-desc">
                      选择浅色或深色工作台外观，自定义界面字体、代码字体与全局文字大小（自动保存在本地）。
                    </p>
                  </div>
                </div>

                <div className="settings-theme-grid" role="group" aria-label="界面主题">
                  <button
                    type="button"
                    className={`settings-theme-card${theme === "light" ? " is-active" : ""}`}
                    aria-pressed={theme === "light"}
                    onClick={() => onSelectTheme("light")}
                  >
                    <CadIcon name="sun" size={15} />
                    <div>
                      <strong>浅色蓝图主题</strong>
                      <span>高对比工业工程蓝图风格（默认）</span>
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
                      <strong>深色工业主题</strong>
                      <span>暗色护眼画布，适合长时间建模与夜间使用</span>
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
                </section>

                <div className="backstage-font-card">
                  <div className="backstage-preset-head">
                    <strong>字体与显示大小</strong>
                    {onResetFontPrefs && (
                      <button type="button" className="pill-btn" onClick={onResetFontPrefs}>
                        恢复默认字体
                      </button>
                    )}
                  </div>

                  <div className="backstage-font-section">
                    <span className="backstage-font-label">界面字体</span>
                    <div className="backstage-font-preset-grid">
                      {UI_FONT_PRESETS.map((preset) => {
                        const active = fontPrefs.uiFontPreset === preset.id;
                        return (
                          <button
                            key={preset.id}
                            type="button"
                            className={`backstage-font-chip${active ? " is-active" : ""}`}
                            aria-pressed={active}
                            onClick={() => onChangeFontPrefs?.({ uiFontPreset: preset.id })}
                          >
                            <strong>{preset.label}</strong>
                            <span>{preset.description}</span>
                          </button>
                        );
                      })}
                      <button
                        type="button"
                        className={`backstage-font-chip${fontPrefs.uiFontPreset === "custom" ? " is-active" : ""}`}
                        aria-pressed={fontPrefs.uiFontPreset === "custom"}
                        onClick={() => onChangeFontPrefs?.({ uiFontPreset: "custom" })}
                      >
                        <strong>自定义本机字体</strong>
                        <span>输入或选择电脑上已安装的字体名称</span>
                      </button>
                    </div>

                    {fontPrefs.uiFontPreset === "custom" && (
                      <div className="backstage-custom-font-row">
                        <input
                          type="text"
                          className="text-input"
                          aria-label="自定义界面字体名称"
                          placeholder="输入本机字体名，如 PingFang SC / HarmonyOS Sans SC / Microsoft YaHei"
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
                            {loadingFonts ? "读取中…" : "选择本机字体"}
                          </button>
                        )}
                      </div>
                    )}

                    {fontPrefs.uiFontPreset === "custom" && localFonts.length > 0 && (
                      <select
                        className="select-input"
                        aria-label="从本机已安装字体选择"
                        value={fontPrefs.customUiFont}
                        onChange={(event) =>
                          onChangeFontPrefs?.({
                            uiFontPreset: "custom",
                            customUiFont: event.target.value,
                          })
                        }
                      >
                        <option value="">-- 请选择本机已安装字体 ({localFonts.length}) --</option>
                        {localFonts.map((fontName) => (
                          <option key={fontName} value={fontName}>
                            {fontName}
                          </option>
                        ))}
                      </select>
                    )}
                    {fontPickError && <span className="muted-text">{fontPickError}</span>}
                  </div>

                  <div className="backstage-font-section">
                    <span className="backstage-font-label">代码与尺寸数字字体</span>
                    <div className="backstage-font-inline-row">
                      {MONO_FONT_PRESETS.map((preset) => {
                        const active = fontPrefs.monoFontPreset === preset.id;
                        return (
                          <button
                            key={preset.id}
                            type="button"
                            className={`pill-btn${active ? " active" : ""}`}
                            aria-pressed={active}
                            title={preset.description}
                            onClick={() => onChangeFontPrefs?.({ monoFontPreset: preset.id })}
                          >
                            {preset.label}
                          </button>
                        );
                      })}
                      <button
                        type="button"
                        className={`pill-btn${fontPrefs.monoFontPreset === "custom" ? " active" : ""}`}
                        aria-pressed={fontPrefs.monoFontPreset === "custom"}
                        onClick={() => onChangeFontPrefs?.({ monoFontPreset: "custom" })}
                      >
                        自定义等宽字体
                      </button>
                    </div>

                    {fontPrefs.monoFontPreset === "custom" && (
                      <input
                        type="text"
                        className="text-input"
                        aria-label="自定义等宽字体名称"
                        placeholder="输入等宽字体名，如 JetBrains Mono / Sarasa Mono SC / Consolas"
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
                    <span className="backstage-font-label">文字显示大小</span>
                    <div className="backstage-font-inline-row" role="group" aria-label="文字显示大小">
                      {FONT_SCALE_OPTIONS.map((opt) => {
                        const active = fontPrefs.fontScale === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            className={`pill-btn${active ? " active" : ""}`}
                            aria-pressed={active}
                            title={opt.description}
                            onClick={() => onChangeFontPrefs?.({ fontScale: opt.id })}
                          >
                            {opt.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <div
                    className="backstage-font-preview"
                    style={{ fontFamily: resolveUiFontFamily(fontPrefs, activeLocale) }}
                  >
                    <span className="backstage-font-preview-title">实时效果预览</span>
                    <div>法兰轴承座 · 孔径与倒角设置（中文、English 123）</div>
                    <code style={{ fontFamily: resolveMonoFontFamily(fontPrefs) }}>
                      Ø24.5 mm · R3.0 · 120 × 80 × 18 · flg_od = 110mm
                    </code>
                  </div>
                </div>
              </div>
            )}

            {activeTab === "navigation" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>鼠标操作习惯与连选规则</h3>
                    <p className="backstage-desc">
                      选择熟悉的 3D 鼠标键位映射与默认几何连选方式，底部状态栏也可随时快速切换。
                    </p>
                  </div>
                </div>

                <h4 className="backstage-sub-heading" style={{ marginTop: 0 }}>鼠标导航预设</h4>
                <div className="backstage-preset-list">
                  {NAVIGATION_PRESETS.map((preset) => {
                    const active = navigationPreset === preset.id;
                    return (
                      <button
                        key={preset.id}
                        type="button"
                        className={`backstage-preset-card${active ? " is-active" : ""}`}
                        aria-pressed={active}
                        onClick={() => onChangeNavigationPreset(preset.id)}
                      >
                        <div className="backstage-preset-head">
                          <strong>{preset.label}</strong>
                          {active && <span className="mini-badge is-ok">当前使用</span>}
                        </div>
                        <p>{preset.description}</p>
                        <div className="backstage-preset-hints">
                          <span>旋转: {preset.orbitHint}</span>
                          <span>平移: {preset.panHint}</span>
                          <span>缩放: {preset.zoomHint}</span>
                          <span>选中: {preset.selectHint}</span>
                        </div>
                      </button>
                    );
                  })}
                </div>

                <h4 className="backstage-sub-heading">默认几何连选意图</h4>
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
                        <strong>{opt.label}</strong>
                        <span>{opt.description}</span>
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
                    <span>查看快捷键与命令行速查 (?)</span>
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
                    <h3>界面与面板布局</h3>
                    <p className="backstage-desc">
                      配置工作区角色预设、左右停靠位置与顶部功能区展开状态。
                    </p>
                  </div>
                </div>

                <h4 className="backstage-sub-heading" style={{ marginTop: 0 }}>工作区角色预设</h4>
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
                        <strong>{role.label}</strong>
                        <span>{role.description}</span>
                      </button>
                    );
                  })}
                </div>

                <h4 className="backstage-sub-heading">侧边面板停靠位置</h4>
                <div className="settings-dock-grid">
                  {DOCK_SIDE_OPTIONS.map((opt) => {
                    const active = inspectorDockSide === opt.id;
                    return (
                      <button
                        key={opt.id}
                        type="button"
                        className={`settings-dock-card${active ? " is-active" : ""}`}
                        aria-pressed={active}
                        onClick={() => onChangeInspectorDockSide(opt.id)}
                      >
                        <div className="backstage-preset-head">
                          <strong>{opt.label}</strong>
                          {active && <span className="mini-badge is-ok">当前</span>}
                        </div>
                        <span>{opt.description}</span>
                      </button>
                    );
                  })}
                </div>

                <h4 className="backstage-sub-heading">功能区显示</h4>
                <label className="settings-toggle-row">
                  <input
                    type="checkbox"
                    checked={ribbonExpanded}
                    onChange={(event) => onChangeRibbonExpanded(event.target.checked)}
                  />
                  <div>
                    <strong>展开顶部功能区工具栏</strong>
                    <span>关闭后仅保留功能区标签行，可双击标签行随时恢复展开</span>
                  </div>
                </label>
              </div>
            )}

            {activeTab === "ai" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>AI 建模模型与密钥</h3>
                    <p className="backstage-desc">
                      管理 OpenAI 兼容端点、Google Gemini、DeepSeek 或本地 Ollama 模型配置与 API Key。
                    </p>
                  </div>
                </div>

                <div className="settings-ai-summary">
                  <div className="backstage-preset-head">
                    <strong>当前激活方案：{aiSummary.activeName}</strong>
                    <span className={`mini-badge${aiSummary.ready ? " is-ok" : ""}`}>
                      {aiSummary.ready ? "已就绪" : "待配置"}
                    </span>
                  </div>
                  <dl className="contract-grid compact">
                    <div>
                      <dt>模型 / 状态</dt>
                      <dd>{aiSummary.modelLabel}</dd>
                    </div>
                    <div>
                      <dt>凭据存储位置</dt>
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
                      <span>打开 AI 模型与密钥配置…</span>
                    </button>
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => setActiveTab("advanced")}
                    >
                      <CadIcon name="code" size={14} />
                      <span>配置外部 AI (Claude Code / Cursor / Codex) →</span>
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
                    <h3>高级连接与实验功能</h3>
                    <p className="backstage-desc">
                      控制外部命令行 / Agent 实时同步、MCP 一键配置、实验性几何轨道以及界面偏好重置。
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
                    <strong>实验性造型轨道</strong>
                    <span className={`mini-badge${experimentalEnabled ? " is-ok" : ""}`}>
                      {experimentalEnabled ? "已开启" : "默认关闭"}
                    </span>
                  </div>
                  <label className="settings-toggle-row">
                    <input
                      type="checkbox"
                      checked={experimentalEnabled}
                      onChange={(event) => onChangeExperimentalEnabled(event.target.checked)}
                    />
                    <div>
                      <strong>启用 SubD / TPMS / GPU Slang 实验功能</strong>
                      <span>开启后会在「建模」功能区显示实验性造型命令入口（默认关闭以保持机械工程界面简洁）</span>
                    </div>
                  </label>
                </div>

                <div className="backstage-font-card">
                  <div className="backstage-preset-head">
                    <strong>重置工作台界面偏好</strong>
                  </div>
                  <p className="backstage-desc" style={{ marginBottom: 0 }}>
                    将字体、缩放、鼠标预设、面板停靠和工具栏展开状态恢复为出厂默认（不会修改当前建模源码）。
                  </p>
                  <div className="settings-inline-actions">
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={onResetAllUiPrefs}
                    >
                      <CadIcon name="refresh" size={14} />
                      <span>恢复全部默认界面偏好</span>
                    </button>
                  </div>
                </div>
              </div>
            )}

            {activeTab === "about" && (
              <div className="settings-section">
                <div className="settings-section-head">
                  <div>
                    <h3>软件版本、更新与帮助</h3>
                    <p className="backstage-desc">
                      查看当前几何内核与运行模式，检查桌面端签名更新或查阅快捷键指南。
                    </p>
                  </div>
                </div>

                <div className="backstage-font-card">
                  <div className="backstage-preset-head">
                    <strong>AI-Native CAD Studio</strong>
                    {runtimeBadge && <span className="mini-badge">{runtimeBadge}</span>}
                  </div>
                  <p className="backstage-desc" style={{ marginBottom: 0 }}>
                    参数化 KCL + OCCT 精确实体内核 + 多 Agent 协作工程工作台。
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
                        <span>新手快速上手向导…</span>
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
                      <span>快捷键与命令行速查 (?)</span>
                    </button>
                  </div>
                </div>

                {updater && (
                  <div className="backstage-updater-card">
                    <div className="backstage-preset-head">
                      <strong>软件版本与自动更新</strong>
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
                            : "桌面端"
                          : "网页预览模式"}
                      </span>
                    </div>
                    <p className="backstage-updater-msg">{updater.state.message}</p>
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
                          ? "正在检查更新…"
                          : updater.state.status === "suppressed"
                            ? "已受隐私模式抑制"
                            : "检查更新"}
                      </button>
                      {updater.state.status === "available" && (
                        <button
                          type="button"
                          className="btn-primary"
                          disabled={updater.state.busy}
                          onClick={() => void updater.installUpdate()}
                        >
                          下载并安装 v{updater.state.availableVersion}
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
