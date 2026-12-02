import { translateStudio } from "../i18n/catalog.ts";

export type ThemeMode = "dark" | "light";
export type LayoutPreset = "standard" | "code" | "ai" | "zen";
export type InspectorDockSide = "right" | "left" | "swap";

export interface RolePresetMeta {
  readonly id: LayoutPreset;
  readonly label: string;
  readonly description: string;
  readonly shortcut?: string;
}

/** Layout presets controlling panel visibility, widths, and viewport ratio. */
export const ROLE_PRESETS: readonly RolePresetMeta[] = [
  {
    id: "standard",
    get label() { return translateStudio("workbench.layout.preset.standard.label"); },
    get description() { return translateStudio("workbench.layout.preset.standard.description"); },
  },
  {
    id: "code",
    get label() { return translateStudio("workbench.layout.preset.code.label"); },
    get description() { return translateStudio("workbench.layout.preset.code.description"); },
  },
  {
    id: "ai",
    get label() { return translateStudio("workbench.layout.preset.ai.label"); },
    get description() { return translateStudio("workbench.layout.preset.ai.description"); },
  },
  {
    id: "zen",
    get label() { return translateStudio("workbench.layout.preset.zen.label"); },
    get description() { return translateStudio("workbench.layout.preset.zen.description"); },
    shortcut: "Ctrl+\\",
  },
] as const;

export interface WorkbenchLayoutPrefs {
  readonly theme: ThemeMode;
  readonly leftOpen: boolean;
  readonly leftPinned: boolean;
  readonly leftWidth: number;
  readonly rightOpen: boolean;
  readonly rightWidth: number;
  readonly activeRole: LayoutPreset;
  readonly inspectorDockSide: InspectorDockSide;
}

const STORAGE_KEY = "ai_native_cad_studio_layout_v4";
const LEGACY_STORAGE_KEY_V3 = "ai_native_cad_studio_layout_v3";

/**
 * NX/Creo viewport-first default:
 * - Light Studio Blueprint theme by default
 * - Left Resource Navigator docked open (280px)
 * - Right AI / Inspector / Export docked as a slim 38px on-demand rail (rightOpen: false)
 * -> Keeps >= 78% viewport width on 1440px+ screens.
 */
export const DEFAULT_LAYOUT_PREFS: WorkbenchLayoutPrefs = {
  theme: "light",
  leftOpen: true,
  leftPinned: true,
  leftWidth: 280,
  rightOpen: false,
  rightWidth: 340,
  activeRole: "standard",
  inspectorDockSide: "right",
};

export const NARROW_VIEWPORT_BREAKPOINT_PX = 1280;

export function clampLeftWidth(width: number): number {
  return Math.max(240, Math.min(540, Math.round(width)));
}

export function clampRightWidth(width: number): number {
  return Math.max(260, Math.min(540, Math.round(width)));
}

export function loadLayoutPrefs(
  storage?: Pick<Storage, "getItem">,
): WorkbenchLayoutPrefs {
  const store = storage ?? (typeof window !== "undefined" ? window.localStorage : undefined);
  if (!store) {
    return DEFAULT_LAYOUT_PREFS;
  }
  try {
    const rawV4 = store.getItem(STORAGE_KEY);
    const raw = rawV4 ?? store.getItem(LEGACY_STORAGE_KEY_V3);
    if (!raw) return DEFAULT_LAYOUT_PREFS;
    const isMigratingFromV3 = !rawV4;
    const parsed = JSON.parse(raw) as Partial<WorkbenchLayoutPrefs>;
    const activeRole: LayoutPreset =
      parsed.activeRole === "standard" ||
      parsed.activeRole === "code" ||
      parsed.activeRole === "ai" ||
      parsed.activeRole === "zen"
        ? parsed.activeRole
        : DEFAULT_LAYOUT_PREFS.activeRole;
    const inspectorDockSide: InspectorDockSide =
      parsed.inspectorDockSide === "left" ||
      parsed.inspectorDockSide === "swap" ||
      parsed.inspectorDockSide === "right"
        ? parsed.inspectorDockSide
        : DEFAULT_LAYOUT_PREFS.inspectorDockSide;
    const leftOpen = typeof parsed.leftOpen === "boolean" ? parsed.leftOpen : DEFAULT_LAYOUT_PREFS.leftOpen;
    const rightOpen = typeof parsed.rightOpen === "boolean" ? parsed.rightOpen : DEFAULT_LAYOUT_PREFS.rightOpen;
    const theme: ThemeMode = isMigratingFromV3
      ? DEFAULT_LAYOUT_PREFS.theme
      : parsed.theme === "dark"
        ? "dark"
        : "light";
    return {
      theme,
      leftOpen: inspectorDockSide === "left" && rightOpen ? false : leftOpen,
      leftPinned: typeof parsed.leftPinned === "boolean" ? parsed.leftPinned : DEFAULT_LAYOUT_PREFS.leftPinned,
      leftWidth: typeof parsed.leftWidth === "number" ? clampLeftWidth(parsed.leftWidth) : DEFAULT_LAYOUT_PREFS.leftWidth,
      rightOpen,
      rightWidth: typeof parsed.rightWidth === "number" ? clampRightWidth(parsed.rightWidth) : DEFAULT_LAYOUT_PREFS.rightWidth,
      activeRole,
      inspectorDockSide,
    };
  } catch {
    return DEFAULT_LAYOUT_PREFS;
  }
}

