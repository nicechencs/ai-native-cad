import { normalizeBcp47Locale as normalizeLocale, type SupportedLocale } from "../../../../packages/workbench-shared/src/i18n/index.ts";
import rules from "../../../../services/cad-agent/src/cad_agent/unsupported_features.json" with { type: "json" };

const patterns = rules.map(({ id, labels, pattern }) => ({ id, labels, pattern: new RegExp(pattern, "iu") }));

const formatError: Partial<Record<SupportedLocale, (labels: string[]) => string>> = {
  "zh-CN": (labels) => `自然语言建模暂不支持：${labels.join("、")}。未生成模型。`,
  en: (labels) => `Natural-language modeling does not yet support ${labels.join(", ")}. No model was generated.`,
  ja: (labels) => `自然言語によるモデリングは、${labels.join("、")}にまだ対応していません。モデルは生成されませんでした。`,
  de: (labels) => `Die Modellierung per Texteingabe unterstützt derzeit Folgendes nicht: ${labels.join(", ")}. Es wurde kein Modell erstellt.`,
};

/** Known template gaps only; passing this check does not prove the prompt is covered. */
export function checkTemplatePrompt(prompt: string, locale?: string) {
  const normalized = prompt.normalize("NFKC");
  const matches = patterns.filter(({ pattern }) => pattern.test(normalized));
  if (matches.length === 0) return null;
  const resolvedLocale = locale?.trim() ? normalizeLocale(locale) ?? "en" : "zh-CN";
  const labels = matches.map(({ id, labels }) => {
    const localizedLabels = labels as Partial<Record<SupportedLocale, string>>;
    return localizedLabels[resolvedLocale] ?? localizedLabels["zh-CN"] ?? localizedLabels.en ?? id;
  });
  const format = formatError[resolvedLocale] ?? formatError.en!;
  return {
    error_code: "unsupported_features",
    unsupported_features: matches.map(({ id }) => id),
    error: format(labels),
  };
}
