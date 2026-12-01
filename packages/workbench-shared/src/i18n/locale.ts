export const SUPPORTED_LOCALES = ["en", "zh-CN", "ja", "de"] as const;
export type SupportedLocale = (typeof SUPPORTED_LOCALES)[number];
export type LocalePreference = "system" | SupportedLocale;
export type TextDirection = "ltr" | "rtl";
export type DrawingStandardId = "auto" | "gbt" | "din_iso" | "jis" | "asme";
export type DecimalSeparatorMode = "dot" | "locale";

export interface LocaleOptionMeta {
  readonly code: SupportedLocale;
  readonly nativeLabel: string;
  readonly englishLabel: string;
  readonly dir: TextDirection;
  readonly defaultDrawingStandard: Exclude<DrawingStandardId, "auto">;
}

const localeMetadata = {
  en: { nativeLabel: "English", englishLabel: "English", dir: "ltr", defaultDrawingStandard: "asme" },
  "zh-CN": { nativeLabel: "简体中文", englishLabel: "Simplified Chinese", dir: "ltr", defaultDrawingStandard: "gbt" },
  ja: { nativeLabel: "日本語", englishLabel: "Japanese", dir: "ltr", defaultDrawingStandard: "jis" },
  de: { nativeLabel: "Deutsch", englishLabel: "German", dir: "ltr", defaultDrawingStandard: "din_iso" },
} as const satisfies Record<SupportedLocale, Omit<LocaleOptionMeta, "code">>;

export const LOCALE_OPTIONS: readonly LocaleOptionMeta[] = SUPPORTED_LOCALES.map((code) => ({
  code,
  ...localeMetadata[code],
}));

export function normalizeBcp47Locale(raw: string | null | undefined): SupportedLocale | null {
  if (!raw) return null;

  try {
    const { language } = new Intl.Locale(raw.trim().replaceAll("_", "-"));
    if (language === "zh") return "zh-CN";
    return SUPPORTED_LOCALES.find((locale) => locale === language) ?? null;
  } catch {
    return null;
  }
}

export function resolveLocale(
  preference: LocalePreference,
  browserLanguages: readonly string[] = [],
  fallback: SupportedLocale = "en",
): SupportedLocale {
  if (preference !== "system") return preference;

  for (const language of browserLanguages) {
    const supported = normalizeBcp47Locale(language);
    if (supported !== null) return supported;
  }
  return fallback;
}

export function getLocaleFallbackChain(locale: string): readonly string[] {
  const tag = locale.trim();
  const language = tag.split(/[-_]/, 1)[0];
  return [...new Set([tag, language, "en"].filter(Boolean))];
}

export function getTextDirection(locale: string): TextDirection {
  const language = locale.trim().toLowerCase().split(/[-_]/, 1)[0];
  return language === "ar" || language === "he" || language === "fa" || language === "ur" ? "rtl" : "ltr";
}

export function resolveDrawingStandardForLocale(
  pref: DrawingStandardId,
  locale: SupportedLocale,
): Exclude<DrawingStandardId, "auto"> {
  return pref === "auto" ? localeMetadata[locale].defaultDrawingStandard : pref;
}
