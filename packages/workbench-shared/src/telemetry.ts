export type TelemetryRunMode = "online" | "intranet-relay" | "airgapped";

export type RuntimeLogLevel = "error" | "warn" | "info" | "debug" | "trace";

export type RuntimeCode =
  | "R010_GPU_FALLBACK"
  | "R011_IPC_FAILED"
  | "R012_KERNEL_NATIVE"
  | "R013_EMPTY_ISOSURFACE"
  | "R014_VLM_DEGRADED"
  | "R015_DAEMON_RECONNECT"
  | "R016_IO_ERROR"
  | "R017_NON_INTERACTIVE_DISPLAY";

export const TELEMETRY_RUN_MODES: readonly TelemetryRunMode[] = [
  "online",
  "intranet-relay",
  "airgapped",
] as const;

export const RUNTIME_LOG_LEVELS: readonly RuntimeLogLevel[] = [
  "error",
  "warn",
  "info",
  "debug",
  "trace",
] as const;

export const RUNTIME_CODES: readonly RuntimeCode[] = [
  "R010_GPU_FALLBACK",
  "R011_IPC_FAILED",
  "R012_KERNEL_NATIVE",
  "R013_EMPTY_ISOSURFACE",
  "R014_VLM_DEGRADED",
  "R015_DAEMON_RECONNECT",
  "R016_IO_ERROR",
  "R017_NON_INTERACTIVE_DISPLAY",
] as const;

export interface UiLogRecord {
  readonly level: RuntimeLogLevel;
  readonly operation: string;
  readonly message: string;
  readonly trace_id?: string;
  readonly span_id?: string;
  readonly parent_span_id?: string;
  readonly duration_ms?: number;
  readonly code?: RuntimeCode | string;
  readonly diagnostic_code?: string;
  readonly exit_code?: number;
  readonly error_type?: string;
  readonly node_id?: string;
  readonly session_id?: string;
  readonly native_status?: string;
  readonly path?: string;
}

export interface TelemetrySettings {
  readonly schema_version: number;
  readonly install_id: string;
  readonly run_mode: TelemetryRunMode;
  readonly usage_telemetry_enabled: boolean;
  readonly crash_report_enabled: boolean;
  readonly local_usage_summary_enabled: boolean;
  readonly endpoint: string | null;
}

export interface PrivacySettingsPatch {
  readonly run_mode?: TelemetryRunMode;
  readonly usage_telemetry_enabled?: boolean;
  readonly crash_report_enabled?: boolean;
  readonly local_usage_summary_enabled?: boolean;
  readonly endpoint?: string | null;
  readonly clear_endpoint?: boolean;
}

export interface EffectivePrivacyState {
  readonly mode: TelemetryRunMode;
  readonly configured_mode: TelemetryRunMode;
  readonly offline_forced: boolean;
  readonly env_disabled: boolean;
  readonly telemetry_feature_compiled: boolean;
  readonly usage_enabled: boolean;
  readonly crash_report_enabled: boolean;
  readonly local_usage_summary_enabled: boolean;
  readonly network_allowed: boolean;
  readonly updater_allowed: boolean;
  readonly spool_allowed: boolean;
  readonly endpoint: string | null;
  readonly endpoint_source: string | null;
  readonly endpoint_error: string | null;
  readonly block_reason: string | null;
}

export interface PrivacySettingsState {
  readonly settings: TelemetrySettings;
  readonly effective: EffectivePrivacyState;
  readonly compiled: boolean;
  readonly spool_file_count: number;
  readonly spool_total_bytes: number;
  readonly breaker_state: string;
  readonly breaker_consecutive_failures: number;
  readonly breaker_cooldown_remaining_ms: number;
  readonly usage_summary_exists: boolean;
}

