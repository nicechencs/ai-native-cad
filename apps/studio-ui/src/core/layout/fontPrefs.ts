import { LOCALE_MANIFEST_META, normalizeBcp47Locale } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../i18n/catalog.ts";

/**
 * Offline-safe UI and monospace font preset resolution, CSS sanitization,
 * and display scale preferences for AI-Native CAD Studio.
 */

export type UiFontPresetId = "system" | "humanist" | "classic" | "mono-tech" | "custom";
export type MonoFontPresetId = "modern" | "classic" | "custom";
export type FontScaleId = "compact" | "standard" | "comfortable" | "large";

export interface FontPrefs {
  readonly uiFontPreset: UiFontPresetId;
  readonly customUiFont: string;
  readonly monoFontPreset: MonoFontPresetId;
  readonly customMonoFont: string;
  readonly fontScale: FontScaleId;
}

export interface FontPresetMeta<T extends string> {
  readonly id: T;
  readonly label: string;
  readonly description: string;
  readonly stack: string;
}

export interface FontScaleMeta {
  readonly id: FontScaleId;
  readonly label: string;
  readonly description: string;
  readonly factor: number;
}

export const DEFAULT_UI_FONT_STACK =
  '"HarmonyOS Sans SC", "MiSans", "PingFang SC", "Segoe UI Variable", "Microsoft YaHei UI", "Microsoft YaHei", system-ui, sans-serif';

export const DEFAULT_JA_UI_FONT_STACK =
  '"Yu Gothic UI", "Hiragino Kaku Gothic ProN", "Hiragino Sans", "Meiryo", "Noto Sans JP", "Segoe UI Variable", system-ui, sans-serif';

export const DEFAULT_LATIN_UI_FONT_STACK =
  '"Segoe UI Variable", "Inter", "SF Pro Text", "Noto Sans", "Segoe UI", system-ui, sans-serif';

export const DEFAULT_MONO_FONT_STACK =
  '"JetBrains Mono", "Cascadia Code", "Fira Code", "SF Mono", Consolas, monospace';

type LocalizedUiFontStacks = Readonly<Record<Exclude<UiFontPresetId, "custom">, string>>;

const JAPANESE_UI_FONT_STACKS: LocalizedUiFontStacks = {
  system: DEFAULT_JA_UI_FONT_STACK,
  humanist: '"Source Han Sans JP", "Noto Sans JP", "Hiragino Sans", "Yu Gothic UI", system-ui, sans-serif',
  classic: '"Segoe UI", "Meiryo", "Yu Gothic UI", "Hiragino Kaku Gothic ProN", system-ui, sans-serif',
  "mono-tech": '"JetBrains Mono", "Cascadia Code", "Sarasa Mono J", "Yu Gothic UI", monospace',
};

const LATIN_UI_FONT_STACKS: LocalizedUiFontStacks = {
  system: DEFAULT_LATIN_UI_FONT_STACK,
  humanist: '"Source Sans 3", "Noto Sans", "Segoe UI Variable", system-ui, sans-serif',
  classic: '"Segoe UI", "Helvetica Neue", Arial, system-ui, sans-serif',
  "mono-tech": DEFAULT_MONO_FONT_STACK,
};

const MANIFEST_FONT_HINTS = new Map<string, readonly string[]>(
  LOCALE_MANIFEST_META.map((entry) => [entry.code, entry.fontStackHint]),
);

function buildLatinStackWithHints(hints: readonly string[] | undefined, baseStack: string): string {
  if (!hints || hints.length === 0) return baseStack;
  const quoted = hints
    .filter((font) => font !== "sans-serif" && font !== "serif" && font !== "monospace")
    .filter((font) => !baseStack.includes(`"${font}"`))
    .map((font) => `"${font}"`);
  return quoted.length > 0 ? `${quoted.join(", ")}, ${baseStack}` : baseStack;
}

function resolveLocalizedUiFontStacks(locale?: string): LocalizedUiFontStacks | undefined {
  if (!locale) return undefined;
  const normalized = normalizeBcp47Locale(locale);
  const hints = normalized ? MANIFEST_FONT_HINTS.get(normalized) : undefined;
  const primary = (normalized ?? locale).split(/[-_]/)[0].toLowerCase();

  if (hints?.some((font) => font.includes("Noto Sans SC")) || primary === "zh") {
    return undefined;
  }
  if (hints?.some((font) => font.includes("Noto Sans JP")) || primary === "ja") {
    return JAPANESE_UI_FONT_STACKS;
  }
  if (!hints) {
    return LATIN_UI_FONT_STACKS;
  }
  return {
    system: buildLatinStackWithHints(hints, LATIN_UI_FONT_STACKS.system),
    humanist: buildLatinStackWithHints(hints, LATIN_UI_FONT_STACKS.humanist),
    classic: LATIN_UI_FONT_STACKS.classic,
    "mono-tech": LATIN_UI_FONT_STACKS["mono-tech"],
  };
}

export function resolveDefaultUiFontStack(locale?: string): string {
  return resolveLocalizedUiFontStacks(locale)?.system ?? DEFAULT_UI_FONT_STACK;
}

