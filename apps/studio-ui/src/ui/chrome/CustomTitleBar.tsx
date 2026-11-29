import { useEffect, useMemo, useRef, useState } from "react";
import { createDesktopWindowControls } from "../../../../desktop/src/ipcBridge.ts";
import {
  isCommandEnabled,
  type CommandContext,
  type CommandDefinition,
} from "../../core/commands/commandRegistry.ts";
import {
  ROLE_PRESETS,
  type LayoutPreset,
  type ThemeMode,
} from "../../core/layout/layoutStore.ts";
import type { CommandSource } from "../../core/observe/telemetryCollector.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { SETTINGS_MENU_ITEMS, type LiveAttachControl } from "./SettingsModal.tsx";

export interface CustomTitleBarProps {
  readonly commandMap: ReadonlyMap<string, CommandDefinition>;
  readonly context: CommandContext;
  readonly onExecute: (commandId: string, source?: CommandSource) => void;
  readonly onOpenFileBackstage: () => void;
  readonly fileMenuOpen?: boolean;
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
  fallbackTitle,
  fallbackShortcut,
  commandMap,
  context,
  onExecute,
}: {
  readonly commandId: string;
  readonly icon: CadIconName;
  readonly fallbackTitle: string;
  readonly fallbackShortcut?: string;
  readonly commandMap: ReadonlyMap<string, CommandDefinition>;
  readonly context: CommandContext;
  readonly onExecute: (commandId: string, source?: CommandSource) => void;
}) {
  const cmd = commandMap.get(commandId);
  const enabled = cmd ? isCommandEnabled(cmd, context) : true;
  const titleText = cmd?.title ?? fallbackTitle;
  const shortcut = cmd?.shortcut ?? fallbackShortcut;
  const tooltip = `${titleText}${shortcut ? ` (${shortcut})` : ""}${cmd && !enabled && cmd.disabledReason ? ` · ${cmd.disabledReason(context)}` : ""}`;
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
 * drag regions, file backstage trigger, quick actions, command search, layout presets,
 * font/appearance shortcut, theme switch, and native window controls.
 */
export function CustomTitleBar({
  commandMap,
  context,
  onExecute,
  onOpenFileBackstage,
  fileMenuOpen = false,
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
  const [openDropdown, setOpenDropdown] = useState<"role" | "settings" | null>(null);
  const [isMaximized, setIsMaximized] = useState(false);
  const roleMenuRef = useRef<HTMLDivElement>(null);
  const settingsMenuRef = useRef<HTMLDivElement>(null);
  const controls = useMemo(() => createDesktopWindowControls(), []);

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

  const activeRoleMeta = ROLE_PRESETS.find((r) => r.id === activeRole) ?? ROLE_PRESETS[0];

  return (
    <div
      className={`ribbon-top-bar studio-titlebar${controls.supported ? " has-window-controls" : ""}`}
      data-tauri-drag-region="deep"
    >
      <div className="ribbon-top-left">
        <button
          type="button"
          className={`ribbon-file-btn${fileMenuOpen ? " is-open" : ""}`}
          aria-haspopup="dialog"
          aria-expanded={fileMenuOpen}
          title="打开文件菜单（新建、打开、保存、导出与偏好设置）"
          onClick={onOpenFileBackstage}
        >
          <CadIcon name="fileMenu" size={13} />
          <span>文件</span>
        </button>

        <div className="ribbon-qat" role="group" aria-label="快速访问工具栏">
          <TitleQuickButton
            commandId="file.saveAicad"
            icon="save"
            fallbackTitle="保存项目"
            fallbackShortcut="Ctrl+S"
            commandMap={commandMap}
            context={context}
            onExecute={onExecute}
          />
          <TitleQuickButton
            commandId="edit.undo"
            icon="undo"
            fallbackTitle="撤销"
            fallbackShortcut="Ctrl+Z"
            commandMap={commandMap}
            context={context}
            onExecute={onExecute}
          />
          <TitleQuickButton
            commandId="edit.redo"
            icon="redo"
            fallbackTitle="重做"
            fallbackShortcut="Ctrl+Y"
            commandMap={commandMap}
            context={context}
            onExecute={onExecute}
          />
        </div>
      </div>

      <div className="ribbon-top-center">
        <div className="studio-brand" title="AI-Native CAD Studio">
          <span className="brand-icon-wrap">
            <CadIcon name="logo" size={15} />
          </span>
          <span className="brand-name">CAD Studio</span>
        </div>

        <div className="doc-pill" title={`当前${documentKind === "assembly" ? "装配体" : "零件"}: ${documentName} · 分支: ${activeBranch}`}>
          <span
            className={`doc-status-dot${compiling ? " is-compiling" : hasError ? " is-error" : " is-ok"}`}
          />
          <span className={`doc-kind-chip${documentKind === "assembly" ? " is-assembly" : ""}`}>
            <CadIcon name={documentKind === "assembly" ? "assembly" : "cube"} size={11} />
            <span>{documentKind === "assembly" ? "装配" : "零件"}</span>
          </span>
          <span className="doc-name">{partName || documentName}</span>
          <span className="doc-branch-chip">{activeBranch}</span>
        </div>

        <button
          type="button"
          className="palette-trigger"
          onClick={() => onExecute("command.openPalette", "titlebar")}
          title="搜索命令 (Ctrl+K) · 查找工具、零件特征或尺寸参数"
          aria-label="搜索命令 (Ctrl+K)"
          aria-keyshortcuts="Control+K"
        >
          <CadIcon name="search" size={13} />
          <span>搜索工具、特征或尺寸…</span>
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
            title={`切换界面布局（当前：${activeRoleMeta.label}）`}
            onClick={() => setOpenDropdown((cur) => (cur === "role" ? null : "role"))}
          >
            <CadIcon name="layout" size={13} />
            <span>{activeRoleMeta.label.split(" ")[0]}</span>
            <CadIcon name="chevronDown" size={11} />
          </button>
          {openDropdown === "role" && (
            <div className="studio-dropdown role-dropdown" role="menu" aria-label="界面布局预设" data-tauri-drag-region="false">
              <div className="context-menu-title">界面布局</div>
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
                    <strong>{role.label}</strong>
                    <small>{role.description}</small>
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
            title="设置菜单（外观、鼠标习惯、布局、AI 与高级选项）"
            aria-label="设置"
          >
            <CadIcon name="settings" size={15} />
            {hasAppUpdate && <span className="settings-update-dot" aria-hidden="true" />}
          </button>
          {openDropdown === "settings" && (
            <div className="studio-dropdown settings-dropdown" role="menu" aria-label="设置菜单" data-tauri-drag-region="false">
              <div className="context-menu-title">设置</div>
              {SETTINGS_MENU_ITEMS.filter((item) => item.section === "primary").map((item) => {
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
                  title={liveAttachControl.projectPath ? "让命令行或 AI 工具实时同步当前已保存的项目" : "请先打开或保存 .aicad 项目文件"}
                  onClick={() => {
                    void liveAttachControl.toggle();
                  }}
                >
                  <span className="dropdown-item-check">
                    <CadIcon name="code" size={13} />
                  </span>
                  <span className="dropdown-item-label">
                    {liveAttachControl.attached ? "断开本机工具连接" : "允许本机工具实时连接"}
                  </span>
                </button>
              )}
              {SETTINGS_MENU_ITEMS.filter((item) => item.section === "advanced").map((item) => (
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
              {SETTINGS_MENU_ITEMS.filter((item) => item.section === "meta").map((item) => {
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
                    {item.showUpdateBadge && hasAppUpdate && <span className="mini-badge is-ok">有更新</span>}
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
          title={theme === "dark" ? "切换到浅色模式 (Ctrl+Shift+T)" : "切换到深色模式 (Ctrl+Shift+T)"}
          aria-label={theme === "dark" ? "切换到浅色模式" : "切换到深色模式"}
          aria-keyshortcuts="Control+Shift+T"
        >
          <CadIcon name={theme === "dark" ? "sun" : "moon"} size={15} />
        </button>

        {controls.supported && (
          <div className="window-controls" role="group" aria-label="窗口控制" data-tauri-drag-region="false">
            <button
              type="button"
              className="window-ctrl-btn"
              title="最小化"
              aria-label="最小化窗口"
              onClick={() => void controls.minimize()}
            >
              <CadIcon name="windowMinimize" size={13} />
            </button>
            <button
              type="button"
              className="window-ctrl-btn"
              title={isMaximized ? "向下还原" : "最大化"}
              aria-label={isMaximized ? "还原窗口" : "最大化窗口"}
              onClick={() => void controls.toggleMaximize().then(setIsMaximized).catch(() => {})}
            >
              <CadIcon name={isMaximized ? "windowRestore" : "windowMaximize"} size={12} />
            </button>
            <button
              type="button"
              className="window-ctrl-btn window-ctrl-close"
              title="关闭"
              aria-label="关闭窗口"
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
