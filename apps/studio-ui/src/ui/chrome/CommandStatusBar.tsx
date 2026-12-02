import { memo, useEffect, useMemo, useRef, useState } from "react";
import { COMMAND_LINE_SUGGESTIONS } from "../../core/commands/commandLineParser.ts";
import { isImeComposingEvent } from "../../core/commands/commandRegistry.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { loadWorkbenchUiPrefs, updateWorkbenchUiPrefs } from "../../core/layout/workbenchPrefsStore.ts";
import {
  getNavigationPresetMeta,
  getNavigationPresets,
  type NavigationPresetId,
} from "../../core/viewport/navigationPreset.ts";
import { CadIcon } from "../icons/CadIcons.tsx";

// Keyed by the original syntax so command examples can be reordered without changing their translations.
const HINT_IDS: Readonly<Partial<Record<string, string>>> = {
  sketch: "sketch",
  "ext 20": "extrude",
  sweep: "sweep",
  loft: "loft",
  "datum point": "datumPoint",
  "datum frame": "datumFrame",
  "datum plane": "datumPlane",
  curve_3d: "curve3d",
  transform: "transform",
  "hole 8": "hole",
  "cbore 10": "counterbore",
  "fillet 2": "fillet",
  "chamfer 1.5": "chamfer",
  "shell 2.5": "shell",
  "iso / top / front / right": "standardViews",
  "section z 0.5": "section",
  "nav nx / sw / web": "navigation",
  regen: "regenerate",
  "export step / dxf / svg": "exportModel",
  "export iges / urdf / usda": "exportDeliverables",
  settings: "settings",
  "/ai 加 4 个 M4 螺纹孔": "aiEdit",
  "/ai new 铝合金传感器支架": "aiGenerate",
};

const NAVIGATION_PRESET_MESSAGE_IDS = {
  "nx-creo": "nxCreo",
  solidworks: "solidworks",
  "web-trackpad": "webTrackpad",
} satisfies Record<NavigationPresetId, string>;

const UNREAD_BADGE_LIMIT = 9;

export function getNavigationPresetMessageId(id: NavigationPresetId) {
  return NAVIGATION_PRESET_MESSAGE_IDS[id];
}

// The caller still supplies legacy display labels; preserve any custom runtime name.
export function getRuntimeBadgeLabel(label: string, t: ReturnType<typeof useI18n>["t"]): string {
  switch (label) {
    case "离线演示": return t("workbench.runtime.demo");
    case "离线 STEP": return t("workbench.runtime.offlineStep");
    case "本地编译服务": return t("workbench.runtime.localService");
    default: return label;
  }
}

