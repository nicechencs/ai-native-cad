import { randomBytes } from "node:crypto";
import { appendFileSync, mkdirSync, renameSync, rmSync, statSync } from "node:fs";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import * as runtimeLogSink from "../runtime-log-sink.mjs";

const MAX_UI_LOG_BYTES = 10 * 1024 * 1024;
const UI_LOG_ARCHIVES = 5;
const DEFAULT_LOG_DIR_QUOTA_BYTES = 62_914_560;
const RUN_MODES = new Set(["online", "intranet-relay", "airgapped"]);
const LOG_LEVELS = new Set(["error", "warn", "info", "debug", "trace"]);
const RUNTIME_CODES = new Set([
  "R010_GPU_FALLBACK",
  "R011_IPC_FAILED",
  "R012_KERNEL_NATIVE",
  "R013_EMPTY_ISOSURFACE",
  "R014_VLM_DEGRADED",
  "R015_DAEMON_RECONNECT",
  "R016_IO_ERROR",
  "R017_NON_INTERACTIVE_DISPLAY",
]);
const SAFE_TOKEN_RE = /^[A-Za-z0-9_.-]{1,64}$/;
const SAFE_ID_RE = /^[0-9A-Za-z_-]{8,64}$/;
const SPAN_ID_RE = /^[0-9A-Za-z_-]{8,64}$/;
const SESSION_DURATION_BUCKETS = new Set(["<1m", "1-5m", "5-15m", "15-60m", ">60m"]);

function isTruthyEnv(value) {
  return ["1", "true", "yes", "on"].includes(String(value ?? "").trim().toLowerCase());
}
const OS_KINDS = new Set(["windows", "macos", "linux", "other"]);
const ARCH_KINDS = new Set(["x86_64", "aarch64", "other"]);
const CPU_CORES_BUCKETS = new Set(["1-2", "3-4", "5-8", "9-16", "17+"]);
const GPU_BACKENDS = new Set(["vulkan", "dx12", "metal", "gl", "webgpu", "cpu", "unknown"]);
const MODEL_SCALE_BUCKETS = new Set(["empty", "small", "medium", "large", "xlarge"]);

function isPlainObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonNegativeInt(value) {
  return Number.isSafeInteger(value) && value >= 0;
}

function truncateChars(text, limit) {
  if (text.length <= limit) return text;
  const chars = Array.from(text);
  return chars.length > limit ? `${chars.slice(0, limit - 1).join("")}…` : text;
}

const SECRET_KEY_SUBSTR_RE = /(?:api[_-]?key|apikey|api-key|token|secret|password|passwd|authorization|credential)/i;

function isWordChar(ch) {
  return ch !== undefined && /^[A-Za-z0-9_]$/.test(ch);
}

function isKeyIdentChar(ch) {
  return ch !== undefined && /^[A-Za-z0-9_-]$/.test(ch);
}

function isTokenChar(ch) {
  return ch !== undefined && /^[A-Za-z0-9_./+=-]$/.test(ch);
}

function startsKvAssignmentAfter(str, sepIdx, policy) {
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
  let keyQuote = null;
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

function redactUnquotedWindowsPaths(message) {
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
      out += "<redacted-path>";
      i = end;
      continue;
    }
    out += message[i];
    i += 1;
  }
  return out;
}

