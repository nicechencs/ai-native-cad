import type { SupportedLocale } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../../core/i18n/catalog.ts";
import type {
  AiGenerateMode,
  AiProgressStep,
  AiRunFeedback,
  GeometryMetrics,
} from "../../types/scene.ts";

export interface DiffLine {
  readonly kind: "context" | "add" | "remove";
  readonly oldLine?: number;
  readonly newLine?: number;
  readonly text: string;
}

export interface KclDiffSummary {
  readonly added: number;
  readonly removed: number;
  readonly lines: readonly DiffLine[];
  readonly truncated: boolean;
}

export interface AiThreadItem {
  readonly id: string;
  readonly createdAt: number;
  readonly mode: AiGenerateMode;
  readonly prompt: string;
  readonly material: string;
  readonly method: string;
  readonly contextLabel?: string;
  readonly modelLabel: string;
  readonly status: "running" | "success" | "error" | "cancelled";
  readonly steps: readonly AiProgressStep[];
  readonly feedback?: AiRunFeedback;
  readonly undoRevision?: number;
}

export interface AiStarterPrompt {
  readonly id: string;
  readonly title: string;
  readonly tag: string;
  readonly mode: AiGenerateMode;
  readonly prompt: string;
}

const STARTER_PROMPTS = [
  { id: "nema17", tagKey: "ai.manufacturing.cnc3" },
  { id: "enclosure", tagKey: "ai.starter.enclosure.tag" },
  { id: "flange", tagKey: "ai.starter.flange.tag" },
] as const;

export function getAiStarterPrompts(locale?: SupportedLocale): readonly AiStarterPrompt[] {
  return STARTER_PROMPTS.map(({ id, tagKey }) => ({
    id,
    title: translateStudio(`ai.starter.${id}.title`, undefined, locale),
    tag: translateStudio(tagKey, undefined, locale),
    mode: "generate",
    prompt: translateStudio(`ai.starter.${id}.prompt`, undefined, locale),
  }));
}

export const AI_STARTER_PROMPTS = getAiStarterPrompts("zh-CN");

const QUICK_EDIT_IDS = ["fillet", "holes", "thicken", "pocket"] as const;

export function getAiQuickEditChips(locale?: SupportedLocale) {
  return QUICK_EDIT_IDS.map((id) => ({
    id,
    label: translateStudio(`ai.quickEdit.${id}.label`, undefined, locale),
    text: translateStudio(`ai.quickEdit.${id}.text`, undefined, locale),
  }));
}

const MAX_DIFF_MATRIX_CELLS = 160_000;

export function computeKclLineDiff(before: string, after: string): KclDiffSummary {
  const a = before.replace(/\r\n/g, "\n").split("\n");
  const b = after.replace(/\r\n/g, "\n").split("\n");

  if (a.length * b.length > MAX_DIFF_MATRIX_CELLS) {
    const lines: DiffLine[] = [
      ...a.slice(0, 60).map((text, idx) => ({ kind: "remove" as const, oldLine: idx + 1, text })),
      ...b.slice(0, 60).map((text, idx) => ({ kind: "add" as const, newLine: idx + 1, text })),
    ];
    return { added: b.length, removed: a.length, lines, truncated: true };
  }

  const m = a.length;
  const n = b.length;
  const dp: Uint32Array[] = Array.from({ length: m + 1 }, () => new Uint32Array(n + 1));

  for (let i = m - 1; i >= 0; i--) {
    for (let j = n - 1; j >= 0; j--) {
      if (a[i] === b[j]) {
        dp[i][j] = dp[i + 1][j + 1] + 1;
      } else {
        dp[i][j] = dp[i + 1][j] >= dp[i][j + 1] ? dp[i + 1][j] : dp[i][j + 1];
      }
    }
  }

  const allLines: DiffLine[] = [];
  let i = 0;
  let j = 0;
  let added = 0;
  let removed = 0;

  while (i < m && j < n) {
    if (a[i] === b[j]) {
      allLines.push({ kind: "context", oldLine: i + 1, newLine: j + 1, text: a[i] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      allLines.push({ kind: "remove", oldLine: i + 1, text: a[i] });
      removed++;
      i++;
    } else {
      allLines.push({ kind: "add", newLine: j + 1, text: b[j] });
      added++;
      j++;
    }
  }
  while (i < m) {
    allLines.push({ kind: "remove", oldLine: i + 1, text: a[i] });
    removed++;
    i++;
  }
  while (j < n) {
    allLines.push({ kind: "add", newLine: j + 1, text: b[j] });
    added++;
    j++;
  }

  // Keep changed lines plus 2 lines of surrounding context for readability.
  const keep = new Uint8Array(allLines.length);
  for (let idx = 0; idx < allLines.length; idx++) {
    if (allLines[idx].kind !== "context") {
      for (let k = Math.max(0, idx - 2); k <= Math.min(allLines.length - 1, idx + 2); k++) {
        keep[k] = 1;
      }
    }
  }

  const compact = allLines.filter((_line, idx) => keep[idx] === 1);
  const truncated = compact.length > 140;
  return {
    added,
    removed,
    lines: truncated ? compact.slice(0, 140) : compact,
    truncated,
  };
}

export interface MetricsDeltaSummary {
  readonly volumeBeforeCm3: number;
  readonly volumeAfterCm3: number;
  readonly volumeDeltaPct: number | null;
  readonly facesBefore: number;
  readonly facesAfter: number;
  readonly watertightAfter: boolean;
}

export function computeMetricsDelta(
  before: GeometryMetrics | undefined,
  after: GeometryMetrics | undefined,
): MetricsDeltaSummary | null {
  if (!after || after.face_count <= 0) return null;
  const volBefore = before ? before.volume_mm3 / 1000 : 0;
  const volAfter = after.volume_mm3 / 1000;
  const pct =
    before && before.volume_mm3 > 1e-6
      ? ((after.volume_mm3 - before.volume_mm3) / before.volume_mm3) * 100
      : null;
  return {
    volumeBeforeCm3: volBefore,
    volumeAfterCm3: volAfter,
    volumeDeltaPct: pct,
    facesBefore: before?.face_count ?? 0,
    facesAfter: after.face_count,
    watertightAfter: after.watertight,
  };
}

export function formatDurationMs(ms: number | undefined, locale?: SupportedLocale): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return "";
  if (ms < 1000) return translateStudio("ai.pipeline.durationMs", { value: String(Math.round(ms)) }, locale);
  return translateStudio("ai.pipeline.durationSeconds", { value: (ms / 1000).toFixed(1) }, locale);
}
