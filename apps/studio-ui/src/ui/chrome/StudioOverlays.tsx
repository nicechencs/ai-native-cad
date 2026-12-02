import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useModalFocusTrap, type UseModalFocusTrapOptions } from "../../hooks/useModalFocusTrap.ts";
import { handleConfirmBackdropMouseDown } from "./confirmDialogPolicy.ts";
import { recordConfirmObserve } from "./confirmDialogObserve.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import type { CommandDefinition } from "../../core/commands/commandRegistry.ts";
import { NAVIGATION_PRESETS, RADIAL_MENU_SLOTS, type RadialMenuSlot } from "../../core/viewport/navigationPreset.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";
import { getLocalizedCommandLineSuggestions, getNavigationPresetMessageId } from "./CommandStatusBar.tsx";

export { getNavigationPresetMessageId };

export interface StudioModalFocusOptions extends UseModalFocusTrapOptions {
  readonly onEscape?: () => void;
}

interface ActiveStudioModal {
  readonly dialog: HTMLElement;
  readonly onEscape: () => (() => void) | undefined;
  launcher: HTMLElement | null;
}

const modalStack: ActiveStudioModal[] = [];
const capture = { capture: true };

function handleModalEscape(event: KeyboardEvent) {
  if (event.key !== "Escape" || event.defaultPrevented) return;
  const close = modalStack.at(-1)?.onEscape();
  if (!close) return;
  event.preventDefault();
  // Stop later window capture listeners as well as viewport bubble listeners.
  event.stopImmediatePropagation();
  close();
}

/** Route Escape to the latest modal and let only that modal's existing Tab trap run. */
export function useStudioModalFocus(options: StudioModalFocusOptions) {
  const { open, dialogRef, initialFocusRef, resolveFallbackFocus, onEscape } = options;
  const escape = useRef(onEscape);
  escape.current = onEscape;
  const topDialogRef = useMemo(() => ({
    get current() {
      const top = modalStack.at(-1);
      return top?.dialog === dialogRef.current ? top.dialog : null;
    },
  }), [dialogRef]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!open || !dialog || typeof window === "undefined") return;
    const doc = dialog.ownerDocument;
    const active = doc.activeElement;
    const entry: ActiveStudioModal = {
      dialog,
      onEscape: () => escape.current,
      launcher: active instanceof HTMLElement && active !== doc.body && active !== doc.documentElement ? active : null,
    };
    if (modalStack.length === 0) window.addEventListener("keydown", handleModalEscape, capture);
    modalStack.push(entry);

    return () => {
      const index = modalStack.indexOf(entry);
      const above = modalStack[index + 1];
      modalStack.splice(index, 1);
      if (above && dialog.contains(above.launcher)) above.launcher = entry.launcher;
      const top = modalStack.at(-1);
      if (!top) window.removeEventListener("keydown", handleModalEscape, capture);
      const launcher = entry.launcher;
      if (!above) {
        if (launcher?.isConnected && (!top || top.dialog.contains(launcher))) launcher.focus();
        else top?.dialog.focus();
      }
      if (top) {
        // The base trap can restore focus during the same close commit. Keep it in
        // the surviving dialog even if the closed modal was lower in the stack.
        queueMicrotask(() => {
          if (modalStack.at(-1) === top && !top.dialog.contains(doc.activeElement)) top.dialog.focus();
        });
      }
    };
  }, [dialogRef, open]);

  useModalFocusTrap({ open, dialogRef: topDialogRef, initialFocusRef, resolveFallbackFocus });
}

export interface ContextMenuItem {
  readonly id: string;
  readonly label: string;
  readonly icon?: CadIconName;
  readonly shortcut?: string;
  readonly disabled?: boolean;
  readonly danger?: boolean;
  readonly separatorBefore?: boolean;
  readonly onSelect: () => void;
}

