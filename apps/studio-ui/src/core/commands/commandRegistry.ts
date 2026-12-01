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

type CommandCategoryLocale = "en" | "zh-CN" | "ja" | "de";
type CommandCategoryLabels = Record<CommandCategoryLocale, string> & { "zh-CN": LegacyCommandCategory };

const COMMAND_CATEGORY_LABELS: Record<CommandCategoryId, CommandCategoryLabels> = {
  file: { en: "File", "zh-CN": "文件", ja: "ファイル", de: "Datei" },
  edit: { en: "Edit", "zh-CN": "编辑", ja: "編集", de: "Bearbeiten" },
  model: { en: "Model", "zh-CN": "建模", ja: "モデリング", de: "Modellierung" },
  sketch: { en: "Sketch", "zh-CN": "草图", ja: "スケッチ", de: "Skizze" },
  assembly: { en: "Assembly", "zh-CN": "装配", ja: "アセンブリ", de: "Baugruppe" },
  analysis: { en: "Analysis", "zh-CN": "分析", ja: "解析", de: "Analyse" },
  check: { en: "Check", "zh-CN": "检查", ja: "検査", de: "Prüfung" },
  annotate: { en: "Annotate", "zh-CN": "标注", ja: "注釈", de: "Beschriften" },
  view: { en: "View", "zh-CN": "视图", ja: "表示", de: "Ansicht" },
  tools: { en: "Tools", "zh-CN": "工具", ja: "ツール", de: "Werkzeuge" },
  ai: { en: "AI", "zh-CN": "AI", ja: "AI", de: "KI" },
  settings: { en: "Settings", "zh-CN": "设置", ja: "設定", de: "Einstellungen" },
  window: { en: "Window", "zh-CN": "窗口", ja: "ウィンドウ", de: "Fenster" },
  help: { en: "Help", "zh-CN": "帮助", ja: "ヘルプ", de: "Hilfe" },
};

const COMMAND_CATEGORY_IDS = new Map<string, CommandCategoryId>();
for (const id of Object.keys(COMMAND_CATEGORY_LABELS) as CommandCategoryId[]) {
  COMMAND_CATEGORY_IDS.set(id, id);
  COMMAND_CATEGORY_IDS.set(COMMAND_CATEGORY_LABELS[id]["zh-CN"].toLowerCase(), id);
}

export function normalizeCommandCategoryId(category: CommandCategory | string): CommandCategoryId {
  return COMMAND_CATEGORY_IDS.get(category.trim().toLowerCase()) ?? "tools";
}

function resolveCommandCategoryLocale(locale?: string): CommandCategoryLocale {
  const language = locale?.split("-")[0].toLowerCase();
  return language === "en" || language === "ja" || language === "de" ? language : "zh-CN";
}

export function getCommandCategoryLabel(category: CommandCategory | string, locale?: string): string {
  return COMMAND_CATEGORY_LABELS[normalizeCommandCategoryId(category)][resolveCommandCategoryLocale(locale)];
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
      COMMAND_CATEGORY_LABELS[categoryId][categoryLocale],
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

export function parseShortcut(shortcut: string): NormalizedShortcut {
  const parts = shortcut.split("+").map((part) => part.trim());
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

export function matchesKeyboardEvent(
  shortcut: string,
  event: {
    readonly key: string;
    readonly ctrlKey: boolean;
    readonly metaKey: boolean;
    readonly shiftKey: boolean;
    readonly altKey: boolean;
  },
): boolean {
  const parsed = parseShortcut(shortcut);
  const hasMod = event.ctrlKey || event.metaKey;
  if (parsed.ctrlOrMeta !== hasMod) return false;
  if (parsed.shift !== event.shiftKey) return false;
  if (parsed.alt !== event.altKey) return false;

  const eventKey = event.key.toLowerCase();
  if (parsed.key === "esc" || parsed.key === "escape") {
    return eventKey === "escape";
  }
  if (parsed.key === "space") {
    return eventKey === " " || eventKey === "spacebar";
  }
  return eventKey === parsed.key;
}
