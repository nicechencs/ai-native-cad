import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import {
  isCommandEnabled,
  type CommandContext,
  type CommandDefinition,
} from "../../core/commands/commandRegistry.ts";
import { MATERIAL_PRESETS } from "../../data/demoWorkbenchState.ts";
import type { DesktopUpdaterController } from "../../hooks/useDesktopUpdater.ts";
import type { MaterialPreset } from "../../types/scene.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { SETTINGS_MENU_ITEMS, type LiveAttachControl } from "./SettingsModal.tsx";

export type BackstageSection = "document" | "export" | "prepare" | "settings";
type SubmenuKey = "import" | "export" | "prepare" | "settings";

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
  }, [open, activeSubmenu]);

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
    title: string,
    desc: string,
    icon: CadIconName,
    primary = false,
    clearSubmenu = true,
    badgeText?: string,
  ) => {
    const cmd = commandMap.get(commandId);
    const enabled = cmd ? isCommandEnabled(cmd, context) : true;
    const reason = cmd && !enabled ? cmd.disabledReason?.(context) : undefined;
    return (
      <button
        key={commandId}
        type="button"
        className={`file-menu-item${primary ? " is-primary" : ""}`}
        disabled={!enabled}
        title={reason ?? desc}
        onMouseEnter={clearSubmenu ? () => setActiveSubmenu(null) : undefined}
        onClick={() => runCmd(commandId)}
      >
        <span className="file-menu-item-icon">
          <CadIcon name={icon} size={14} />
        </span>
        <span className="file-menu-item-label">{title}</span>
        {badgeText ? <span className="mini-badge is-ok">{badgeText}</span> : null}
        {cmd?.shortcut ? <kbd className="file-menu-kbd">{cmd.shortcut}</kbd> : null}
      </button>
    );
  };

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

  const hasUpdate = updater?.state.status === "available";
  const primarySettings = SETTINGS_MENU_ITEMS.filter((item) => item.section === "primary");
  const advancedSettings = SETTINGS_MENU_ITEMS.filter((item) => item.section === "advanced");
  const metaSettings = SETTINGS_MENU_ITEMS.filter((item) => item.section === "meta");

  return (
    <div
      ref={menuRef}
      tabIndex={-1}
      className="file-backstage file-menu-dropdown"
      role="dialog"
      aria-label="文件菜单"
      style={{ top: anchor.top, left: anchor.left }}
      onKeyDown={handleMenuKeyDown}
    >
      {renderActionCard("file.newPart", "新建零件 (.aicad)", "创建新的单零件参数化工程文档（支持撤销）", "cube")}
      {renderActionCard("file.newAssembly", "新建装配体 (.aicad)", "创建新的多组件装配体工程并启用装配树（支持撤销）", "assembly")}
      {renderActionCard("file.openAicad", "打开项目 (.aicad)…", "打开 .aicad 工程容器（含零件/装配结构、历史步骤与分支）", "fileMenu")}
      {renderActionCard("file.saveAicad", "保存项目 (.aicad)", "将当前零件/装配体、历史记录和分支保存为 .aicad 工程文件", "save", true)}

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
          <span className="file-menu-item-label">导入文件</span>
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "import" && (
          <div ref={submenuRef} className={`file-submenu${submenuFlipClass}`} role="menu" aria-label="导入文件">
            {renderActionCard("file.importAsset", "导入 3D 模型…", "支持 STEP / IGES / BREP / STL / 3MF / OBJ / GLB", "assetImport", true, false)}
            {renderActionCard("file.loadSource", "导入建模脚本 (.kcl)…", "从本地导入 KCL 建模代码到当前工程（支持撤销）", "code", false, false)}
            {renderActionCard("model.importProfileImage", "导入 2D 截面图片…", "从 PNG / JPG / SVG 提取轮廓并拉伸生成 3D 零件", "sketch", false, false)}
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
          <span className="file-menu-item-label">导出文件</span>
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "export" && (
          <div ref={submenuRef} className={`file-submenu${submenuFlipClass}`} role="menu" aria-label="导出文件">
            {renderActionCard("export.step", "导出 3D 通用格式 (STEP)", "工业级精确实体格式，可导入各类 CAD 和加工软件", "export", true, false)}
            {renderActionCard("export.drawing", "导出 2D 工程图 (SVG)", "带尺寸标注与隐藏线消除的平面工程图纸", "drawing2d", false, false)}
            {renderActionCard("export.dxf", "导出切割轮廓 (DXF)", "适用于激光切割或数控铣削的 2D 轮廓文件", "drawing2d", false, false)}
            {renderActionCard("export.3mf", "导出 3D 打印模型 (3MF)", "包含尺寸单位的 3D 打印专用封装格式", "cube", false, false)}
            {renderActionCard("export.mesh", "导出轻量化网格 (JSON)", "用于网页预览或轻量几何分析的网格数据", "code", false, false)}
            <div className="file-menu-sep" role="separator" />
            {renderActionCard("file.downloadSource", "导出建模脚本 (.kcl)", "将当前工程的 KCL 文本投影导出为脚本文件", "code", false, false)}
            <div className="file-menu-sep" role="separator" />
            {renderActionCard("panel.openExport", "导出交付件弹窗…", "查看各格式导出状态与结果日志", "export", false, false)}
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
          <span className="file-menu-item-label">材料与检查</span>
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "prepare" && (
          <div ref={submenuRef} className={`file-submenu file-submenu-wide${submenuFlipClass}`} role="menu" aria-label="材料与检查">
            <div className="file-submenu-section">
              <div className="file-submenu-meta">
                <span>长度单位</span>
                <strong className="tabular-nums">{units}（毫米）</strong>
              </div>
              <label className="file-submenu-field">
                <span>零件材料</span>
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
                      {mat.id} — {mat.name}（{mat.density_g_cm3} g/cm³）
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <div className="file-menu-sep" role="separator" />
            {renderActionCard("panel.openChecks", "查看问题与设计规则", "检查模型是否闭合、尺寸是否在允许范围内", "shieldCheck", false, false)}
            {renderActionCard("panel.openProperties", "查看重量与尺寸参数", "打开右侧面板查看体积、重量估算和参数列表", "properties", false, false)}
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
          <span className="file-menu-item-label">设置</span>
          {hasUpdate && <span className="mini-badge is-ok">有更新</span>}
          <span className="file-menu-chevron"><CadIcon name="chevronRight" size={12} /></span>
        </button>
        {activeSubmenu === "settings" && (
          <div ref={submenuRef} className={`file-submenu${submenuFlipClass}`} role="menu" aria-label="设置菜单">
            {primarySettings.map((item) =>
              renderActionCard(item.commandId, item.label, item.description, item.icon, false, false),
            )}
            <div className="file-menu-sep" role="separator" />
            {liveAttachControl?.supported && (
              <button
                type="button"
                className="file-menu-item"
                disabled={!liveAttachControl.projectPath || liveAttachControl.busy}
                title={liveAttachControl.projectPath ? "让命令行或 AI 工具实时同步当前已保存的项目" : "请先打开或保存 .aicad 项目文件"}
                onClick={() => void liveAttachControl.toggle()}
              >
                <span className="file-menu-item-icon"><CadIcon name="code" size={14} /></span>
                <span className="file-menu-item-label">
                  {liveAttachControl.attached ? "断开本机工具连接" : "允许本机工具实时连接"}
                </span>
              </button>
            )}
            {liveAttachControl?.supported && liveAttachControl.error && (
              <p className="file-menu-error" role="alert">实时连接失败：{liveAttachControl.error}</p>
            )}
            {advancedSettings.map((item) =>
              renderActionCard(item.commandId, item.label, item.description, item.icon, false, false),
            )}
            <div className="file-menu-sep" role="separator" />
            {metaSettings.map((item) =>
              renderActionCard(
                item.commandId,
                item.label,
                item.description,
                item.icon,
                false,
                false,
                item.showUpdateBadge && hasUpdate ? "有更新" : undefined,
              ),
            )}
          </div>
        )}
      </div>

      <div className="file-menu-sep" role="separator" />

      {renderActionCard("model.regenerate", "重新生成并检查", "重新计算模型并更新质量检查结果", "refresh")}
      {renderActionCard("file.resetDemo", "恢复示例模型（法兰轴承座）", "重置为内置的示例机械零件（支持撤销）", "cube")}
    </div>
  );
}
