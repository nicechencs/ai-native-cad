/**
 * Industrial 3D CAD navigation presets, Selection Intent rules, box-selection
 * semantics, and 8-way NX-style Radial Menu gesture geometry.
 */

import { translateStudio } from "../i18n/catalog.ts";
import { normalizeCommandCategoryId } from "../commands/commandRegistry.ts";

type NavigationLocale = NonNullable<Parameters<typeof translateStudio>[2]>;

export type NavigationPresetId = "nx-creo" | "solidworks" | "web-trackpad";

export interface NavigationPresetMeta {
  readonly id: NavigationPresetId;
  readonly label: string;
  readonly shortLabel: string;
  readonly description: string;
  readonly orbitHint: string;
  readonly panHint: string;
  readonly zoomHint: string;
  readonly selectHint: string;
  readonly confirmHint: string;
  readonly idleHint: string;
}

export function getNavigationPresets(locale?: NavigationLocale): readonly NavigationPresetMeta[] {
  return [
    {
      id: "nx-creo",
      label: translateStudio("drawing.viewport.navigation.nxCreo.label", undefined, locale),
      shortLabel: translateStudio("drawing.viewport.navigation.nxCreo.shortLabel", undefined, locale),
      description: translateStudio("drawing.viewport.navigation.nxCreo.description", undefined, locale),
      orbitHint: translateStudio("drawing.viewport.navigation.middleOrbit", undefined, locale),
      panHint: translateStudio("drawing.viewport.navigation.nxCreo.panHint", undefined, locale),
      zoomHint: translateStudio("drawing.viewport.navigation.wheelZoom", undefined, locale),
      selectHint: translateStudio("drawing.viewport.navigation.leftSelect", undefined, locale),
      confirmHint: translateStudio("drawing.viewport.navigation.nxCreo.confirmHint", undefined, locale),
      idleHint: translateStudio("drawing.viewport.navigation.mouseIdle", undefined, locale),
    },
    {
      id: "solidworks",
      label: translateStudio("drawing.viewport.navigation.solidworks.label", undefined, locale),
      shortLabel: translateStudio("drawing.viewport.navigation.solidworks.shortLabel", undefined, locale),
      description: translateStudio("drawing.viewport.navigation.solidworks.description", undefined, locale),
      orbitHint: translateStudio("drawing.viewport.navigation.middleOrbit", undefined, locale),
      panHint: translateStudio("drawing.viewport.navigation.solidworks.panHint", undefined, locale),
      zoomHint: translateStudio("drawing.viewport.navigation.wheelZoom", undefined, locale),
      selectHint: translateStudio("drawing.viewport.navigation.leftSelect", undefined, locale),
      confirmHint: translateStudio("drawing.viewport.navigation.confirmButton", undefined, locale),
      idleHint: translateStudio("drawing.viewport.navigation.mouseIdle", undefined, locale),
    },
    {
      id: "web-trackpad",
      label: translateStudio("drawing.viewport.navigation.webTrackpad.label", undefined, locale),
      shortLabel: translateStudio("drawing.viewport.navigation.webTrackpad.shortLabel", undefined, locale),
      description: translateStudio("drawing.viewport.navigation.webTrackpad.description", undefined, locale),
      orbitHint: translateStudio("drawing.viewport.navigation.webTrackpad.orbitHint", undefined, locale),
      panHint: translateStudio("drawing.viewport.navigation.webTrackpad.panHint", undefined, locale),
      zoomHint: translateStudio("drawing.viewport.navigation.webTrackpad.zoomHint", undefined, locale),
      selectHint: translateStudio("drawing.viewport.navigation.webTrackpad.selectHint", undefined, locale),
      confirmHint: translateStudio("drawing.viewport.navigation.confirmButton", undefined, locale),
      idleHint: translateStudio("drawing.viewport.navigation.webTrackpad.idleHint", undefined, locale),
    },
  ];
}

export const NAVIGATION_PRESETS = getNavigationPresets();

export function getNavigationPresetMeta(
  id: NavigationPresetId,
  locale?: NavigationLocale,
): NavigationPresetMeta {
  const presets = getNavigationPresets(locale);
  return presets.find((item) => item.id === id) ?? presets[0];
}

export type PointerDragAction = "orbit" | "pan" | "zoom" | "box-select" | "radial-gesture" | "none";

export interface PointerDownInput {
  readonly button: number;
  readonly buttons?: number;
  readonly shiftKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
}

/**
 * Determine which viewport gesture starts on pointer down for the active navigation preset.
 * Note: left-click without moving beyond drag threshold always resolves to geometry pick.
 */
