import type { SupportedLocale } from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../core/i18n/catalog.ts";
import type { PushNotificationInput, NotificationAction } from "../core/notifications/notificationStore.ts";
import type { WorkbenchModel } from "../sync/workbenchBackend.ts";
import type { CanonicalGraph } from "../types/graphIr.ts";

export const WORKBENCH_FILE = "model.kcl";

export type WorkbenchNotify = (input: PushNotificationInput) => void;

export type ApplySourceUpdate = (
  nextSource: string,
  options?: {
    readonly summary?: string;
    readonly recordHistory?: boolean;
    /** File open replaces the document. An in-editor edit does not. */
    readonly replaceDocument?: boolean;
    readonly graph?: CanonicalGraph;
    readonly previewModel?: WorkbenchModel;
  },
) => number | undefined;

export function sourceUndoAction(
  sourceRevision: number | undefined,
  locale?: SupportedLocale,
): NotificationAction | undefined {
  return sourceRevision === undefined
    ? undefined
    : { label: translateStudio("commands.action.edit.undo.title", undefined, locale), commandId: "edit.undo", sourceRevision };
}
