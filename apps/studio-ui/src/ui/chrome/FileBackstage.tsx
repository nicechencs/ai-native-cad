import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import {
  isCommandEnabled,
  type CommandContext,
  type CommandDefinition,
} from "../../core/commands/commandRegistry.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { MATERIAL_PRESETS, resolveMaterialDisplayName } from "../../data/demoWorkbenchState.ts";
import type { DesktopUpdaterController } from "../../hooks/useDesktopUpdater.ts";
import type { MaterialPreset } from "../../types/scene.ts";
import { LENGTH_UNITS } from "../../types/schemaConstants.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { getSettingsMenuItems, type LiveAttachControl, type SettingsMenuItemDef } from "./SettingsModal.tsx";

export type BackstageSection = "document" | "export" | "prepare" | "settings";
type SubmenuKey = "import" | "export" | "prepare" | "settings";
type Translate = ReturnType<typeof useI18n>["t"];

export function getExportDisabledReason(commandId: string, context: CommandContext, t: Translate): string | undefined {
  switch (commandId) {
    case "export.step":
    case "export.drawing":
    case "export.dxf":
    case "export.3mf":
    case "export.mesh":
      if (context.exporting) return t("workbench.backstage.disabled.exporting");
      if (!context.canExport) return t("workbench.backstage.disabled.compileModel");
      if (commandId === "export.step") return t("workbench.backstage.disabled.stepService");
      if (commandId === "export.3mf") return t("workbench.backstage.disabled.threeMfService");
      return undefined;
    default:
      return undefined;
  }
}

function localizeLiveAttachError(error: string, t: Translate): string {
  // Older hosts return these messages as text. Keep other diagnostic details verbatim.
  switch (error) {
    case "找不到当前 .aicad 工程。":
      return t("workbench.backstage.liveAttach.projectMissing");
    case "请先打开或保存要连接的 .aicad 工程。":
      return t("workbench.backstage.liveAttach.projectNotOpen");
    case "文档已切换或关闭，已取消启动实时连接。":
      return t("workbench.backstage.liveAttach.documentChanged");
    default:
      return error;
  }
}

export interface FileBackstageProps {
  readonly open: boolean;
  readonly initialSection?: BackstageSection;
  readonly onClose: () => void;
  readonly documentName: string;
  readonly partName: string;
  readonly activeBranch: string;
  readonly activeProjectPath: string | null;
  readonly liveAttachControl?: LiveAttachControl;
  readonly commandMap: ReadonlyMap<string, CommandDefinition>;
  readonly context: CommandContext;
  readonly onExecute: (commandId: string) => void;
  readonly selectedMaterial: MaterialPreset;
  readonly onSelectMaterial: (material: MaterialPreset) => void;
  readonly units: string;
  readonly updater?: DesktopUpdaterController;
}

/**
 * Compact File dropdown menu with right-side flyout submenus for Import, Export,
 * Material/Checks, and Settings.
 */
