import { useEffect, useMemo, useRef, useState } from "react";
import { createDesktopWindowControls } from "../../../../desktop/src/ipcBridge.ts";
import {
  isCommandEnabled,
  type CommandContext,
  type CommandDefinition,
} from "../../core/commands/commandRegistry.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import {
  ROLE_PRESETS,
  type LayoutPreset,
  type ThemeMode,
} from "../../core/layout/layoutStore.ts";
import type { CommandSource } from "../../core/observe/telemetryCollector.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { getSettingsMenuItems, type LiveAttachControl } from "./SettingsModal.tsx";
import { applyObserveWindowTitle } from "./confirmDialogObserve.ts";

export interface CustomTitleBarProps {
  readonly commandMap: ReadonlyMap<string, CommandDefinition>;
  readonly context: CommandContext;
  readonly onExecute: (commandId: string, source?: CommandSource) => void;
  readonly hasAppUpdate?: boolean;
  readonly liveAttachControl?: LiveAttachControl;
  readonly documentName: string;
  readonly partName: string;
  readonly documentKind?: "part" | "assembly";
  readonly activeBranch: string;
  readonly compiling: boolean;
  readonly hasError: boolean;
  readonly theme: ThemeMode;
  readonly activeRole: LayoutPreset;
  readonly onApplyPreset: (preset: LayoutPreset) => void;
}

function TitleQuickButton({
  commandId,
  icon,
  titleKey,
  fallbackTitleKey,
  disabledReasonKey,
  fallbackShortcut,
  commandMap,
  context,
  onExecute,
}: {
  readonly commandId: string;
  readonly icon: CadIconName;
  readonly titleKey: string;
  readonly fallbackTitleKey?: string;
  readonly disabledReasonKey?: string;
  readonly fallbackShortcut?: string;
  readonly commandMap: ReadonlyMap<string, CommandDefinition>;
  readonly context: CommandContext;
  readonly onExecute: (commandId: string, source?: CommandSource) => void;
}) {
  const { t } = useI18n();
  const cmd = commandMap.get(commandId);
  const enabled = cmd ? isCommandEnabled(cmd, context) : true;
  const titleText = t(cmd ? titleKey : fallbackTitleKey ?? titleKey);
  const shortcut = cmd?.shortcut ?? fallbackShortcut;
  const shortcutTitle = shortcut ? t("workbench.titlebar.withShortcut", { label: titleText, shortcut }) : titleText;
  const reason = !enabled && disabledReasonKey ? t(disabledReasonKey) : undefined;
  const tooltip = reason ? t("workbench.titlebar.withReason", { label: shortcutTitle, reason }) : shortcutTitle;
  const ariaKeyShortcuts = shortcut ? shortcut.replace(/\bCtrl\b/gi, "Control") : undefined;

  return (
    <button
      type="button"
      className="icon-ghost-btn"
      disabled={!enabled}
      title={tooltip}
      aria-label={titleText}
      aria-keyshortcuts={ariaKeyShortcuts}
      onClick={() => onExecute(commandId, "titlebar")}
    >
      <CadIcon name={icon} size={14} />
    </button>
  );
}

/**
 * Custom frameless desktop & web studio title bar.
 * Replaces the native OS title bar in Tauri (`decorations: false`) with integrated
 * drag regions, studio brand, quick actions, command search, layout presets,
 * settings menu, theme switch, and native window controls.
 */