export function saveLayoutPrefs(prefs: WorkbenchLayoutPrefs): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}

export function applyPresetToPrefs(
  current: WorkbenchLayoutPrefs,
  preset: LayoutPreset,
): WorkbenchLayoutPrefs {
  switch (preset) {
    case "standard":
      return {
        ...current,
        leftOpen: true,
        leftPinned: true,
        leftWidth: 280,
        rightOpen: false,
        rightWidth: 340,
        activeRole: "standard",
      };
    case "code":
      return {
        ...current,
        leftOpen: true,
        leftPinned: true,
        leftWidth: 440,
        rightOpen: false,
        activeRole: "code",
      };
    case "ai":
      return {
        ...current,
        leftOpen: false,
        rightOpen: true,
        rightWidth: 380,
        activeRole: "ai",
      };
    case "zen":
      return {
        ...current,
        leftOpen: false,
        rightOpen: false,
        activeRole: "zen",
      };
  }
}

/**
 * Toggle merging the AI / Properties / Export drawer onto the left side rail
 * (or restoring it to the right side). When docked on the left, leftOpen and
 * rightOpen remain mutually exclusive so the left dock never stacks two panes.
 */
export function toggleInspectorLeftSide(
  prefs: WorkbenchLayoutPrefs,
): WorkbenchLayoutPrefs {
  if (prefs.inspectorDockSide === "left") {
    return {
      ...prefs,
      inspectorDockSide: "right",
      leftOpen: true,
    };
  }
  return {
    ...prefs,
    inspectorDockSide: "left",
    leftOpen: false,
    rightOpen: true,
  };
}

/**
 * Swap the left Model Navigator and right AI / Properties dock sides across the viewport.
 */
export function toggleSwapDocks(
  prefs: WorkbenchLayoutPrefs,
): WorkbenchLayoutPrefs {
  return {
    ...prefs,
    inspectorDockSide: prefs.inspectorDockSide === "swap" ? "right" : "swap",
  };
}

/**
 * Prevent both docks from crushing the 3D viewport on narrow screens (< 1280px).
 */
export function enforceResponsiveDockBudget(
  prefs: WorkbenchLayoutPrefs,
  viewportWidth: number,
  justOpened: "left" | "right",
): WorkbenchLayoutPrefs {
  if (prefs.inspectorDockSide === "left") {
    if (justOpened === "right" && prefs.rightOpen && prefs.leftOpen) {
      return { ...prefs, leftOpen: false };
    }
    if (justOpened === "left" && prefs.leftOpen && prefs.rightOpen) {
      return { ...prefs, rightOpen: false };
    }
    return prefs;
  }
  if (viewportWidth >= NARROW_VIEWPORT_BREAKPOINT_PX) return prefs;
  if (justOpened === "right" && prefs.rightOpen && prefs.leftOpen) {
    return { ...prefs, leftOpen: false };
  }
  if (justOpened === "left" && prefs.leftOpen && prefs.rightOpen) {
    return { ...prefs, rightOpen: false };
  }
  return prefs;
}
