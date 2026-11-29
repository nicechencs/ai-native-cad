import { memo, useEffect, useMemo, useRef, useState } from "react";
import { COMMAND_LINE_SUGGESTIONS } from "../../core/commands/commandLineParser.ts";
import { loadWorkbenchUiPrefs, updateWorkbenchUiPrefs } from "../../core/layout/workbenchPrefsStore.ts";
import {
  getNavigationPresetMeta,
  NAVIGATION_PRESETS,
  type NavigationPresetId,
} from "../../core/viewport/navigationPreset.ts";
import { CadIcon } from "../icons/CadIcons.tsx";

export interface CommandStatusBarProps {
  readonly viewportTab: "3d" | "drawing";
  readonly onSelectViewportTab: (tab: "3d" | "drawing") => void;
  readonly onSubmitCommandLine: (raw: string) => void;
  readonly compiling: boolean;
  readonly statusOk: boolean;
  readonly errorCount: number;
  readonly watertight: boolean;
  readonly openEdgeCount?: number;
  readonly faceCount: number;
  readonly edgeCount: number;
  readonly compileTimeMs?: number;
  readonly runtimeBadge?: string;
  readonly activeModeLabel: string | null;
  readonly onExitActiveMode?: () => void;
  readonly unreadNotifications: number;
  readonly onToggleNotifications: () => void;
  readonly units: string;
  readonly onOpenDiagnostics?: () => void;
  readonly kernelAuthoritative?: boolean;
  readonly kernelBackend?: string;
  readonly kernelFallbackReason?: string;
  readonly navigationPreset: NavigationPresetId;
  readonly onChangeNavigationPreset: (preset: NavigationPresetId) => void;
  readonly onRegenerate?: () => void;
}

