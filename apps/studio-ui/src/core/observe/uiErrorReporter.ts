import { OBSERVE_LIMITS, REDACTION_TOKENS } from "../../types/schemaConstants.ts";
import type { RuntimeLogLevel, UiLogRecord } from "../../../../../packages/workbench-shared/src/telemetry.ts";

const TRACE_ID_RE = /^[0-9a-f]{16}$|^[0-9a-f]{32}$/i;
const SAFE_OP_RE = /^[A-Za-z0-9_.:/-]{1,64}$/;
const SECRET_KEY_SUBSTR_RE = /(?:api[_-]?key|apikey|api-key|token|secret|password|passwd|authorization|credential)/i;

function isWordChar(ch: string | undefined): boolean {
  return ch !== undefined && /^[A-Za-z0-9_]$/.test(ch);
}

function isKeyIdentChar(ch: string | undefined): boolean {
  return ch !== undefined && /^[A-Za-z0-9_-]$/.test(ch);
}

function isTokenChar(ch: string | undefined): boolean {
  return ch !== undefined && /^[A-Za-z0-9_./+=-]$/.test(ch);
}

function startsKvAssignmentAfter(str: string, sepIdx: number, policy: "strong" | "whitespace"): boolean {
  let p = sepIdx + 1;
  while (p < str.length && " \t({[)}]".includes(str[p])) {
    p += 1;
  }
  if (
    p + 6 < str.length &&
    str.slice(p, p + 6).toLowerCase() === "bearer" &&
    (str[p + 6] === " " || str[p + 6] === "\t")
  ) {
    let v = p + 6;
    while (v < str.length && (str[v] === " " || str[v] === "\t")) {
      v += 1;
    }
    if (v < str.length && (str[v] === '"' || str[v] === "'" || (str[v] !== "=" && isTokenChar(str[v])))) {
      return true;
    }
  }
  let keyQuote: string | null = null;
  if (p < str.length && (str[p] === '"' || str[p] === "'")) {
    keyQuote = str[p];
    p += 1;
  }
  const identStart = p;
  while (p < str.length && isKeyIdentChar(str[p])) {
    p += 1;
  }
  const identEnd = p;
  if (identStart === identEnd || !/[A-Za-z]/.test(str.slice(identStart, identEnd))) {
    return false;
  }
  if (keyQuote !== null) {
    if (p >= str.length || str[p] !== keyQuote) {
      return false;
    }
    p += 1;
  }
  while (p < str.length && (str[p] === " " || str[p] === "\t")) {
    p += 1;
  }
  if (p >= str.length || (str[p] !== "=" && str[p] !== ":")) {
    return false;
  }
  p += 1;
  while (p < str.length && (str[p] === " " || str[p] === "\t")) {
    p += 1;
  }
  if (p >= str.length) {
    return false;
  }
  if (policy === "strong") {
    return !/\s/.test(str[p]);
  }
  return (
    str[p] === '"' ||
    str[p] === "'" ||
    (!/\s/.test(str[p]) && SECRET_KEY_SUBSTR_RE.test(str.slice(identStart, identEnd)))
  );
}

function redactUnquotedWindowsPaths(message: string): string {
  let out = "";
  let i = 0;
  while (i < message.length) {
    const isDriveRooted =
      i + 2 < message.length &&
      /[A-Za-z]/.test(message[i]) &&
      message[i + 1] === ":" &&
      (message[i + 2] === "/" || message[i + 2] === "\\");
    const isUnc = i + 1 < message.length && message[i] === "\\" && message[i + 1] === "\\";
    if ((i === 0 || !isWordChar(message[i - 1])) && (isUnc || isDriveRooted)) {
      let end = i;
      while (end < message.length) {
        const ch = message[end];
        if (ch === "\r" || ch === "\n" || ch === '"' || ch === "'" || ch === "<" || ch === ">" || ch === "|") {
          break;
        }
        if ((ch === "," || ch === ";") && startsKvAssignmentAfter(message, end, "strong")) {
          break;
        }
        if (
          (" \t({[)}]".includes(ch) || (ch === ":" && end > i + 2)) &&
          startsKvAssignmentAfter(message, end, "whitespace")
        ) {
          break;
        }
        end += 1;
      }
      out += REDACTION_TOKENS.PATH;
      i = end;
      continue;
    }
    out += message[i];
    i += 1;
  }
  return out;
}

function safeExtractRawText(raw: unknown): string {
  try {
    if (raw instanceof Error) {
      let msg = "";
      try {
        msg = typeof raw.message === "string" ? raw.message : String(raw.message ?? "");
      } catch {
        msg = "";
      }
      if (msg) return msg;
      try {
        const name = typeof raw.name === "string" ? raw.name : String(raw.name ?? "");
        return name || "Error";
      } catch {
        return "Error";
      }
    }
    if (typeof raw === "string") return raw;
    if (raw === null || raw === undefined) return "";
    return String(raw);
  } catch {
    return "Unknown UI error";
  }
}