export function getLocalizedCommandLineSuggestions(t: ReturnType<typeof useI18n>["t"]) {
  return COMMAND_LINE_SUGGESTIONS.map(({ syntax, description }) => {
    const id = HINT_IDS[syntax];
    // Keep executable tokens literal and translate only the natural-language AI prompts.
    const localizedSyntax = id === "aiEdit"
      ? `/ai ${t("workbench.commandStatus.hint.aiEdit.prompt")}`
      : id === "aiGenerate"
        ? `/ai new ${t("workbench.commandStatus.hint.aiGenerate.prompt")}`
        : syntax;
    return {
      syntax: localizedSyntax,
      description: id ? t(`workbench.commandStatus.hint.${id}.description`) : description,
      sourceSyntax: syntax,
      sourceDescription: description,
    };
  });
}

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
  const { t, formatNumber, resolvedLocale } = useI18n();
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

  const suggestions = useMemo(() => getLocalizedCommandLineSuggestions(t), [t]);

  const filteredHints = useMemo(() => {
    const query = value.trim().toLowerCase();
    if (!query) return suggestions.slice(0, 8);
    const prefixMatches: typeof suggestions[number][] = [];
    const containsMatches: typeof suggestions[number][] = [];
    for (const item of suggestions) {
      const syntaxes = [item.sourceSyntax.toLowerCase(), item.syntax.toLowerCase()];
      if (syntaxes.some((syntax) => syntax.startsWith(query)
        || syntax.split(/\s*\/\s*|\s+/).some((token) => token.startsWith(query)))) {
        prefixMatches.push(item);
      } else if (syntaxes.some((syntax) => syntax.includes(query))
        || item.sourceDescription.toLowerCase().includes(query)
        || item.description.toLowerCase().includes(query)) {
        containsMatches.push(item);
      }
    }
    return [...prefixMatches, ...containsMatches].slice(0, 8);
  }, [suggestions, value]);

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
      if (isImeComposingEvent(event) || event.key !== "/" || event.ctrlKey || event.metaKey || event.altKey) return;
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

  const navPresetMessageId = getNavigationPresetMessageId(getNavigationPresetMeta(navigationPreset).id);

  return (
    <footer className="studio-statusbar" aria-label={t("workbench.commandStatus.barLabel")}>
      <div className="statusbar-left">
        <div className="statusbar-sheet-tabs" role="tablist" aria-label={t("workbench.commandStatus.viewportTabsLabel")}>
          <button
            ref={tab3dRef}
            type="button"
            role="tab"
            aria-selected={viewportTab === "3d"}
            tabIndex={viewportTab === "3d" ? 0 : -1}
            className={`statusbar-sheet-tab${viewportTab === "3d" ? " is-active" : ""}`}
            title={t("workbench.commandStatus.modelTabTooltip")}
            onClick={() => onSelectViewportTab("3d")}
            onKeyDown={handleSheetTabKeyDown}
          >
            <CadIcon name="view3d" size={12} />
            <span>{t("workbench.commandStatus.modelTab")}</span>
          </button>
          <button
            ref={tabDrawingRef}
            type="button"
            role="tab"
            aria-selected={viewportTab === "drawing"}
            tabIndex={viewportTab === "drawing" ? 0 : -1}
            className={`statusbar-sheet-tab${viewportTab === "drawing" ? " is-active" : ""}`}
            title={t("workbench.commandStatus.drawingTabTooltip")}
            onClick={() => onSelectViewportTab("drawing")}
            onKeyDown={handleSheetTabKeyDown}
          >
            <CadIcon name="drawing2d" size={12} />
            <span>{t("workbench.commandStatus.drawingTab")}</span>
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
          aria-label={t("workbench.commandStatus.inputLabel")}
          placeholder={t("workbench.commandStatus.placeholder")}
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
            if (isImeComposingEvent({
              isComposing: event.nativeEvent.isComposing,
              key: event.key,
              keyCode: event.keyCode,
            })) {
              return;
            }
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
          <div className="cmdline-hints-popover" role="region" aria-label={t("workbench.commandStatus.hintsLabel")}>
            <div className="cmdline-hints-title">
              {value.trim()
                ? t("workbench.commandStatus.matchingHints", { count: formatNumber(filteredHints.length) })
                : t("workbench.commandStatus.hintsTitle")}
            </div>
            {filteredHints.map((item) => (
              <button
                key={item.sourceSyntax}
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
            title={t("workbench.commandStatus.exitModeTooltip")}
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
            ? t("workbench.commandStatus.errorsTooltip")
            : preview
              ? kernelFallbackReason || t("workbench.commandStatus.previewTooltip")
              : runtimeBadge
                ? t("workbench.commandStatus.regenerateWithRuntimeTooltip", { runtime: getRuntimeBadgeLabel(runtimeBadge, t) })
                : t("workbench.commandStatus.regenerateTooltip");
          const statusLabel = compiling
            ? t("workbench.commandStatus.compiling")
            : !statusOk
              ? t("workbench.commandStatus.errorCount", { count: formatNumber(errorCount) })
              : preview
                ? t("workbench.commandStatus.preview")
                : compileTimeMs !== undefined
                  ? t("workbench.commandStatus.readyWithTime", {
                    time: formatNumber(compileTimeMs, { maximumFractionDigits: 0 }),
                  })
                  : t("workbench.commandStatus.ready");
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
                ? kernelBackend
                  ? t("workbench.commandStatus.closedPreviewWithBackendTooltip", { backend: kernelBackend })
                  : t("workbench.commandStatus.closedPreviewTooltip")
                : watertight
                  ? t("workbench.commandStatus.closedModelTooltip")
                  : openEdgeCount == null
                    ? t("workbench.commandStatus.openEdgesUnknownTooltip")
                    : t("workbench.commandStatus.openEdgesTooltip", { count: formatNumber(openEdgeCount) })
            }
          >
            {watertight
              ? t(kernelAuthoritative === false ? "workbench.commandStatus.closedPreview" : "workbench.commandStatus.closedModel")
              : openEdgeCount == null
                ? t("workbench.commandStatus.openEdgesUnknown")
                : t("workbench.commandStatus.openEdges", { count: formatNumber(openEdgeCount) })}
          </span>
        )}

        <span className="status-metric tabular-nums" title={t("workbench.commandStatus.topologyTooltip")}>
          {t("workbench.commandStatus.topology", { faces: formatNumber(faceCount), edges: formatNumber(edgeCount) })}
        </span>

        <span className="status-unit" title={t("workbench.commandStatus.unitsTooltip")}>
          {units}
        </span>

        <label
          className="status-nav-select-wrap"
          title={t("workbench.commandStatus.navigationTooltip", {
            description: t(`workbench.navigation.preset.${navPresetMessageId}.description`),
          })}
        >
          <CadIcon name="mouse" size={12} />
          <select
            className="status-nav-select"
            aria-label={t("workbench.commandStatus.navigationLabel")}
            value={navigationPreset}
            onChange={(event) => onChangeNavigationPreset(event.target.value as NavigationPresetId)}
          >
            {getNavigationPresets(resolvedLocale).map((preset) => (
              <option key={preset.id} value={preset.id}>
                {t(`workbench.navigation.preset.${getNavigationPresetMessageId(preset.id)}.shortLabel`)}
              </option>
            ))}
          </select>
        </label>

        <button
          type="button"
          className={`status-bell-btn${unreadNotifications > 0 ? " has-unread" : ""}`}
          onClick={onToggleNotifications}
          aria-label={t("workbench.notifications.openLabel")}
          title={t("workbench.notifications.drawerLabel")}
        >
          <CadIcon name="bell" size={14} />
          {unreadNotifications > 0 && (
            <span className="bell-badge">
              {unreadNotifications > UNREAD_BADGE_LIMIT
                ? t("workbench.notifications.unreadOverflow", { limit: formatNumber(UNREAD_BADGE_LIMIT) })
                : formatNumber(unreadNotifications)}
            </span>
          )}
        </button>
      </div>
    </footer>
  );
});
