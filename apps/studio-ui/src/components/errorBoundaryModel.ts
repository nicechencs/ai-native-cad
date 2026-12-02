import { translateStudio } from "../core/i18n/catalog.ts";
import type { UiLogRecord } from "../sync/workbenchBackend.ts";
import { createTraceId } from "../utils/trace.ts";

export interface RenderErrorEvent {
  readonly event: "ui.error_boundary";
  readonly trace_id: string;
  readonly message: string;
  readonly name: string;
  readonly stack: string | null;
  readonly component_stack: string | null;
}

export interface ErrorBoundaryState {
  readonly error: Error | null;
  readonly traceId: string | null;
  readonly resetKey: number;
}

export function initialErrorBoundaryState(): ErrorBoundaryState {
  return { error: null, traceId: null, resetKey: 0 };
}

function safeReadErrorFields(
  error: unknown,
  fallbackMessage: string,
): { readonly message: string; readonly name: string; readonly stack: string | null } {
  try {
    if (error instanceof Error) {
      let name = "Error";
      try {
        name = typeof error.name === "string" && error.name ? error.name : "Error";
      } catch {
        name = "Error";
      }
      let message = "";
      try {
        message = typeof error.message === "string" ? error.message : String(error.message ?? "");
      } catch {
        message = "";
      }
      let stack: string | null = null;
      try {
        stack = typeof error.stack === "string" ? error.stack : null;
      } catch {
        stack = null;
      }
      return { message: message || fallbackMessage, name, stack };
    }
    if (typeof error === "string") {
      return { message: error || fallbackMessage, name: "Error", stack: null };
    }
    return { message: String(error) || fallbackMessage, name: "Error", stack: null };
  } catch {
    return { message: fallbackMessage, name: "Error", stack: null };
  }
}

export function deriveErrorBoundaryState(error: unknown): { readonly error: Error; readonly traceId: string } {
  const normalized =
    error instanceof Error
      ? error
      : new Error(typeof error === "string" ? error : translateStudio("common.errorBoundary.renderFailed"));
  return { error: normalized, traceId: createTraceId() };
}

export function formatRenderErrorEvent(
  traceId: string,
  error: unknown,
  componentStack: string | null | undefined,
): RenderErrorEvent {
  const fields = safeReadErrorFields(error, "Render error");
  return {
    event: "ui.error_boundary",
    trace_id: traceId,
    message: fields.message,
    name: fields.name,
    stack: fields.stack,
    component_stack: componentStack ?? null,
  };
}

/** Clear the captured error and render the same tree again. */
export function retryErrorBoundaryState(state: ErrorBoundaryState): ErrorBoundaryState {
  return { ...state, error: null, traceId: null };
}

/** Clear the error and remount the tree so workbench state starts over. */
export function resetErrorBoundaryState(state: ErrorBoundaryState): ErrorBoundaryState {
  return { error: null, traceId: null, resetKey: state.resetKey + 1 };
}

export function buildErrorBoundaryLogRecord(traceId: string, error: unknown): UiLogRecord {
  const fields = safeReadErrorFields(error, "");
  return {
    level: "error",
    operation: "ui.error_boundary",
    message: fields.message || fields.name || "Render error",
    error_type: fields.name || "Error",
    trace_id: traceId,
  };
}
