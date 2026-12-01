import { formatDisplayNumber, formatIcuMessage, parseEngineeringNumber } from "./format.ts";
import { SUPPORTED_LOCALES } from "./locale.ts";
import type { DecimalSeparatorMode, SupportedLocale } from "./locale.ts";

export type I18nMessages = Readonly<Record<string, string>>;
export type I18nCatalog = Readonly<Partial<Record<SupportedLocale, I18nMessages>>>;

type MessageParams = Parameters<typeof formatIcuMessage>[1];
type NumberFormatOptions = Parameters<typeof formatDisplayNumber>[1];
type NumberParseOptions = Parameters<typeof parseEngineeringNumber>[1];

export interface I18nEngine {
  getLocale(): SupportedLocale;
  setLocale(locale: SupportedLocale): void;
  getDecimalSeparator(): DecimalSeparatorMode;
  setDecimalSeparator(mode: DecimalSeparatorMode): void;
  mergeMessages(locale: SupportedLocale, messages: I18nMessages): void;
  t(key: string, params?: MessageParams): string;
  formatNumber(value: number, options?: NumberFormatOptions): string;
  parseNumber(raw: string, options?: NumberParseOptions): number | null;
  subscribe(listener: () => void): () => void;
}

export function createI18nEngine({
  catalog,
  initialLocale = "en",
  decimalSeparator = "dot",
}: {
  catalog: I18nCatalog;
  initialLocale?: SupportedLocale;
  decimalSeparator?: DecimalSeparatorMode;
}): I18nEngine {
  let locale = initialLocale;
  const messagesByLocale = new Map<SupportedLocale, Map<string, string>>();
  for (const code of SUPPORTED_LOCALES) {
    const messages = catalog[code];
    if (messages) messagesByLocale.set(code, new Map(Object.entries(messages)));
  }

  const listeners = new Set<() => void>();
  function notify(): void {
    for (const listener of [...listeners]) listener();
  }

  return {
    getLocale: () => locale,
    setLocale(nextLocale) {
      if (nextLocale === locale) return;
      locale = nextLocale;
      notify();
    },
    getDecimalSeparator: () => decimalSeparator,
    setDecimalSeparator(mode) {
      if (mode === decimalSeparator) return;
      decimalSeparator = mode;
      notify();
    },
    mergeMessages(code, messages) {
      const current = messagesByLocale.get(code) ?? new Map<string, string>();
      let changed = false;
      for (const [key, value] of Object.entries(messages)) {
        if (current.get(key) === value) continue;
        current.set(key, value);
        changed = true;
      }
      if (!changed) return;
      messagesByLocale.set(code, current);
      notify();
    },
    t(key, params) {
      const message = messagesByLocale.get(locale)?.get(key);
      if (message !== undefined) return formatIcuMessage(message, params, locale);
      const fallback = messagesByLocale.get("en")?.get(key);
      return fallback === undefined ? key : formatIcuMessage(fallback, params, "en");
    },
    formatNumber(value, options) {
      return formatDisplayNumber(value, {
        ...options,
        locale: options?.locale ?? locale,
        decimalSeparator: options?.decimalSeparator ?? decimalSeparator,
      });
    },
    parseNumber(raw, options) {
      return parseEngineeringNumber(raw, {
        ...options,
        locale: options?.locale ?? (decimalSeparator === "dot" ? "en" : locale),
      });
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}