export const UI_FONT_PRESETS: readonly FontPresetMeta<Exclude<UiFontPresetId, "custom">>[] = [
  {
    id: "system",
    get label() { return translateStudio("workbench.settings.appearance.fonts.ui.system.label"); },
    get description() { return translateStudio("workbench.settings.appearance.fonts.ui.system.description"); },
    stack: DEFAULT_UI_FONT_STACK,
  },
  {
    id: "humanist",
    get label() { return translateStudio("workbench.settings.appearance.fonts.ui.humanist.label"); },
    get description() { return translateStudio("workbench.settings.appearance.fonts.ui.humanist.description"); },
    stack: '"Source Han Sans SC", "Noto Sans SC", "Alibaba PuHuiTi 3.0", "PingFang SC", "Microsoft YaHei UI", sans-serif',
  },
  {
    id: "classic",
    get label() { return translateStudio("workbench.settings.appearance.fonts.ui.classic.label"); },
    get description() { return translateStudio("workbench.settings.appearance.fonts.ui.classic.description"); },
    stack: '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif',
  },
  {
    id: "mono-tech",
    get label() { return translateStudio("workbench.settings.appearance.fonts.ui.monoTech.label"); },
    get description() { return translateStudio("workbench.settings.appearance.fonts.ui.monoTech.description"); },
    stack: '"JetBrains Mono", "Cascadia Code", "Sarasa Gothic SC", "Microsoft YaHei UI", monospace',
  },
] as const;

export const MONO_FONT_PRESETS: readonly FontPresetMeta<Exclude<MonoFontPresetId, "custom">>[] = [
  {
    id: "modern",
    get label() { return translateStudio("workbench.settings.appearance.fonts.mono.modern.label"); },
    get description() { return translateStudio("workbench.settings.appearance.fonts.mono.modern.description"); },
    stack: DEFAULT_MONO_FONT_STACK,
  },
  {
    id: "classic",
    get label() { return translateStudio("workbench.settings.appearance.fonts.mono.classic.label"); },
    get description() { return translateStudio("workbench.settings.appearance.fonts.mono.classic.description"); },
    stack: 'ui-monospace, Consolas, "Courier New", monospace',
  },
] as const;

export const FONT_SCALE_OPTIONS: readonly FontScaleMeta[] = [
  { id: "compact", get label() { return translateStudio("workbench.settings.appearance.fonts.scale.compact.label"); }, get description() { return translateStudio("workbench.settings.appearance.fonts.scale.compact.description"); }, factor: 0.92 },
  { id: "standard", get label() { return translateStudio("workbench.settings.appearance.fonts.scale.standard.label"); }, get description() { return translateStudio("workbench.settings.appearance.fonts.scale.standard.description", { size: 13 }); }, factor: 1.0 },
  { id: "comfortable", get label() { return translateStudio("workbench.settings.appearance.fonts.scale.comfortable.label"); }, get description() { return translateStudio("workbench.settings.appearance.fonts.scale.comfortable.description"); }, factor: 1.08 },
  { id: "large", get label() { return translateStudio("workbench.settings.appearance.fonts.scale.large.label"); }, get description() { return translateStudio("workbench.settings.appearance.fonts.scale.large.description"); }, factor: 1.16 },
] as const;

export const DEFAULT_FONT_PREFS: FontPrefs = {
  uiFontPreset: "system",
  customUiFont: "",
  monoFontPreset: "modern",
  customMonoFont: "",
  fontScale: "standard",
};

/**
 * Strip quotes, CSS terminators, braces, backslashes, and control characters
 * so user-entered local font names cannot break or inject CSS rules.
 */
export function sanitizeFontFamilyName(raw: string): string {
  const cleaned = raw
    .replace(/["'`;{}()\\\r\n\t]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  return cleaned.slice(0, 80);
}

export function resolveUiFontFamily(
  prefs: Pick<FontPrefs, "uiFontPreset" | "customUiFont">,
  locale?: string,
): string {
  const localizedStacks = resolveLocalizedUiFontStacks(locale);
  const defaultStack = localizedStacks?.system ?? DEFAULT_UI_FONT_STACK;
  if (prefs.uiFontPreset === "custom") {
    const custom = sanitizeFontFamilyName(prefs.customUiFont);
    return custom ? `"${custom}", ${defaultStack}` : defaultStack;
  }
  const preset = UI_FONT_PRESETS.find((item) => item.id === prefs.uiFontPreset);
  return preset ? localizedStacks?.[preset.id] ?? preset.stack : defaultStack;
}

export function resolveMonoFontFamily(prefs: Pick<FontPrefs, "monoFontPreset" | "customMonoFont">): string {
  if (prefs.monoFontPreset === "custom") {
    const custom = sanitizeFontFamilyName(prefs.customMonoFont);
    if (custom) {
      return `"${custom}", ${DEFAULT_MONO_FONT_STACK}`;
    }
    return DEFAULT_MONO_FONT_STACK;
  }
  return MONO_FONT_PRESETS.find((item) => item.id === prefs.monoFontPreset)?.stack ?? DEFAULT_MONO_FONT_STACK;
}

export function resolveFontScaleFactor(scale: FontScaleId): number {
  return FONT_SCALE_OPTIONS.find((item) => item.id === scale)?.factor ?? 1.0;
}

export function applyFontPrefsToDocument(
  prefs: FontPrefs,
  doc: Document | null | undefined = typeof document !== "undefined" ? document : null,
  locale?: string,
): void {
  if (!doc?.documentElement) return;
  const root = doc.documentElement;
  root.style.setProperty("--font-sans", resolveUiFontFamily(prefs, locale));
  root.style.setProperty("--font-mono", resolveMonoFontFamily(prefs));
  root.style.setProperty("--ui-font-scale", String(resolveFontScaleFactor(prefs.fontScale)));
  root.dataset.fontScale = prefs.fontScale;
  if (locale !== undefined) {
    root.lang = locale;
    root.dir = /^(ar|he|fa|ur)(?:-|$)/i.test(locale) ? "rtl" : "ltr";
  }
}
