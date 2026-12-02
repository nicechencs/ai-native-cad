import type { SupportedLocale } from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../core/i18n/catalog.ts";
import type { NotificationLevel } from "../core/notifications/notificationStore.ts";

export interface QuickFeatureNotice {
  readonly level: NotificationLevel;
  readonly title: string;
  readonly source: string;
}

/**
 * A quick feature is only a success after the kernel accepts the edited
 * source. Submitting the text edit is still pending.
 */
export function quickFeatureNotice(
  phase: "submitted" | "compiled",
  summary: string,
  diagnosticsStatus: "ok" | "error" | undefined,
  locale?: SupportedLocale,
): QuickFeatureNotice | null {
  if (phase !== "compiled" || diagnosticsStatus !== "ok" || summary.trim() === "") return null;
  return {
    level: "success",
    title: summary,
    source: translateStudio("common.workbenchAction.quickModeling", undefined, locale),
  };
}

export function geometryAvailabilityBadge(input: {
  readonly pending: boolean;
  readonly faceCount: number;
  readonly diagnosticsStatus: "ok" | "error";
  readonly watertight: boolean;
  readonly kernelAuthoritative?: boolean;
}, locale?: SupportedLocale): string {
  if (input.pending) return translateStudio("common.rightPanel.compiling", undefined, locale);
  if (input.faceCount <= 0) return translateStudio("common.rightPanel.noModel", undefined, locale);
  if (input.diagnosticsStatus === "error") return translateStudio("common.rightPanel.featureInactive", undefined, locale);
  if (input.kernelAuthoritative === false) {
    return translateStudio(
      input.watertight ? "common.rightPanel.closedPreview" : "common.rightPanel.openPreview",
      undefined,
      locale,
    );
  }
  return translateStudio(
    input.watertight ? "common.rightPanel.watertight" : "common.rightPanel.notWatertight",
    undefined,
    locale,
  );
}

export function exportBlockedDetail(input: {
  readonly pending: boolean;
  readonly faceCount: number;
  readonly diagnosticsStatus: "ok" | "error";
  /** True only when the mesh and metrics on screen are the last accepted solid. */
  readonly showingLastAccepted?: boolean;
}, locale?: SupportedLocale): string | null {
  if (input.pending) return translateStudio("drawing.export.compiling", undefined, locale);
  if (input.diagnosticsStatus === "error" && input.showingLastAccepted && input.faceCount > 0) {
    return translateStudio("drawing.export.lastAccepted", undefined, locale);
  }
  if (input.faceCount <= 0) return translateStudio("drawing.export.noMesh", undefined, locale);
  if (input.diagnosticsStatus === "error") return translateStudio("drawing.export.featureFailed", undefined, locale);
  return null;
}
