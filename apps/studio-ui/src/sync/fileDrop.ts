import { translateStudio } from "../core/i18n/catalog.ts";
import {
  DESKTOP_FILE_DRAG_STATE_EVENT,
  DESKTOP_FILE_DROP_EVENT,
  type DesktopDroppedFileInfo,
  type DesktopFileDragStateEvent,
  type DesktopFileDropEvent,
} from "./workbenchBackend.ts";

export interface FileDropOverlayState {
  readonly mode: "valid" | "unsupported";
  readonly title: string;
  readonly detail: string;
  readonly primaryFileName?: string;
}

export type BrowserFileDropDecision<T extends { readonly name: string } = File> =
  | { readonly kind: "empty" }
  | { readonly kind: "unsupported"; readonly title: string; readonly detail: string }
  | { readonly kind: "open"; readonly file: T; readonly extraNoticeDetail?: string };

export type DesktopFileDropDecision =
  | { readonly kind: "empty" }
  | { readonly kind: "unsupported"; readonly title: string; readonly detail: string }
  | {
      readonly kind: "open";
      readonly dropId: string;
      readonly primaryFileName?: string;
      readonly extraNoticeDetail?: string;
    };

export interface DesktopEventPayload {
  readonly payload: unknown;
}

export type DesktopEventUnlisten = () => void;

export type DesktopEventListen = (
  event: string,
  handler: (event: DesktopEventPayload) => void,
) => Promise<DesktopEventUnlisten> | DesktopEventUnlisten;

interface TauriEventHost {
  readonly __TAURI__?: {
    readonly event?: {
      readonly listen?: DesktopEventListen;
    };
  };
  readonly __TAURI_INTERNALS__?: {
    readonly invoke?: (cmd: string, args?: object) => Promise<unknown>;
    readonly transformCallback?: (callback: (event: DesktopEventPayload) => void, once?: boolean) => number;
  };
}

const WINDOWS_DEVICE_NAMES = new Set([
  "CON",
  "PRN",
  "AUX",
  "NUL",
  "CONIN$",
  "CONOUT$",
]);

function isWindowsReservedName(leaf: string): boolean {
  const stem = (leaf.split(".")[0] ?? "").trimEnd().toUpperCase();
  if (WINDOWS_DEVICE_NAMES.has(stem)) return true;
  const match = /^(COM|LPT)([1-9])$/.exec(stem);
  return match !== null;
}

/** Validates a leaf `.aicad` file name without exposing or accepting path segments. */
export function isAicadFileName(fileName: string): boolean {
  const trimmed = fileName.trim();
  if (
    !trimmed ||
    trimmed.length > 255 ||
    trimmed.includes("/") ||
    trimmed.includes("\\") ||
    trimmed.includes("..") ||
    trimmed.includes(":") ||
    trimmed.endsWith(" ") ||
    trimmed.endsWith(".")
  ) {
    return false;
  }
  for (let i = 0; i < trimmed.length; i += 1) {
    const code = trimmed.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return false;
    if ('<>"|?*'.includes(trimmed[i]!)) return false;
  }
  if (isWindowsReservedName(trimmed)) return false;
  const lower = trimmed.toLowerCase();
  return lower.endsWith(".aicad") && lower !== ".aicad";
}

/** Returns true only when the browser drag payload carries OS files (ignores internal UI drags). */
export function hasFileDragPayload(
  dataTransfer: { readonly types?: ArrayLike<string> | null } | null | undefined,
): boolean {
  const types = dataTransfer?.types;
  if (!types) return false;
  for (let i = 0; i < types.length; i += 1) {
    if (types[i] === "Files") return true;
  }
  return false;
}

function summarizeUnsupportedNames(names: readonly string[]): string {
  const cleaned = names.map((name) => name.trim()).filter((name) => name.length > 0);
  const preview = cleaned.slice(0, 2).join(translateStudio("workbench.fileDrop.listSeparator"));
  const suffix = cleaned.length > 2
    ? translateStudio("workbench.fileDrop.moreFilesSuffix", { count: cleaned.length })
    : "";
  const prefix = preview
    ? translateStudio("workbench.fileDrop.skippedPrefix", { names: preview, suffix })
    : "";
  return `${prefix}${translateStudio("workbench.fileDrop.importHint")}`;
}