export type SessionDurationBucket = "<1m" | "1-5m" | "5-15m" | "15-60m" | ">60m";
export type OsKind = "windows" | "macos" | "linux" | "other";
export type ArchKind = "x86_64" | "aarch64" | "other";
export type CpuCoresBucket = "1-2" | "3-4" | "5-8" | "9-16" | "17+";
export type GpuBackendKind = "vulkan" | "dx12" | "metal" | "gl" | "webgpu" | "cpu" | "unknown";
export type ModelScaleBucket = "empty" | "small" | "medium" | "large" | "xlarge";

export interface ActiveRhythm {
  readonly active_buckets: number;
  readonly idle_buckets: number;
  readonly edit_burst_count: number;
}

export interface CommandHabits {
  readonly counts_by_id: Readonly<Record<string, number>>;
  readonly source_counts: Readonly<Record<string, number>>;
  readonly disabled_hits: number;
  readonly undo_within_30s_count: number;
}

export interface PreferencesSnapshot {
  readonly mouse_preset?: string;
  readonly selection_rule?: string;
  readonly layout_preset?: string;
  readonly theme?: string;
  readonly custom_shortcut_commands?: readonly string[];
  readonly radial_menu_commands?: readonly string[];
}

export interface AiMcpHabits {
  readonly generate_count: number;
  readonly edit_count: number;
  readonly point_select_count: number;
  readonly preview_accept_count: number;
  readonly preview_discard_count: number;
  readonly repair_rounds_histogram: Readonly<Record<string, number>>;
  readonly tri_verdict_counts: Readonly<Record<string, number>>;
  readonly mcp_tool_counts: Readonly<Record<string, number>>;
}

export interface InteropHabits {
  readonly import_counts_by_format: Readonly<Record<string, number>>;
  readonly export_counts_by_format: Readonly<Record<string, number>>;
  readonly duration_buckets: Readonly<Record<string, number>>;
  readonly cancel_counts: Readonly<Record<string, number>>;
}

export interface SessionRollup {
  readonly session_duration_bucket: SessionDurationBucket;
  readonly active_rhythm: ActiveRhythm;
  readonly commands: CommandHabits;
  readonly preferences_snapshot?: PreferencesSnapshot;
  readonly ai_mcp_habits: AiMcpHabits;
  readonly interop: InteropHabits;
}

export interface EnvironmentInfo {
  readonly os: OsKind;
  readonly arch: ArchKind;
  readonly cpu_cores_bucket: CpuCoresBucket;
  readonly gpu_backend: GpuBackendKind;
  readonly occt_available: boolean;
  readonly gpu_fallback_count: number;
  readonly model_scale_bucket: ModelScaleBucket;
}

export interface DiagnosticCounts {
  readonly error_events: number;
  readonly warn_events: number;
  readonly crash_summaries: number;
  readonly dropped_log_events: number;
}

export interface SessionRollupPayload {
  readonly session_rollup: SessionRollup;
  readonly environment?: Partial<EnvironmentInfo>;
  readonly counts?: Partial<DiagnosticCounts>;
}

export interface TelemetryFlushResult {
  readonly sent: number;
  readonly spooled: number;
  readonly remaining_spooled: number;
  readonly skipped: boolean;
  readonly breaker_open: boolean;
  readonly usage_summary_updated: boolean;
  readonly block_reason: string | null;
  readonly error: string | null;
  readonly compiled?: boolean;
}

export interface TelemetryRollupEnvelope {
  readonly schema_version: number;
  readonly envelope_kind: "telemetry_rollup";
  readonly install_id: string;
  readonly run_mode: TelemetryRunMode;
  readonly app_version: string;
  readonly otlp_scope?: {
    readonly service_name: string;
    readonly service_version: string;
    readonly instrumentation_scope?: string;
  };
  readonly session_rollup: SessionRollup;
  readonly environment: EnvironmentInfo;
  readonly counts: DiagnosticCounts;
}

export interface UsageSummaryDocument {
  readonly schema_version: number;
  readonly envelope_kind: "usage_summary";
  readonly install_id: string;
  readonly run_mode: TelemetryRunMode;
  readonly app_version: string;
  readonly sessions_total: number;
  readonly active_rhythm?: ActiveRhythm;
  readonly commands: CommandHabits;
  readonly preferences_snapshot?: PreferencesSnapshot;
  readonly ai_mcp_habits: AiMcpHabits;
  readonly interop: InteropHabits;
  readonly environment: EnvironmentInfo;
  readonly counts?: DiagnosticCounts;
}

