import { useEffect, useRef, type RefObject } from "react";

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  "[tabindex]:not([tabindex='-1'])",
].join(", ");

function isElementVisible(el: HTMLElement): boolean {
  if (el.getAttribute("aria-hidden") === "true") return false;
  if (el.offsetParent !== null) return true;
  return el.getClientRects().length > 0;
}

function listFocusableDescendants(container: HTMLElement): HTMLElement[] {
  const nodes = container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR);
  const visible: HTMLElement[] = [];
  for (const node of nodes) {
    if (node.tabIndex < 0) continue;
    if (isElementVisible(node)) visible.push(node);
  }
  return visible;
}

export interface UseModalFocusTrapOptions {
  readonly open: boolean;
  readonly dialogRef: RefObject<HTMLElement | null>;
  readonly initialFocusRef?: RefObject<HTMLElement | null>;
  readonly resolveFallbackFocus?: () => HTMLElement | null;
}

/**
 * Traps Tab/Shift+Tab navigation inside an active modal dialog and restores focus
 * to the launcher element (or a DOM fallback if the launcher unmounted) on close.
 */
export function useModalFocusTrap({
  open,
  dialogRef,
  initialFocusRef,
  resolveFallbackFocus,
}: UseModalFocusTrapOptions): void {
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const wasOpenRef = useRef(false);
  const fallbackRef = useRef(resolveFallbackFocus);
  fallbackRef.current = resolveFallbackFocus;

  useEffect(() => {
    if (typeof document === "undefined" || typeof window === "undefined") return;

    if (open) {
      if (!wasOpenRef.current) {
        const active = document.activeElement;
        previousFocusRef.current =
          active instanceof HTMLElement && active !== document.body && active !== document.documentElement
            ? active
            : null;
      }
      wasOpenRef.current = true;

      const raf = window.requestAnimationFrame(() => {
        const dialog = dialogRef.current;
        if (!dialog) return;
        const preferred = initialFocusRef?.current;
        if (preferred && isElementVisible(preferred)) {
          preferred.focus();
          return;
        }
        const focusables = listFocusableDescendants(dialog);
        if (focusables.length > 0) {
          focusables[0].focus();
          return;
        }
        dialog.focus();
      });

      const handleKeyDown = (event: KeyboardEvent) => {
        if (event.key !== "Tab") return;
        const dialog = dialogRef.current;
        if (!dialog) return;
        const focusables = listFocusableDescendants(dialog);
        event.preventDefault();
        event.stopPropagation();
        if (focusables.length === 0) {
          dialog.focus();
          return;
        }
        const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        const currentIndex = active ? focusables.indexOf(active) : -1;
        if (event.shiftKey) {
          const targetIndex = currentIndex <= 0 ? focusables.length - 1 : currentIndex - 1;
          focusables[targetIndex].focus();
        } else {
          const targetIndex = currentIndex < 0 || currentIndex >= focusables.length - 1 ? 0 : currentIndex + 1;
          focusables[targetIndex].focus();
        }
      };

      window.addEventListener("keydown", handleKeyDown, { capture: true });
      return () => {
        window.cancelAnimationFrame(raf);
        window.removeEventListener("keydown", handleKeyDown, { capture: true });
      };
    }

    if (wasOpenRef.current) {
      wasOpenRef.current = false;
      const previous = previousFocusRef.current;
      previousFocusRef.current = null;
      const target =
        previous &&
        previous !== document.body &&
        previous !== document.documentElement &&
        previous.isConnected &&
        isElementVisible(previous)
          ? previous
          : fallbackRef.current?.() ?? null;
      if (target && target.isConnected) {
        target.focus();
      }
    }
    return undefined;
  }, [dialogRef, initialFocusRef, open]);
}