export function buildBrowserDragOverlay(): FileDropOverlayState {
  return {
    mode: "valid",
    title: translateStudio("workbench.fileDrop.validTitle"),
    detail: translateStudio("workbench.fileDrop.validDetail"),
  };
}

export function buildDesktopDragOverlay(event: DesktopFileDragStateEvent): FileDropOverlayState | null {
  if (event.phase === "leave" || event.total_count <= 0) {
    return null;
  }
  if (event.aicad_count > 0) {
    const primary = event.files.find((file) => file.supported)?.name;
    const detail = event.total_count > 1 && primary
      ? translateStudio("workbench.fileDrop.multiDetail", { name: primary, count: event.total_count })
      : primary ?? translateStudio("workbench.fileDrop.validDetail");
    return {
      mode: "valid",
      title: translateStudio("workbench.fileDrop.validTitle"),
      detail,
      ...(primary ? { primaryFileName: primary } : {}),
    };
  }
  return {
    mode: "unsupported",
    title: translateStudio("workbench.fileDrop.unsupportedTitle"),
    detail: summarizeUnsupportedNames(event.files.map((file) => file.name)),
  };
}

export function classifyBrowserFileDrop<T extends { readonly name: string }>(
  files: readonly T[],
): BrowserFileDropDecision<T> {
  if (files.length === 0) {
    return { kind: "empty" };
  }
  const primary = files.find((file) => isAicadFileName(file.name));
  if (!primary) {
    return {
      kind: "unsupported",
      title: translateStudio("workbench.fileDrop.unsupportedTitle"),
      detail: summarizeUnsupportedNames(files.map((file) => file.name)),
    };
  }
  return {
    kind: "open",
    file: primary,
    ...(files.length > 1
      ? { extraNoticeDetail: translateStudio("workbench.fileDrop.ignoredExtra", { count: files.length - 1 }) }
      : {}),
  };
}