export interface TelemetrySamplePreview {
  readonly effective: EffectivePrivacyState;
  readonly rollup_envelope: TelemetryRollupEnvelope;
  readonly usage_summary: UsageSummaryDocument;
  readonly otlp_payload: Readonly<Record<string, unknown>> | null;
}

export interface HardwareOcctReport {
  readonly schema_version: number;
  readonly os: string;
  readonly arch: string;
  readonly cpu_cores: number;
  readonly cpu_cores_bucket: CpuCoresBucket;
  readonly occt: {
    readonly available: boolean;
    readonly libraries_loaded: boolean;
    readonly backend_name: string;
    readonly version: string;
    readonly missing_libraries: readonly string[];
    readonly summary: string;
    readonly fix_hints: readonly string[];
  };
  readonly gpu: {
    readonly gpu_available: boolean;
    readonly gpu_backend: string;
    readonly wgpu_compute_compiled: boolean;
    readonly wgpu_renderer_compiled: boolean;
  };
  readonly occt_ffi_compiled: boolean;
  readonly telemetry_compiled: boolean;
  readonly log_dir: string;
  readonly log_file_count: number;
  readonly crash_file_count: number;
  readonly privacy_gate: {
    readonly run_mode: TelemetryRunMode;
    readonly offline_forced: boolean;
    readonly env_disabled: boolean;
    readonly network_allowed: boolean;
    readonly updater_allowed: boolean;
    readonly spool_allowed: boolean;
    readonly usage_enabled: boolean;
    readonly crash_report_enabled: boolean;
    readonly endpoint_configured: boolean;
  };
}

export interface ExportBundleResult {
  readonly status: "ok";
  readonly bundle_written: boolean;
  readonly output_path: string | null;
  readonly file_name: string;
  readonly file_count: number;
  readonly total_bytes: number;
  readonly files: readonly string[];
  readonly report: HardwareOcctReport;
  readonly archive_base64?: string;
}

export interface ExportSummaryResult {
  readonly status: "ok";
  readonly format: "directory" | "zip";
  readonly output_path: string | null;
  readonly files: readonly string[];
  readonly total_bytes: number;
  readonly sessions_total: number;
  readonly usage_summary_json?: string;
  readonly readme_privacy_txt?: string;
  readonly archive_base64?: string;
}

export interface LocalLogFileEntry {
  readonly name: string;
  readonly kind: "log" | "crash";
  readonly bytes: number;
}

export interface LocalLogStats {
  readonly log_dir: string;
  readonly log_dir_sanitized: string;
  readonly total_files: number;
  readonly log_file_count: number;
  readonly ui_log_file_count: number;
  readonly crash_file_count: number;
  readonly total_bytes: number;
  readonly quota_bytes: number;
  readonly dropped_log_events: number;
  readonly spool_file_count: number;
  readonly spool_total_bytes: number;
  readonly usage_summary_exists: boolean;
  readonly files: readonly LocalLogFileEntry[];
}

