import type { SupportedLocale } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import type { CompilerDiagnostic } from "../../../../../packages/workbench-shared/src/scene.ts";
import { getActiveStudioLocale, loadBundledCatalog, translateStudio } from "./catalog.ts";

type DiagnosticMessage = Pick<CompilerDiagnostic, "message" | "message_key" | "message_args">
  & Partial<Pick<CompilerDiagnostic, "code">>;

export function formatCompilerDiagnostic(
  diag: DiagnosticMessage,
  locale: SupportedLocale = getActiveStudioLocale(),
): string {
  const { message, message_key: key, message_args: args } = diag;
  if (!key) return message;

  // The wire key is bare and the bundled catalog prefixes it with its namespace.
  const catalog = loadBundledCatalog();
  const localized = catalog[locale];
  const english = catalog.en;
  const hasKey = (candidate: string) => (localized && Object.hasOwn(localized, candidate))
    || (english && Object.hasOwn(english, candidate));
  const namespacedKey = `diagnostics.${key}`;
  if (hasKey(key)) return translateStudio(key, args, locale);
  if (hasKey(namespacedKey)) return translateStudio(namespacedKey, args, locale);
  return message;
}
