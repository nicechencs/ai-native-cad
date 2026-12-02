import { createContext, useContext, useMemo, type ReactNode } from "react";
import {
  createI18nEngine,
  type DecimalSeparatorMode,
  type DrawingStandardId,
  type I18nEngine,
  type I18nMessageKey,
  type LocalePreference,
  type SupportedLocale,
} from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { detectPseudoMode, loadBundledCatalog, setActiveStudioLocale } from "./catalog.ts";

export { loadBundledCatalog };

interface I18nPreferences {
  readonly localePreference: LocalePreference;
  readonly resolvedLocale: SupportedLocale;
  readonly decimalSeparator: DecimalSeparatorMode;
  readonly defaultDrawingStandard: DrawingStandardId;
}

export interface StudioTranslateFn {
  (key: I18nMessageKey, params?: Parameters<I18nEngine["t"]>[1]): string;
  // Allow dynamic template keys while keeping autocomplete on I18nMessageKey.
  (key: string, params?: Parameters<I18nEngine["t"]>[1]): string;
}

interface I18nContextValue extends I18nPreferences {
  readonly pseudo: boolean;
  readonly t: StudioTranslateFn;
  readonly formatNumber: I18nEngine["formatNumber"];
  readonly parseNumber: I18nEngine["parseNumber"];
  readonly setLocalePreference: (preference: LocalePreference) => void;
  readonly setDecimalSeparator: (mode: DecimalSeparatorMode) => void;
  readonly setDefaultDrawingStandard: (standard: DrawingStandardId) => void;
}

const defaultEngine = createI18nEngine({
  catalog: loadBundledCatalog(),
  initialLocale: "zh-CN",
  decimalSeparator: "dot",
  pseudo: detectPseudoMode(),
});
const noop = () => {};

const I18nContext = createContext<I18nContextValue>({
  localePreference: defaultEngine.getLocale(),
  resolvedLocale: defaultEngine.getLocale(),
  decimalSeparator: defaultEngine.getDecimalSeparator(),
  defaultDrawingStandard: "auto",
  pseudo: defaultEngine.isPseudo(),
  t: defaultEngine.t,
  formatNumber: defaultEngine.formatNumber,
  parseNumber: defaultEngine.parseNumber,
  setLocalePreference: noop,
  setDecimalSeparator: noop,
  setDefaultDrawingStandard: noop,
});

interface I18nProviderProps extends I18nPreferences {
  readonly onChangeLocalePreference: I18nContextValue["setLocalePreference"];
  readonly onChangeDecimalSeparator: I18nContextValue["setDecimalSeparator"];
  readonly onChangeDefaultDrawingStandard: I18nContextValue["setDefaultDrawingStandard"];
  readonly children: ReactNode;
}

export function I18nProvider({
  localePreference,
  resolvedLocale,
  decimalSeparator,
  defaultDrawingStandard,
  onChangeLocalePreference,
  onChangeDecimalSeparator,
  onChangeDefaultDrawingStandard,
  children,
}: I18nProviderProps) {
  // Descendants can call translateStudio during render.
  setActiveStudioLocale(resolvedLocale);
  const pseudo = detectPseudoMode();
  const engine = useMemo(() => createI18nEngine({
    catalog: loadBundledCatalog(),
    initialLocale: resolvedLocale,
    decimalSeparator,
    pseudo,
  }), [resolvedLocale, decimalSeparator, pseudo]);
  const value = useMemo<I18nContextValue>(() => ({
    localePreference,
    resolvedLocale,
    decimalSeparator,
    defaultDrawingStandard,
    pseudo,
    t: engine.t,
    formatNumber: engine.formatNumber,
    parseNumber: engine.parseNumber,
    setLocalePreference: onChangeLocalePreference,
    setDecimalSeparator: onChangeDecimalSeparator,
    setDefaultDrawingStandard: onChangeDefaultDrawingStandard,
  }), [
    localePreference,
    resolvedLocale,
    decimalSeparator,
    defaultDrawingStandard,
    pseudo,
    engine,
    onChangeLocalePreference,
    onChangeDecimalSeparator,
    onChangeDefaultDrawingStandard,
  ]);

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
