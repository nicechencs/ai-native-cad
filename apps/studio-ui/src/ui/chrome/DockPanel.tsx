import { useEffect, useRef, useState, type ReactNode } from "react";
import { WorkbenchTabs } from "../../components/WorkbenchTabs.tsx";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";

export interface DockTabItem<T extends string> {
  readonly id: T;
  readonly label: string;
  readonly icon: CadIconName;
  readonly badge?: string | number;
  readonly accent?: "ai" | "error";
}

export function ActivityBar<T extends string>({
  items,
  activeId,
  panelOpen,
  onSelect,
  side = "left",
  visualSide,
  ariaLabel = "工作区模块导航",
  secondaryItems,
  activeSecondaryId,
  secondaryOpen = false,
  onSelectSecondary,
  footerAction,
}: {
  readonly items: readonly DockTabItem<T>[];
  readonly activeId: T;
  readonly panelOpen: boolean;
  readonly onSelect: (id: T) => void;
  readonly side?: "left" | "right";
  readonly visualSide?: "left" | "right";
  readonly ariaLabel?: string;
  readonly secondaryItems?: readonly DockTabItem<string>[];
  readonly activeSecondaryId?: string;
  readonly secondaryOpen?: boolean;
  readonly onSelectSecondary?: (id: string) => void;
  readonly footerAction?: ReactNode;
}) {
  const effectiveSide = visualSide ?? side;
  return (
    <aside
      className={`studio-activitybar${effectiveSide === "right" ? " studio-right-rail" : ""}`}
      aria-label={ariaLabel}
    >
      <div className="activity-primary-group">
        {items.map((item) => {
          const active = panelOpen && activeId === item.id;
          return (
            <button
              key={item.id}
              type="button"
              className={`activity-btn${active ? " is-active" : ""}${item.accent === "ai" ? " is-ai" : ""}`}
              aria-pressed={active}
              title={item.label}
              onClick={() => onSelect(item.id)}
            >
              <CadIcon name={item.icon} size={17} />
              <span className="activity-label">{item.label}</span>
              {item.badge !== undefined && item.badge !== 0 && (
                <span className={`activity-badge${item.accent === "error" ? " is-error" : ""}`}>
                  {item.badge}
                </span>
              )}
            </button>
          );
        })}
      </div>

      {secondaryItems && secondaryItems.length > 0 && onSelectSecondary && (
        <>
          <div className="activity-rail-divider" role="separator" aria-orientation="horizontal" />
          <div className="activity-secondary-group" role="group" aria-label="AI 与属性检查">
            {secondaryItems.map((item) => {
              const active = secondaryOpen && activeSecondaryId === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`activity-btn${active ? " is-active" : ""}${item.accent === "ai" ? " is-ai" : ""}`}
                  aria-pressed={active}
                  title={item.label}
                  onClick={() => onSelectSecondary(item.id)}
                >
                  <CadIcon name={item.icon} size={17} />
                  <span className="activity-label">{item.label}</span>
                  {item.badge !== undefined && item.badge !== 0 && (
                    <span className={`activity-badge${item.accent === "error" ? " is-error" : ""}`}>
                      {item.badge}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </>
      )}

      {footerAction && <div className="activity-rail-footer">{footerAction}</div>}
    </aside>
  );
}

export function DockPanel<T extends string>({
  side,
  visualSide,
  open,
  pinned = true,
  onTogglePin,
  keepMounted = false,
  hideHeaderTabs,
  width,
  defaultWidth,
  tabs,
  activeTab,
  onSelectTab,
  onResize,
  onClose,
  extraHeaderActions,
  children,
}: {
  readonly side: "left" | "right";
  readonly visualSide?: "left" | "right";
  readonly open: boolean;
  readonly pinned?: boolean;
  readonly onTogglePin?: () => void;
  readonly keepMounted?: boolean;
  readonly hideHeaderTabs?: boolean;
  readonly width: number;
  readonly defaultWidth?: number;
  readonly tabs: readonly DockTabItem<T>[];
  readonly activeTab: T;
  readonly onSelectTab: (tab: T) => void;
  readonly onResize: (nextWidth: number) => void;
  readonly onClose: () => void;
  readonly extraHeaderActions?: ReactNode;
  readonly children: ReactNode;
}) {
  const dockRef = useRef<HTMLElement | null>(null);
  const dragStartRef = useRef<{ readonly x: number; readonly width: number } | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const [resizing, setResizing] = useState(false);
  const effectiveSide = visualSide ?? side;
  const resetWidth = defaultWidth ?? (side === "left" ? 280 : 340);
  const showTitleBar = hideHeaderTabs ?? true;

  useEffect(() => {
    if (!resizing) return;
    const prevUserSelect = document.body.style.userSelect;
    document.body.style.userSelect = "none";
    return () => {
      document.body.style.userSelect = prevUserSelect;
    };
  }, [resizing]);

  useEffect(() => {
    if (!open || pinned) return;
    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (dockRef.current?.contains(target)) return;
      const el = target instanceof Element ? target : target.parentElement;
      if (el?.closest(".studio-activitybar")) return;
      onCloseRef.current();
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onCloseRef.current();
      }
    };
    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, pinned]);

  if (!open && !keepMounted) return null;

  const handlePointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    dragStartRef.current = { x: event.clientX, width };
    setResizing(true);
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const handlePointerMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const start = dragStartRef.current;
    if (!start) return;
    const delta = effectiveSide === "left" ? event.clientX - start.x : start.x - event.clientX;
    onResize(start.width + delta);
  };

  const handlePointerUp = () => {
    if (!dragStartRef.current && !resizing) return;
    dragStartRef.current = null;
    setResizing(false);
  };

  const activeItem = tabs.find((t) => t.id === activeTab) ?? tabs[0];

  return (
    <aside
      ref={dockRef}
      className={`studio-dock studio-dock-${effectiveSide}${!pinned ? " is-floating" : ""}`}
      hidden={!open}
      style={{ width, display: open ? undefined : "none" }}
      aria-label={side === "left" ? "左侧停靠面板" : "AI 与属性停靠面板"}
    >
      <div className="dock-header">
        {showTitleBar ? (
          <div className="dock-title-bar">
            {activeItem && <CadIcon name={activeItem.icon} size={14} />}
            <span
              id={activeItem ? `${side}-tab-${activeItem.id}` : undefined}
              className="dock-title-text"
            >
              {activeItem?.label ?? (side === "left" ? "项目导航" : "AI 助手与属性")}
            </span>
            {activeItem?.badge !== undefined && activeItem.badge !== 0 && (
              <span className={`dock-tab-badge${activeItem.accent === "error" ? " is-error" : ""}`}>
                {activeItem.badge}
              </span>
            )}
          </div>
        ) : (
          <WorkbenchTabs
            prefix={side}
            label="AI 副驾与属性检查器"
            tabs={tabs}
            active={activeTab}
            onSelect={onSelectTab}
            className="dock-tabs"
            tabClassName={(tab, active) => `dock-tab${active ? " is-active" : ""}${tab.accent === "ai" ? " is-ai" : ""}`}
            renderTab={(tab) => (
              <>
                <CadIcon name={tab.icon} size={14} />
                <span>{tab.label}</span>
                {tab.badge !== undefined && tab.badge !== 0 && (
                  <span className={`dock-tab-badge${tab.accent === "error" ? " is-error" : ""}`}>
                    {tab.badge}
                  </span>
                )}
              </>
            )}
          />
        )}
        <div className="dock-header-actions">
          {extraHeaderActions}
          {onTogglePin && (
            <button
              type="button"
              className={`icon-ghost-btn${pinned ? " is-active" : ""}`}
              onClick={onTogglePin}
              title={pinned ? "取消钉选（切换为悬浮自动隐藏模式）" : "钉选到主工作区"}
              aria-label={pinned ? "取消钉选" : "钉选面板"}
              aria-pressed={pinned}
            >
              <CadIcon name={pinned ? "pin" : "pinOff"} size={13} />
            </button>
          )}
          <button
            type="button"
            className="icon-ghost-btn"
            onClick={onClose}
            title="收起面板"
            aria-label="收起面板"
          >
            <CadIcon name="close" size={14} />
          </button>
        </div>
      </div>

      <div className="dock-body">{children}</div>

      <div
        className={`dock-resizer dock-resizer-${effectiveSide}${resizing ? " is-resizing" : ""}`}
        role="separator"
        aria-orientation="vertical"
        aria-label="调整面板宽度"
        title="拖动调整宽度 · 双击重置默认宽度"
        onDoubleClick={() => onResize(resetWidth)}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerUp}
        onLostPointerCapture={handlePointerUp}
      />
    </aside>
  );
}
