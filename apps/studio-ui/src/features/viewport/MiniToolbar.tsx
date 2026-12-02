import { useLayoutEffect, useRef, useState } from "react";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import type { SelectionTarget } from "../../types/scene.ts";
import { CadIcon, type CadIconName } from "../../ui/icons/CadIcons.tsx";

export interface MiniToolbarProps {
  readonly target: SelectionTarget;
  readonly position: { readonly x: number; readonly y: number } | null;
  readonly selectedCount: number;
  readonly onExecute: (commandId: string) => void;
  readonly onDismiss: () => void;
}

interface MiniAction {
  readonly commandId: string;
  readonly label: string;
  readonly icon: CadIconName;
  readonly accent?: "ai";
}

/**
 * PTC Creo style cursor-adjacent Mini Toolbar.
 * Pops up right next to the clicked face or edge to eliminate mouse travel to the Ribbon.
 */
export function MiniToolbar({
  target,
  position,
  selectedCount,
  onExecute,
  onDismiss,
}: MiniToolbarProps) {
  const { t } = useI18n();
  const toolbarRef = useRef<HTMLDivElement>(null);
  const posX = position?.x ?? 12;
  const fallbackMaxX = typeof window !== "undefined" ? Math.max(12, window.innerWidth - 420) : posX;
  const initialX = Math.max(12, Math.min(posX, fallbackMaxX));
  const [clampedX, setClampedX] = useState(initialX);

  useLayoutEffect(() => {
    if (!target || !position) return;
    const el = toolbarRef.current;
    if (!el) {
      setClampedX(initialX);
      return;
    }
    const containerWidth = el.offsetParent instanceof HTMLElement
      ? el.offsetParent.clientWidth
      : typeof window !== "undefined"
        ? window.innerWidth
        : 0;
    if (containerWidth <= 0) {
      setClampedX(initialX);
      return;
    }
    const maxLeft = Math.max(12, containerWidth - el.offsetWidth - 12);
    setClampedX(Math.max(12, Math.min(position.x, maxLeft)));
  }, [initialX, position, selectedCount, target]);

  if (!target || !position) return null;

  const actions: readonly MiniAction[] = target.kind === "face"
    ? [
        { commandId: "model.sketch", label: t("drawing.viewport.mini.sketch"), icon: "sketch" },
        { commandId: "model.throughHole", label: t("drawing.viewport.mini.hole"), icon: "throughHole" },
        { commandId: "model.directEdit", label: t("drawing.viewport.mini.offsetFace"), icon: "directEdit" },
        { commandId: "view.normalTo", label: t("drawing.viewport.mini.normalTo"), icon: "normalTo" },
        { commandId: "display.hideSelected", label: t("drawing.viewport.mini.hide"), icon: "eyeOff" },
        { commandId: "ai.inlinePrompt", label: t("drawing.viewport.mini.aiEdit"), icon: "sparkles", accent: "ai" },
      ]
    : [
        { commandId: "model.filletEdges", label: t("drawing.viewport.mini.fillet"), icon: "fillet" },
        { commandId: "model.chamferEdges", label: t("drawing.viewport.mini.chamfer"), icon: "chamfer" },
        { commandId: "inspect.measureCircle", label: t("drawing.viewport.mini.measure"), icon: "measureCircle" },
        { commandId: "source.focusSelection", label: t("drawing.viewport.mini.source"), icon: "code" },
        { commandId: "ai.inlinePrompt", label: t("drawing.viewport.mini.aiEdit"), icon: "sparkles", accent: "ai" },
      ];

  const clampedY = Math.max(54, position.y - 44);

  return (
    <div
      ref={toolbarRef}
      className="viewport-mini-toolbar"
      role="toolbar"
      aria-label={t("drawing.viewport.mini.region")}
      style={{ left: clampedX, top: clampedY }}
      onPointerDown={(event) => event.stopPropagation()}
    >
      <span className="mini-tb-badge">
        {t(`drawing.viewport.filter.${target.kind}.shortLabel`)}
        {selectedCount > 1 ? ` ×${selectedCount}` : ""}
      </span>
      {actions.map((action) => (
        <button
          key={action.commandId}
          type="button"
          className={`mini-tb-btn${action.accent === "ai" ? " is-ai" : ""}`}
          title={action.label}
          onClick={() => {
            onDismiss();
            onExecute(action.commandId);
          }}
        >
          <CadIcon name={action.icon} size={13} />
          <span>{action.label}</span>
        </button>
      ))}
    </div>
  );
}