export function resolvePointerDragAction(
  preset: NavigationPresetId,
  input: PointerDownInput,
): PointerDragAction {
  const { button, buttons = 0, shiftKey, ctrlKey, altKey } = input;

  if (button === 2) {
    // NX chord pan: holding RMB then pressing MMB is handled when button === 1;
    // pressing RMB alone can evolve into an 8-way radial gesture if dragged past threshold.
    return "radial-gesture";
  }

  if (preset === "nx-creo") {
    if (button === 1) {
      const rmbHeld = (buttons & 2) !== 0;
      if (shiftKey || rmbHeld) return "pan";
      if (ctrlKey) return "zoom";
      return "orbit";
    }
    if (button === 0) {
      return "box-select";
    }
    return "none";
  }

  if (preset === "solidworks") {
    if (button === 1) {
      if (ctrlKey) return "pan";
      if (shiftKey) return "zoom";
      return "orbit";
    }
    if (button === 0) {
      return "box-select";
    }
    return "none";
  }

  // web-trackpad
  if (button === 1) return "pan";
  if (button === 0) {
    if (shiftKey) return "pan";
    if (altKey) return "box-select";
    return "orbit";
  }
  return "none";
}

export type BoxSelectMode = "window" | "crossing";

/**
 * Industry-standard CAD box selection convention:
 * - Dragging left -> right = "window" (blue solid, entity must be fully inside)
 * - Dragging right -> left = "crossing" (green dashed, any intersecting entity is selected)
 */
export function resolveBoxSelectMode(startX: number, endX: number): BoxSelectMode {
  return endX >= startX ? "window" : "crossing";
}

/** NX Selection Intent rules controlling how a single click expands geometry selection. */
export type SelectionIntentRule = "single" | "tangent" | "feature" | "loop";

export interface SelectionIntentMeta {
  readonly id: SelectionIntentRule;
  readonly label: string;
  readonly shortLabel: string;
  readonly description: string;
}

export function getSelectionIntentOptions(locale?: NavigationLocale): readonly SelectionIntentMeta[] {
  return [
    {
      id: "single",
      label: translateStudio("drawing.viewport.intent.single.label", undefined, locale),
      shortLabel: translateStudio("drawing.viewport.intent.single.shortLabel", undefined, locale),
      description: translateStudio("drawing.viewport.intent.single.description", undefined, locale),
    },
    {
      id: "tangent",
      label: translateStudio("drawing.viewport.intent.tangent.label", undefined, locale),
      shortLabel: translateStudio("drawing.viewport.intent.tangent.shortLabel", undefined, locale),
      description: translateStudio("drawing.viewport.intent.tangent.description", undefined, locale),
    },
    {
      id: "feature",
      label: translateStudio("drawing.viewport.intent.feature.label", undefined, locale),
      shortLabel: translateStudio("drawing.viewport.intent.feature.shortLabel", undefined, locale),
      description: translateStudio("drawing.viewport.intent.feature.description", undefined, locale),
    },
    {
      id: "loop",
      label: translateStudio("drawing.viewport.intent.loop.label", undefined, locale),
      shortLabel: translateStudio("drawing.viewport.intent.loop.shortLabel", undefined, locale),
      description: translateStudio("drawing.viewport.intent.loop.description", undefined, locale),
    },
  ];
}

export const SELECTION_INTENT_OPTIONS = getSelectionIntentOptions();

export type RadialDirection = "N" | "NE" | "E" | "SE" | "S" | "SW" | "W" | "NW";

export interface RadialMenuSlot {
  readonly direction: RadialDirection;
  readonly angleDeg: number;
  readonly commandId: string;
  readonly label: string;
  readonly icon: string;
  readonly accent?: "ai";
}

