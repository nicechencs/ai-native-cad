import {
  isAltGraphEvent,
  isImeComposingEvent,
  splitShortcutParts,
  type CommandDefinition,
  type ShortcutKeyboardEvent,
} from "../commands/commandRegistry.ts";
import {
  normalizeRadialMenuOverrides,
  type NavigationPresetId,
  type RadialMenuOverrides,
  type SelectionIntentRule,
} from "../viewport/navigationPreset.ts";
import {
  DEFAULT_FONT_PREFS,
  sanitizeFontFamilyName,
  type FontScaleId,
  type MonoFontPresetId,
  type UiFontPresetId,
} from "./fontPrefs.ts";

export type PersistedLeftTab = "model" | "assembly" | "source" | "checks";
export type PersistedRightTab = "ai" | "properties";
export type PersistedRibbonTab =
  | "model"
  | "assembly"
  | "analysis"
  | "annotate"
  | "view"
  | "tools"
  | "ai";
export type PersistedViewportTab = "3d" | "drawing";
export type PersistedSectionAxis = "X" | "Y" | "Z";
export type PersistedAiMode = "generate" | "edit";
export type PersistedModelSubTab = "browser" | "graph";
export type PersistedChecksSubTab = "diagnostics" | "contract";
export type PersistedPropertySubTab = "geometry" | "material";
export type PersistedKclEditMode = "highlighted" | "raw";
export type PersistedAiSubTab = "compose" | "run" | "config";
export type PersistedDiagnosticFilter = "all" | "error" | "warning" | "info";
export type PersistedNotificationFilter = "all" | "info" | "success" | "warning" | "error";
export type PersistedLocalePref = "system" | "en" | "zh-CN" | "ja" | "de";
export type PersistedDecimalSeparator = "dot" | "locale";
export type PersistedDrawingStandard = "auto" | "gbt" | "din_iso" | "jis" | "asme";
export type PersistedPdfFontMode = "embed_subset" | "reference_only" | "outline_paths";

export interface PersistedSectionCut {
  readonly enabled: boolean;
  readonly axis: PersistedSectionAxis;
  readonly ratio: number;
  readonly flip?: boolean;
}

export type ShortcutOverrides = Readonly<Record<string, string>>;

export interface WorkbenchControlPrefs {
  readonly shortcutOverrides: ShortcutOverrides;
  readonly radialMenuOverrides: RadialMenuOverrides;
}

export interface WorkbenchUiPrefs extends Partial<WorkbenchControlPrefs> {
  readonly leftTab: PersistedLeftTab;
  readonly rightTab: PersistedRightTab;
  readonly ribbonTab: PersistedRibbonTab;
  readonly ribbonExpanded: boolean;
  readonly viewportTab: PersistedViewportTab;
  readonly showKeepInBox: boolean;
  readonly sectionCut: PersistedSectionCut;
  readonly quickParamInput: string;
  readonly materialId: string;
  readonly aiGenMode: PersistedAiMode;
  readonly aiSubTab: PersistedAiSubTab;
  readonly aiPrompt: string;
  readonly modelSubTab: PersistedModelSubTab;
  readonly checksSubTab: PersistedChecksSubTab;
  readonly diagnosticFilter: PersistedDiagnosticFilter;
  readonly notificationFilter: PersistedNotificationFilter;
  readonly propertySubTab: PersistedPropertySubTab;
  readonly kclEditMode: PersistedKclEditMode;
  readonly showLspDrawer: boolean;
  readonly commandHistory: readonly string[];
  readonly navigationPreset: NavigationPresetId;
  readonly selectionIntent: SelectionIntentRule;
  readonly uiFontPreset: UiFontPresetId;
  readonly customUiFont: string;
  readonly monoFontPreset: MonoFontPresetId;
  readonly customMonoFont: string;
  readonly fontScale: FontScaleId;
  readonly locale: PersistedLocalePref;
  readonly decimalSeparator: PersistedDecimalSeparator;
  readonly defaultDrawingStandard: PersistedDrawingStandard;
  readonly pdfFontMode: PersistedPdfFontMode;
  readonly quickStartBannerDismissed?: boolean;
}

const STORAGE_KEY = "ai_native_cad_studio_ui_prefs_v1";