export function CustomTitleBar({
  commandMap,
  context,
  onExecute,
  hasAppUpdate = false,
  liveAttachControl,
  documentName,
  partName,
  documentKind = "part",
  activeBranch,
  compiling,
  hasError,
  theme,
  activeRole,
  onApplyPreset,
}: CustomTitleBarProps) {
  const { t, resolvedLocale } = useI18n();
  const [openDropdown, setOpenDropdown] = useState<"role" | "settings" | null>(null);
  const [isMaximized, setIsMaximized] = useState(false);
  const roleMenuRef = useRef<HTMLDivElement>(null);
  const settingsMenuRef = useRef<HTMLDivElement>(null);
  const controls = useMemo(() => createDesktopWindowControls(), []);
  const appTitle = t("workbench.titlebar.brandFull");

  useEffect(() => {
    const name = partName || documentName;
    const titleParams = { name, document: documentName, app: appTitle };
    const titleKey = partName && documentName && partName !== documentName
      ? "workbench.titlebar.windowTitleWithDocument"
      : "workbench.titlebar.windowTitle";
    // The observation harness can supply its own window title to find the running app.
    const title = applyObserveWindowTitle() ?? (name ? t(titleKey, titleParams) : appTitle);
    document.title = title;
    void (controls as { setTitle?: (t: string) => Promise<void> }).setTitle?.(title).catch(() => {});
  }, [appTitle, controls, documentName, partName, resolvedLocale, t]);

  useEffect(() => {
    if (!openDropdown) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (roleMenuRef.current?.contains(target) || settingsMenuRef.current?.contains(target)) {
        return;
      }
      setOpenDropdown(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpenDropdown(null);
    };
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [openDropdown]);

  useEffect(() => {
    if (!controls.supported) return;
    let mounted = true;
    const syncMax = () => {
      void controls.isMaximized().then((max) => {
        if (mounted) setIsMaximized(max);
      }).catch(() => {});
    };
    syncMax();
    window.addEventListener("resize", syncMax);
    return () => {
      mounted = false;
      window.removeEventListener("resize", syncMax);
    };
  }, [controls]);

  const activeRoleLabel = t(`workbench.layout.preset.${activeRole}.label`);
  const themeToggleLabel = t(theme === "dark" ? "workbench.titlebar.lightMode" : "workbench.titlebar.darkMode");
  const settingsMenuItems = getSettingsMenuItems(t);

  return (
    <div
      className={`ribbon-top-bar studio-titlebar${controls.supported ? " has-window-controls" : ""}`}
      data-tauri-drag-region="deep"
    >
      <div className="ribbon-top-left">
        <div className="studio-brand" title={appTitle}>
          <span className="brand-icon-wrap">
            <CadIcon name="logo" size={15} />
          </span>
          <span className="brand-name">{t("workbench.titlebar.brand")}</span>
        </div>

        <div className="ribbon-qat" role="group" aria-label={t("workbench.titlebar.quickAccess")}>
          <TitleQuickButton
            commandId="file.saveAicad"
            icon="save"
            titleKey="workbench.titlebar.saveProjectFile"
            fallbackTitleKey="workbench.titlebar.saveProject"
            fallbackShortcut="Ctrl+S"
            commandMap={commandMap}
            context={context}
            onExecute={onExecute}
          />
          <TitleQuickButton
            commandId="edit.undo"
            icon="undo"
            titleKey="commands.command.undo"
            disabledReasonKey="workbench.titlebar.noUndo"
            fallbackShortcut="Ctrl+Z"
            commandMap={commandMap}
            context={context}
            onExecute={onExecute}
          />
          <TitleQuickButton
            commandId="edit.redo"
            icon="redo"
            titleKey="commands.command.redo"
            disabledReasonKey="workbench.titlebar.noRedo"
            fallbackShortcut="Ctrl+Y"
            commandMap={commandMap}
            context={context}
            onExecute={onExecute}
          />
        </div>
      </div>

      <div className="ribbon-top-center">
        <div className="doc-pill" title={t(`workbench.titlebar.document.${documentKind}`, { document: documentName, branch: activeBranch })}>
          <span
            className={`doc-status-dot${compiling ? " is-compiling" : hasError ? " is-error" : " is-ok"}`}
          />
          <span className={`doc-kind-chip${documentKind === "assembly" ? " is-assembly" : ""}`}>
            <CadIcon name={documentKind === "assembly" ? "assembly" : "cube"} size={11} />
            <span>{t(`workbench.titlebar.kind.${documentKind}`)}</span>
          </span>
          <span className="doc-name">{partName || documentName}</span>
          <span className="doc-branch-chip">{activeBranch}</span>
        </div>

        <button
          type="button"
          className="palette-trigger"
          onClick={() => onExecute("command.openPalette", "titlebar")}
          title={t("workbench.titlebar.searchTooltip")}
          aria-label={t("workbench.titlebar.searchAria")}
          aria-keyshortcuts="Control+K"
        >
          <CadIcon name="search" size={13} />
          <span>{t("workbench.titlebar.search")}</span>
          <kbd className="shortcut-kbd">Ctrl+K</kbd>
        </button>
      </div>

      <div className="ribbon-top-right">
        <div ref={roleMenuRef} className="role-switcher-anchor">
          <button
            type="button"
            className={`role-switcher-btn${openDropdown === "role" ? " is-open" : ""}`}
            aria-haspopup="menu"
            aria-expanded={openDropdown === "role"}
            title={t("workbench.layout.current", { layout: activeRoleLabel })}
            onClick={() => setOpenDropdown((cur) => (cur === "role" ? null : "role"))}
          >
            <CadIcon name="layout" size={13} />
            <span>{activeRole === "ai" ? t("workbench.layout.preset.ai.shortLabel") : activeRoleLabel}</span>
            <CadIcon name="chevronDown" size={11} />
          </button>
          {openDropdown === "role" && (
            <div className="studio-dropdown role-dropdown" role="menu" aria-label={t("workbench.layout.presetsAria")} data-tauri-drag-region="false">
              <div className="context-menu-title">{t("workbench.layout.title")}</div>
              {ROLE_PRESETS.map((role) => (
                <button
                  key={role.id}
                  type="button"
                  role="menuitemradio"
                  aria-checked={activeRole === role.id}
                  className={`dropdown-item${activeRole === role.id ? " is-checked" : ""}`}
                  onClick={() => {
                    onApplyPreset(role.id);
                    setOpenDropdown(null);
                  }}
                >
                  <span className="dropdown-item-check">
                    {activeRole === role.id ? <CadIcon name="check" size={13} /> : <CadIcon name="layout" size={13} />}
                  </span>
                  <span className="role-item-text">
                    <strong>{t(`workbench.layout.preset.${role.id}.label`)}</strong>
                    <small>{t(`workbench.layout.preset.${role.id}.description`)}</small>
                  </span>
                </button>
              ))}
            </div>
          )}
        </div>

        <div ref={settingsMenuRef} className="settings-menu-anchor">
          <button
            type="button"
            className={`icon-ghost-btn settings-menu-btn${openDropdown === "settings" ? " is-open" : ""}`}
            aria-haspopup="menu"
            aria-expanded={openDropdown === "settings"}
            onClick={() => setOpenDropdown((cur) => (cur === "settings" ? null : "settings"))}
            title={t("workbench.titlebar.settingsTooltip")}
            aria-label={t("workbench.settings.title")}
          >
            <CadIcon name="settings" size={15} />
            {hasAppUpdate && <span className="settings-update-dot" aria-hidden="true" />}
          </button>
          {openDropdown === "settings" && (
            <div className="studio-dropdown settings-dropdown" role="menu" aria-label={t("workbench.titlebar.settingsMenu")} data-tauri-drag-region="false">
              <div className="context-menu-title">{t("workbench.settings.title")}</div>
              {settingsMenuItems.filter((item) => item.section === "primary").map((item) => {
                const cmd = commandMap.get(item.commandId);
                return (
                  <button
                    key={item.commandId}
                    type="button"
                    role="menuitem"
                    className="dropdown-item"
                    title={item.description}
                    onClick={() => {
                      setOpenDropdown(null);
                      onExecute(item.commandId, "settings_menu");
                    }}
                  >
                    <span className="dropdown-item-check">
                      <CadIcon name={item.icon} size={13} />
                    </span>
                    <span className="dropdown-item-label">{item.label}</span>
                    {cmd?.shortcut && <kbd className="shortcut-kbd">{cmd.shortcut}</kbd>}
                  </button>
                );
              })}
              <div className="dropdown-separator" role="separator" />
              {liveAttachControl?.supported && (
                <button
                  type="button"
                  role="menuitem"
                  className="dropdown-item"
                  disabled={!liveAttachControl.projectPath || liveAttachControl.busy}
                  title={t(liveAttachControl.projectPath ? "workbench.titlebar.attachTooltip" : "workbench.titlebar.attachUnavailable")}
                  onClick={() => {
                    void liveAttachControl.toggle();
                  }}
                >
                  <span className="dropdown-item-check">
                    <CadIcon name="code" size={13} />
                  </span>
                  <span className="dropdown-item-label">
                    {t(liveAttachControl.attached ? "workbench.titlebar.detach" : "workbench.titlebar.attach")}
                  </span>
                </button>
              )}
              {settingsMenuItems.filter((item) => item.section === "advanced").map((item) => (
                <button
                  key={item.commandId}
                  type="button"
                  role="menuitem"
                  className="dropdown-item"
                  title={item.description}
                  onClick={() => {
                    setOpenDropdown(null);
                    onExecute(item.commandId, "settings_menu");
                  }}
                >
                  <span className="dropdown-item-check">
                    <CadIcon name={item.icon} size={13} />
                  </span>
                  <span className="dropdown-item-label">{item.label}</span>
                </button>
              ))}
              <div className="dropdown-separator" role="separator" />
              {settingsMenuItems.filter((item) => item.section === "meta").map((item) => {
                const cmd = commandMap.get(item.commandId);
                return (
                  <button
                    key={item.commandId}
                    type="button"
                    role="menuitem"
                    className="dropdown-item"
                    title={item.description}
                    onClick={() => {
                      setOpenDropdown(null);
                      onExecute(item.commandId, "settings_menu");
                    }}
                  >
                    <span className="dropdown-item-check">
                      <CadIcon name={item.icon} size={13} />
                    </span>
                    <span className="dropdown-item-label">{item.label}</span>
                    {item.showUpdateBadge && hasAppUpdate && <span className="mini-badge is-ok">{t("workbench.titlebar.update")}</span>}
                    {cmd?.shortcut && <kbd className="shortcut-kbd">{cmd.shortcut}</kbd>}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <button
          type="button"
          className="icon-ghost-btn"
          onClick={() => onExecute("theme.toggle", "titlebar")}
          title={t("workbench.titlebar.withShortcut", { label: themeToggleLabel, shortcut: "Ctrl+Shift+T" })}
          aria-label={themeToggleLabel}
          aria-keyshortcuts="Control+Shift+T"
        >
          <CadIcon name={theme === "dark" ? "sun" : "moon"} size={15} />
        </button>

        {controls.supported && (
          <div className="window-controls" role="group" aria-label={t("workbench.titlebar.windowControls")} data-tauri-drag-region="false">
            <button
              type="button"
              className="window-ctrl-btn"
              title={t("workbench.titlebar.minimize")}
              aria-label={t("workbench.titlebar.minimizeWindow")}
              onClick={() => void controls.minimize()}
            >
              <CadIcon name="windowMinimize" size={13} />
            </button>
            <button
              type="button"
              className="window-ctrl-btn"
              title={t(isMaximized ? "workbench.titlebar.restore" : "workbench.titlebar.maximize")}
              aria-label={t(isMaximized ? "workbench.titlebar.restoreWindow" : "workbench.titlebar.maximizeWindow")}
              onClick={() => void controls.toggleMaximize().then(setIsMaximized).catch(() => {})}
            >
              <CadIcon name={isMaximized ? "windowRestore" : "windowMaximize"} size={12} />
            </button>
            <button
              type="button"
              className="window-ctrl-btn window-ctrl-close"
              title={t("common.close")}
              aria-label={t("workbench.titlebar.closeWindow")}
              onClick={() => void controls.close()}
            >
              <CadIcon name="close" size={13} />
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