export const CommandStatusBar = memo(function CommandStatusBar({
  viewportTab,
  onSelectViewportTab,
  onSubmitCommandLine,
  compiling,
  statusOk,
  errorCount,
  watertight,
  openEdgeCount,
  faceCount,
  edgeCount,
  compileTimeMs,
  runtimeBadge,
  activeModeLabel,
  onExitActiveMode,
  unreadNotifications,
  onToggleNotifications,
  units,
  onOpenDiagnostics,
  kernelAuthoritative,
  kernelBackend,
  kernelFallbackReason,
  navigationPreset,
  onChangeNavigationPreset,
  onRegenerate,
}: CommandStatusBarProps) {
  const [value, setValue] = useState("");
  const [history, setHistory] = useState<readonly string[]>(() => loadWorkbenchUiPrefs().commandHistory);
  const [historyCursor, setHistoryCursor] = useState(-1);
  const [showHints, setShowHints] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const blurTimerRef = useRef<number | null>(null);
  const tab3dRef = useRef<HTMLButtonElement>(null);
  const tabDrawingRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    return () => {
      if (blurTimerRef.current !== null) {
        window.clearTimeout(blurTimerRef.current);
        blurTimerRef.current = null;
      }
    };
  }, []);

  const filteredHints = useMemo(() => {
    const query = value.trim().toLowerCase();
    if (!query) return COMMAND_LINE_SUGGESTIONS.slice(0, 8);
    const prefixMatches: typeof COMMAND_LINE_SUGGESTIONS[number][] = [];
    const containsMatches: typeof COMMAND_LINE_SUGGESTIONS[number][] = [];
    for (const item of COMMAND_LINE_SUGGESTIONS) {
      const syntaxLower = item.syntax.toLowerCase();
      const descLower = item.description.toLowerCase();
      const tokens = syntaxLower.split(/\s*\/\s*|\s+/);
      if (syntaxLower.startsWith(query) || tokens.some((token) => token.startsWith(query))) {
        prefixMatches.push(item);
      } else if (syntaxLower.includes(query) || descLower.includes(query)) {
        containsMatches.push(item);
      }
    }
    return [...prefixMatches, ...containsMatches].slice(0, 8);
  }, [value]);

  const handleSheetTabKeyDown = (event: React.KeyboardEvent<HTMLButtonElement>) => {
    let nextTab: "3d" | "drawing" | null = null;
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
      nextTab = viewportTab === "3d" ? "drawing" : "3d";
    } else if (event.key === "Home") {
      nextTab = "3d";
    } else if (event.key === "End") {
      nextTab = "drawing";
    }
    if (!nextTab) return;
    event.preventDefault();
    onSelectViewportTab(nextTab);
    (nextTab === "3d" ? tab3dRef : tabDrawingRef).current?.focus();
  };

  useEffect(() => {
    const handleGlobalKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "/" || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target;
      if (
        target instanceof HTMLElement &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      event.preventDefault();
      inputRef.current?.focus();
    };
    window.addEventListener("keydown", handleGlobalKeyDown);
    return () => window.removeEventListener("keydown", handleGlobalKeyDown);
  }, []);

  const handleSubmit = (event: React.FormEvent) => {
    event.preventDefault();
    const trimmed = value.trim();
    if (!trimmed) return;
    onSubmitCommandLine(trimmed);
    setHistory((prev) => {
      const next = [trimmed, ...prev.filter((item) => item !== trimmed)].slice(0, 30);
      updateWorkbenchUiPrefs({ commandHistory: next });
      return next;
    });
    setHistoryCursor(-1);
    setValue("");
    setShowHints(false);
  };

  const navMeta = getNavigationPresetMeta(navigationPreset);

  return (
    <footer className="studio-statusbar" aria-label="命令与状态栏">
      <div className="statusbar-left">
        <div className="statusbar-sheet-tabs" role="tablist" aria-label="视口视图切换">
          <button
            ref={tab3dRef}
            type="button"
            role="tab"
            aria-selected={viewportTab === "3d"}
            tabIndex={viewportTab === "3d" ? 0 : -1}
            className={`statusbar-sheet-tab${viewportTab === "3d" ? " is-active" : ""}`}
            title="切换到三维模型视图"
            onClick={() => onSelectViewportTab("3d")}
            onKeyDown={handleSheetTabKeyDown}
          >
            <CadIcon name="view3d" size={12} />
            <span>三维模型</span>
          </button>
          <button
            ref={tabDrawingRef}
            type="button"
            role="tab"
            aria-selected={viewportTab === "drawing"}
            tabIndex={viewportTab === "drawing" ? 0 : -1}
            className={`statusbar-sheet-tab${viewportTab === "drawing" ? " is-active" : ""}`}
            title="切换到 2D 关联工程图视图"
            onClick={() => onSelectViewportTab("drawing")}
            onKeyDown={handleSheetTabKeyDown}
          >
            <CadIcon name="drawing2d" size={12} />
            <span>2D 工程图</span>
          </button>
        </div>

        <form className="cmdline-form" onSubmit={handleSubmit}>
        <span className="cmdline-prompt" aria-hidden="true">
          <CadIcon name="terminal" size={13} />
        </span>
        <input
          ref={inputRef}
          type="text"
          className="cmdline-input"
          aria-label="交互式命令行"
          placeholder="输入快捷命令或 /ai 指令（按 / 聚焦）…"
          value={value}
          onFocus={() => {
            if (blurTimerRef.current !== null) {
              window.clearTimeout(blurTimerRef.current);
              blurTimerRef.current = null;
            }
            setShowHints(true);
          }}
          onBlur={() => {
            if (blurTimerRef.current !== null) {
              window.clearTimeout(blurTimerRef.current);
            }
            blurTimerRef.current = window.setTimeout(() => {
              blurTimerRef.current = null;
              setShowHints(false);
            }, 160);
          }}
          onChange={(event) => {
            setValue(event.target.value);
            setHistoryCursor(-1);
            setShowHints(true);
          }}
          onKeyDown={(event) => {
            if (event.key === "ArrowUp" && history.length > 0) {
              event.preventDefault();
              const nextCursor = Math.min(history.length - 1, historyCursor + 1);
              setHistoryCursor(nextCursor);
              setValue(history[nextCursor]);
            } else if (event.key === "ArrowDown") {
              event.preventDefault();
              if (historyCursor <= 0) {
                setHistoryCursor(-1);
                setValue("");
              } else {
                const nextCursor = historyCursor - 1;
                setHistoryCursor(nextCursor);
                setValue(history[nextCursor]);
              }
            } else if (event.key === "Escape") {
              setValue("");
              setShowHints(false);
              inputRef.current?.blur();
            }
          }}
        />
        {showHints && filteredHints.length > 0 && (
          <div className="cmdline-hints-popover" role="region" aria-label="常用命令提示">
            <div className="cmdline-hints-title">
              {value.trim() ? `匹配命令建议 (${filteredHints.length})` : "快捷命令语法（按 / 聚焦）"}
            </div>
            {filteredHints.map((item) => (
              <button
                key={item.syntax}
                type="button"
                className="cmdline-hint-row"
                onMouseDown={(event) => {
                  event.preventDefault();
                  setValue(item.syntax.split(" / ")[0]);
                  inputRef.current?.focus();
                }}
              >
                <code>{item.syntax}</code>
                <span>{item.description}</span>
              </button>
            ))}
          </div>
        )}
      </form>
      </div>

      <div className="statusbar-right">
        {activeModeLabel && (
          <button
            type="button"
            className="status-mode-pill"
            onClick={onExitActiveMode}
            title="点击或按 Esc 退出当前模式"
          >
            <span>{activeModeLabel}</span>
            <CadIcon name="close" size={12} />
          </button>
        )}

        {(() => {
          const preview = statusOk && kernelAuthoritative === false;
          const statusClass = compiling
            ? " is-compiling"
            : !statusOk
              ? " is-error"
              : preview
                ? " is-preview"
                : " is-ok";
          const openChecks = Boolean((!statusOk || preview) && onOpenDiagnostics);
          const statusTitle = !statusOk
            ? "点击查看编译与几何错误详情"
            : preview
              ? kernelFallbackReason || "当前为快速预览模式，导出精确工程文件请连接桌面内核"
              : `${runtimeBadge ? `${runtimeBadge} · ` : ""}点击重新生成并检查模型 (Ctrl+G)`;
          const statusLabel = compiling
            ? "更新中…"
            : !statusOk
              ? `${errorCount} 项错误`
              : preview
                ? "快速预览"
                : `就绪${compileTimeMs !== undefined ? ` · ${compileTimeMs.toFixed(0)}ms` : ""}`;
          return (
            <button
              type="button"
              className={`status-pill status-pill-btn${statusClass}`}
              role="status"
              title={statusTitle}
              onClick={openChecks ? onOpenDiagnostics : onRegenerate}
            >
              <CadIcon name={compiling ? "spinner" : !statusOk ? "error" : preview ? "warning" : "check"} size={12} />
              <span>{statusLabel}</span>
            </button>
          );
        })()}

        {statusOk && (
          <span
            className={`status-pill${kernelAuthoritative !== false && watertight ? " is-ok-subtle" : " is-warn"}`}
            title={
              kernelAuthoritative === false
                ? `预览网格已闭合，精确实体检查需使用桌面核心引擎${kernelBackend ? `（当前：${kernelBackend}）` : ""}`
                : watertight
                  ? "模型表面完全闭合（无开放破边，可正常导出 3D 打印或加工文件）"
                  : `存在 ${openEdgeCount ?? "未知"} 条未闭合的开放边`
            }
          >
            {kernelAuthoritative === false
              ? watertight
                ? "预览已闭合"
                : `开放边 ${openEdgeCount ?? "!"}`
              : watertight
                ? "模型闭合 ✔"
                : `开放边 ${openEdgeCount ?? "!"}`}
          </span>
        )}

        <span className="status-metric tabular-nums" title="当前拓扑统计">
          {faceCount} 面 · {edgeCount} 边
        </span>

        <span className="status-unit" title="当前工程长度单位">
          {units}
        </span>

        <label className="status-nav-select-wrap" title={`鼠标导航方案：${navMeta.description}`}>
          <CadIcon name="mouse" size={12} />
          <select
            className="status-nav-select"
            aria-label="鼠标导航预设"
            value={navigationPreset}
            onChange={(event) => onChangeNavigationPreset(event.target.value as NavigationPresetId)}
          >
            {NAVIGATION_PRESETS.map((preset) => (
              <option key={preset.id} value={preset.id}>
                {preset.shortLabel}
              </option>
            ))}
          </select>
        </label>

        <button
          type="button"
          className={`status-bell-btn${unreadNotifications > 0 ? " has-unread" : ""}`}
          onClick={onToggleNotifications}
          aria-label="打开通知与操作日志"
          title="通知中心与事件日志"
        >
          <CadIcon name="bell" size={14} />
          {unreadNotifications > 0 && (
            <span className="bell-badge">{unreadNotifications > 9 ? "9+" : unreadNotifications}</span>
          )}
        </button>
      </div>
    </footer>
  );
});
