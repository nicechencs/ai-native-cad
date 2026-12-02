import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { configureDesktopIpcI18n } from "../../../desktop/src/ipcBridge.ts";
import type { SupportedLocale } from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { getActiveStudioLocale, translateStudio } from "../core/i18n/catalog.ts";
import type { PushNotificationInput } from "../core/notifications/notificationStore.ts";
import type {
  AppUpdateCheckResult,
  AppUpdateInstallResult,
  AppUpdaterInfo,
  AppUpdaterProgressEvent,
  TelemetryRunMode,
  WorkbenchBackend,
} from "../sync/workbenchBackend.ts";

configureDesktopIpcI18n(translateStudio);

export type DesktopUpdaterStatus =
  | "unsupported"
  | "idle"
  | "checking"
  | "available"
  | "up_to_date"
  | "unconfigured"
  | "suppressed"
  | "downloading"
  | "installed"
  | "error";

export interface DesktopUpdaterState {
  readonly supported: boolean;
  readonly configured: boolean;
  readonly suppressed: boolean;
  readonly suppressReason: string | null;
  readonly effectiveRunMode?: TelemetryRunMode;
  readonly status: DesktopUpdaterStatus;
  readonly currentVersion: string;
  readonly endpoint: string;
  readonly availableVersion: string | null;
  readonly releaseDate: string | null;
  readonly releaseNotes: string | null;
  readonly downloadUrl: string | null;
  readonly downloadedBytes: number;
  readonly totalBytes: number | null;
  readonly progressPercent: number | null;
  readonly message: string;
  readonly messageKey?: string;
  readonly messageArgs?: Readonly<Record<string, string | number>>;
  readonly busy: boolean;
}

function resolveUpdaterMessage(
  messageKey: string | undefined,
  messageArgs: Readonly<Record<string, string | number>> | undefined,
  fallbackMessage: string,
  locale?: SupportedLocale,
): string {
  return messageKey ? translateStudio(messageKey, messageArgs, locale) : fallbackMessage;
}

export interface DesktopUpdaterController {
  readonly state: DesktopUpdaterState;
  checkForUpdates(): Promise<AppUpdateCheckResult | null>;
  installUpdate(): Promise<AppUpdateInstallResult | null>;
  refreshInfo?(): Promise<AppUpdaterInfo | null>;
}

export function createInitialDesktopUpdaterState(
  supported: boolean,
  locale?: SupportedLocale,
): DesktopUpdaterState {
  if (!supported) {
    return {
      supported: false,
      configured: false,
      suppressed: false,
      suppressReason: null,
      status: "unsupported",
      currentVersion: "web",
      endpoint: "",
      availableVersion: null,
      releaseDate: null,
      releaseNotes: null,
      downloadUrl: null,
      downloadedBytes: 0,
      totalBytes: null,
      progressPercent: null,
      messageKey: "desktop.updater.unsupported",
      messageArgs: undefined,
      message: translateStudio("desktop.updater.unsupported", undefined, locale),
      busy: false,
    };
  }
  return {
    supported: true,
    configured: false,
    suppressed: false,
    suppressReason: null,
    status: "idle",
    currentVersion: "",
    endpoint: "",
    availableVersion: null,
    releaseDate: null,
    releaseNotes: null,
    downloadUrl: null,
    downloadedBytes: 0,
    totalBytes: null,
    progressPercent: null,
    messageKey: "desktop.updater.idle",
    messageArgs: undefined,
    message: translateStudio("desktop.updater.idle", undefined, locale),
    busy: false,
  };
}

export function isUpdaterSuppressedInfo(info: Pick<AppUpdaterInfo, "suppressed" | "updaterAllowed">): boolean {
  return Boolean(info.suppressed || info.updaterAllowed === false);
}