export const DEFAULT_WORKBENCH_UI_PREFS: WorkbenchUiPrefs & WorkbenchControlPrefs = {
  leftTab: "model",
  rightTab: "ai",
  ribbonTab: "model",
  ribbonExpanded: true,
  viewportTab: "3d",
  showKeepInBox: true,
  sectionCut: { enabled: false, axis: "Z", ratio: 0.55 },
  quickParamInput: "",
  materialId: "Al-6061-T6",
  aiGenMode: "edit",
  aiSubTab: "compose",
  aiPrompt: "设计一个带 4 个 M4 螺纹孔的铝合金薄壁控制盒",
  modelSubTab: "graph",
  checksSubTab: "diagnostics",
  diagnosticFilter: "all",
  notificationFilter: "all",
  propertySubTab: "geometry",
  kclEditMode: "highlighted",
  showLspDrawer: false,
  commandHistory: [],
  shortcutOverrides: {},
  radialMenuOverrides: {},
  navigationPreset: "nx-creo",
  selectionIntent: "single",
  uiFontPreset: DEFAULT_FONT_PREFS.uiFontPreset,
  customUiFont: DEFAULT_FONT_PREFS.customUiFont,
  monoFontPreset: DEFAULT_FONT_PREFS.monoFontPreset,
  customMonoFont: DEFAULT_FONT_PREFS.customMonoFont,
  fontScale: DEFAULT_FONT_PREFS.fontScale,
  locale: "zh-CN",
  decimalSeparator: "dot",
  defaultDrawingStandard: "auto",
  pdfFontMode: "embed_subset",
  quickStartBannerDismissed: false,
};

function oneOf<T extends string>(value: unknown, allowed: readonly T[], fallback: T): T {
  return typeof value === "string" && (allowed as readonly string[]).includes(value) ? (value as T) : fallback;
}

type WorkbenchRegionalPrefs = Pick<
  WorkbenchUiPrefs, "locale" | "decimalSeparator" | "defaultDrawingStandard" | "pdfFontMode"
>;

function normalizeRegionalPrefs(prefs: Partial<WorkbenchRegionalPrefs>): WorkbenchRegionalPrefs {
  return {
    locale: oneOf(prefs.locale, ["system", "en", "zh-CN", "ja", "de"], DEFAULT_WORKBENCH_UI_PREFS.locale),
    decimalSeparator: oneOf(prefs.decimalSeparator, ["dot", "locale"], DEFAULT_WORKBENCH_UI_PREFS.decimalSeparator),
    defaultDrawingStandard: oneOf(
      prefs.defaultDrawingStandard,
      ["auto", "gbt", "din_iso", "jis", "asme"],
      DEFAULT_WORKBENCH_UI_PREFS.defaultDrawingStandard,
    ),
    pdfFontMode: oneOf(
      prefs.pdfFontMode,
      ["embed_subset", "reference_only", "outline_paths"],
      DEFAULT_WORKBENCH_UI_PREFS.pdfFontMode,
    ),
  };
}

function migrateRibbonTab(value: unknown): PersistedRibbonTab {
  if (value === "file") return "model";
  if (value === "inspect") return "analysis";
  if (value === "window") return "view";
  return oneOf(
    value,
    ["model", "assembly", "analysis", "annotate", "view", "tools", "ai"] as const,
    DEFAULT_WORKBENCH_UI_PREFS.ribbonTab,
  );
}

function migrateRightTab(value: unknown): PersistedRightTab {
  if (value === "assembly" || value === "export") return "properties";
  return oneOf(value, ["ai", "properties"] as const, DEFAULT_WORKBENCH_UI_PREFS.rightTab);
}

function normalizeSectionCut(raw: unknown): PersistedSectionCut {
  if (!raw || typeof raw !== "object") return DEFAULT_WORKBENCH_UI_PREFS.sectionCut;
  const obj = raw as Partial<PersistedSectionCut>;
  const ratio = typeof obj.ratio === "number" && Number.isFinite(obj.ratio)
    ? Math.max(0.05, Math.min(0.95, obj.ratio))
    : DEFAULT_WORKBENCH_UI_PREFS.sectionCut.ratio;
  return {
    enabled: typeof obj.enabled === "boolean" ? obj.enabled : DEFAULT_WORKBENCH_UI_PREFS.sectionCut.enabled,
    axis: oneOf(obj.axis, ["X", "Y", "Z"] as const, DEFAULT_WORKBENCH_UI_PREFS.sectionCut.axis),
    ratio,
    ...(typeof obj.flip === "boolean" ? { flip: obj.flip } : {}),
  };
}