export function FileBackstage({
  open,
  initialSection = "document",
  onClose,
  liveAttachControl,
  commandMap,
  context,
  onExecute,
  selectedMaterial,
  onSelectMaterial,
  units,
  updater,
}: FileBackstageProps) {
  const { t, formatNumber, resolvedLocale } = useI18n();
  const hasUpdate = updater?.state.status === "available";
  const [activeSubmenu, setActiveSubmenu] = useState<SubmenuKey | null>(null);
  const [submenuFlip, setSubmenuFlip] = useState<{ readonly left: boolean; readonly up: boolean }>({ left: false, up: false });
  const [anchor, setAnchor] = useState({ top: 68, left: 10 });
  const menuRef = useRef<HTMLDivElement>(null);
  const submenuRef = useRef<HTMLDivElement>(null);
  const submenuTriggerRefs = useRef<Record<SubmenuKey, HTMLButtonElement | null>>({
    import: null,
    export: null,
    prepare: null,
    settings: null,
  });

  useEffect(() => {
    if (!open) return;
    setActiveSubmenu(
      initialSection === "export" || initialSection === "prepare" || initialSection === "settings"
        ? initialSection
        : null,
    );
  }, [initialSection, open]);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const button = document.querySelector(".ribbon-file-btn");
      const margin = 8;
      const width = Math.min(248, window.innerWidth - margin * 2);
      if (!(button instanceof HTMLElement)) return;
      const rect = button.getBoundingClientRect();
      const left = Math.min(Math.max(margin, rect.left), window.innerWidth - width - margin);
      setAnchor({ top: Math.round(rect.bottom + 4), left: Math.round(left) });
    };
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [open]);

  useLayoutEffect(() => {
    if (!open || !activeSubmenu) {
      setSubmenuFlip({ left: false, up: false });
      return;
    }
    const measure = () => {
      const sub = submenuRef.current;
      if (!sub) return;
      const wrap = sub.parentElement;
      const wrapRect = wrap?.getBoundingClientRect();
      const subRect = sub.getBoundingClientRect();
      const margin = 8;
      const naturalRight = wrapRect ? wrapRect.right + 4 + subRect.width : subRect.right;
      const naturalBottom = wrapRect ? wrapRect.top - 5 + subRect.height : subRect.bottom;
      const flipLeft = naturalRight > window.innerWidth - margin;
      const flipUp = naturalBottom > window.innerHeight - margin;
      setSubmenuFlip((prev) =>
        prev.left === flipLeft && prev.up === flipUp ? prev : { left: flipLeft, up: flipUp },
      );
    };
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, [open, activeSubmenu, t]);

  useEffect(() => {
    if (!open) return;
    const menu = menuRef.current;
    if (menu && !menu.contains(document.activeElement)) {
      menu.focus({ preventScroll: true });
    }
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        if (activeSubmenu !== null) {
          const prevSubmenu = activeSubmenu;
          setActiveSubmenu(null);
          window.requestAnimationFrame(() => {
            submenuTriggerRefs.current[prevSubmenu]?.focus();
          });
        } else {
          onClose();
        }
      }
    };
    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Element)) return;
      if (target.closest(".file-backstage, .ribbon-file-btn")) return;
      onClose();
    };
    window.addEventListener("keydown", handleKeyDown, { capture: true });
    window.addEventListener("pointerdown", handlePointerDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown, { capture: true });
      window.removeEventListener("pointerdown", handlePointerDown);
    };
  }, [open, activeSubmenu, onClose]);

  if (!open) return null;

  const runCmd = (commandId: string) => {
    onClose();
    onExecute(commandId);
  };

  const renderActionCard = (
    commandId: string,
    icon: CadIconName,
    primary = false,
    clearSubmenu = true,
    settingsCopy?: Pick<SettingsMenuItemDef, "label" | "description" | "showUpdateBadge">,
  ) => {
    const cmd = commandMap.get(commandId);
    const enabled = cmd ? isCommandEnabled(cmd, context) : true;
    const reason = enabled ? undefined : getExportDisabledReason(commandId, context, t);
    const action = commandId === "export.3mf" ? "export.threeMf" : commandId;
    const label = settingsCopy?.label ?? t(`workbench.backstage.action.${action}.label`);
    const description = settingsCopy?.description ?? t(`workbench.backstage.action.${action}.description`);
    return (
      <button
        key={commandId}
        type="button"
        className={`file-menu-item${primary ? " is-primary" : ""}`}
        disabled={!enabled}
        title={reason ?? description}
        onMouseEnter={clearSubmenu ? () => setActiveSubmenu(null) : undefined}
        onClick={() => runCmd(commandId)}
      >
        <span className="file-menu-item-icon">
          <CadIcon name={icon} size={14} />
        </span>
        <span className="file-menu-item-label">{label}</span>
        {settingsCopy?.showUpdateBadge && hasUpdate && (
          <span className="mini-badge is-ok">{t("workbench.backstage.updateAvailable")}</span>
        )}
        {cmd?.shortcut ? <kbd className="file-menu-kbd">{cmd.shortcut}</kbd> : null}
      </button>
    );
  };

  const renderSettingsAction = (item: SettingsMenuItemDef) =>
    renderActionCard(item.commandId, item.icon, false, false, item);

  const submenuFlipClass = `${submenuFlip.left ? " is-flip-left" : ""}${submenuFlip.up ? " is-flip-up" : ""}`;

  const openSubmenu = (key: SubmenuKey) => {
    setActiveSubmenu(key);
  };

  const handleMenuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.target instanceof HTMLSelectElement && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      return;
    }
    const targetEl = event.target instanceof HTMLElement ? event.target : null;
    const inSubmenu = targetEl?.closest(".file-submenu") !== null;

    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const items = inSubmenu
        ? Array.from(submenuRef.current?.querySelectorAll<HTMLElement>("button:not(:disabled)") ?? [])
        : Array.from(menuRef.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []).filter(
            (el) => el.closest(".file-submenu") === null,
          );
      if (items.length === 0) return;
      const currentIdx = targetEl ? items.indexOf(targetEl) : -1;
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const nextIdx =
        currentIdx < 0
          ? delta > 0
            ? 0
            : items.length - 1
          : (currentIdx + delta + items.length) % items.length;
      items[nextIdx]?.focus();
      return;
    }

    if (event.key === "ArrowRight") {
      const submenuKey = targetEl?.getAttribute("data-submenu") as SubmenuKey | null;
      if (submenuKey) {
        event.preventDefault();
        setActiveSubmenu(submenuKey);
        window.requestAnimationFrame(() => {
          const first = submenuRef.current?.querySelector<HTMLElement>("button:not(:disabled), select:not(:disabled)");
          first?.focus();
        });
      }
      return;
    }

    if (event.key === "ArrowLeft") {
      if (activeSubmenu !== null) {
        event.preventDefault();
        const prev = activeSubmenu;
        setActiveSubmenu(null);
        submenuTriggerRefs.current[prev]?.focus();
      }
      return;
    }

    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (activeSubmenu !== null) {
        const prev = activeSubmenu;
        setActiveSubmenu(null);
        submenuTriggerRefs.current[prev]?.focus();
      } else {
        onClose();
      }
    }
  };

  const lengthUnit = LENGTH_UNITS.find((unit) => unit === units);
  const settingsItems = activeSubmenu === "settings" ? getSettingsMenuItems(t) : [];
  const primarySettings = settingsItems.filter((item) => item.section === "primary");
  const advancedSettings = settingsItems.filter((item) => item.section === "advanced");
  const metaSettings = settingsItems.filter((item) => item.section === "meta");

  return (
    <div
      ref={menuRef}
      tabIndex={-1}
      className="file-backstage file-menu-dropdown"
      role="dialog"
      aria-label={t("workbench.backstage.fileMenu")}
      style={{ top: anchor.top, left: anchor.left }}
      onKeyDown={handleMenuKeyDown}
    >
      {renderActionCard("file.newPart", "cube")}
      {renderActionCard("file.newAssembly", "assembly")}
      {renderActionCard("file.openAicad", "fileMenu")}
      {renderActionCard("file.saveAicad", "save", true)}

      <div className="file-menu-sep" role="separator" />

      <div
        className="file-menu-submenu-wrap"
        onMouseEnter={() => setActiveSubmenu("import")}
      >
        <button
          ref={(el) => {
            submenuTriggerRefs.current.import = el;
          }}
          type="button"
          data-submenu="import"
          className={`file-menu-item has-submenu${activeSubmenu === "import" ? " is-open" : ""}`}
          aria-haspopup="menu"
          aria-expanded={activeSubmenu === "import"}
          onClick={() => openSubmenu("import")}
        >
          <span className="file-menu-item-icon"><CadIcon name="assetImport" size={14} /></span>
          <span className="file-menu-item-label">{t("workbench.backstage.import")}</span>
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "import" && (
          <div ref={submenuRef} className={`file-submenu${submenuFlipClass}`} role="menu" aria-label={t("workbench.backstage.import")}>
            {renderActionCard("file.importAsset", "assetImport", true, false)}
            {renderActionCard("file.loadSource", "code", false, false)}
            {renderActionCard("model.importProfileImage", "sketch", false, false)}
          </div>
        )}
      </div>

      <div
        className="file-menu-submenu-wrap"
        onMouseEnter={() => setActiveSubmenu("export")}
      >
        <button
          ref={(el) => {
            submenuTriggerRefs.current.export = el;
          }}
          type="button"
          data-submenu="export"
          className={`file-menu-item has-submenu${activeSubmenu === "export" ? " is-open" : ""}`}
          aria-haspopup="menu"
          aria-expanded={activeSubmenu === "export"}
          onClick={() => openSubmenu("export")}
        >
          <span className="file-menu-item-icon"><CadIcon name="export" size={14} /></span>
          <span className="file-menu-item-label">{t("workbench.backstage.export")}</span>
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "export" && (
          <div ref={submenuRef} className={`file-submenu${submenuFlipClass}`} role="menu" aria-label={t("workbench.backstage.export")}>
            {renderActionCard("export.step", "export", true, false)}
            {renderActionCard("export.drawing", "drawing2d", false, false)}
            {renderActionCard("export.dxf", "drawing2d", false, false)}
            {renderActionCard("export.3mf", "cube", false, false)}
            {renderActionCard("export.mesh", "code", false, false)}
            <div className="file-menu-sep" role="separator" />
            {renderActionCard("file.downloadSource", "code", false, false)}
            <div className="file-menu-sep" role="separator" />
            {renderActionCard("panel.openExport", "export", false, false)}
          </div>
        )}
      </div>

      <div className="file-menu-sep" role="separator" />

      <div
        className="file-menu-submenu-wrap"
        onMouseEnter={() => setActiveSubmenu("prepare")}
      >
        <button
          ref={(el) => {
            submenuTriggerRefs.current.prepare = el;
          }}
          type="button"
          data-submenu="prepare"
          className={`file-menu-item has-submenu${activeSubmenu === "prepare" ? " is-open" : ""}`}
          aria-haspopup="menu"
          aria-expanded={activeSubmenu === "prepare"}
          onClick={() => openSubmenu("prepare")}
        >
          <span className="file-menu-item-icon"><CadIcon name="properties" size={14} /></span>
          <span className="file-menu-item-label">{t("workbench.backstage.prepare")}</span>
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "prepare" && (
          <div ref={submenuRef} className={`file-submenu file-submenu-wide${submenuFlipClass}`} role="menu" aria-label={t("workbench.backstage.prepare")}>
            <div className="file-submenu-section">
              <div className="file-submenu-meta">
                <span>{t("workbench.backstage.lengthUnit")}</span>
                <strong className="tabular-nums">{lengthUnit ? t(`workbench.backstage.unit.${lengthUnit}`) : units}</strong>
              </div>
              <label className="file-submenu-field">
                <span>{t("workbench.backstage.partMaterial")}</span>
                <select
                  className="select-input"
                  value={selectedMaterial.id}
                  onChange={(event) => {
                    const found = MATERIAL_PRESETS.find((item) => item.id === event.target.value);
                    if (found) onSelectMaterial(found);
                  }}
                >
                  {MATERIAL_PRESETS.map((mat) => (
                    <option key={mat.id} value={mat.id}>
                      {t("workbench.backstage.materialOption", {
                        id: mat.id,
                        name: resolveMaterialDisplayName(mat, resolvedLocale),
                        density: formatNumber(mat.density_g_cm3),
                      })}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <div className="file-menu-sep" role="separator" />
            {renderActionCard("panel.openChecks", "shieldCheck", false, false)}
            {renderActionCard("panel.openProperties", "properties", false, false)}
          </div>
        )}
      </div>

      <div
        className="file-menu-submenu-wrap"
        onMouseEnter={() => setActiveSubmenu("settings")}
      >
        <button
          ref={(el) => {
            submenuTriggerRefs.current.settings = el;
          }}
          type="button"
          data-submenu="settings"
          className={`file-menu-item has-submenu${activeSubmenu === "settings" ? " is-open" : ""}`}
          aria-haspopup="menu"
          aria-expanded={activeSubmenu === "settings"}
          onClick={() => openSubmenu("settings")}
        >
          <span className="file-menu-item-icon"><CadIcon name="settings" size={14} /></span>
          <span className="file-menu-item-label">{t("workbench.backstage.settings")}</span>
          {hasUpdate && <span className="mini-badge is-ok">{t("workbench.backstage.updateAvailable")}</span>}
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "settings" && (
          <div ref={submenuRef} className={`file-submenu${submenuFlipClass}`} role="menu" aria-label={t("workbench.backstage.settingsMenu")}>
            {primarySettings.map(renderSettingsAction)}
            <div className="file-menu-sep" role="separator" />
            {liveAttachControl?.supported && (
              <button
                type="button"
                className="file-menu-item"
                disabled={!liveAttachControl.projectPath || liveAttachControl.busy}
                title={t(liveAttachControl.projectPath
                  ? "workbench.backstage.liveAttach.tooltip"
                  : "workbench.backstage.liveAttach.requiresProject")}
                onClick={() => void liveAttachControl.toggle()}
              >
                <span className="file-menu-item-icon"><CadIcon name="code" size={14} /></span>
                <span className="file-menu-item-label">
                  {t(liveAttachControl.attached
                    ? "workbench.backstage.liveAttach.disconnect"
                    : "workbench.backstage.liveAttach.connect")}
                </span>
              </button>
            )}
            {liveAttachControl?.supported && liveAttachControl.error && (
              <p className="file-menu-error" role="alert">
                {t("workbench.backstage.liveAttach.error", { error: localizeLiveAttachError(liveAttachControl.error, t) })}
              </p>
            )}
            {advancedSettings.map(renderSettingsAction)}
            <div className="file-menu-sep" role="separator" />
            {metaSettings.map(renderSettingsAction)}
          </div>
        )}
      </div>

      <div className="file-menu-sep" role="separator" />

      {renderActionCard("model.regenerate", "refresh")}
      {renderActionCard("file.resetDemo", "cube")}
    </div>
  );
}