function fallbackSanitizeText(value, limit = 512) {
  if (typeof value !== "string") return "";
  const afterQuotedPaths = value
    .replace(/\b[a-z][a-z\d+.-]*:\/\/[^\s<>"']+/gi, "<redacted-url>")
    .replace(/(["'])(?:\\\\|[a-z]:[\\/])[^\r\n]*?\1/gi, "$1<redacted-path>$1");
  const redacted = redactUnquotedWindowsPaths(afterQuotedPaths)
    .replace(/(?<!<external>)(?<![\w/])\/(?:Users|home|etc|var|tmp|opt|private)\/[^\s"'<>|]*/g, "<redacted-path>")
    .replace(
      /\b([\w-]*(?:api[_-]?key|apikey|token|secret|password|passwd|authorization|credential)[\w-]*["']?\s*[:=]\s*)(?:"[^"\r\n]*"|'[^'\r\n]*'|(?:bearer\s+|basic\s+)?[^\s,;}\]"']+)/gi,
      "$1<redacted>",
    )
    .replace(/\bBearer\s+[\w.+/=-]+/gi, "Bearer <redacted>")
    .replace(/\b(?:sk-[\w-]{9,}|gh[pousr]_[\w]{10,}|eyJ[\w-]+\.[\w-]+\.[\w-]+)\b/g, "<redacted>")
    .replace(/[\r\n\t]/g, " ");
  return truncateChars(redacted, limit);
}

function sanitizeText(value, limit = 512) {
  if (typeof runtimeLogSink.sanitizeText === "function") {
    return runtimeLogSink.sanitizeText(value, limit);
  }
  return fallbackSanitizeText(value, limit);
}

function userDataBase(env) {
  if (process.platform === "win32") {
    return env.LOCALAPPDATA?.trim() || env.APPDATA?.trim() || os.tmpdir();
  }
  if (process.platform === "darwin") {
    const home = env.HOME?.trim() || os.homedir();
    return path.join(home, "Library", "Application Support");
  }
  const xdg = env.XDG_DATA_HOME?.trim();
  if (xdg) return xdg;
  const home = env.HOME?.trim() || os.homedir();
  return path.join(home, ".local", "share");
}

export function resolveTelemetryDir(options = {}, env = process.env) {
  if (options.telemetryDir?.trim()) return path.resolve(options.telemetryDir.trim());
  if (env.AICAD_TELEMETRY_DIR?.trim()) return path.resolve(env.AICAD_TELEMETRY_DIR.trim());
  if (env.AICAD_STATE_DIR?.trim()) return path.join(path.resolve(env.AICAD_STATE_DIR.trim()), "telemetry");
  if (env.AICAD_DATA_DIR?.trim()) return path.join(path.resolve(env.AICAD_DATA_DIR.trim()), "telemetry");
  return path.join(userDataBase(env), "aicad", "telemetry");
}

export function resolveLogDir(options = {}, env = process.env) {
  if (options.logDir?.trim()) return path.resolve(options.logDir.trim());
  if (env.AICAD_LOG_DIR?.trim()) return path.resolve(env.AICAD_LOG_DIR.trim());
  return path.join(userDataBase(env), "aicad", "logs");
}

function rotateFile(file) {
  rmSync(`${file}.${UI_LOG_ARCHIVES}`, { force: true });
  for (let index = UI_LOG_ARCHIVES - 1; index >= 1; index -= 1) {
    try {
      renameSync(`${file}.${index}`, `${file}.${index + 1}`);
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
  }
  renameSync(file, `${file}.1`);
}

function isForbiddenTelemetryArtifact(name) {
  const lower = name.toLowerCase();
  return (
    lower.startsWith("usage-summary") ||
    lower.startsWith("usage_summary") ||
    lower.includes("usage-summary") ||
    lower.includes("usage_summary") ||
    lower.startsWith("telemetry") ||
    lower.startsWith("settings") ||
    lower.startsWith("breaker") ||
    lower.startsWith("spool") ||
    lower === "readme_privacy.txt" ||
    lower.includes("readme_privacy")
  );
}

function isLogJsonlFilename(name) {
  if (isForbiddenTelemetryArtifact(name)) return false;
  if (name.endsWith(".jsonl")) return true;
  const idx = name.lastIndexOf(".jsonl.");
  if (idx > 0) {
    const suffix = name.slice(idx + ".jsonl.".length);
    return suffix.length > 0 && /^\d+$/.test(suffix);
  }
  return false;
}

function isUiLogFilename(name) {
  return (
    isLogJsonlFilename(name) &&
    (name === "studio-ui.jsonl" || name.startsWith("studio-ui.") || name.startsWith("studio-ui-"))
  );
}

function isCrashSummaryFilename(name) {
  return !isForbiddenTelemetryArtifact(name) && name.startsWith("crash-") && name.endsWith(".json");
}

function assertAllowedKeys(obj, allowed, label, httpError) {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) {
      throw httpError(400, `Unexpected field '${key}' in ${label}`);
    }
  }
}

function validateCounterMap(map, label, httpError) {
  if (!isPlainObject(map)) {
    throw httpError(400, `${label} must be an object`);
  }
  for (const [key, val] of Object.entries(map)) {
    if (!SAFE_TOKEN_RE.test(key)) {
      throw httpError(400, `${label} contains invalid token key '${sanitizeText(key, 64)}'`);
    }
    if (!isNonNegativeInt(val)) {
      throw httpError(400, `${label}.${key} must be a non-negative integer`);
    }
  }
}

function validatePreferencesSnapshot(prefs, httpError) {
  if (!isPlainObject(prefs)) {
    throw httpError(400, "preferences_snapshot must be an object");
  }
  assertAllowedKeys(
    prefs,
    new Set([
      "mouse_preset",
      "selection_rule",
      "layout_preset",
      "theme",
      "custom_shortcut_commands",
      "radial_menu_commands",
    ]),
    "preferences_snapshot",
    httpError,
  );
  for (const field of ["mouse_preset", "selection_rule", "layout_preset", "theme"]) {
    if (prefs[field] !== undefined) {
      if (typeof prefs[field] !== "string" || !SAFE_TOKEN_RE.test(prefs[field])) {
        throw httpError(400, `preferences_snapshot.${field} must be a safe token`);
      }
    }
  }
  for (const field of ["custom_shortcut_commands", "radial_menu_commands"]) {
    if (prefs[field] !== undefined) {
      if (
        !Array.isArray(prefs[field]) ||
        prefs[field].length > 64 ||
        !prefs[field].every((item) => typeof item === "string" && SAFE_TOKEN_RE.test(item))
      ) {
        throw httpError(400, `preferences_snapshot.${field} must be an array of <= 64 safe tokens`);
      }
    }
  }
}

function validateSessionRollupPayload(body, httpError) {
  if (!isPlainObject(body)) {
    throw httpError(400, "Telemetry rollup body must be a JSON object");
  }
  assertAllowedKeys(body, new Set(["session_rollup", "environment", "counts"]), "rollup payload", httpError);

  const rollup = body.session_rollup;
  if (!isPlainObject(rollup)) {
    throw httpError(400, "session_rollup object is required");
  }
  assertAllowedKeys(
    rollup,
    new Set([
      "session_duration_bucket",
      "active_rhythm",
      "commands",
      "preferences_snapshot",
      "ai_mcp_habits",
      "interop",
    ]),
    "session_rollup",
    httpError,
  );

  if (!SESSION_DURATION_BUCKETS.has(rollup.session_duration_bucket)) {
    throw httpError(400, "Invalid session_rollup.session_duration_bucket");
  }

  if (!isPlainObject(rollup.active_rhythm)) {
    throw httpError(400, "session_rollup.active_rhythm is required");
  }
  assertAllowedKeys(
    rollup.active_rhythm,
    new Set(["active_buckets", "idle_buckets", "edit_burst_count"]),
    "active_rhythm",
    httpError,
  );
  for (const k of ["active_buckets", "idle_buckets", "edit_burst_count"]) {
    if (!isNonNegativeInt(rollup.active_rhythm[k])) {
      throw httpError(400, `active_rhythm.${k} must be a non-negative integer`);
    }
  }

  if (!isPlainObject(rollup.commands)) {
    throw httpError(400, "session_rollup.commands is required");
  }
  assertAllowedKeys(
    rollup.commands,
    new Set(["counts_by_id", "source_counts", "disabled_hits", "undo_within_30s_count"]),
    "commands",
    httpError,
  );
  validateCounterMap(rollup.commands.counts_by_id, "commands.counts_by_id", httpError);
  validateCounterMap(rollup.commands.source_counts, "commands.source_counts", httpError);
  if (!isNonNegativeInt(rollup.commands.disabled_hits) || !isNonNegativeInt(rollup.commands.undo_within_30s_count)) {
    throw httpError(400, "commands counts must be non-negative integers");
  }

  if (rollup.preferences_snapshot !== undefined) {
    validatePreferencesSnapshot(rollup.preferences_snapshot, httpError);
  }

  if (!isPlainObject(rollup.ai_mcp_habits)) {
    throw httpError(400, "session_rollup.ai_mcp_habits is required");
  }
  assertAllowedKeys(
    rollup.ai_mcp_habits,
    new Set([
      "generate_count",
      "edit_count",
      "point_select_count",
      "preview_accept_count",
      "preview_discard_count",
      "repair_rounds_histogram",
      "tri_verdict_counts",
      "mcp_tool_counts",
    ]),
    "ai_mcp_habits",
    httpError,
  );
  for (const k of [
    "generate_count",
    "edit_count",
    "point_select_count",
    "preview_accept_count",
    "preview_discard_count",
  ]) {
    if (!isNonNegativeInt(rollup.ai_mcp_habits[k])) {
      throw httpError(400, `ai_mcp_habits.${k} must be a non-negative integer`);
    }
  }
  validateCounterMap(rollup.ai_mcp_habits.repair_rounds_histogram, "ai_mcp_habits.repair_rounds_histogram", httpError);
  validateCounterMap(rollup.ai_mcp_habits.tri_verdict_counts, "ai_mcp_habits.tri_verdict_counts", httpError);
  validateCounterMap(rollup.ai_mcp_habits.mcp_tool_counts, "ai_mcp_habits.mcp_tool_counts", httpError);

  if (!isPlainObject(rollup.interop)) {
    throw httpError(400, "session_rollup.interop is required");
  }
  assertAllowedKeys(
    rollup.interop,
    new Set(["import_counts_by_format", "export_counts_by_format", "duration_buckets", "cancel_counts"]),
    "interop",
    httpError,
  );
  validateCounterMap(rollup.interop.import_counts_by_format, "interop.import_counts_by_format", httpError);
  validateCounterMap(rollup.interop.export_counts_by_format, "interop.export_counts_by_format", httpError);
  validateCounterMap(rollup.interop.duration_buckets, "interop.duration_buckets", httpError);
  validateCounterMap(rollup.interop.cancel_counts, "interop.cancel_counts", httpError);

  if (body.environment !== undefined) {
    if (!isPlainObject(body.environment)) {
      throw httpError(400, "environment must be an object");
    }
    assertAllowedKeys(
      body.environment,
      new Set([
        "os",
        "arch",
        "cpu_cores_bucket",
        "gpu_backend",
        "occt_available",
        "gpu_fallback_count",
        "model_scale_bucket",
      ]),
      "environment",
      httpError,
    );
    if (body.environment.os !== undefined && !OS_KINDS.has(body.environment.os)) {
      throw httpError(400, "Invalid environment.os");
    }
    if (body.environment.arch !== undefined && !ARCH_KINDS.has(body.environment.arch)) {
      throw httpError(400, "Invalid environment.arch");
    }
    if (body.environment.cpu_cores_bucket !== undefined && !CPU_CORES_BUCKETS.has(body.environment.cpu_cores_bucket)) {
      throw httpError(400, "Invalid environment.cpu_cores_bucket");
    }
    if (body.environment.gpu_backend !== undefined && !GPU_BACKENDS.has(body.environment.gpu_backend)) {
      throw httpError(400, "Invalid environment.gpu_backend");
    }
    if (body.environment.occt_available !== undefined && typeof body.environment.occt_available !== "boolean") {
      throw httpError(400, "Invalid environment.occt_available");
    }
    if (body.environment.gpu_fallback_count !== undefined && !isNonNegativeInt(body.environment.gpu_fallback_count)) {
      throw httpError(400, "Invalid environment.gpu_fallback_count");
    }
    if (body.environment.model_scale_bucket !== undefined && !MODEL_SCALE_BUCKETS.has(body.environment.model_scale_bucket)) {
      throw httpError(400, "Invalid environment.model_scale_bucket");
    }
  }

  if (body.counts !== undefined) {
    if (!isPlainObject(body.counts)) {
      throw httpError(400, "counts must be an object");
    }
    assertAllowedKeys(
      body.counts,
      new Set(["error_events", "warn_events", "crash_summaries", "dropped_log_events"]),
      "counts",
      httpError,
    );
    for (const k of ["error_events", "warn_events", "crash_summaries", "dropped_log_events"]) {
      if (body.counts[k] !== undefined && !isNonNegativeInt(body.counts[k])) {
        throw httpError(400, `counts.${k} must be a non-negative integer`);
      }
    }
  }
}

export function createTelemetryRoutes({
  options = {},
  readJsonBody,
  sendJson,
  httpError,
  workspaceRoot,
  canonicalProjectPath,
  resolveCadCliBinary,
  execFileAsync,
  currentTraceId,
}) {
  const baseEnv = options.env ?? process.env;
  const telemetryDir = resolveTelemetryDir(options, baseEnv);
  const logDir = resolveLogDir(options, baseEnv);
  let latestSubmittedRollup = null;

  async function withTempRollupFile(payload, fn) {
    const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-rollup-"));
    try {
      const rollupPath = path.join(tmpDir, "rollup.json");
      await fs.writeFile(rollupPath, JSON.stringify(payload), { encoding: "utf8", mode: 0o600 });
      return await fn(rollupPath);
    } finally {
      await fs.rm(tmpDir, { recursive: true, force: true });
    }
  }

  function childEnv() {
    return {
      ...baseEnv,
      AICAD_TELEMETRY_DIR: telemetryDir,
      AICAD_LOG_DIR: logDir,
    };
  }

  async function runCadCliJson(args, { allowExit1FlushReport = false } = {}) {
    const customRunner = typeof options.telemetryCliRunner === "function" ? options.telemetryCliRunner : null;
    const cliBin = customRunner ? (resolveCadCliBinary() ?? "cad-cli") : resolveCadCliBinary();
    if (!cliBin) {
      throw httpError(503, "Compiled cad-cli binary not found. Build cad-cli or set CAD_CLI_BIN to its path.");
    }
    const fullArgs = [...args, "--telemetry-dir", telemetryDir, "--log-dir", logDir, "--json"];
    const execOptions = { env: childEnv(), maxBuffer: 8 * 1024 * 1024, timeout: 60_000 };
    try {
      const result = customRunner
        ? await customRunner(cliBin, fullArgs, execOptions)
        : await execFileAsync(cliBin, fullArgs, execOptions, { subjectPath: undefined });
      return JSON.parse(result.stdout || "{}");
    } catch (err) {
      if (typeof err?.statusCode === "number") throw err;
      const rawStdout = typeof err?.stdout === "string" ? err.stdout.trim() : "";
      let parsed = null;
      if (rawStdout) {
        try {
          parsed = JSON.parse(rawStdout);
        } catch {
          parsed = null;
        }
      }
      if (
        allowExit1FlushReport &&
        parsed &&
        typeof parsed.sent === "number" &&
        typeof parsed.spooled === "number"
      ) {
        return parsed;
      }
      if (parsed?.code === "E_FEATURE_DISABLED") {
        const error = httpError(501, sanitizeText(parsed.message || "Telemetry feature is disabled at compile time"));
        error.payload = { status: "error", code: "E_FEATURE_DISABLED", error: error.message };
        throw error;
      }
      const message = sanitizeText(
        parsed?.message || err?.stderr || err?.message || "cad-cli telemetry command failed",
      );
      if (parsed?.code === "E400_INVALID_ARGUMENT" || parsed?.code === "E_INVALID_ENDPOINT" || /invalid endpoint|unknown run mode/i.test(message)) {
        throw httpError(400, message);
      }
      throw httpError(422, message);
    }
  }

  async function readPersistedSettings(statusReport, { persistIfMissing = false } = {}) {
    const settingsPath = path.join(telemetryDir, "settings.json");
    try {
      const raw = await fs.readFile(settingsPath, "utf8");
      const parsed = JSON.parse(raw);
      if (isPlainObject(parsed)) {
        return {
          schema_version: Number.isSafeInteger(parsed.schema_version) ? parsed.schema_version : 1,
          install_id: typeof parsed.install_id === "string" ? parsed.install_id : String(statusReport?.install_id || ""),
          run_mode: RUN_MODES.has(parsed.run_mode) ? parsed.run_mode : (statusReport?.effective?.configured_mode ?? "online"),
          usage_telemetry_enabled: Boolean(parsed.usage_telemetry_enabled),
          crash_report_enabled: Boolean(parsed.crash_report_enabled),
          local_usage_summary_enabled: Boolean(parsed.local_usage_summary_enabled),
          endpoint: typeof parsed.endpoint === "string" && parsed.endpoint.trim() ? parsed.endpoint.trim() : null,
        };
      }
    } catch (err) {
      if (err?.code !== "ENOENT") {
        throw httpError(500, sanitizeText(err instanceof Error ? err.message : String(err)));
      }
    }
    const candidateInstallId = typeof statusReport?.install_id === "string" ? statusReport.install_id.trim() : "";
    const initial = {
      schema_version: 1,
      install_id: SAFE_ID_RE.test(candidateInstallId)
        ? candidateInstallId
        : `inst_${randomBytes(12).toString("hex")}`,
      run_mode: statusReport?.effective?.configured_mode ?? statusReport?.run_mode ?? "online",
      usage_telemetry_enabled: false,
      crash_report_enabled: false,
      local_usage_summary_enabled: false,
      endpoint: null,
    };
    if (persistIfMissing) {
      await fs.mkdir(telemetryDir, { recursive: true, mode: 0o700 });
      try {
        await fs.writeFile(settingsPath, `${JSON.stringify(initial, null, 2)}\n`, {
          encoding: "utf8",
          mode: 0o600,
          flag: "wx",
        });
      } catch (writeErr) {
        if (writeErr?.code === "EEXIST") {
          return await readPersistedSettings(statusReport, { persistIfMissing: false });
        }
        throw httpError(500, sanitizeText(writeErr instanceof Error ? writeErr.message : String(writeErr)));
      }
    }
    return initial;
  }

  async function buildPrivacySettingsState() {
    const statusReport = await runCadCliJson(["telemetry", "status"]);
    const settings = await readPersistedSettings(statusReport, { persistIfMissing: true });
    return {
      settings,
      effective: statusReport.effective,
      compiled: Boolean(statusReport.compiled),
      spool_file_count: statusReport.spool_file_count ?? 0,
      spool_total_bytes: statusReport.spool_total_bytes ?? 0,
      breaker_state: String(statusReport.breaker_state ?? "disabled"),
      breaker_consecutive_failures: statusReport.breaker_consecutive_failures ?? 0,
      breaker_cooldown_remaining_ms: statusReport.breaker_cooldown_remaining_ms ?? 0,
      usage_summary_exists: Boolean(statusReport.usage_summary_exists),
    };
  }

  async function scanLogDirectory() {
    let entries;
    try {
      entries = await fs.readdir(logDir, { withFileTypes: true });
    } catch (err) {
      if (err?.code === "ENOENT") return [];
      throw err;
    }
    const items = [];
    for (const entry of entries) {
      if (entry.isSymbolicLink() || !entry.isFile()) continue;
      const name = entry.name;
      const fullPath = path.join(logDir, name);
      if (isLogJsonlFilename(name)) {
        const info = await fs.stat(fullPath).catch(() => null);
        if (!info) continue;
        items.push({
          fullPath,
          entry: { name, kind: "log", bytes: info.size },
          isUi: isUiLogFilename(name),
        });
      } else if (isCrashSummaryFilename(name)) {
        const info = await fs.stat(fullPath).catch(() => null);
        if (!info) continue;
        items.push({
          fullPath,
          entry: { name, kind: "crash", bytes: info.size },
          isUi: false,
        });
      }
    }
    items.sort((a, b) => a.entry.name.localeCompare(b.entry.name));
    return items;
  }

  async function handleUiLog(req, res) {
    const body = await readJsonBody(req);
    if (!isPlainObject(body)) {
      throw httpError(400, "ui-log request body must be a JSON object");
    }
    const rawOp = typeof body.operation === "string" ? body.operation.trim() : "";
    const rawMsg = typeof body.message === "string" ? body.message.trim() : "";
    if (!rawOp && !rawMsg) {
      throw httpError(400, "ui-log requires a non-empty operation or message");
    }
    const root = await workspaceRoot().catch(() => undefined);
    const traceId =
      typeof body.trace_id === "string" && runtimeLogSink.RUNTIME_TRACE_ID_PATTERN.test(body.trace_id)
        ? body.trace_id
        : currentTraceId();
    const spanId =
      typeof body.span_id === "string" && SPAN_ID_RE.test(body.span_id)
        ? body.span_id
        : randomBytes(8).toString("hex");
    const levelRaw = typeof body.level === "string" ? body.level.trim().toLowerCase() : "info";
    const record = {
      ts: new Date().toISOString(),
      level: LOG_LEVELS.has(levelRaw) ? levelRaw : "info",
      trace_id: traceId,
      span_id: spanId,
      component: "studio-ui",
      operation: sanitizeText(rawOp) || "ui.event",
      message: sanitizeText(rawMsg),
    };
    if (typeof body.parent_span_id === "string" && SPAN_ID_RE.test(body.parent_span_id)) {
      record.parent_span_id = body.parent_span_id;
    }
    if (Number.isFinite(body.duration_ms) && body.duration_ms >= 0) {
      record.duration_ms = Math.round(body.duration_ms * 1000) / 1000;
    }
    if (Number.isInteger(body.exit_code)) {
      record.exit_code = body.exit_code;
    }
    const rawCode = typeof body.code === "string" ? sanitizeText(body.code).trim() : "";
    const isRuntimeCode = RUNTIME_CODES.has(rawCode);
    if (isRuntimeCode) {
      record.code = rawCode;
    }
    const diagnosticCode =
      (typeof body.diagnostic_code === "string" ? sanitizeText(body.diagnostic_code, 128).trim() : "") ||
      (!isRuntimeCode && rawCode ? sanitizeText(rawCode, 128).trim() : "");
    if (diagnosticCode) {
      record.diagnostic_code = diagnosticCode;
    }
    for (const key of ["error_type", "node_id", "session_id", "native_status"]) {
      if (typeof body[key] === "string") {
        const clean = sanitizeText(body[key]).trim();
        if (clean) record[key] = clean;
      }
    }
    const safePath = runtimeLogSink.sanitizeRuntimePath(body.path, root);
    if (safePath) record.path = safePath;

    const line = `${JSON.stringify(record)}\n`;
    const file = path.join(logDir, "studio-ui.jsonl");
    mkdirSync(logDir, { recursive: true, mode: 0o700 });
    const size = statSync(file, { throwIfNoEntry: false })?.size ?? 0;
    if (size > 0 && size + Buffer.byteLength(line) > MAX_UI_LOG_BYTES) {
      rotateFile(file);
    }
    appendFileSync(file, line, { encoding: "utf8", mode: 0o600 });
    sendJson(res, 200, { status: "ok", recorded: true });
  }

  async function handleUpdateSettings(req, res) {
    const body = await readJsonBody(req);
    if (!isPlainObject(body)) {
      throw httpError(400, "Privacy settings patch must be a JSON object");
    }
    assertAllowedKeys(
      body,
      new Set([
        "run_mode",
        "usage_telemetry_enabled",
        "crash_report_enabled",
        "local_usage_summary_enabled",
        "endpoint",
        "clear_endpoint",
      ]),
      "privacy settings patch",
      httpError,
    );

    const patchFlags = [];
    if (body.run_mode !== undefined) {
      if (typeof body.run_mode !== "string" || !RUN_MODES.has(body.run_mode)) {
        throw httpError(400, "Invalid run_mode (expected online, intranet-relay, or airgapped)");
      }
      patchFlags.push("--set-mode", body.run_mode);
    }
    if (body.usage_telemetry_enabled !== undefined) {
      if (typeof body.usage_telemetry_enabled !== "boolean") {
        throw httpError(400, "usage_telemetry_enabled must be boolean");
      }
      patchFlags.push("--usage", String(body.usage_telemetry_enabled));
    }
    if (body.crash_report_enabled !== undefined) {
      if (typeof body.crash_report_enabled !== "boolean") {
        throw httpError(400, "crash_report_enabled must be boolean");
      }
      patchFlags.push("--crash-report", String(body.crash_report_enabled));
    }
    if (body.local_usage_summary_enabled !== undefined) {
      if (typeof body.local_usage_summary_enabled !== "boolean") {
        throw httpError(400, "local_usage_summary_enabled must be boolean");
      }
      patchFlags.push("--local-summary", String(body.local_usage_summary_enabled));
    }
    if (body.clear_endpoint !== undefined && typeof body.clear_endpoint !== "boolean") {
      throw httpError(400, "clear_endpoint must be boolean");
    }
    if (body.clear_endpoint === true) {
      if (typeof body.endpoint === "string" && body.endpoint.trim()) {
        throw httpError(400, "Cannot specify endpoint and clear_endpoint=true together");
      }
      patchFlags.push("--clear-endpoint");
    } else if (body.endpoint !== undefined) {
      if (body.endpoint === null || (typeof body.endpoint === "string" && body.endpoint.trim() === "")) {
        patchFlags.push("--clear-endpoint");
      } else if (typeof body.endpoint === "string") {
        patchFlags.push("--endpoint", body.endpoint.trim());
      } else {
        throw httpError(400, "endpoint must be a string or null");
      }
    }

    const prevSettings = await readPersistedSettings(null, { persistIfMissing: false }).catch(() => null);
    const statusReport = await runCadCliJson(["telemetry", ...patchFlags, "status"]);
    const settings = await readPersistedSettings(statusReport, { persistIfMissing: true });
    const prevAirgap = isTruthyEnv(baseEnv.AICAD_OFFLINE) || prevSettings?.run_mode === "airgapped";
    const nextAirgap =
      Boolean(statusReport.effective?.offline_forced) ||
      statusReport.effective?.mode === "airgapped" ||
      settings.run_mode === "airgapped";
    if (prevAirgap || nextAirgap) {
      latestSubmittedRollup = null;
    }
    sendJson(res, 200, {
      settings,
      effective: statusReport.effective,
      compiled: Boolean(statusReport.compiled),
      spool_file_count: statusReport.spool_file_count ?? 0,
      spool_total_bytes: statusReport.spool_total_bytes ?? 0,
      breaker_state: String(statusReport.breaker_state ?? "disabled"),
      breaker_consecutive_failures: statusReport.breaker_consecutive_failures ?? 0,
      breaker_cooldown_remaining_ms: statusReport.breaker_cooldown_remaining_ms ?? 0,
      usage_summary_exists: Boolean(statusReport.usage_summary_exists),
    });
  }

  async function assertNonSymlinkTarget(root, relativeTarget, absTarget, fieldName) {
    const segments = String(relativeTarget)
      .split(/[\\/]+/)
      .filter((part) => part.length > 0 && part !== ".");
    let cursor = path.resolve(root);
    for (const seg of segments) {
      cursor = path.join(cursor, seg);
      try {
        const st = await fs.lstat(cursor);
        if (st.isSymbolicLink()) {
          throw httpError(400, `Expected '${fieldName}' not to traverse or target a symbolic link`);
        }
      } catch (err) {
        if (err?.statusCode) throw err;
        if (err?.code === "ENOENT") break;
        throw err;
      }
    }
    try {
      const targetStat = await fs.lstat(absTarget);
      if (targetStat.isSymbolicLink()) {
        throw httpError(400, `Expected '${fieldName}' not to traverse or target a symbolic link`);
      }
    } catch (err) {
      if (err?.statusCode) throw err;
      if (err?.code !== "ENOENT") throw err;
    }
  }

  async function handleExportDoctorBundle(req, res) {
    const body = await readJsonBody(req);
    if (!isPlainObject(body)) {
      throw httpError(400, "Export bundle payload must be a JSON object");
    }
    const rawDest = typeof body.destPath === "string" ? body.destPath : body.dest_path;
    const includeBase64 = body.includeArchiveBase64 !== false && body.include_archive_base64 !== false;

    if (typeof rawDest === "string" && rawDest.trim()) {
      const root = await workspaceRoot();
      const targetRel = rawDest.trim().toLowerCase().endsWith(".zip")
        ? rawDest.trim()
        : `${rawDest.trim()}.zip`;
      const absZip = await canonicalProjectPath(root, targetRel, "destPath");
      await assertNonSymlinkTarget(root, targetRel, absZip, "destPath");
      const cliOut = await runCadCliJson(["doctor", "--bundle", absZip]);
      const archiveBytes = includeBase64 ? await fs.readFile(absZip) : null;
      const relPosix = path.relative(root, absZip).replace(/\\/g, "/");
      sendJson(res, 200, {
        status: "ok",
        bundle_written: true,
        output_path: relPosix,
        file_name: path.basename(absZip),
        file_count: cliOut.file_count ?? 0,
        total_bytes: cliOut.total_bytes ?? 0,
        files: cliOut.files ?? [],
        report: cliOut.report,
        ...(archiveBytes ? { archive_base64: archiveBytes.toString("base64") } : {}),
      });
      return;
    }

    const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-doctor-bundle-"));
    try {
      const tmpZip = path.join(tmpDir, "cad-diagnostic-bundle.zip");
      const cliOut = await runCadCliJson(["doctor", "--bundle", tmpZip]);
      const zipBytes = await fs.readFile(tmpZip);
      sendJson(res, 200, {
        status: "ok",
        bundle_written: false,
        output_path: null,
        file_name: "cad-diagnostic-bundle.zip",
        file_count: cliOut.file_count ?? 0,
        total_bytes: cliOut.total_bytes ?? zipBytes.length,
        files: cliOut.files ?? [],
        report: cliOut.report,
        archive_base64: zipBytes.toString("base64"),
      });
    } finally {
      await fs.rm(tmpDir, { recursive: true, force: true });
    }
  }

  async function handleExportUsageSummary(req, res) {
    const body = await readJsonBody(req);
    if (!isPlainObject(body)) {
      throw httpError(400, "Export usage summary payload must be a JSON object");
    }
    const format = body.format === undefined ? "directory" : body.format;
    if (format !== "directory" && format !== "zip") {
      throw httpError(400, "format must be 'directory' or 'zip'");
    }
    const rawDest = typeof body.destPath === "string" ? body.destPath : body.dest_path;

    if (typeof rawDest === "string" && rawDest.trim()) {
      const root = await workspaceRoot();
      const wantedZip = format === "zip" || rawDest.trim().toLowerCase().endsWith(".zip");
      const targetRel = wantedZip && !rawDest.trim().toLowerCase().endsWith(".zip")
        ? `${rawDest.trim()}.zip`
        : rawDest.trim();
      const absDest = await canonicalProjectPath(root, targetRel, "destPath");
      await assertNonSymlinkTarget(root, targetRel, absDest, "destPath");
      const cliOut = await runCadCliJson(["telemetry", "export-summary", absDest]);
      const relPosix = path.relative(root, absDest).replace(/\\/g, "/");

      if (cliOut.format === "zip") {
        const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-usage-preview-"));
        try {
          const pkgDir = path.join(tmpDir, "pkg");
          await runCadCliJson(["telemetry", "export-summary", pkgDir]);
          const [usageSummaryJson, readmePrivacyTxt, zipBytes] = await Promise.all([
            fs.readFile(path.join(pkgDir, "usage-summary.json"), "utf8"),
            fs.readFile(path.join(pkgDir, "README_PRIVACY.txt"), "utf8"),
            fs.readFile(absDest),
          ]);
          sendJson(res, 200, {
            status: "ok",
            format: "zip",
            output_path: relPosix,
            files: cliOut.files ?? ["usage-summary.json", "README_PRIVACY.txt"],
            total_bytes: cliOut.total_bytes ?? zipBytes.length,
            sessions_total: cliOut.sessions_total ?? 0,
            usage_summary_json: usageSummaryJson,
            readme_privacy_txt: readmePrivacyTxt,
            archive_base64: zipBytes.toString("base64"),
          });
        } finally {
          await fs.rm(tmpDir, { recursive: true, force: true });
        }
        return;
      }

      const [usageSummaryJson, readmePrivacyTxt] = await Promise.all([
        fs.readFile(path.join(absDest, "usage-summary.json"), "utf8"),
        fs.readFile(path.join(absDest, "README_PRIVACY.txt"), "utf8"),
      ]);
      sendJson(res, 200, {
        status: "ok",
        format: "directory",
        output_path: relPosix,
        files: cliOut.files ?? ["usage-summary.json", "README_PRIVACY.txt"],
        total_bytes: cliOut.total_bytes ?? 0,
        sessions_total: cliOut.sessions_total ?? 0,
        usage_summary_json: usageSummaryJson,
        readme_privacy_txt: readmePrivacyTxt,
      });
      return;
    }

    const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-usage-summary-"));
    try {
      const pkgDir = path.join(tmpDir, "pkg");
      const dirOut = await runCadCliJson(["telemetry", "export-summary", pkgDir]);
      const [usageSummaryJson, readmePrivacyTxt] = await Promise.all([
        fs.readFile(path.join(pkgDir, "usage-summary.json"), "utf8"),
        fs.readFile(path.join(pkgDir, "README_PRIVACY.txt"), "utf8"),
      ]);
      if (format === "zip") {
        const tmpZip = path.join(tmpDir, "usage-summary.zip");
        const zipOut = await runCadCliJson(["telemetry", "export-summary", tmpZip]);
        const zipBytes = await fs.readFile(tmpZip);
        sendJson(res, 200, {
          status: "ok",
          format: "zip",
          output_path: null,
          files: zipOut.files ?? ["usage-summary.json", "README_PRIVACY.txt"],
          total_bytes: zipOut.total_bytes ?? zipBytes.length,
          sessions_total: zipOut.sessions_total ?? dirOut.sessions_total ?? 0,
          usage_summary_json: usageSummaryJson,
          readme_privacy_txt: readmePrivacyTxt,
          archive_base64: zipBytes.toString("base64"),
        });
        return;
      }
      sendJson(res, 200, {
        status: "ok",
        format: "directory",
        output_path: null,
        files: dirOut.files ?? ["usage-summary.json", "README_PRIVACY.txt"],
        total_bytes: dirOut.total_bytes ?? 0,
        sessions_total: dirOut.sessions_total ?? 0,
        usage_summary_json: usageSummaryJson,
        readme_privacy_txt: readmePrivacyTxt,
      });
    } finally {
      await fs.rm(tmpDir, { recursive: true, force: true });
    }
  }

  return {
    async handleRequest(req, res, url) {
      if (url.pathname === "/api/ui-log" && req.method === "POST") {
        await handleUiLog(req, res);
        return true;
      }
      if (url.pathname === "/api/telemetry/settings") {
        if (req.method === "GET") {
          sendJson(res, 200, await buildPrivacySettingsState());
          return true;
        }
        if (req.method === "PUT") {
          await handleUpdateSettings(req, res);
          return true;
        }
      }
      if (url.pathname === "/api/telemetry/reset-install-id" && req.method === "POST") {
        await runCadCliJson(["telemetry", "reset-install-id"]);
        sendJson(res, 200, await buildPrivacySettingsState());
        return true;
      }
      if (url.pathname === "/api/telemetry/preview" && req.method === "GET") {
        const settingsExists = await fs
          .access(path.join(telemetryDir, "settings.json"))
          .then(() => true)
          .catch(() => false);
        if (!settingsExists) {
          await buildPrivacySettingsState();
        }
        const previewPayload = latestSubmittedRollup ?? {};
        const preview = await withTempRollupFile(previewPayload, (rollupPath) =>
          runCadCliJson(["telemetry", "preview", "--rollup-file", rollupPath]),
        );
        sendJson(res, 200, preview);
        return true;
      }
      if (url.pathname === "/api/telemetry/rollup" && req.method === "POST") {
        const body = await readJsonBody(req);
        validateSessionRollupPayload(body, httpError);
        const report = await withTempRollupFile(body, (rollupPath) =>
          runCadCliJson(["telemetry", "--submit-rollup", "--rollup-file", rollupPath], {
            allowExit1FlushReport: true,
          }),
        );
        const persisted = await readPersistedSettings(null, { persistIfMissing: false }).catch(() => null);
        const isAirgappedRollup =
          isTruthyEnv(baseEnv.AICAD_OFFLINE) ||
          persisted?.run_mode === "airgapped" ||
          report.effective?.mode === "airgapped" ||
          (typeof report.block_reason === "string" && report.block_reason.toLowerCase().includes("airgapped"));
        if (!isAirgappedRollup) {
          latestSubmittedRollup = structuredClone(body);
        }
        sendJson(res, 200, {
          sent: report.sent ?? 0,
          spooled: report.spooled ?? 0,
          remaining_spooled: report.remaining_spooled ?? 0,
          skipped: Boolean(report.skipped),
          breaker_open: Boolean(report.breaker_open),
          usage_summary_updated: Boolean(report.usage_summary_updated),
          block_reason: report.block_reason ?? null,
          error: report.error ?? null,
          ...(typeof report.compiled === "boolean" ? { compiled: report.compiled } : {}),
        });
        return true;
      }
      if (url.pathname === "/api/telemetry/flush" && req.method === "POST") {
        const report = await runCadCliJson(["telemetry", "flush"], { allowExit1FlushReport: true });
        sendJson(res, 200, {
          sent: report.sent ?? 0,
          spooled: report.spooled ?? 0,
          remaining_spooled: report.remaining_spooled ?? 0,
          skipped: Boolean(report.skipped),
          breaker_open: Boolean(report.breaker_open),
          usage_summary_updated: Boolean(report.usage_summary_updated),
          block_reason: report.block_reason ?? null,
          error: report.error ?? null,
        });
        return true;
      }
      if (url.pathname === "/api/doctor/bundle" && req.method === "POST") {
        await handleExportDoctorBundle(req, res);
        return true;
      }
      if (url.pathname === "/api/telemetry/export-summary" && req.method === "POST") {
        await handleExportUsageSummary(req, res);
        return true;
      }
      if (url.pathname === "/api/telemetry/logs") {
        if (req.method === "GET") {
          let spoolFileCount = 0;
          let spoolTotalBytes = 0;
          let usageSummaryExists = statSync(path.join(telemetryDir, "usage-summary.json"), {
            throwIfNoEntry: false,
          })?.isFile() ?? false;
          try {
            const status = await runCadCliJson(["telemetry", "status"]);
            spoolFileCount = status.spool_file_count ?? 0;
            spoolTotalBytes = status.spool_total_bytes ?? 0;
            usageSummaryExists = Boolean(status.usage_summary_exists);
          } catch {
            // Log stats still succeed even if cad-cli is unavailable.
          }
          const items = await scanLogDirectory();
          let logFileCount = 0;
          let uiLogFileCount = 0;
          let crashFileCount = 0;
          let totalBytes = 0;
          for (const item of items) {
            totalBytes += item.entry.bytes;
            if (item.entry.kind === "crash") crashFileCount += 1;
            else {
              logFileCount += 1;
              if (item.isUi) uiLogFileCount += 1;
            }
          }
          const sanitizedDir = `<external>/${path.basename(logDir) || "logs"}`;
          sendJson(res, 200, {
            log_dir: sanitizedDir,
            log_dir_sanitized: sanitizedDir,
            total_files: items.length,
            log_file_count: logFileCount,
            ui_log_file_count: uiLogFileCount,
            crash_file_count: crashFileCount,
            total_bytes: totalBytes,
            quota_bytes: DEFAULT_LOG_DIR_QUOTA_BYTES,
            dropped_log_events: 0,
            spool_file_count: spoolFileCount,
            spool_total_bytes: spoolTotalBytes,
            usage_summary_exists: usageSummaryExists,
            files: items.map((item) => item.entry),
          });
          return true;
        }
        if (req.method === "DELETE") {
          const items = await scanLogDirectory();
          let removedFiles = 0;
          let reclaimedBytes = 0;
          for (const item of items) {
            try {
              await fs.unlink(item.fullPath);
              removedFiles += 1;
              reclaimedBytes += item.entry.bytes;
            } catch (err) {
              if (!["EBUSY", "EACCES", "EPERM", "ENOENT"].includes(err?.code)) {
                throw err;
              }
            }
          }
          const remaining = await scanLogDirectory();
          const remainingBytes = remaining.reduce((acc, item) => acc + item.entry.bytes, 0);
          sendJson(res, 200, {
            status: "ok",
            removed_files: removedFiles,
            truncated_files: 0,
            reclaimed_bytes: reclaimedBytes,
            remaining_files: remaining.length,
            remaining_bytes: remainingBytes,
          });
          return true;
        }
      }
      return false;
    },
  };
}
