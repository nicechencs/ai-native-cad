import { LOCALE_MANIFEST_META, SUPPORTED_LOCALE_CODES } from "./generatedKeys.ts";

export const SUPPORTED_LOCALES = SUPPORTED_LOCALE_CODES;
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

type LocaleManifestEntry = (typeof LOCALE_MANIFEST_META)[number];

const metaByLocale = new Map<SupportedLocale, LocaleManifestEntry>(
  LOCALE_MANIFEST_META.map((entry) => [entry.code, entry]),
);

export const LOCALE_OPTIONS: readonly LocaleOptionMeta[] = LOCALE_MANIFEST_META.map((entry) => ({
  code: entry.code,
  nativeLabel: entry.nativeName,
  englishLabel: entry.englishName,
  dir: entry.dir,
  defaultDrawingStandard: entry.defaultDrawingStandard,
}));

function stripPosixTag(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed || /\s/.test(trimmed)) return null;
  const base = trimmed.split(/[.@]/, 1)[0].replaceAll("_", "-");
  return base || null;
}

function matchSupportedTag(candidate: string | null | undefined): SupportedLocale | null {
  if (!candidate) return null;
  const lower = candidate.toLowerCase();
  return SUPPORTED_LOCALES.find((locale) => locale.toLowerCase() === lower) ?? null;
}

export function normalizeBcp47Locale(raw: string | null | undefined): SupportedLocale | null {
  const base = stripPosixTag(raw);
  if (!base) return null;

  let parsed: Intl.Locale;
  try {
    parsed = new Intl.Locale(base);
  } catch {
    return null;
  }

  return (
    matchSupportedTag(base)
    ?? matchSupportedTag(parsed.baseName)
    ?? (parsed.region ? matchSupportedTag(`${parsed.language}-${parsed.region}`) : null)
    ?? matchSupportedTag(parsed.language)
    ?? SUPPORTED_LOCALES.find(
      (locale) => locale.split("-", 1)[0].toLowerCase() === parsed.language.toLowerCase(),
    )
    ?? null
  );
}

export function resolveLocale(
  preference: LocalePreference,
  browserLanguages: readonly string[] = [],
  fallback: SupportedLocale = "en",
): SupportedLocale {
  if (preference !== "system") {
    const explicit = normalizeBcp47Locale(preference);
    if (explicit !== null) return explicit;
  }

  for (const language of browserLanguages) {
    const supported = normalizeBcp47Locale(language);
    if (supported !== null) return supported;
  }
  return fallback;
}

export function getLocaleFallbackChain(locale: string): readonly string[] {
  const base = stripPosixTag(locale);
  if (!base) return ["en"];

  let canonicalBase = base;
  let language = base.split("-", 1)[0].toLowerCase();
  let scriptRegionTag: string | null = null;
  try {
    const parsed = new Intl.Locale(base);
    canonicalBase = parsed.baseName || base;
    language = parsed.language.toLowerCase();
    if (parsed.script && parsed.region) {
      scriptRegionTag = `${parsed.language}-${parsed.region}`;
    }
  } catch {
    // Keep trimmed tag segments when given a non-canonical tag outside Intl.Locale.
  }

  const parts = canonicalBase.split("-").filter(Boolean);
  const chain: string[] = [];
  for (let len = parts.length; len >= 1; len -= 1) {
    chain.push(parts.slice(0, len).join("-"));
    if (len === 2 && scriptRegionTag) chain.push(scriptRegionTag);
  }
  if (language) chain.push(language);
  chain.push("en");
  return [...new Set(chain)];
}

export function getTextDirection(locale: string): TextDirection {
  const normalized = normalizeBcp47Locale(locale);
  if (normalized) {
    const entry = metaByLocale.get(normalized);
    if (entry) return entry.dir;
  }
  const language = locale.trim().toLowerCase().split(/[-_]/, 1)[0];
  return language === "ar" || language === "he" || language === "fa" || language === "ur" ? "rtl" : "ltr";
}

export function getLocaleDecimalSeparator(locale: SupportedLocale): "." | "," {
  return metaByLocale.get(locale)?.localeDecimalSeparator ?? ".";
}

export function resolveDrawingStandardForLocale(
  pref: DrawingStandardId,
  locale: SupportedLocale,
): Exclude<DrawingStandardId, "auto"> {
  return pref === "auto" ? (metaByLocale.get(locale)?.defaultDrawingStandard ?? "asme") : pref;
}