export function applyUpdaterInfo(
  state: DesktopUpdaterState,
  info: AppUpdaterInfo,
  locale?: SupportedLocale,
): DesktopUpdaterState {
  const suppressed = isUpdaterSuppressedInfo(info);
  const nextStatus: DesktopUpdaterStatus = suppressed
    ? "suppressed"
    : info.configured
      ? (state.status === "unconfigured" || state.status === "suppressed" ? "idle" : state.status)
      : "unconfigured";
  return {
    ...state,
    supported: true,
    configured: info.configured,
    suppressed,
    suppressReason: info.suppressReason ?? null,
    effectiveRunMode: info.effectiveRunMode ?? state.effectiveRunMode,
    currentVersion: info.currentVersion,
    endpoint: info.endpoint,
    status: nextStatus,
    messageKey: info.messageKey,
    messageArgs: info.messageArgs,
    message: resolveUpdaterMessage(info.messageKey, info.messageArgs, info.message, locale),
  };
}

export function applyUpdateCheckResult(
  state: DesktopUpdaterState,
  result: AppUpdateCheckResult,
  locale?: SupportedLocale,
): DesktopUpdaterState {
  const suppressed = result.status === "suppressed" || Boolean(result.suppressed);
  return {
    ...state,
    supported: true,
    configured: result.configured,
    suppressed,
    suppressReason: result.suppressReason ?? (suppressed ? state.suppressReason : null),
    currentVersion: result.currentVersion || state.currentVersion,
    status: result.status,
    availableVersion: result.availableVersion ?? null,
    releaseDate: result.releaseDate ?? null,
    releaseNotes: result.releaseNotes ?? null,
    downloadUrl: result.downloadUrl ?? null,
    downloadedBytes: 0,
    totalBytes: null,
    progressPercent: null,
    messageKey: result.messageKey,
    messageArgs: result.messageArgs,
    message: resolveUpdaterMessage(result.messageKey, result.messageArgs, result.message, locale),
    busy: false,
  };
}

export function applyUpdaterProgress(
  state: DesktopUpdaterState,
  event: AppUpdaterProgressEvent,
  locale?: SupportedLocale,
): DesktopUpdaterState {
  if (event.event === "started") {
    const messageKey = "desktop.updater.downloadStarted";
    return {
      ...state,
      status: "downloading",
      busy: true,
      downloadedBytes: 0,
      totalBytes: event.totalBytes ?? null,
      progressPercent: 0,
      messageKey,
      messageArgs: undefined,
      message: translateStudio(messageKey, undefined, locale),
    };
  }
  if (event.event === "finished") {
    const messageKey = "desktop.updater.downloadFinished";
    return {
      ...state,
      status: "downloading",
      busy: true,
      progressPercent: 100,
      messageKey,
      messageArgs: undefined,
      message: translateStudio(messageKey, undefined, locale),
    };
  }
  const total = event.totalBytes && event.totalBytes > 0 ? event.totalBytes : state.totalBytes;
  const pct = total && total > 0 ? Math.min(100, Math.round((event.downloadedBytes / total) * 100)) : null;
  const messageKey = pct !== null
    ? "desktop.updater.downloadingPercent"
    : "desktop.updater.downloadingBytes";
  const messageArgs: Readonly<Record<string, string | number>> = pct !== null
    ? { percent: pct, bytes: formatByteProgress(event.downloadedBytes, total) }
    : { bytes: formatByteProgress(event.downloadedBytes, null) };
  return {
    ...state,
    status: "downloading",
    busy: true,
    downloadedBytes: event.downloadedBytes,
    totalBytes: total,
    progressPercent: pct,
    messageKey,
    messageArgs,
    message: translateStudio(messageKey, messageArgs, locale),
  };
}