function safeReadString(getter: () => unknown, fallback = ""): string {
  try {
    const val = getter();
    return typeof val === "string" ? val : fallback;
  } catch {
    return fallback;
  }
}

function truncateChars(value: string, limit: number): string {
  if (limit <= 0) return "";
  let count = 0;
  let end = 0;
  for (const ch of value) {
    if (count >= limit) break;
    count += 1;
    end += ch.length;
  }
  return end < value.length ? value.slice(0, end) : value;
}

/**
 * Defense-in-depth client-side message sanitization prior to IPC/HTTP submission.
 * Host sinks (`observe.rs` and `runtime-log-sink.mjs`) perform full grammatical redaction.
 */
export function sanitizeUiLogMessage(
  raw: unknown,
  limit: number = OBSERVE_LIMITS.MAX_LOG_MESSAGE_CHARS,
): string {
  const text = safeExtractRawText(raw);
  const afterQuotedPaths = text
    .replace(/\b[a-z][a-z\d+.-]*:\/\/[^\s<>"']+/gi, REDACTION_TOKENS.URL)
    .replace(/(["'])(?:\\\\|[a-z]:[\\/])[^\r\n]*?\1/gi, `$1${REDACTION_TOKENS.PATH}$1`);
  const redacted = redactUnquotedWindowsPaths(afterQuotedPaths)
    .replace(/(?<![\w/])\/(?:Users|home|etc|var|tmp|opt|private)\/[^\s"'<>|]*/g, REDACTION_TOKENS.PATH)
    .replace(
      /\b([\w-]*(?:api[_-]?key|apikey|token|secret|password|passwd|authorization|credential)[\w-]*["']?\s*[:=]\s*)(?:"[^"\r\n]*(?:"|$)|'[^'\r\n]*(?:'|$)|(?:bearer\s+|basic\s+)(?:"[^"\r\n]*(?:"|$)|'[^'\r\n]*(?:'|$)|[^\s,;}\]"']+)|[^\s,;}\]"']+)/gi,
      `$1${REDACTION_TOKENS.GENERIC}`,
    )
    .replace(/\bBearer\s+(?:"[^"\r\n]*(?:"|$)|'[^'\r\n]*(?:'|$)|[\w.+/=-]+)/gi, REDACTION_TOKENS.BEARER)
    .replace(/\b(?:sk-[\w-]{9,}|gh[pousr]_[\w]{10,}|eyJ[\w-]+\.[\w-]+\.[\w-]+)\b/g, REDACTION_TOKENS.GENERIC)
    .replace(/[\r\n\t\u0085]/g, " ")
    .trim();
  return truncateChars(redacted || "Unknown UI error", limit);
}

export interface UiErrorReporterOptions {
  readonly recordUiLog?: (event: UiLogRecord) => void | Promise<void>;
  readonly onDiagnosticEvent?: (level: RuntimeLogLevel, code?: string) => void;
  readonly now?: () => number;
  readonly maxEventsPerWindow?: number;
  readonly windowMs?: number;
  readonly dedupeMs?: number;
}

export interface UiErrorReporter {
  report(event: UiLogRecord, sourceError?: unknown): boolean;
  markObjectReported(sourceError: unknown): boolean;
  setDiagnosticEventListener(listener: ((level: RuntimeLogLevel, code?: string) => void) | undefined): void;
}

export function createUiErrorReporter(options: UiErrorReporterOptions = {}): UiErrorReporter {
  const now = options.now ?? (() => Date.now());
  const maxEventsPerWindow = Math.max(1, options.maxEventsPerWindow ?? 20);
  const windowMs = Math.max(100, options.windowMs ?? 10_000);
  const dedupeMs = Math.max(0, options.dedupeMs ?? 2_000);

  let diagnosticListener = options.onDiagnosticEvent;
  let activeDepth = 0;
  let lastKey = "";
  let lastKeyAt = -Infinity;
  const timestamps: number[] = [];
  const reportedObjects = new WeakSet<object>();

  const markObjectReported = (sourceError: unknown): boolean => {
    if (!sourceError || typeof sourceError !== "object") return true;
    if (reportedObjects.has(sourceError)) return false;
    reportedObjects.add(sourceError);
    return true;
  };

  const report = (event: UiLogRecord, sourceError?: unknown): boolean => {
    if (activeDepth > 0) return false;
    try {
      if (sourceError && typeof sourceError === "object") {
        if (reportedObjects.has(sourceError)) return false;
        reportedObjects.add(sourceError);
      }

      const currentNow = now();
      while (timestamps.length > 0 && currentNow - timestamps[0] >= windowMs) {
        timestamps.shift();
      }
      if (timestamps.length >= maxEventsPerWindow) {
        return false;
      }

      const rawOp = safeReadString(() => event.operation, "");
      const operation = SAFE_OP_RE.test(rawOp) ? rawOp : "ui.error";
      const rawMessage = (() => {
        try {
          return event.message;
        } catch {
          return "";
        }
      })();
      const message = sanitizeUiLogMessage(rawMessage !== "" ? rawMessage : sourceError);
      const rawCode = safeReadString(() => event.code, "").trim();
      const code = rawCode ? rawCode.slice(0, 64) : undefined;
      const level = (() => {
        try {
          return event.level || "error";
        } catch {
          return "error" as const;
        }
      })();
      const key = `${level}:${operation}:${code ?? ""}:${message}`;
      if (dedupeMs > 0 && key === lastKey && currentNow - lastKeyAt < dedupeMs) {
        return false;
      }

      timestamps.push(currentNow);
      lastKey = key;
      lastKeyAt = currentNow;

      const rawTraceId = safeReadString(() => event.trace_id, "").trim();
      const traceId = TRACE_ID_RE.test(rawTraceId) ? rawTraceId.toLowerCase() : undefined;
      const rawErrorType = safeReadString(() => event.error_type, "").trim();
      const errorType = rawErrorType ? sanitizeUiLogMessage(rawErrorType, 64) : undefined;

      const payload: UiLogRecord = {
        level,
        operation,
        message,
        ...(traceId ? { trace_id: traceId } : {}),
        ...(code ? { code } : {}),
        ...(errorType ? { error_type: errorType } : {}),
      };

      activeDepth += 1;
      try {
        diagnosticListener?.(payload.level, payload.code);
        if (options.recordUiLog) {
          void Promise.resolve(options.recordUiLog(payload)).catch(() => {});
        }
        return true;
      } catch {
        return false;
      } finally {
        activeDepth -= 1;
      }
    } catch {
      return false;
    }
  };

  return {
    report,
    markObjectReported,
    setDiagnosticEventListener(listener) {
      diagnosticListener = listener;
    },
  };
}

export interface GlobalErrorTarget {
  addEventListener(type: "error", listener: (event: ErrorEvent) => void): void;
  addEventListener(type: "unhandledrejection", listener: (event: PromiseRejectionEvent) => void): void;
  removeEventListener(type: "error", listener: (event: ErrorEvent) => void): void;
  removeEventListener(type: "unhandledrejection", listener: (event: PromiseRejectionEvent) => void): void;
}

function isErrorInstance(value: unknown): value is Error {
  try {
    return value instanceof Error;
  } catch {
    return false;
  }
}

export function installGlobalUiErrorHandlers(
  targetWindow: GlobalErrorTarget,
  reporter: UiErrorReporter,
): () => void {
  const onError = (event: ErrorEvent) => {
    let errObj: unknown;
    try {
      errObj = event.error;
    } catch {
      errObj = undefined;
    }
    const message = isErrorInstance(errObj)
      ? safeExtractRawText(errObj)
      : safeReadString(() => event.message, "") || "Unhandled window error";
    const errorType = isErrorInstance(errObj)
      ? safeReadString(() => errObj.name, "") || "Error"
      : "WindowError";
    reporter.report(
      {
        level: "error",
        operation: "ui.window_error",
        message,
        error_type: errorType,
      },
      errObj,
    );
  };

  const onUnhandledRejection = (event: PromiseRejectionEvent) => {
    let reason: unknown;
    try {
      reason = event.reason;
    } catch {
      reason = undefined;
    }
    const message = isErrorInstance(reason)
      ? safeExtractRawText(reason)
      : typeof reason === "string"
        ? reason
        : "Unhandled promise rejection";
    const errorType = isErrorInstance(reason)
      ? safeReadString(() => reason.name, "") || "UnhandledRejection"
      : "UnhandledRejection";
    reporter.report(
      {
        level: "error",
        operation: "ui.unhandled_rejection",
        message,
        error_type: errorType,
      },
      reason,
    );
  };

  targetWindow.addEventListener("error", onError);
  targetWindow.addEventListener("unhandledrejection", onUnhandledRejection);

  return () => {
    targetWindow.removeEventListener("error", onError);
    targetWindow.removeEventListener("unhandledrejection", onUnhandledRejection);
  };
}

let sharedReporter: UiErrorReporter | null = null;
let sharedDiagnosticListener: ((level: RuntimeLogLevel, code?: string) => void) | undefined;

export function registerSharedUiErrorReporter(reporter: UiErrorReporter | null): void {
  sharedReporter = reporter;
  if (sharedReporter && sharedDiagnosticListener) {
    sharedReporter.setDiagnosticEventListener(sharedDiagnosticListener);
  }
}

export function getSharedUiErrorReporter(): UiErrorReporter | null {
  return sharedReporter;
}

export function setSharedUiErrorDiagnosticListener(
  listener: ((level: RuntimeLogLevel, code?: string) => void) | undefined,
): void {
  sharedDiagnosticListener = listener;
  sharedReporter?.setDiagnosticEventListener(listener);
}
