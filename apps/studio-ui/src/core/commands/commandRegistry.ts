import { normalizeBcp47Locale, type SupportedLocale } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../i18n/catalog.ts";
import type { NavigationPresetId, SelectionIntentRule } from "../viewport/navigationPreset.ts";
import type { FeatureDashboardKind } from "../modeling/featureDashboardModel.ts";

export type CommandCategoryId =
  | "file"
  | "edit"
  | "model"
  | "sketch"
  | "assembly"
  | "analysis"
  | "check"
  | "annotate"
  | "view"
  | "tools"
  | "ai"
  | "settings"
  | "window"
  | "help";

export type LegacyCommandCategory =
  | "文件"
  | "编辑"
  | "建模"
  | "草图"
  | "装配"
  | "分析"
  | "检查"
  | "标注"
  | "视图"
  | "工具"
  | "AI"
  | "设置"
  | "窗口"
  | "帮助";

export type CommandCategory = CommandCategoryId | LegacyCommandCategory;

const LEGACY_COMMAND_CATEGORIES: Readonly<Record<CommandCategoryId, LegacyCommandCategory>> = {
  file: "文件",
  edit: "编辑",
  model: "建模",
  sketch: "草图",
  assembly: "装配",
  analysis: "分析",
  check: "检查",
  annotate: "标注",
  view: "视图",
  tools: "工具",
  ai: "AI",
  settings: "设置",
  window: "窗口",
  help: "帮助",
};

const COMMAND_CATEGORY_IDS = new Map<string, CommandCategoryId>();
for (const [id, legacy] of Object.entries(LEGACY_COMMAND_CATEGORIES) as [CommandCategoryId, LegacyCommandCategory][]) {
  COMMAND_CATEGORY_IDS.set(id, id);
  COMMAND_CATEGORY_IDS.set(legacy.toLowerCase(), id);
}

export function normalizeCommandCategoryId(category: CommandCategory | string): CommandCategoryId {
  return COMMAND_CATEGORY_IDS.get(category.trim().toLowerCase()) ?? "tools";
}

function resolveCommandCategoryLocale(locale?: string): SupportedLocale {
  return normalizeBcp47Locale(locale) ?? "zh-CN";
}

export function getCommandCategoryLabel(category: CommandCategory | string, locale?: string): string {
  return translateStudio(`commands.category.${normalizeCommandCategoryId(category)}`, undefined, resolveCommandCategoryLocale(locale));
}

export type ShortcutScope = "global" | "viewport";

export interface CommandContext {
  readonly hasSelection: boolean;
  readonly selectionKind: "face" | "edge" | null;
  readonly selectionCount?: number;
  readonly viewportTab: "3d" | "drawing";
  readonly isAssembly: boolean;
  readonly canExport: boolean;
  readonly exporting: boolean;
  readonly isHostBackend: boolean;
  readonly aiGenerating: boolean;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  readonly hasMeasurement: boolean;
  readonly showKeepInBox: boolean;
  readonly sectionCutEnabled: boolean;
  readonly explodeActive: boolean;
  readonly leftOpen: boolean;
  readonly rightOpen: boolean;
  readonly inspectorDockSide?: "right" | "left" | "swap";
  readonly zenMode: boolean;
  readonly theme: "dark" | "light";
  readonly measurementMode: "circle" | "face" | null;
  readonly visualStyle?: "shaded-edges" | "shaded" | "translucent" | "wireframe" | "hlr";
  readonly projection?: "orthographic" | "perspective";
  readonly selectionFilter?: "all" | "face" | "edge" | "body";
  readonly selectionIntent?: SelectionIntentRule;
  readonly navigationPreset?: NavigationPresetId;
  readonly activeDashboardKind?: FeatureDashboardKind | null;
  readonly sketchActive?: boolean;
  readonly hasDisplayOverrides?: boolean;
  readonly isIsolated?: boolean;
  readonly hasPreview?: boolean;
}

export interface CommandDefinition {
  readonly id: string;
  readonly title: string;
  readonly category: CommandCategory;
  /** NX Command Finder style ribbon breadcrumb (e.g. "建模 › 工程修饰 › 孔"). */
  readonly ribbonPath?: string;
  readonly description?: string;
  readonly keywords?: readonly string[];
  readonly aliases?: readonly string[];
  readonly icon?: string;
  readonly shortcut?: string;
  readonly scope?: ShortcutScope;
  readonly when?: (ctx: CommandContext) => boolean;
  readonly disabledReason?: (ctx: CommandContext) => string;
  readonly isActive?: (ctx: CommandContext) => boolean;
  readonly execute: (args?: unknown) => void | Promise<void>;
}

export interface CommandExecutionResult {
  readonly ok: boolean;
  readonly reason?: string;
}

export function isCommandEnabled(cmd: CommandDefinition, ctx: CommandContext): boolean {
  return cmd.when ? cmd.when(ctx) : true;
}