export function applyUpdateInstallResult(
  state: DesktopUpdaterState,
  result: AppUpdateInstallResult,
  locale?: SupportedLocale,
): DesktopUpdaterState {
  const status: DesktopUpdaterStatus =
    result.status === "installed"
      ? "installed"
      : result.status === "suppressed"
        ? "suppressed"
        : result.status === "unconfigured"
          ? "unconfigured"
          : "up_to_date";
  const suppressed = result.status === "suppressed" || Boolean(result.suppressed);
  return {
    ...state,
    status,
    suppressed,
    suppressReason: result.suppressReason ?? (suppressed ? state.suppressReason : null),
    busy: false,
    progressPercent: result.status === "installed" ? 100 : null,
    messageKey: result.messageKey,
    messageArgs: result.messageArgs,
    message: resolveUpdaterMessage(result.messageKey, result.messageArgs, result.message, locale),
  };
}

export function applyUpdaterError(
  state: DesktopUpdaterState,
  error: unknown,
  locale?: SupportedLocale,
): DesktopUpdaterState {
  const rawDetail = error instanceof Error && error.message.trim()
    ? error.message.trim()
    : typeof error === "string" && error.trim()
      ? error.trim()
      : null;
  if (rawDetail) {
    return {
      ...state,
      status: "error",
      busy: false,
      messageKey: undefined,
      messageArgs: undefined,
      message: rawDetail,
    };
  }
  const messageKey = "desktop.updater.unknownError";
  return {
    ...state,
    status: "error",
    busy: false,
    messageKey,
    messageArgs: undefined,
    message: translateStudio(messageKey, undefined, locale),
  };
}

export function formatByteProgress(downloadedBytes: number, totalBytes: number | null): string {
  const formatUnit = (bytes: number): string => {
    if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    if (bytes >= 1024) return `${(bytes / 1024).toFixed(0)} KB`;
    return `${bytes} B`;
  };
  if (totalBytes && totalBytes > 0) {
    return `${formatUnit(downloadedBytes)} / ${formatUnit(totalBytes)}`;
  }
  return formatUnit(downloadedBytes);
}

export function shouldRunStartupUpdaterCheck(
  info: Pick<AppUpdaterInfo, "configured" | "suppressed" | "updaterAllowed">,
  alreadyChecked: boolean,
): boolean {
  return Boolean(info.configured) && !isUpdaterSuppressedInfo(info) && !alreadyChecked;
}