export function ContextMenu({
  position,
  title,
  items,
  onClose,
}: {
  readonly position: { readonly x: number; readonly y: number } | null;
  readonly title?: string;
  readonly items: readonly ContextMenuItem[];
  readonly onClose: () => void;
}) {
  const menuRef = useRef<HTMLDivElement | null>(null);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const itemsRef = useRef(items);
  itemsRef.current = items;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const [activeIndex, setActiveIndex] = useState(-1);
  const activeIndexRef = useRef(activeIndex);
  activeIndexRef.current = activeIndex;

  const [coords, setCoords] = useState<{ readonly left: number; readonly top: number }>({
    left: position?.x ?? 8,
    top: position?.y ?? 8,
  });

  useEffect(() => {
    if (!position) {
      setActiveIndex(-1);
      return;
    }
    const firstEnabled = itemsRef.current.findIndex((item) => !item.disabled);
    setActiveIndex(firstEnabled);
  }, [position]);

  useLayoutEffect(() => {
    if (!position) return;
    const margin = 8;
    const bottomReserve = 36;
    const rect = menuRef.current?.getBoundingClientRect();
    const menuWidth = rect && rect.width > 0 ? rect.width : 230;
    const menuHeight = rect && rect.height > 0 ? rect.height : 280;
    const viewportWidth = typeof window !== "undefined" ? window.innerWidth : 1280;
    const viewportHeight = typeof window !== "undefined" ? window.innerHeight : 800;

    const maxLeft = Math.max(margin, viewportWidth - menuWidth - margin);
    const maxTop = Math.max(margin, viewportHeight - menuHeight - bottomReserve);
    setCoords({
      left: Math.min(Math.max(margin, position.x), maxLeft),
      top: Math.min(Math.max(margin, position.y), maxTop),
    });
  }, [position, items.length, title]);

  useEffect(() => {
    if (!position) return;

    const findAdjacentEnabled = (fromIndex: number, step: 1 | -1): number => {
      const list = itemsRef.current;
      if (list.length === 0) return -1;
      for (let offset = 1; offset <= list.length; offset += 1) {
        const candidate = (fromIndex + step * offset + list.length) % list.length;
        if (!list[candidate]?.disabled) return candidate;
      }
      return -1;
    };

    const handlePointerDown = () => onCloseRef.current();
    const handleKeyDown = (event: KeyboardEvent) => {
      const list = itemsRef.current;
      if (event.key === "Escape") {
        event.preventDefault();
        onCloseRef.current();
        return;
      }
      if (event.key === "ArrowDown") {
        event.preventDefault();
        const start = activeIndexRef.current < 0 ? -1 : activeIndexRef.current;
        const next = findAdjacentEnabled(start, 1);
        if (next >= 0) {
          setActiveIndex(next);
          itemRefs.current[next]?.focus();
        }
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        const start = activeIndexRef.current < 0 ? 0 : activeIndexRef.current;
        const prev = findAdjacentEnabled(start, -1);
        if (prev >= 0) {
          setActiveIndex(prev);
          itemRefs.current[prev]?.focus();
        }
        return;
      }
      if (event.key === "Home") {
        event.preventDefault();
        const first = list.findIndex((item) => !item.disabled);
        if (first >= 0) {
          setActiveIndex(first);
          itemRefs.current[first]?.focus();
        }
        return;
      }
      if (event.key === "End") {
        event.preventDefault();
        for (let i = list.length - 1; i >= 0; i -= 1) {
          if (!list[i]?.disabled) {
            setActiveIndex(i);
            itemRefs.current[i]?.focus();
            break;
          }
        }
        return;
      }
      if (event.key === "Enter") {
        const current = activeIndexRef.current >= 0 ? list[activeIndexRef.current] : undefined;
        if (current && !current.disabled) {
          event.preventDefault();
          onCloseRef.current();
          current.onSelect();
        }
      }
    };

    window.addEventListener("pointerdown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [position]);

  if (!position) return null;

  return (
    <div
      ref={menuRef}
      className="studio-context-menu"
      role="menu"
      style={{ left: coords.left, top: coords.top, maxHeight: "calc(100vh - 44px)", overflowY: "auto" }}
      onPointerDown={(event) => event.stopPropagation()}
    >
      {title && <div className="context-menu-title">{title}</div>}
      {items.map((item, index) => (
        <div key={item.id}>
          {item.separatorBefore && <div className="dropdown-separator" role="separator" />}
          <button
            ref={(el) => {
              itemRefs.current[index] = el;
            }}
            type="button"
            role="menuitem"
            disabled={item.disabled}
            tabIndex={index === activeIndex ? 0 : -1}
            className={`dropdown-item${item.danger ? " is-danger" : ""}${index === activeIndex ? " is-active" : ""}`}
            onMouseEnter={() => {
              if (!item.disabled) setActiveIndex(index);
            }}
            onFocus={() => {
              if (!item.disabled) setActiveIndex(index);
            }}
            onClick={() => {
              onClose();
              item.onSelect();
            }}
          >
            <span className="dropdown-item-check">
              {item.icon && <CadIcon name={item.icon} size={14} />}
            </span>
            <span className="dropdown-item-label">{item.label}</span>
            {item.shortcut && <kbd className="shortcut-kbd">{item.shortcut}</kbd>}
          </button>
        </div>
      ))}
    </div>
  );
}

export function ConfirmDialog({
  open,
  title,
  description,
  confirmLabel,
  cancelLabel,
  onConfirm,
  onCancel,
}: {
  readonly open: boolean;
  readonly title: string;
  readonly description: string;
  readonly confirmLabel?: string;
  readonly cancelLabel?: string;
  readonly onConfirm: () => void;
  readonly onCancel: () => void;
}) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement>(null);
  const openedAtRef = useRef(0);
  const titleRef = useRef(title);
  titleRef.current = title;

  const recordEventTime = () =>
    typeof performance !== "undefined" ? performance.now() : Date.now();

  useEffect(() => {
    if (!open) return;
    const openedAt = typeof performance !== "undefined" ? performance.now() : Date.now();
    openedAtRef.current = openedAt;
    recordConfirmObserve({
      kind: "confirm_opened",
      title: titleRef.current,
      performanceNowMs: openedAt,
      openedAtMs: openedAt,
    });
  }, [open]);

  const handleCancelClick = () => {
    const now = recordEventTime();
    recordConfirmObserve({
      kind: "confirm_cancelled",
      title,
      performanceNowMs: now,
      openedAtMs: openedAtRef.current,
    });
    onCancel();
  };

  const handleConfirmClick = () => {
    const now = recordEventTime();
    recordConfirmObserve({
      kind: "confirm_confirmed",
      title,
      performanceNowMs: now,
      openedAtMs: openedAtRef.current,
    });
    onConfirm();
  };

  useStudioModalFocus({ open, dialogRef, onEscape: handleCancelClick });

  if (!open) return null;
  if (typeof document === "undefined") return null;

  return createPortal(
    <div
      ref={dialogRef}
      tabIndex={-1}
      className="modal-backdrop confirm-dialog-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={title}
      onMouseDown={(event) => {
        const now = recordEventTime();
        const action = handleConfirmBackdropMouseDown({
          openedAtMs: openedAtRef.current,
          eventTimeMs: now,
          target: event.target,
          currentTarget: event.currentTarget,
        });
        recordConfirmObserve({
          kind: "confirm_backdrop_mousedown",
          title,
          performanceNowMs: now,
          openedAtMs: openedAtRef.current,
          action,
        });
        if (action === "cancel") {
          onCancel();
        }
      }}
    >
      <div className="confirm-dialog">
        <div className="modal-header">
          <strong>{title}</strong>
          <button type="button" className="icon-ghost-btn" onClick={handleCancelClick} aria-label={t("common.close")}>
            <CadIcon name="close" size={14} />
          </button>
        </div>
        <p className="confirm-description">{description}</p>
        <div className="confirm-actions">
          <button type="button" className="studio-btn" onClick={handleCancelClick}>
            {cancelLabel ?? t("common.cancel")}
          </button>
          <button type="button" className="studio-btn studio-btn-primary" onClick={handleConfirmClick}>
            {confirmLabel ?? t("workbench.confirm.confirm")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

export function ShortcutsModal({
  open,
  commands,
  radialMenuSlots = RADIAL_MENU_SLOTS,
  onClose,
}: {
  readonly open: boolean;
  readonly commands: readonly CommandDefinition[];
  readonly radialMenuSlots?: readonly RadialMenuSlot[];
  readonly onClose: () => void;
}) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement>(null);
  useStudioModalFocus({ open, dialogRef, onEscape: onClose });

  if (!open) return null;

  const withShortcuts = commands.filter((cmd) => cmd.shortcut);

  return (
    <div
      ref={dialogRef}
      tabIndex={-1}
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("workbench.shortcuts.title")}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="shortcuts-modal">
        <div className="modal-header">
          <div className="modal-header-title">
            <CadIcon name="keyboard" size={16} />
            <strong>{t("workbench.shortcuts.title")}</strong>
          </div>
          <button type="button" className="icon-ghost-btn" onClick={onClose} aria-label={t("common.close")}>
            <CadIcon name="close" size={15} />
          </button>
        </div>
        <div className="shortcuts-grid">
          <section className="shortcuts-section">
            <h4>{t("workbench.shortcuts.mouse")}</h4>
            <div className="shortcuts-list">
              {NAVIGATION_PRESETS.map((preset) => {
                const key = `workbench.navigation.preset.${getNavigationPresetMessageId(preset.id)}`;
                const label = t(`${key}.label`);
                return (
                  <div key={preset.id} className="shortcut-row shortcut-row-stacked">
                    <strong>{preset.id === "nx-creo" ? t("workbench.shortcuts.defaultPreset", { label }) : label}</strong>
                    <span className="shortcut-desc">
                      {t("workbench.shortcuts.gestures", {
                        orbit: t(`${key}.orbit`), pan: t(`${key}.pan`), zoom: t(`${key}.zoom`), confirm: t(`${key}.confirm`),
                      })}
                    </span>
                  </div>
                );
              })}
              <div className="shortcut-row shortcut-row-stacked">
                <strong>{t("workbench.shortcuts.radial")}</strong>
                <span className="shortcut-desc">
                  {radialMenuSlots.map((slot) => {
                    const isDefault = RADIAL_MENU_SLOTS.some((item) =>
                      item.direction === slot.direction && item.commandId === slot.commandId,
                    );
                    const label = isDefault ? t(`workbench.navigation.radial.${slot.direction}`) : slot.label;
                    return t("workbench.shortcuts.radialSlot", { direction: slot.direction, label });
                  }).join(" · ")}
                </span>
              </div>
            </div>
            <h4 style={{ marginTop: 14 }}>{t("workbench.shortcuts.commandLine")}</h4>
            <div className="shortcuts-list">
              {getLocalizedCommandLineSuggestions(t).map((item) => (
                <div key={item.syntax} className="shortcut-row">
                  <code>{item.syntax}</code>
                  <span className="shortcut-desc">{item.description}</span>
                </div>
              ))}
            </div>
          </section>
          <section className="shortcuts-section">
            <h4>{t("workbench.shortcuts.keyboard")}</h4>
            <div className="shortcuts-list">
              {withShortcuts.map((cmd) => (
                <div key={cmd.id} className="shortcut-row">
                  <span>{cmd.title}</span>
                  <kbd className="shortcut-kbd">{cmd.shortcut}</kbd>
                </div>
              ))}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