function normalizeCommandHistory(raw: unknown): readonly string[] {
  if (!Array.isArray(raw)) return DEFAULT_WORKBENCH_UI_PREFS.commandHistory;
  return raw
    .filter((item): item is string => typeof item === "string" && item.trim().length > 0)
    .slice(0, 30);
}

// Secondary industrial shortcuts are active only while their command uses defaults.
export const DEFAULT_SHORTCUT_ALIASES: readonly (readonly [commandId: string, shortcut: string, allowEditable?: boolean])[] = [
  ["command.openPalette", "F1", true],
  ["edit.redo", "Ctrl+Shift+Z"],
  ["view.fit", "Ctrl+F"],
  ["view.fit", "0"],
  ["view.normalTo", "N"],
  ["display.hideSelected", "Y"],
  ["display.showAll", "Shift+Y"],
  ["layout.toggleLeft", "Alt+L"],
  ["help.shortcuts", "Shift+?"],
];

const SHORTCUT_MODIFIERS = ["Ctrl", "Shift", "Alt"] as const;
const SHORTCUT_KEYS = new Map<string, string>([
  ["esc", "Esc"], ["escape", "Esc"], ["space", "Space"], ["spacebar", "Space"],
  ...["Backspace", "Delete", "Insert", "Home", "End", "PageUp", "PageDown", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"].map((key) => [key.toLowerCase(), key] as const),
]);

/** Canonical single key or chord; malformed values return null. Tab and Enter stay available to the UI. */
export function normalizeShortcut(raw: unknown): string | null {
  if (typeof raw !== "string" || raw.length > 64) return null;
  const parts = splitShortcutParts(raw.toLowerCase());
  const token = parts.pop() ?? "";
  const key = SHORTCUT_KEYS.get(token) ?? (/^(?:[!-~]|f(?:[1-9]|1\d|2[0-4]))$/.test(token) ? token.toUpperCase() : null);
  if (!key) return null;
  const modifiers = new Set<string>();
  for (const part of parts) {
    const mod = /^(?:ctrl|cmd|meta|mod)$/.test(part) ? "Ctrl" : part === "shift" ? "Shift" : part === "alt" ? "Alt" : null;
    if (!mod || modifiers.has(mod)) return null;
    modifiers.add(mod);
  }
  return [...SHORTCUT_MODIFIERS.filter((mod) => modifiers.has(mod)), key].join("+");
}

export { isAltGraphEvent, isImeComposingEvent };

export function shortcutFromKeyboardEvent(event: ShortcutKeyboardEvent): string | null {
  if (isImeComposingEvent(event) || isAltGraphEvent(event)) return null;
  const key = event.key === " " ? "Space" : event.key;
  return normalizeShortcut([
    ...(event.ctrlKey || event.metaKey ? ["Ctrl"] : []),
    ...(event.shiftKey ? ["Shift"] : []),
    ...(event.altKey ? ["Alt"] : []),
    key,
  ].join("+"));
}

export function normalizeShortcutOverrides(raw: unknown): ShortcutOverrides {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const entries: [string, string][] = [];
  for (const [id, value] of Object.entries(raw)) {
    if (!/^[a-z][\w.-]{0,127}$/i.test(id)) continue;
    const shortcut = value === "" ? "" : normalizeShortcut(value);
    if (shortcut !== null) entries.push([id, shortcut]);
  }
  return Object.fromEntries(entries);
}

type ShortcutCommand = Pick<CommandDefinition, "id" | "shortcut">;

/** Reject unknown command IDs and conflicts; default bindings take precedence. */
export function resolveShortcutOverrides(commands: readonly ShortcutCommand[], raw: unknown): ShortcutOverrides {
  const normalized = normalizeShortcutOverrides(raw);
  const candidates = new Map<string, string>();
  const claimed = new Set<string>();
  for (const { id, shortcut } of commands) {
    if (!Object.hasOwn(normalized, id)) continue;
    const override = normalized[id];
    if (override === (shortcut ? normalizeShortcut(shortcut) : "") || (override && claimed.has(override))) continue;
    candidates.set(id, override);
    if (override) claimed.add(override);
  }

  // A rejected override restores the default and may make another override conflict.
  let changed: boolean;
  do {
    const defaults = new Map<string, string>();
    for (const { id, shortcut } of commands) {
      if (!candidates.has(id) && shortcut) {
        const key = normalizeShortcut(shortcut);
        if (key) defaults.set(key, id);
      }
    }
    for (const [id, key] of DEFAULT_SHORTCUT_ALIASES) {
      if (!candidates.has(id) && commands.some((command) => command.id === id)) defaults.set(key, id);
    }
    changed = false;
    for (const [id, key] of candidates) {
      if (defaults.has(key) && defaults.get(key) !== id) {
        candidates.delete(id);
        changed = true;
      }
    }
  } while (changed);

  return Object.fromEntries(candidates);
}

export function loadWorkbenchUiPrefs(storage?: Pick<Storage, "getItem"> | null): WorkbenchUiPrefs {
  const target = storage ?? (typeof window !== "undefined" ? window.localStorage : null);
  if (!target) return DEFAULT_WORKBENCH_UI_PREFS;
  try {
    const raw = target.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_WORKBENCH_UI_PREFS;
    const parsed = JSON.parse(raw) as Partial<WorkbenchUiPrefs>;
    const regionalPrefs = normalizeRegionalPrefs(parsed);
    const prefs: WorkbenchUiPrefs = {
      leftTab: oneOf(parsed.leftTab, ["model", "assembly", "source", "checks"] as const, DEFAULT_WORKBENCH_UI_PREFS.leftTab),
      rightTab: migrateRightTab(parsed.rightTab),
      ribbonTab: migrateRibbonTab(parsed.ribbonTab),
      ribbonExpanded: typeof parsed.ribbonExpanded === "boolean" ? parsed.ribbonExpanded : DEFAULT_WORKBENCH_UI_PREFS.ribbonExpanded,
      viewportTab: oneOf(parsed.viewportTab, ["3d", "drawing"] as const, DEFAULT_WORKBENCH_UI_PREFS.viewportTab),
      showKeepInBox: typeof parsed.showKeepInBox === "boolean" ? parsed.showKeepInBox : DEFAULT_WORKBENCH_UI_PREFS.showKeepInBox,
      sectionCut: normalizeSectionCut(parsed.sectionCut),
      quickParamInput: typeof parsed.quickParamInput === "string" ? parsed.quickParamInput : DEFAULT_WORKBENCH_UI_PREFS.quickParamInput,
      materialId: typeof parsed.materialId === "string" && parsed.materialId ? parsed.materialId : DEFAULT_WORKBENCH_UI_PREFS.materialId,
      aiGenMode: oneOf(parsed.aiGenMode, ["generate", "edit"] as const, DEFAULT_WORKBENCH_UI_PREFS.aiGenMode),
      aiSubTab: oneOf(parsed.aiSubTab, ["compose", "run", "config"] as const, DEFAULT_WORKBENCH_UI_PREFS.aiSubTab),
      aiPrompt: typeof parsed.aiPrompt === "string" ? parsed.aiPrompt : DEFAULT_WORKBENCH_UI_PREFS.aiPrompt,
      modelSubTab: oneOf(parsed.modelSubTab, ["browser", "graph"] as const, DEFAULT_WORKBENCH_UI_PREFS.modelSubTab),
      checksSubTab: oneOf(parsed.checksSubTab, ["diagnostics", "contract"] as const, DEFAULT_WORKBENCH_UI_PREFS.checksSubTab),
      diagnosticFilter: oneOf(parsed.diagnosticFilter, ["all", "error", "warning", "info"] as const, DEFAULT_WORKBENCH_UI_PREFS.diagnosticFilter),
      notificationFilter: oneOf(parsed.notificationFilter, ["all", "info", "success", "warning", "error"] as const, DEFAULT_WORKBENCH_UI_PREFS.notificationFilter),
      propertySubTab: oneOf(parsed.propertySubTab, ["geometry", "material"] as const, DEFAULT_WORKBENCH_UI_PREFS.propertySubTab),
      kclEditMode: oneOf(parsed.kclEditMode, ["highlighted", "raw"] as const, DEFAULT_WORKBENCH_UI_PREFS.kclEditMode),
      showLspDrawer: typeof parsed.showLspDrawer === "boolean" ? parsed.showLspDrawer : DEFAULT_WORKBENCH_UI_PREFS.showLspDrawer,
      commandHistory: normalizeCommandHistory(parsed.commandHistory),
      ...normalizeControlPrefs(parsed),
      navigationPreset: oneOf(
        parsed.navigationPreset,
        ["nx-creo", "solidworks", "web-trackpad"] as const,
        DEFAULT_WORKBENCH_UI_PREFS.navigationPreset,
      ),
      selectionIntent: oneOf(
        parsed.selectionIntent,
        ["single", "tangent", "feature", "loop"] as const,
        DEFAULT_WORKBENCH_UI_PREFS.selectionIntent,
      ),
      uiFontPreset: oneOf(
        parsed.uiFontPreset,
        ["system", "humanist", "classic", "mono-tech", "custom"] as const,
        DEFAULT_WORKBENCH_UI_PREFS.uiFontPreset,
      ),
      customUiFont: typeof parsed.customUiFont === "string"
        ? sanitizeFontFamilyName(parsed.customUiFont)
        : DEFAULT_WORKBENCH_UI_PREFS.customUiFont,
      monoFontPreset: oneOf(
        parsed.monoFontPreset,
        ["modern", "classic", "custom"] as const,
        DEFAULT_WORKBENCH_UI_PREFS.monoFontPreset,
      ),
      customMonoFont: typeof parsed.customMonoFont === "string"
        ? sanitizeFontFamilyName(parsed.customMonoFont)
        : DEFAULT_WORKBENCH_UI_PREFS.customMonoFont,
      fontScale: oneOf(
        parsed.fontScale,
        ["compact", "standard", "comfortable", "large"] as const,
        DEFAULT_WORKBENCH_UI_PREFS.fontScale,
      ),
      ...regionalPrefs,
      ...(typeof parsed.quickStartBannerDismissed === "boolean"
        ? { quickStartBannerDismissed: parsed.quickStartBannerDismissed }
        : {}),
    };
    // Expose defaults without changing the enumerable shape of older saved records.
    for (const key of Object.keys(regionalPrefs)) {
      if (!Object.hasOwn(parsed, key)) Object.defineProperty(prefs, key, { enumerable: false });
    }
    return prefs;
  } catch {
    return DEFAULT_WORKBENCH_UI_PREFS;
  }
}

function normalizeControlPrefs(prefs: Partial<WorkbenchControlPrefs>): Partial<WorkbenchControlPrefs> {
  return {
    ...(prefs.shortcutOverrides !== undefined ? { shortcutOverrides: normalizeShortcutOverrides(prefs.shortcutOverrides) } : {}),
    ...(prefs.radialMenuOverrides !== undefined ? { radialMenuOverrides: normalizeRadialMenuOverrides(prefs.radialMenuOverrides) } : {}),
  };
}

export function saveWorkbenchUiPrefs(
  prefs: WorkbenchUiPrefs,
  storage?: Pick<Storage, "setItem"> | null,
): void {
  const target = storage ?? (typeof window !== "undefined" ? window.localStorage : null);
  if (!target) return;
  try {
    target.setItem(STORAGE_KEY, JSON.stringify({ ...prefs, ...normalizeControlPrefs(prefs) }));
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}

export function updateWorkbenchUiPrefs(
  patch: Partial<WorkbenchUiPrefs>,
  storage?: Pick<Storage, "getItem" | "setItem"> | null,
): WorkbenchUiPrefs {
  const merged = { ...loadWorkbenchUiPrefs(storage), ...patch };
  const next: WorkbenchUiPrefs = {
    ...merged,
    ...normalizeControlPrefs(merged),
    ...normalizeRegionalPrefs(merged),
  };
  // Keep the PDF mode implicit in legacy records until it is explicitly set.
  if (!Object.hasOwn(merged, "pdfFontMode")) Object.defineProperty(next, "pdfFontMode", { enumerable: false });
  saveWorkbenchUiPrefs(next, storage);
  return next;
}