export function useDesktopUpdater(
  backend: WorkbenchBackend,
  notify?: (input: PushNotificationInput) => void,
): DesktopUpdaterController {
  const activeLocale = getActiveStudioLocale();
  const localeRef = useRef(activeLocale);
  localeRef.current = activeLocale;
  const supported = Boolean(
    backend.kind === "tauri" &&
    backend.getAppUpdaterInfo &&
    backend.checkAppUpdate &&
    backend.installAppUpdate,
  );
  const [state, setState] = useState<DesktopUpdaterState>(() =>
    createInitialDesktopUpdaterState(supported, activeLocale),
  );
  const busyRef = useRef(false);
  const startupCheckedRef = useRef(false);

  const refreshInfo = useCallback(async (): Promise<AppUpdaterInfo | null> => {
    if (!supported || !backend.getAppUpdaterInfo) return null;
    try {
      const info = await backend.getAppUpdaterInfo();
      setState((prev) => applyUpdaterInfo(prev, info, localeRef.current));
      return info;
    } catch {
      return null;
    }
  }, [backend, supported]);

  useEffect(() => {
    setState(createInitialDesktopUpdaterState(supported, localeRef.current));
    startupCheckedRef.current = false;
    if (!supported || !backend.getAppUpdaterInfo || !backend.checkAppUpdate) return;
    let cancelled = false;
    void (async () => {
      try {
        const info = await backend.getAppUpdaterInfo!();
        if (cancelled) return;
        setState((prev) => applyUpdaterInfo(prev, info, localeRef.current));
        if (!shouldRunStartupUpdaterCheck(info, startupCheckedRef.current)) return;
        startupCheckedRef.current = true;
        const result = await backend.checkAppUpdate!();
        if (cancelled) return;
        setState((prev) => applyUpdateCheckResult(prev, result, localeRef.current));
        if (result.status === "available" && result.availableVersion) {
          const locale = localeRef.current;
          notify?.({
            level: "info",
            title: translateStudio("desktop.updater.newVersion", { version: result.availableVersion }, locale),
            detail: translateStudio("desktop.updater.installHint", undefined, locale),
            source: translateStudio("desktop.updater.notificationSource", undefined, locale),
          });
        }
      } catch {
        // Silent background startup check should never disrupt offline CAD modeling.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [backend, notify, supported]);

  const checkForUpdates = useCallback(async (): Promise<AppUpdateCheckResult | null> => {
    if (!supported || !backend.checkAppUpdate || busyRef.current) return null;
    busyRef.current = true;
    const currentLocale = localeRef.current;
    setState((prev) => ({
      ...prev,
      status: "checking",
      busy: true,
      messageKey: "desktop.updater.checkingSigned",
      messageArgs: undefined,
      message: translateStudio("desktop.updater.checkingSigned", undefined, currentLocale),
    }));
    try {
      const result = await backend.checkAppUpdate();
      setState((prev) => applyUpdateCheckResult(prev, result, localeRef.current));
      if (result.status === "available" && result.availableVersion) {
        const locale = localeRef.current;
        notify?.({
          level: "info",
          title: translateStudio("desktop.updater.newVersion", { version: result.availableVersion }, locale),
          detail: resolveUpdaterMessage(result.messageKey, result.messageArgs, result.message, locale),
          source: translateStudio("desktop.updater.notificationSource", undefined, locale),
        });
      }
      return result;
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      const locale = localeRef.current;
      setState((prev) => applyUpdaterError(prev, error, locale));
      notify?.({
        level: "warning",
        title: translateStudio("desktop.updater.checkFailed", { reason }, locale),
        detail: reason,
        source: translateStudio("desktop.updater.notificationSource", undefined, locale),
      });
      return null;
    } finally {
      busyRef.current = false;
    }
  }, [backend, notify, supported]);

  const installUpdate = useCallback(async (): Promise<AppUpdateInstallResult | null> => {
    if (!supported || !backend.installAppUpdate || busyRef.current) return null;
    busyRef.current = true;
    const currentLocale = localeRef.current;
    setState((prev) => ({
      ...prev,
      status: "downloading",
      busy: true,
      downloadedBytes: 0,
      totalBytes: null,
      progressPercent: 0,
      messageKey: "desktop.updater.preparingDownload",
      messageArgs: undefined,
      message: translateStudio("desktop.updater.preparingDownload", undefined, currentLocale),
    }));
    try {
      const result = await backend.installAppUpdate(
        { restartAfterInstall: true },
        (event) => {
          setState((prev) => applyUpdaterProgress(prev, event, localeRef.current));
        },
      );
      setState((prev) => applyUpdateInstallResult(prev, result, localeRef.current));
      if (result.status === "installed") {
        const locale = localeRef.current;
        notify?.({
          level: "success",
          title: translateStudio("desktop.updater.installedVersion", { version: result.installedVersion ?? "" }, locale),
          detail: resolveUpdaterMessage(result.messageKey, result.messageArgs, result.message, locale),
          source: translateStudio("desktop.updater.notificationSource", undefined, locale),
        });
      }
      return result;
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      const locale = localeRef.current;
      setState((prev) => applyUpdaterError(prev, error, locale));
      notify?.({
        level: "error",
        title: translateStudio("desktop.updater.installFailed", { reason }, locale),
        detail: reason,
        source: translateStudio("desktop.updater.notificationSource", undefined, locale),
      });
      return null;
    } finally {
      busyRef.current = false;
    }
  }, [backend, notify, supported]);

  const resolvedState = useMemo((): DesktopUpdaterState => {
    if (!state.messageKey) return state;
    const message = translateStudio(state.messageKey, state.messageArgs, activeLocale);
    return message === state.message ? state : { ...state, message };
  }, [activeLocale, state]);

  return {
    state: resolvedState,
    checkForUpdates,
    installUpdate,
    refreshInfo,
  };
}