export interface ClearLocalLogsResult {
  readonly status: "ok";
  readonly removed_files: number;
  readonly truncated_files: number;
  readonly reclaimed_bytes: number;
  readonly remaining_files: number;
  readonly remaining_bytes: number;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonNegativeInt(value: unknown): value is number {
  return Number.isSafeInteger(value) && (value as number) >= 0;
}

function isNullableString(value: unknown): value is string | null {
  return value === null || typeof value === "string";
}

function isOptionalString(value: unknown): value is string | undefined {
  return value === undefined || typeof value === "string";
}

function isStringArray(value: unknown): value is readonly string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

export function isTelemetryRunMode(value: unknown): value is TelemetryRunMode {
  return value === "online" || value === "intranet-relay" || value === "airgapped";
}

export function isValidTelemetrySettings(value: unknown): value is TelemetrySettings {
  if (!isPlainObject(value)) return false;
  return (
    Number.isSafeInteger(value.schema_version) &&
    (value.schema_version as number) >= 1 &&
    typeof value.install_id === "string" &&
    value.install_id.length > 0 &&
    isTelemetryRunMode(value.run_mode) &&
    typeof value.usage_telemetry_enabled === "boolean" &&
    typeof value.crash_report_enabled === "boolean" &&
    typeof value.local_usage_summary_enabled === "boolean" &&
    isNullableString(value.endpoint)
  );
}

export function isValidEffectivePrivacyState(value: unknown): value is EffectivePrivacyState {
  if (!isPlainObject(value)) return false;
  return (
    isTelemetryRunMode(value.mode) &&
    isTelemetryRunMode(value.configured_mode) &&
    typeof value.offline_forced === "boolean" &&
    typeof value.env_disabled === "boolean" &&
    typeof value.telemetry_feature_compiled === "boolean" &&
    typeof value.usage_enabled === "boolean" &&
    typeof value.crash_report_enabled === "boolean" &&
    typeof value.local_usage_summary_enabled === "boolean" &&
    typeof value.network_allowed === "boolean" &&
    typeof value.updater_allowed === "boolean" &&
    typeof value.spool_allowed === "boolean" &&
    isNullableString(value.endpoint) &&
    isNullableString(value.endpoint_source) &&
    isNullableString(value.endpoint_error) &&
    isNullableString(value.block_reason)
  );
}

export function isValidPrivacySettingsState(value: unknown): value is PrivacySettingsState {
  if (!isPlainObject(value)) return false;
  return (
    isValidTelemetrySettings(value.settings) &&
    isValidEffectivePrivacyState(value.effective) &&
    typeof value.compiled === "boolean" &&
    isNonNegativeInt(value.spool_file_count) &&
    isNonNegativeInt(value.spool_total_bytes) &&
    typeof value.breaker_state === "string" &&
    isNonNegativeInt(value.breaker_consecutive_failures) &&
    isNonNegativeInt(value.breaker_cooldown_remaining_ms) &&
    typeof value.usage_summary_exists === "boolean"
  );
}

export function isValidTelemetryFlushResult(value: unknown): value is TelemetryFlushResult {
  if (!isPlainObject(value)) return false;
  return (
    isNonNegativeInt(value.sent) &&
    isNonNegativeInt(value.spooled) &&
    isNonNegativeInt(value.remaining_spooled) &&
    typeof value.skipped === "boolean" &&
    typeof value.breaker_open === "boolean" &&
    typeof value.usage_summary_updated === "boolean" &&
    isNullableString(value.block_reason) &&
    isNullableString(value.error) &&
    (value.compiled === undefined || typeof value.compiled === "boolean")
  );
}

export function isValidTelemetrySamplePreview(value: unknown): value is TelemetrySamplePreview {
  if (!isPlainObject(value)) return false;
  if (!isValidEffectivePrivacyState(value.effective)) return false;
  if (!isPlainObject(value.rollup_envelope) || value.rollup_envelope.envelope_kind !== "telemetry_rollup") {
    return false;
  }
  if (!isPlainObject(value.usage_summary) || value.usage_summary.envelope_kind !== "usage_summary") {
    return false;
  }
  return value.otlp_payload === null || isPlainObject(value.otlp_payload);
}

export function isValidHardwareOcctReport(value: unknown): value is HardwareOcctReport {
  if (!isPlainObject(value)) return false;
  if (
    !Number.isSafeInteger(value.schema_version) ||
    typeof value.os !== "string" ||
    typeof value.arch !== "string" ||
    !isNonNegativeInt(value.cpu_cores) ||
    typeof value.cpu_cores_bucket !== "string" ||
    typeof value.occt_ffi_compiled !== "boolean" ||
    typeof value.telemetry_compiled !== "boolean" ||
    typeof value.log_dir !== "string" ||
    !isNonNegativeInt(value.log_file_count) ||
    !isNonNegativeInt(value.crash_file_count)
  ) {
    return false;
  }
  if (!isPlainObject(value.occt) || !isPlainObject(value.gpu) || !isPlainObject(value.privacy_gate)) {
    return false;
  }
  return (
    typeof value.occt.available === "boolean" &&
    typeof value.occt.backend_name === "string" &&
    typeof value.gpu.gpu_backend === "string" &&
    isTelemetryRunMode(value.privacy_gate.run_mode)
  );
}

export function isValidExportBundleResult(value: unknown): value is ExportBundleResult {
  if (!isPlainObject(value)) return false;
  return (
    value.status === "ok" &&
    typeof value.bundle_written === "boolean" &&
    isNullableString(value.output_path) &&
    typeof value.file_name === "string" &&
    isNonNegativeInt(value.file_count) &&
    isNonNegativeInt(value.total_bytes) &&
    isStringArray(value.files) &&
    isValidHardwareOcctReport(value.report) &&
    isOptionalString(value.archive_base64)
  );
}

export function isValidExportSummaryResult(value: unknown): value is ExportSummaryResult {
  if (!isPlainObject(value)) return false;
  return (
    value.status === "ok" &&
    (value.format === "directory" || value.format === "zip") &&
    isNullableString(value.output_path) &&
    isStringArray(value.files) &&
    isNonNegativeInt(value.total_bytes) &&
    isNonNegativeInt(value.sessions_total) &&
    isOptionalString(value.usage_summary_json) &&
    isOptionalString(value.readme_privacy_txt) &&
    isOptionalString(value.archive_base64)
  );
}

export function isValidLocalLogStats(value: unknown): value is LocalLogStats {
  if (!isPlainObject(value)) return false;
  if (
    typeof value.log_dir !== "string" ||
    typeof value.log_dir_sanitized !== "string" ||
    !isNonNegativeInt(value.total_files) ||
    !isNonNegativeInt(value.log_file_count) ||
    !isNonNegativeInt(value.ui_log_file_count) ||
    !isNonNegativeInt(value.crash_file_count) ||
    !isNonNegativeInt(value.total_bytes) ||
    !isNonNegativeInt(value.quota_bytes) ||
    !isNonNegativeInt(value.dropped_log_events) ||
    !isNonNegativeInt(value.spool_file_count) ||
    !isNonNegativeInt(value.spool_total_bytes) ||
    typeof value.usage_summary_exists !== "boolean" ||
    !Array.isArray(value.files)
  ) {
    return false;
  }
  return value.files.every(
    (entry) =>
      isPlainObject(entry) &&
      typeof entry.name === "string" &&
      (entry.kind === "log" || entry.kind === "crash") &&
      isNonNegativeInt(entry.bytes),
  );
}

export function isValidClearLocalLogsResult(value: unknown): value is ClearLocalLogsResult {
  if (!isPlainObject(value)) return false;
  return (
    value.status === "ok" &&
    isNonNegativeInt(value.removed_files) &&
    isNonNegativeInt(value.truncated_files) &&
    isNonNegativeInt(value.reclaimed_bytes) &&
    isNonNegativeInt(value.remaining_files) &&
    isNonNegativeInt(value.remaining_bytes)
  );
}

export function isValidAppUpdaterInfo(value: unknown): boolean {
  if (!isPlainObject(value)) return false;
  return (
    typeof value.currentVersion === "string" &&
    typeof value.configured === "boolean" &&
    typeof value.endpoint === "string" &&
    typeof value.message === "string" &&
    (value.suppressed === undefined || typeof value.suppressed === "boolean") &&
    (value.suppressReason === undefined || isNullableString(value.suppressReason)) &&
    (value.effectiveRunMode === undefined || isTelemetryRunMode(value.effectiveRunMode)) &&
    (value.updaterAllowed === undefined || typeof value.updaterAllowed === "boolean")
  );
}