/** 8-way NX-style radial gesture menu slots (clockwise from North = -90 deg). */
export function getRadialMenuSlots(locale?: NavigationLocale): readonly RadialMenuSlot[] {
  return [
    {
      direction: "N",
      angleDeg: -90,
      commandId: "view.fit",
      label: translateStudio("drawing.viewport.radial.fit", undefined, locale),
      icon: "fitView",
    },
    {
      direction: "NE",
      angleDeg: -45,
      commandId: "view.preset.iso",
      label: translateStudio("drawing.viewport.preset.iso.shortLabel", undefined, locale),
      icon: "viewIso",
    },
    {
      direction: "E",
      angleDeg: 0,
      commandId: "display.cycleStyle",
      label: translateStudio("drawing.viewport.radial.cycleStyle", undefined, locale),
      icon: "translucent",
    },
    {
      direction: "SE",
      angleDeg: 45,
      commandId: "display.isolate",
      label: translateStudio("drawing.viewport.radial.isolate", undefined, locale),
      icon: "isolate",
    },
    {
      direction: "S",
      angleDeg: 90,
      commandId: "view.toggleSectionCut",
      label: translateStudio("drawing.viewport.radial.section", undefined, locale),
      icon: "sectionCut",
    },
    {
      direction: "SW",
      angleDeg: 135,
      commandId: "ai.inlinePrompt",
      label: translateStudio("drawing.viewport.radial.aiSelection", undefined, locale),
      icon: "sparkles",
      accent: "ai",
    },
    {
      direction: "W",
      angleDeg: 180,
      commandId: "view.normalTo",
      label: translateStudio("drawing.viewport.radial.normalTo", undefined, locale),
      icon: "normalTo",
    },
    {
      direction: "NW",
      angleDeg: -135,
      commandId: "display.hideSelected",
      label: translateStudio("drawing.viewport.radial.hide", undefined, locale),
      icon: "eyeOff",
    },
  ];
}

export const RADIAL_MENU_SLOTS = getRadialMenuSlots();

export type RadialMenuOverrides = Readonly<Partial<Record<RadialDirection, string>>>;

export interface RadialMenuCommand {
  readonly id: string;
  readonly title: string;
  readonly icon?: string;
  readonly category?: string;
}

export function normalizeRadialMenuOverrides(raw: unknown): RadialMenuOverrides {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const values = raw as Record<string, unknown>;
  const overrides: Partial<Record<RadialDirection, string>> = {};
  for (const { direction, commandId } of RADIAL_MENU_SLOTS) {
    const value = values[direction];
    if (typeof value !== "string") continue;
    const id = value.trim();
    if (id !== commandId && /^[a-z][\w.-]{0,127}$/i.test(id)) overrides[direction] = id;
  }
  return overrides;
}

export function resolveRadialMenuSlots(
  overrides: RadialMenuOverrides,
  commands: readonly RadialMenuCommand[],
  locale?: NavigationLocale,
): readonly RadialMenuSlot[] {
  const slots = getRadialMenuSlots(locale);
  const normalized = normalizeRadialMenuOverrides(overrides);
  if (!Object.keys(normalized).length) return slots;
  const commandsById = new Map(commands.map((command) => [command.id, command]));
  return slots.map((slot) => {
    const id = normalized[slot.direction];
    if (!id || id === slot.commandId) return slot;
    const command = commandsById.get(id);
    if (!command) return slot;
    return {
      direction: slot.direction,
      angleDeg: slot.angleDeg,
      commandId: command.id,
      label: command.title,
      icon: command.icon ?? "command",
      ...(normalizeCommandCategoryId(command.category ?? "") === "ai" ? { accent: "ai" as const } : {}),
    };
  });
}

/**
 * Resolve the active 8-way radial menu sector from pointer displacement (dx, dy),
 * returning `null` inside the center deadzone.
 */
export function resolveRadialDirection(
  dx: number,
  dy: number,
  deadzonePx = 22,
): RadialDirection | null {
  const dist = Math.hypot(dx, dy);
  if (!Number.isFinite(dist) || dist < deadzonePx) return null;
  const deg = (Math.atan2(dy, dx) * 180) / Math.PI; // -180..180, E = 0, S = 90, N = -90
  // Normalize so N (-90) is centered at index 0
  const shifted = ((deg + 90 + 22.5) % 360 + 360) % 360;
  const index = Math.floor(shifted / 45) % 8;
  const dirs: readonly RadialDirection[] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
  return dirs[index] ?? null;
}

/**
 * Compute new camera pan so that zooming around cursor (cursorX, cursorY) keeps
 * the projected world point under the cursor stationary on screen.
 */
export function zoomAroundCursor(params: {
  readonly cursorX: number;
  readonly cursorY: number;
  readonly cx: number;
  readonly cy: number;
  readonly panX: number;
  readonly panY: number;
  readonly prevZoom: number;
  readonly nextZoom: number;
}): { readonly panX: number; readonly panY: number; readonly zoom: number } {
  const { cursorX, cursorY, cx, cy, panX, panY, prevZoom, nextZoom } = params;
  if (prevZoom <= 0 || nextZoom <= 0 || Math.abs(nextZoom - prevZoom) < 1e-9) {
    return { panX, panY, zoom: nextZoom };
  }
  const ratio = nextZoom / prevZoom;
  const relX = cursorX - cx - panX;
  const relY = cursorY - cy - panY;
  return {
    panX: cursorX - cx - relX * ratio,
    panY: cursorY - cy - relY * ratio,
    zoom: nextZoom,
  };
}
