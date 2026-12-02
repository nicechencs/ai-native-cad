import {
  formatDisplayNumber,
  formatIcuMessage,
  parseEngineeringNumber,
  parseEngineeringNumberDetailed,
  pseudolocalizeMessage,
} from "./format.ts";
import type { EngineeringNumberParseResult } from "./format.ts";
import { getLocaleDecimalSeparator, SUPPORTED_LOCALES } from "./locale.ts";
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
  isPseudo(): boolean;
  setPseudo(enabled: boolean): void;
  mergeMessages(locale: SupportedLocale, messages: I18nMessages): void;
  t(key: string, params?: MessageParams): string;
  formatNumber(value: number, options?: NumberFormatOptions): string;
  parseNumber(raw: string, options?: NumberParseOptions): number | null;
  parseNumberDetailed(raw: string, options?: NumberParseOptions): EngineeringNumberParseResult;
  subscribe(listener: () => void): () => void;
}

export interface CreateI18nEngineOptions {
  readonly catalog: I18nCatalog;
  readonly initialLocale?: SupportedLocale;
  readonly decimalSeparator?: DecimalSeparatorMode;
  readonly pseudo?: boolean;
}

export function createI18nEngine({
  catalog,
  initialLocale = "en",
  decimalSeparator = "dot",
  pseudo = false,
}: CreateI18nEngineOptions): I18nEngine {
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
    isPseudo: () => pseudo,
    setPseudo(enabled) {
      if (enabled === pseudo) return;
      pseudo = enabled;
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
      const english = messagesByLocale.get("en")?.get(key);
      if (english !== undefined && (pseudo || message === undefined)) {
        return formatIcuMessage(english, params, "en", pseudo, decimalSeparator);
      }
      if (message !== undefined) return formatIcuMessage(message, params, locale, pseudo, decimalSeparator);
      return pseudo ? pseudolocalizeMessage(key) : key;
    },
    formatNumber(value, options) {
      return formatDisplayNumber(value, {
        ...options,
        locale: options?.locale ?? locale,
        decimalSeparator: options?.decimalSeparator ?? decimalSeparator,
      });
    },
    parseNumber(raw, options) {
      const effectiveLocale = options?.locale ?? locale;
      const effectiveSeparator = options?.decimalSeparator
        ?? (decimalSeparator === "locale" && getLocaleDecimalSeparator(effectiveLocale) === "," ? "locale" : "dot");
      return parseEngineeringNumber(raw, {
        ...options,
        locale: effectiveLocale,
        decimalSeparator: effectiveSeparator,
      });
    },
    parseNumberDetailed(raw, options) {
      const effectiveLocale = options?.locale ?? locale;
      const effectiveSeparator = options?.decimalSeparator
        ?? (decimalSeparator === "locale" && getLocaleDecimalSeparator(effectiveLocale) === "," ? "locale" : "dot");
      return parseEngineeringNumberDetailed(raw, {
        ...options,
        locale: effectiveLocale,
        decimalSeparator: effectiveSeparator,
      });
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}