export function classifyDesktopFileDrop(event: DesktopFileDropEvent): DesktopFileDropDecision {
  if (event.total_count <= 0) {
    return { kind: "empty" };
  }
  if (!event.drop_id || event.aicad_count <= 0) {
    return {
      kind: "unsupported",
      title: translateStudio("workbench.fileDrop.unsupportedTitle"),
      detail: summarizeUnsupportedNames(event.files.map((file) => file.name)),
    };
  }
  const primary = event.primary_aicad_name ?? event.files.find((file) => file.supported)?.name;
  return {
    kind: "open",
    dropId: event.drop_id,
    ...(primary ? { primaryFileName: primary } : {}),
    ...(event.total_count > 1
      ? { extraNoticeDetail: translateStudio("workbench.fileDrop.ignoredExtra", { count: event.total_count - 1 }) }
      : {}),
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function parseDroppedFileList(value: unknown): readonly DesktopDroppedFileInfo[] | null {
  if (!Array.isArray(value)) return null;
  const out: DesktopDroppedFileInfo[] = [];
  for (const entry of value) {
    if (!isRecord(entry)) return null;
    if (typeof entry.name !== "string" || typeof entry.supported !== "boolean") return null;
    out.push({ name: entry.name, supported: entry.supported });
  }
  return out;
}

export function parseDesktopFileDragStateEvent(payload: unknown): DesktopFileDragStateEvent | null {
  if (!isRecord(payload)) return null;
  if (payload.phase !== "enter" && payload.phase !== "leave") return null;
  const files = parseDroppedFileList(payload.files);
  if (!files || !isNonNegativeInt(payload.aicad_count) || !isNonNegativeInt(payload.total_count)) {
    return null;
  }
  return {
    phase: payload.phase,
    files,
    aicad_count: payload.aicad_count,
    total_count: payload.total_count,
  };
}

export function parseDesktopFileDropEvent(payload: unknown): DesktopFileDropEvent | null {
  if (!isRecord(payload)) return null;
  const files = parseDroppedFileList(payload.files);
  if (!files || !isNonNegativeInt(payload.aicad_count) || !isNonNegativeInt(payload.total_count)) {
    return null;
  }
  const dropId =
    payload.drop_id === null || payload.drop_id === undefined
      ? null
      : typeof payload.drop_id === "string" && payload.drop_id.trim().length > 0
        ? payload.drop_id
        : null;
  if (payload.drop_id !== null && payload.drop_id !== undefined && dropId === null) {
    return null;
  }
  const primaryName =
    payload.primary_aicad_name === null || payload.primary_aicad_name === undefined
      ? null
      : typeof payload.primary_aicad_name === "string"
        ? payload.primary_aicad_name
        : null;
  if (
    payload.primary_aicad_name !== null &&
    payload.primary_aicad_name !== undefined &&
    primaryName === null
  ) {
    return null;
  }
  return {
    drop_id: dropId,
    files,
    aicad_count: payload.aicad_count,
    total_count: payload.total_count,
    primary_aicad_name: primaryName,
  };
}

/**
 * Subscribe to host-emitted desktop drag-and-drop events.
 * Safe in browser standalone mode (returns a no-op unsubscribe) and React StrictMode.
 */
export function subscribeDesktopFileDrop(
  handlers: {
    readonly onDragState: (event: DesktopFileDragStateEvent) => void;
    readonly onDrop: (event: DesktopFileDropEvent) => void;
  },
  listen: DesktopEventListen | null = defaultDesktopListen(),
): DesktopEventUnlisten {
  if (!listen) return () => {};

  let closed = false;
  const unlisteners: DesktopEventUnlisten[] = [];

  const register = (
    eventName: string,
    deliver: (payload: unknown) => void,
  ) => {
    try {
      const pending = listen(eventName, (event) => {
        if (closed) return;
        deliver(event.payload);
      });
      if (isPromise(pending)) {
        void pending.then(
          (stop) => {
            if (closed) {
              try {
                stop();
              } catch {
                // Ignore cleanup error after unmount.
              }
            } else {
              unlisteners.push(stop);
            }
          },
          () => {},
        );
      } else {
        unlisteners.push(pending);
      }
    } catch {
      // Host listener registration failed; degrade gracefully.
    }
  };

  register(DESKTOP_FILE_DRAG_STATE_EVENT, (payload) => {
    const parsed = parseDesktopFileDragStateEvent(payload);
    if (parsed) handlers.onDragState(parsed);
  });

  register(DESKTOP_FILE_DROP_EVENT, (payload) => {
    const parsed = parseDesktopFileDropEvent(payload);
    if (parsed) handlers.onDrop(parsed);
  });

  return () => {
    closed = true;
    for (const stop of unlisteners.splice(0, unlisteners.length)) {
      try {
        stop();
      } catch {
        // The webview may already have dropped the listener.
      }
    }
  };
}

function defaultDesktopListen(): DesktopEventListen | null {
  try {
    const host = (globalThis as { window?: TauriEventHost }).window ?? null;
    const eventApi = host?.__TAURI__?.event;
    if (eventApi && typeof eventApi.listen === "function") {
      const listen = eventApi.listen;
      return (event, handler) => listen.call(eventApi, event, handler);
    }
    const internals = host?.__TAURI_INTERNALS__;
    if (typeof internals?.invoke === "function" && typeof internals.transformCallback === "function") {
      return (event, handler) => listenWithInternals(internals, event, handler);
    }
    return null;
  } catch {
    return null;
  }
}

function listenWithInternals(
  internals: NonNullable<TauriEventHost["__TAURI_INTERNALS__"]>,
  event: string,
  handler: (event: DesktopEventPayload) => void,
): Promise<DesktopEventUnlisten> {
  const callbackId = internals.transformCallback!(handler);
  return internals
    .invoke!("plugin:event|listen", {
      event,
      target: { kind: "Any" },
      handler: callbackId,
    })
    .then((eventId) => () => {
      void Promise.resolve(internals.invoke!("plugin:event|unlisten", { event, eventId })).catch(() => {});
    })
    .catch((error) => {
      console.warn("Desktop file drop event listen failed; continuing without native drop overlay.", error);
      return () => {};
    });
}

function isPromise<T>(value: Promise<T> | T): value is Promise<T> {
  return typeof (value as Promise<T> | undefined)?.then === "function";
}