export function searchCommands(
  commands: readonly CommandDefinition[],
  query: string,
  ctx: CommandContext,
  locale = "zh-CN",
): readonly CommandDefinition[] {
  const normalized = query.trim().toLowerCase();
  if (!normalized) {
    return commands;
  }
  const tokens = normalized.split(/\s+/);
  const categoryLocale = resolveCommandCategoryLocale(locale);
  const scored: { readonly cmd: CommandDefinition; readonly score: number }[] = [];

  for (const cmd of commands) {
    const categoryId = normalizeCommandCategoryId(cmd.category);
    const haystack = [
      cmd.title,
      cmd.category,
      categoryId,
      getCommandCategoryLabel(categoryId, categoryLocale),
      cmd.ribbonPath ?? "",
      cmd.id,
      cmd.description ?? "",
      ...(cmd.keywords ?? []),
      ...(cmd.aliases ?? []),
    ]
      .join(" ")
      .toLowerCase();

    if (!tokens.every((token) => haystack.includes(token))) {
      continue;
    }

    let score = 0;
    const titleLower = cmd.title.toLowerCase();
    if (titleLower === normalized) score += 100;
    else if (titleLower.startsWith(normalized)) score += 60;
    else if (titleLower.includes(normalized)) score += 40;
    if (cmd.aliases?.some((alias) => alias.toLowerCase() === normalized)) score += 80;
    if (isCommandEnabled(cmd, ctx)) score += 10;
    scored.push({ cmd, score });
  }

  return scored
    .sort((a, b) => b.score - a.score || a.cmd.title.localeCompare(b.cmd.title, locale))
    .map((entry) => entry.cmd);
}

export interface NormalizedShortcut {
  readonly ctrlOrMeta: boolean;
  readonly shift: boolean;
  readonly alt: boolean;
  readonly key: string;
}

export function splitShortcutParts(shortcut: string): string[] {
  // A trailing plus can be the key itself in bindings such as "+" or "Ctrl++".
  return shortcut.trim().split(/\+(?!$)/).map((part) => part.trim());
}

export function parseShortcut(shortcut: string): NormalizedShortcut {
  const parts = splitShortcutParts(shortcut);
  let ctrlOrMeta = false;
  let shift = false;
  let alt = false;
  let key = "";

  for (const part of parts) {
    const lower = part.toLowerCase();
    if (lower === "ctrl" || lower === "cmd" || lower === "meta" || lower === "mod") {
      ctrlOrMeta = true;
    } else if (lower === "shift") {
      shift = true;
    } else if (lower === "alt") {
      alt = true;
    } else {
      key = lower;
    }
  }
  return { ctrlOrMeta, shift, alt, key };
}

export function isImeComposingEvent(event: {
  readonly isComposing?: boolean;
  readonly key?: string;
  readonly keyCode?: number;
}): boolean {
  return event.isComposing === true || event.key === "Process" || event.keyCode === 229;
}

export function isAltGraphEvent(event: {
  readonly ctrlKey?: boolean;
  readonly altKey?: boolean;
  readonly metaKey?: boolean;
  readonly getModifierState?: (key: string) => boolean;
}): boolean {
  return event.getModifierState?.("AltGraph") === true || (Boolean(event.ctrlKey) && Boolean(event.altKey) && !event.metaKey);
}

export type ShortcutKeyboardEvent = Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "shiftKey" | "altKey">
  & Partial<Pick<KeyboardEvent, "code" | "isComposing" | "keyCode" | "getModifierState">>;

const PUNCTUATION_CODE_TO_KEY: Readonly<Record<string, string>> = {
  Backslash: "\\",
  BracketLeft: "[",
  BracketRight: "]",
};

export function matchesKeyboardEvent(shortcut: string, event: ShortcutKeyboardEvent): boolean {
  if (isImeComposingEvent(event)) return false;
  const parsed = parseShortcut(shortcut);
  const eventKey = event.key.toLowerCase();
  const codeKey = event.code ? PUNCTUATION_CODE_TO_KEY[event.code] : undefined;
  const isPunctuationBinding = parsed.key === "\\" || parsed.key === "[" || parsed.key === "]";
  const altGraphReported = event.getModifierState?.("AltGraph") === true;
  // Permit native AltGr punctuation input (e.g. QWERTZ AltGr+8/9/ß for [, ], \) without matching Ctrl+AltGr.
  const allowAltGraphPunctuation = altGraphReported && isPunctuationBinding
    && !parsed.ctrlOrMeta && !parsed.alt && !event.metaKey;
  if (isAltGraphEvent(event) && !(parsed.ctrlOrMeta && parsed.alt) && !allowAltGraphPunctuation) return false;
  if (!allowAltGraphPunctuation) {
    if (parsed.ctrlOrMeta !== (event.ctrlKey || event.metaKey)) return false;
    if (parsed.alt !== event.altKey) return false;
  }

  const matchesKeyOrCode = eventKey === parsed.key || (codeKey !== undefined && codeKey === parsed.key);
  // Some layouts use Shift to produce the symbol itself, such as Shift+7 for "/".
  const shiftProducesSymbol = !parsed.shift && matchesKeyOrCode && /^[\\/?\[\]{}+\-=*;:]$/.test(parsed.key);
  if (parsed.shift !== event.shiftKey && !shiftProducesSymbol && !allowAltGraphPunctuation) return false;
  if (parsed.key === "esc" || parsed.key === "escape") {
    return eventKey === "escape";
  }
  if (parsed.key === "space") {
    return eventKey === " " || eventKey === "spacebar";
  }
  return matchesKeyOrCode;
}
