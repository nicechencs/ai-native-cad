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

function resolveLocalizedUiFontStacks(locale?: string): LocalizedUiFontStacks | undefined {
  switch (locale?.split("-")[0].toLowerCase()) {
    case "ja": return JAPANESE_UI_FONT_STACKS;
    case "de":
    case "en": return LATIN_UI_FONT_STACKS;
    default: return undefined;
  }
}

export function resolveDefaultUiFontStack(locale?: string): string {
  return resolveLocalizedUiFontStacks(locale)?.system ?? DEFAULT_UI_FONT_STACK;
}

export const UI_FONT_PRESETS: readonly FontPresetMeta<Exclude<UiFontPresetId, "custom">>[] = [
  {
    id: "system",
    label: "系统现代无衬线",
    description: "优先鸿蒙 / 小米 / 苹方 / 微软雅黑，中文与数字最清晰",
    stack: DEFAULT_UI_FONT_STACK,
  },
  {
    id: "humanist",
    label: "柔和黑体",
    description: "优先思源黑体 / 普惠体 / 苹方，长文阅读更舒展",
    stack: '"Source Han Sans SC", "Noto Sans SC", "Alibaba PuHuiTi 3.0", "PingFang SC", "Microsoft YaHei UI", sans-serif',
  },
  {
    id: "classic",
    label: "经典锐利雅黑",
    description: "Windows 经典 Segoe UI + 微软雅黑，高对比边缘锐利",
    stack: '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif',
  },
  {
    id: "mono-tech",
    label: "工程等宽风",
    description: "使用等宽与更纱黑体风格，数值与参数对齐直观",
    stack: '"JetBrains Mono", "Cascadia Code", "Sarasa Gothic SC", "Microsoft YaHei UI", monospace',
  },
] as const;

export const MONO_FONT_PRESETS: readonly FontPresetMeta<Exclude<MonoFontPresetId, "custom">>[] = [
  {
    id: "modern",
    label: "现代工程等宽",
    description: "JetBrains Mono / Cascadia Code / Consolas",
    stack: DEFAULT_MONO_FONT_STACK,
  },
  {
    id: "classic",
    label: "系统经典等宽",
    description: "系统默认等宽 / Consolas / Courier New",
    stack: 'ui-monospace, Consolas, "Courier New", monospace',
  },
] as const;

export const FONT_SCALE_OPTIONS: readonly FontScaleMeta[] = [
  { id: "compact", label: "紧凑", description: "更小字号，适合高密度参数界面", factor: 0.92 },
  { id: "standard", label: "标准", description: "默认平衡字号 (13px 基准)", factor: 1.0 },
  { id: "comfortable", label: "舒适", description: "略微放大，减轻长时间看图疲劳", factor: 1.08 },
  { id: "large", label: "大字", description: "高可读性大字体，适合高分屏", factor: 1.16 },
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
