import {
  createI18nEngine,
  I18N_NAMESPACES,
  SUPPORTED_LOCALE_CODES,
  type DecimalSeparatorMode,
  type I18nCatalog,
  type I18nEngine,
  type I18nMessageKey,
  type I18nMessages,
  type SupportedLocale,
} from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import enCommon from "../../../../../locales/en/common.json" with { type: "json" };
import enWorkbench from "../../../../../locales/en/workbench.json" with { type: "json" };
import enCommands from "../../../../../locales/en/commands.json" with { type: "json" };
import enModeling from "../../../../../locales/en/modeling.json" with { type: "json" };
import enDrawing from "../../../../../locales/en/drawing.json" with { type: "json" };
import enDiagnostics from "../../../../../locales/en/diagnostics.json" with { type: "json" };
import enDesktop from "../../../../../locales/en/desktop.json" with { type: "json" };
import enAi from "../../../../../locales/en/ai.json" with { type: "json" };
import zhCnCommon from "../../../../../locales/zh-CN/common.json" with { type: "json" };
import zhCnWorkbench from "../../../../../locales/zh-CN/workbench.json" with { type: "json" };
import zhCnCommands from "../../../../../locales/zh-CN/commands.json" with { type: "json" };
import zhCnModeling from "../../../../../locales/zh-CN/modeling.json" with { type: "json" };
import zhCnDrawing from "../../../../../locales/zh-CN/drawing.json" with { type: "json" };
import zhCnDiagnostics from "../../../../../locales/zh-CN/diagnostics.json" with { type: "json" };
import zhCnDesktop from "../../../../../locales/zh-CN/desktop.json" with { type: "json" };
import zhCnAi from "../../../../../locales/zh-CN/ai.json" with { type: "json" };
import jaCommon from "../../../../../locales/ja/common.json" with { type: "json" };
import jaWorkbench from "../../../../../locales/ja/workbench.json" with { type: "json" };
import jaCommands from "../../../../../locales/ja/commands.json" with { type: "json" };
import jaModeling from "../../../../../locales/ja/modeling.json" with { type: "json" };
import jaDrawing from "../../../../../locales/ja/drawing.json" with { type: "json" };
import jaDiagnostics from "../../../../../locales/ja/diagnostics.json" with { type: "json" };
import jaDesktop from "../../../../../locales/ja/desktop.json" with { type: "json" };
import jaAi from "../../../../../locales/ja/ai.json" with { type: "json" };
import deCommon from "../../../../../locales/de/common.json" with { type: "json" };
import deWorkbench from "../../../../../locales/de/workbench.json" with { type: "json" };
import deCommands from "../../../../../locales/de/commands.json" with { type: "json" };
import deModeling from "../../../../../locales/de/modeling.json" with { type: "json" };
import deDrawing from "../../../../../locales/de/drawing.json" with { type: "json" };
import deDiagnostics from "../../../../../locales/de/diagnostics.json" with { type: "json" };
import deDesktop from "../../../../../locales/de/desktop.json" with { type: "json" };
import deAi from "../../../../../locales/de/ai.json" with { type: "json" };

type I18nNamespace = (typeof I18N_NAMESPACES)[number];

const messagesByNamespace: Record<SupportedLocale, Record<I18nNamespace, I18nMessages>> = {
  en: {
    common: enCommon,
    workbench: enWorkbench,
    commands: enCommands,
    modeling: enModeling,
    drawing: enDrawing,
    diagnostics: enDiagnostics,
    desktop: enDesktop,
    ai: enAi,
  },
  "zh-CN": {
    common: zhCnCommon,
    workbench: zhCnWorkbench,
    commands: zhCnCommands,
    modeling: zhCnModeling,
    drawing: zhCnDrawing,
    diagnostics: zhCnDiagnostics,
    desktop: zhCnDesktop,
    ai: zhCnAi,
  },
  ja: {
    common: jaCommon,
    workbench: jaWorkbench,
    commands: jaCommands,
    modeling: jaModeling,
    drawing: jaDrawing,
    diagnostics: jaDiagnostics,
    desktop: jaDesktop,
    ai: jaAi,
  },
  de: {
    common: deCommon,
    workbench: deWorkbench,
    commands: deCommands,
    modeling: deModeling,
    drawing: deDrawing,
    diagnostics: deDiagnostics,
    desktop: deDesktop,
    ai: deAi,
  },
};

const BUNDLED_CATALOG: I18nCatalog = Object.fromEntries(
  SUPPORTED_LOCALE_CODES.map((locale) => [
    locale,
    Object.fromEntries(I18N_NAMESPACES.flatMap((namespace) =>
      Object.entries(messagesByNamespace[locale][namespace]).map(([key, message]) =>
        [`${namespace}.${key}`, message] as const,
      ),
    )),
  ]),
);

let activeStudioLocale: SupportedLocale = "zh-CN";

export function loadBundledCatalog(): I18nCatalog {
  return BUNDLED_CATALOG;
}

export function detectPseudoMode(): boolean {
  try {
    return (globalThis as Record<string, unknown>).__AICAD_PSEUDO_I18N__ === true
      || new URLSearchParams(globalThis.location?.search).getAll("pseudo").includes("1")
      || globalThis.localStorage?.getItem("ai_native_cad_pseudo_i18n") === "1";
  } catch {
    return false;
  }
}

export function getActiveStudioLocale(): SupportedLocale {
  return activeStudioLocale;
}

export function setActiveStudioLocale(locale: SupportedLocale): void {
  activeStudioLocale = locale;
}

export function getStudioI18nEngine(
  locale = getActiveStudioLocale(),
  { decimalSeparator, pseudo = detectPseudoMode() }: { decimalSeparator?: DecimalSeparatorMode; pseudo?: boolean } = {},
): I18nEngine {
  return createI18nEngine({ catalog: BUNDLED_CATALOG, initialLocale: locale, decimalSeparator, pseudo });
}

// Reuse the catalog maps for translation calls and keep this engine private.
let translationEngine: I18nEngine | undefined;

export function translateStudio(
  key: I18nMessageKey | (string & {}),
  params?: Parameters<I18nEngine["t"]>[1],
  locale?: SupportedLocale,
): string {
  const resolvedLocale = locale ?? getActiveStudioLocale();
  const pseudo = detectPseudoMode();
  const engine = translationEngine ??= getStudioI18nEngine(resolvedLocale, { pseudo });
  engine.setLocale(resolvedLocale);
  engine.setPseudo(pseudo);
  return engine.t(key, params);
}
