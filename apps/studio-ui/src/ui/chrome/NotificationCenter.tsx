import { useEffect, useRef, useState } from "react";
import { TraceIdChip } from "../../components/TraceIdChip.tsx";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { loadWorkbenchUiPrefs, updateWorkbenchUiPrefs } from "../../core/layout/workbenchPrefsStore.ts";
import type { NotificationItem, NotificationLevel } from "../../core/notifications/notificationStore.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";

const NOTIFICATION_FILTERS = ["all", "error", "warning", "success", "info"] as const;

function levelIcon(level: NotificationLevel): CadIconName {
  switch (level) {
    case "success":
      return "check";
    case "warning":
      return "warning";
    case "error":
      return "error";
    default:
      return "info";
  }
}

export function ToastStack({
  toasts,
  sourceRevision,
  onDismiss,
  onExecuteCommand,
}: {
  readonly toasts: readonly NotificationItem[];
  readonly sourceRevision: number;
  readonly onDismiss: (id: string) => void;
  readonly onExecuteCommand: (commandId: string, sourceRevision?: number) => void;
}) {
  const { t } = useI18n();
  const [pausedId, setPausedId] = useState<string | null>(null);

  useEffect(() => {
    const timers: number[] = [];
    for (const item of toasts) {
      if (item.persistent || item.id === pausedId) continue;
      const timer = window.setTimeout(() => onDismiss(item.id), 3600);
      timers.push(timer);
    }
    return () => {
      for (const timer of timers) window.clearTimeout(timer);
    };
  }, [toasts, pausedId, onDismiss]);

  if (toasts.length === 0) return null;

  return (
    <div className="toast-stack" role="region" aria-label={t("workbench.notifications.toastRegionLabel")}>
      {toasts.map((item) => (
        <div
          key={item.id}
          className={`toast-card toast-${item.level}`}
          role={item.level === "error" ? "alert" : "status"}
          onMouseEnter={() => setPausedId(item.id)}
          onMouseLeave={() => setPausedId((cur) => (cur === item.id ? null : cur))}
        >
          <span className="toast-icon">
            <CadIcon name={levelIcon(item.level)} size={15} />
          </span>
          <div className="toast-body">
            <div className="toast-title">{item.title}</div>
            {item.detail && <div className="toast-detail">{item.detail}</div>}
            {item.traceId && <TraceIdChip traceId={item.traceId} />}
            {item.action && (item.action.sourceRevision === undefined || item.action.sourceRevision === sourceRevision) && (
              <button
                type="button"
                className="toast-action-btn"
                onClick={() => {
                  if (item.action?.commandId) onExecuteCommand(item.action.commandId, item.action.sourceRevision);
                  item.action?.onClick?.();
                  onDismiss(item.id);
                }}
              >
                {item.action.label}
              </button>
            )}
          </div>
          <button
            type="button"
            className="icon-ghost-btn"
            aria-label={t("workbench.notifications.dismissToastLabel")}
            onClick={() => onDismiss(item.id)}
          >
            <CadIcon name="close" size={13} />
          </button>
        </div>
      ))}
    </div>
  );
}

export function NotificationDrawer({
  open,
  logs,
  onClose,
  onClear,
}: {
  readonly open: boolean;
  readonly logs: readonly NotificationItem[];
  readonly onClose: () => void;
  readonly onClear: () => void;
}) {
  const { t, formatNumber, resolvedLocale } = useI18n();
  const [filter, setFilterState] = useState<"all" | NotificationLevel>(() => loadWorkbenchUiPrefs().notificationFilter);
  const drawerRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (drawerRef.current?.contains(target)) return;
      const el = target instanceof Element ? target : target.parentElement;
      if (el?.closest(".status-bell-btn")) return;
      onCloseRef.current();
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open]);

  const setFilter = (next: "all" | NotificationLevel) => {
    setFilterState(next);
    updateWorkbenchUiPrefs({ notificationFilter: next });
  };

  if (!open) return null;

  const visible = filter === "all" ? logs : logs.filter((item) => item.level === filter);

  return (
    <aside ref={drawerRef} className="notification-drawer" role="dialog" aria-label={t("workbench.notifications.drawerLabel")}>
      <div className="drawer-header">
        <div className="drawer-title">
          <CadIcon name="bell" size={15} />
          <span>{t("workbench.notifications.drawerTitle")}</span>
          <span className="count-pill">{formatNumber(logs.length)}</span>
        </div>
        <div className="drawer-actions">
          <button type="button" className="icon-ghost-btn" onClick={onClear} title={t("workbench.notifications.clearLog")}>
            <CadIcon name="trash" size={14} />
          </button>
          <button type="button" className="icon-ghost-btn" onClick={onClose} title={t("workbench.notifications.closeDrawer")}>
            <CadIcon name="close" size={14} />
          </button>
        </div>
      </div>

      <div className="drawer-filters">
        {NOTIFICATION_FILTERS.map((id) => (
          <button
            key={id}
            type="button"
            className={`filter-chip${filter === id ? " is-active" : ""}`}
            aria-pressed={filter === id}
            onClick={() => setFilter(id)}
          >
            {t(`workbench.notifications.filter.${id}`)}
          </button>
        ))}
      </div>

      <div className="drawer-list">
        {visible.length === 0 ? (
          <div className="drawer-empty">{t("workbench.notifications.empty")}</div>
        ) : (
          visible.map((item) => (
            <div key={item.id} className={`log-entry log-${item.level}`}>
              <span className="log-icon">
                <CadIcon name={levelIcon(item.level)} size={14} />
              </span>
              <div className="log-content">
                <div className="log-header">
                  <strong>{item.title}</strong>
                  <span className="log-time tabular-nums">
                    {new Date(item.timestamp).toLocaleTimeString(resolvedLocale, { hour12: false })}
                  </span>
                </div>
                {item.detail && <div className="log-detail">{item.detail}</div>}
                {item.traceId && <TraceIdChip traceId={item.traceId} />}
                {item.source && <span className="log-source">{item.source}</span>}
              </div>
            </div>
          ))
        )}
      </div>
    </aside>
  );
}
