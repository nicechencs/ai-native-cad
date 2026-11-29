//! Desktop host IPC commands for privacy settings, telemetry rollups,
//! decoupled diagnostic ZIP bundles, plaintext usage summaries, and local log management.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use cad_gpu_compute::GpuComputeBackend;
use cad_kernel_occt::brep_kernel::diagnose_occt_runtime;
use cad_kernel_occt::default_brep_kernel;
use cad_observe::schema_constants::observe_limits;
use cad_observe::{sanitize_message, sanitize_path};
use cad_telemetry::{
    ActiveRhythm, AiMcpHabits, ArchKind, CommandHabits, CpuCoresBucket, DiagnosticBundleBuilder,
    DiagnosticCounts, EffectivePrivacyState, EnvironmentInfo, GpuBackend, GpuProbe,
    HardwareOcctReport, InteropHabits, ModelScaleBucket, OcctProbe, OsKind, PreferencesSnapshot,
    PrivacyEnv, RunMode, SessionDurationBucket, SessionRollupAccumulator, TelemetryClient,
    TelemetryPaths, TelemetryRollupEnvelope, TelemetrySettings, UsageSummaryDocument,
    UsageSummaryExporter, build_hardware_occt_report, default_export_summary_dir, is_safe_token,
    model_scale_to_bucket, validate_endpoint_url,
};
use serde::{Deserialize, Deserializer, Serialize};
use tauri::State;

use crate::private_fs::{reject_symlink_path, strip_verbatim_prefix};

const DEFAULT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Shared in-memory desktop telemetry state (holds latest sanitized session rollup).
#[derive(Clone, Default)]
pub struct DesktopTelemetryState {
    latest_rollup: Arc<Mutex<Option<SessionRollupAccumulator>>>,
    pending_mcp_tools: Arc<Mutex<BTreeMap<String, u64>>>,
    paths_override: Option<TelemetryPaths>,
    env_override: Option<PrivacyEnv>,
}

impl DesktopTelemetryState {
    pub fn with_overrides(paths: TelemetryPaths, env: PrivacyEnv) -> Self {
        Self {
            latest_rollup: Arc::new(Mutex::new(None)),
            pending_mcp_tools: Arc::new(Mutex::new(BTreeMap::new())),
            paths_override: Some(paths),
            env_override: Some(env),
        }
    }

    /// Record an MCP tool invocation snapshot strictly in memory (zero disk/network I/O).
    pub fn record_mcp_snapshot(&self, snapshot: cad_mcp::McpToolCountsSnapshot) {
        let Ok(mut pending) = self.pending_mcp_tools.lock() else {
            return;
        };
        for tool in snapshot.tools {
            let count = tool.ok.saturating_add(tool.err);
            if count > 0 && is_safe_token(tool.name) {
                let entry = pending.entry(tool.name.to_owned()).or_insert(0);
                *entry = entry.saturating_add(count);
            }
        }
    }

    fn snapshot_pending_mcp_tools(&self) -> BTreeMap<String, u64> {
        self.pending_mcp_tools
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn drain_pending_mcp_tools(&self) -> BTreeMap<String, u64> {
        self.pending_mcp_tools
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    fn restore_pending_mcp_tools(&self, counts: BTreeMap<String, u64>) {
        if counts.is_empty() {
            return;
        }
        let Ok(mut pending) = self.pending_mcp_tools.lock() else {
            return;
        };
        for (tool, count) in counts {
            if count > 0 && is_safe_token(&tool) {
                let entry = pending.entry(tool).or_insert(0);
                *entry = entry.saturating_add(count);
            }
        }
    }

    fn resolve_paths_and_env(&self) -> (TelemetryPaths, PrivacyEnv) {
        (
            self.paths_override
                .clone()
                .unwrap_or_else(|| TelemetryPaths::resolve(None, None)),
            self.env_override.clone().unwrap_or_else(PrivacyEnv::from_env),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacySettingsState {
    pub settings: TelemetrySettings,
    pub effective: EffectivePrivacyState,
    pub compiled: bool,
    pub spool_file_count: usize,
    pub spool_total_bytes: u64,
    pub breaker_state: String,
    pub breaker_consecutive_failures: u32,
    pub breaker_cooldown_remaining_ms: u64,
    pub usage_summary_exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryFlushResult {
    pub sent: usize,
    pub spooled: usize,
    pub remaining_spooled: usize,
    pub skipped: bool,
    pub breaker_open: bool,
    pub usage_summary_updated: bool,
    pub block_reason: Option<String>,
    pub error: Option<String>,
    pub compiled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySamplePreview {
    pub effective: EffectivePrivacyState,
    pub rollup_envelope: TelemetryRollupEnvelope,
    pub usage_summary: UsageSummaryDocument,
    pub otlp_payload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportBundleResult {
    pub status: String,
    pub bundle_written: bool,
    pub output_path: Option<String>,
    pub file_name: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: Vec<String>,
    pub report: HardwareOcctReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_base64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSummaryResult {
    pub status: String,
    pub format: String,
    pub output_path: Option<String>,
    pub files: Vec<String>,
    pub total_bytes: u64,
    pub sessions_total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_summary_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readme_privacy_txt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_base64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalLogFileEntry {
    pub name: String,
    pub kind: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalLogStats {
    pub log_dir: String,
    pub log_dir_sanitized: String,
    pub total_files: usize,
    pub log_file_count: usize,
    pub ui_log_file_count: usize,
    pub crash_file_count: usize,
    pub total_bytes: u64,
    pub quota_bytes: u64,
    pub dropped_log_events: u64,
    pub spool_file_count: usize,
    pub spool_total_bytes: u64,
    pub usage_summary_exists: bool,
    pub files: Vec<LocalLogFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearLocalLogsResult {
    pub status: String,
    pub removed_files: usize,
    pub truncated_files: usize,
    pub reclaimed_bytes: u64,
    pub remaining_files: usize,
    pub remaining_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum EndpointPatch {
    #[default]
    Unchanged,
    Clear,
    Set(String),
}

fn deserialize_endpoint_patch<'de, D>(deserializer: D) -> Result<EndpointPatch, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt {
        None => Ok(EndpointPatch::Clear),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(EndpointPatch::Clear)
            } else {
                Ok(EndpointPatch::Set(trimmed.to_owned()))
            }
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacySettingsPatch {
    #[serde(alias = "runMode")]
    pub run_mode: Option<String>,
    #[serde(alias = "usageTelemetryEnabled")]
    pub usage_telemetry_enabled: Option<bool>,
    #[serde(alias = "crashReportEnabled")]
    pub crash_report_enabled: Option<bool>,
    #[serde(alias = "localUsageSummaryEnabled")]
    pub local_usage_summary_enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_endpoint_patch")]
    pub endpoint: EndpointPatch,
    #[serde(alias = "clearEndpoint")]
    pub clear_endpoint: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionRollupInput {
    pub session_duration_bucket: Option<SessionDurationBucket>,
    pub active_rhythm: Option<ActiveRhythm>,
    pub commands: Option<CommandHabits>,
    pub preferences_snapshot: Option<PreferencesSnapshot>,
    pub ai_mcp_habits: Option<AiMcpHabits>,
    pub interop: Option<InteropHabits>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentPatchInput {
    pub os: Option<OsKind>,
    pub arch: Option<ArchKind>,
    pub cpu_cores_bucket: Option<CpuCoresBucket>,
    pub gpu_backend: Option<String>,
    pub occt_available: Option<bool>,
    pub gpu_fallback_count: Option<u64>,
    pub model_scale_bucket: Option<ModelScaleBucket>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiagnosticCountsPatchInput {
    pub error_events: Option<u64>,
    pub warn_events: Option<u64>,
    pub crash_summaries: Option<u64>,
    pub dropped_log_events: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubmitTelemetryRollupRequest {
    pub session_rollup: Option<SessionRollupInput>,
    pub environment: Option<EnvironmentPatchInput>,
    pub counts: Option<DiagnosticCountsPatchInput>,
    pub session_duration_ms: Option<u64>,
    pub session_duration_bucket: Option<SessionDurationBucket>,
    pub active_rhythm: Option<ActiveRhythm>,
    pub commands: Option<CommandHabits>,
    pub preferences_snapshot: Option<PreferencesSnapshot>,
    pub ai_mcp_habits: Option<AiMcpHabits>,
    pub interop: Option<InteropHabits>,
    pub gpu_backend: Option<String>,
    pub gpu_fallback_count: Option<u64>,
    pub model_scale_bucket: Option<ModelScaleBucket>,
    pub faces: Option<usize>,
    pub edges: Option<usize>,
    pub components: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExportDestinationRequest {
    #[serde(alias = "destPath")]
    pub dest_path: Option<String>,
    pub format: Option<String>,
    #[serde(alias = "includeArchiveBase64")]
    pub include_archive_base64: Option<bool>,
}

fn clean_display_path(path: &Path) -> String {
    strip_verbatim_prefix(path).to_string_lossy().into_owned()
}

fn validate_dest_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("destination path must not be empty".to_owned());
    }
    if trimmed.contains('\0') {
        return Err("destination path must not contain NUL bytes".to_owned());
    }
    let clean = strip_verbatim_prefix(Path::new(trimmed));
    reject_symlink_path(&clean, "export destination").map_err(|err| sanitize_message(&err))?;
    for ancestor in clean.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        // Skip filesystem roots and depth-1 system dirs (e.g., macOS /var -> /private/var,
        // /tmp -> /private/tmp, Windows C:\) while catching nested symlinks/junctions at any depth
        // including relative paths (`escape_link/nested/out.zip`).
        if ancestor.has_root() && ancestor.components().count() <= 2 {
            continue;
        }
        reject_symlink_path(ancestor, "export ancestor directory")
            .map_err(|err| sanitize_message(&err))?;
    }
    Ok(clean)
}

fn probe_occt() -> OcctProbe {
    let kernel = default_brep_kernel();
    let meta = kernel.metadata();
    let diag = diagnose_occt_runtime();
    OcctProbe {
        available: diag.authoritative_ready,
        libraries_loaded: diag.libraries_loaded,
        backend_name: kernel.backend_name().to_owned(),
        version: meta.version,
        missing_libraries: diag
            .missing_libraries
            .into_iter()
            .map(|lib| sanitize_message(&lib))
            .collect(),
        summary: sanitize_message(&diag.summary),
        fix_hints: diag
            .fix_hints
            .into_iter()
            .map(|hint| sanitize_message(&hint))
            .collect(),
    }
}

fn probe_gpu() -> GpuProbe {
    let gpu = GpuComputeBackend::shared_auto();
    GpuProbe {
        gpu_available: gpu.is_gpu(),
        gpu_backend: if gpu.is_gpu() { "webgpu" } else { "cpu" }.to_owned(),
        wgpu_compute_compiled: cfg!(feature = "wgpu-compute"),
        wgpu_renderer_compiled: false,
    }
}

fn detect_environment_info(
    model_scale_bucket: ModelScaleBucket,
    gpu_fallback_count: u64,
) -> EnvironmentInfo {
    let gpu = GpuComputeBackend::shared_auto();
    let gpu_backend = if gpu.is_gpu() {
        GpuBackend::Webgpu
    } else {
        GpuBackend::Cpu
    };
    let occt_available = diagnose_occt_runtime().authoritative_ready;
    EnvironmentInfo::detect(gpu_backend, occt_available, gpu_fallback_count, model_scale_bucket)
}

const MAX_ROLLUP_COUNTER_MAP_KEYS: usize = 4096;
const MAX_ROLLUP_COUNT_PER_KEY: u64 = 100_000;

fn validate_safe_counter_map(name: &str, map: &BTreeMap<String, u64>) -> Result<(), String> {
    if map.len() > MAX_ROLLUP_COUNTER_MAP_KEYS {
        return Err(format!(
            "{name} exceeds maximum {MAX_ROLLUP_COUNTER_MAP_KEYS} keys"
        ));
    }
    for key in map.keys() {
        if !is_safe_token(key) {
            return Err(sanitize_message(&format!(
                "{name} contains invalid token `{key}`"
            )));
        }
    }
    Ok(())
}

fn validate_preferences_input(prefs: &PreferencesSnapshot) -> Result<(), String> {
    for (field, value) in [
        ("mouse_preset", prefs.mouse_preset.as_deref()),
        ("selection_rule", prefs.selection_rule.as_deref()),
        ("layout_preset", prefs.layout_preset.as_deref()),
        ("theme", prefs.theme.as_deref()),
    ] {
        if let Some(val) = value
            && !is_safe_token(val)
        {
            return Err(sanitize_message(&format!(
                "preferences_snapshot.{field} `{val}` violates safe_token"
            )));
        }
    }
    for (field, items) in [
        ("custom_shortcut_commands", &prefs.custom_shortcut_commands),
        ("radial_menu_commands", &prefs.radial_menu_commands),
    ] {
        if items.len() > 64 {
            return Err(format!(
                "preferences_snapshot.{field} exceeds maximum 64 items"
            ));
        }
        for item in items {
            if !is_safe_token(item) {
                return Err(sanitize_message(&format!(
                    "preferences_snapshot.{field} contains invalid token `{item}`"
                )));
            }
        }
    }
    Ok(())
}

fn build_accumulator_from_request(
    req: SubmitTelemetryRollupRequest,
) -> Result<(SessionRollupAccumulator, EnvironmentInfo), String> {
    let mut env_info = detect_environment_info(ModelScaleBucket::Empty, 0);
    if let Some(scale) = req.model_scale_bucket {
        env_info.model_scale_bucket = scale;
    } else if req.faces.is_some() || req.edges.is_some() || req.components.is_some() {
        env_info.model_scale_bucket = model_scale_to_bucket(
            req.faces.unwrap_or(0),
            req.edges.unwrap_or(0),
            req.components.unwrap_or(0),
        );
    }
    if let Some(gpu_fallback) = req.gpu_fallback_count {
        env_info.gpu_fallback_count = gpu_fallback;
    }
    if let Some(raw_gpu) = req.gpu_backend.as_deref() {
        env_info.gpu_backend = GpuBackend::from_probe_name(raw_gpu);
    }

    if let Some(env_patch) = req.environment {
        if let Some(os) = env_patch.os {
            env_info.os = os;
        }
        if let Some(arch) = env_patch.arch {
            env_info.arch = arch;
        }
        if let Some(cores) = env_patch.cpu_cores_bucket {
            env_info.cpu_cores_bucket = cores;
        }
        if let Some(raw_gpu) = env_patch.gpu_backend.as_deref() {
            env_info.gpu_backend = GpuBackend::from_probe_name(raw_gpu);
        }
        if let Some(occt_avail) = env_patch.occt_available {
            env_info.occt_available = occt_avail;
        }
        if let Some(fallbacks) = env_patch.gpu_fallback_count {
            env_info.gpu_fallback_count = fallbacks;
        }
        if let Some(scale) = env_patch.model_scale_bucket {
            env_info.model_scale_bucket = scale;
        }
    }

    let mut acc = SessionRollupAccumulator::new(env_info.clone());

    let nested = req.session_rollup;
    let duration_bucket = nested
        .as_ref()
        .and_then(|s| s.session_duration_bucket)
        .or(req.session_duration_bucket);
    if let Some(bucket) = duration_bucket {
        acc.set_session_duration_bucket(bucket);
    } else if let Some(ms) = req.session_duration_ms {
        acc.set_session_duration_ms(ms);
    }

    if let Some(rhythm) = nested
        .as_ref()
        .and_then(|s| s.active_rhythm.clone())
        .or(req.active_rhythm)
    {
        acc.add_active_rhythm_clamped(&rhythm, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(commands) = nested
        .as_ref()
        .and_then(|s| s.commands.clone())
        .or(req.commands)
    {
        validate_safe_counter_map("commands.counts_by_id", &commands.counts_by_id)?;
        validate_safe_counter_map("commands.source_counts", &commands.source_counts)?;
        acc.add_commands_clamped(&commands, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(prefs) = nested
        .as_ref()
        .and_then(|s| s.preferences_snapshot.clone())
        .or(req.preferences_snapshot)
    {
        validate_preferences_input(&prefs)?;
        acc.set_preferences_snapshot(prefs.sanitized());
    }

    if let Some(ai_mcp) = nested
        .as_ref()
        .and_then(|s| s.ai_mcp_habits.clone())
        .or(req.ai_mcp_habits)
    {
        validate_safe_counter_map(
            "ai_mcp_habits.repair_rounds_histogram",
            &ai_mcp.repair_rounds_histogram,
        )?;
        validate_safe_counter_map(
            "ai_mcp_habits.tri_verdict_counts",
            &ai_mcp.tri_verdict_counts,
        )?;
        validate_safe_counter_map("ai_mcp_habits.mcp_tool_counts", &ai_mcp.mcp_tool_counts)?;
        acc.add_ai_mcp_habits_clamped(&ai_mcp, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(interop) = nested
        .as_ref()
        .and_then(|s| s.interop.clone())
        .or(req.interop)
    {
        validate_safe_counter_map(
            "interop.import_counts_by_format",
            &interop.import_counts_by_format,
        )?;
        validate_safe_counter_map(
            "interop.export_counts_by_format",
            &interop.export_counts_by_format,
        )?;
        validate_safe_counter_map("interop.duration_buckets", &interop.duration_buckets)?;
        validate_safe_counter_map("interop.cancel_counts", &interop.cancel_counts)?;
        acc.add_interop_clamped(&interop, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(counts) = req.counts {
        acc.record_diagnostic_counts(DiagnosticCounts {
            error_events: counts.error_events.unwrap_or(0),
            warn_events: counts.warn_events.unwrap_or(0),
            crash_summaries: counts.crash_summaries.unwrap_or(0),
            dropped_log_events: counts.dropped_log_events.unwrap_or(0),
        });
    }

    Ok((acc, env_info))
}

fn privacy_state_from_client(client: &TelemetryClient) -> Result<PrivacySettingsState, String> {
    let settings = client
        .load_settings()
        .map_err(|err| sanitize_message(&format!("failed to load privacy settings: {err}")))?;
    let status = client
        .status()
        .map_err(|err| sanitize_message(&format!("failed to read telemetry status: {err}")))?;
    Ok(PrivacySettingsState {
        settings,
        effective: status.effective,
        compiled: status.compiled,
        spool_file_count: status.spool_file_count,
        spool_total_bytes: status.spool_total_bytes,
        breaker_state: status.breaker_state,
        breaker_consecutive_failures: status.breaker_consecutive_failures,
        breaker_cooldown_remaining_ms: status.breaker_cooldown_remaining_ms,
        usage_summary_exists: status.usage_summary_exists,
    })
}

pub(crate) fn get_privacy_settings_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
) -> Result<PrivacySettingsState, String> {
    let client = TelemetryClient::new(paths, env);
    privacy_state_from_client(&client)
}

pub(crate) fn update_privacy_settings_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
    patch: PrivacySettingsPatch,
) -> Result<PrivacySettingsState, String> {
    let client = TelemetryClient::new(paths, env);
    let mut settings = client
        .load_settings()
        .map_err(|err| sanitize_message(&format!("failed to load privacy settings: {err}")))?;

    if let Some(raw_mode) = patch.run_mode.as_deref() {
        let mode = RunMode::parse(raw_mode).ok_or_else(|| {
            sanitize_message(&format!(
                "invalid run_mode `{raw_mode}` (expected online, intranet-relay, or airgapped)"
            ))
        })?;
        settings.run_mode = mode;
    }
    if let Some(v) = patch.usage_telemetry_enabled {
        settings.usage_telemetry_enabled = v;
    }
    if let Some(v) = patch.crash_report_enabled {
        settings.crash_report_enabled = v;
    }
    if let Some(v) = patch.local_usage_summary_enabled {
        settings.local_usage_summary_enabled = v;
    }

    if patch.clear_endpoint == Some(true) {
        if matches!(patch.endpoint, EndpointPatch::Set(_)) {
            return Err("cannot set endpoint and clear_endpoint=true simultaneously".to_owned());
        }
        settings.endpoint = None;
    } else {
        match patch.endpoint {
            EndpointPatch::Unchanged => {}
            EndpointPatch::Clear => settings.endpoint = None,
            EndpointPatch::Set(raw_url) => {
                let valid = validate_endpoint_url(&raw_url).map_err(|err| {
                    sanitize_message(&format!("invalid telemetry endpoint: {err}"))
                })?;
                settings.endpoint = Some(valid);
            }
        }
    }

    client
        .save_settings(&settings)
        .map_err(|err| sanitize_message(&format!("failed to save privacy settings: {err}")))?;
    privacy_state_from_client(&client)
}

pub(crate) fn reset_install_id_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
) -> Result<PrivacySettingsState, String> {
    let client = TelemetryClient::new(paths, env);
    client
        .reset_install_id()
        .map_err(|err| sanitize_message(&format!("failed to reset install_id: {err}")))?;
    privacy_state_from_client(&client)
}

pub(crate) fn submit_telemetry_rollup_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
    req: SubmitTelemetryRollupRequest,
    state: Option<&DesktopTelemetryState>,
) -> Result<TelemetryFlushResult, String> {
    let (mut acc, _env_info) = build_accumulator_from_request(req)?;
    let drained_mcp = state
        .map(DesktopTelemetryState::drain_pending_mcp_tools)
        .unwrap_or_default();
    for (tool, count) in &drained_mcp {
        acc.record_mcp_tool_count(tool, *count);
    }
    if let Some(st) = state
        && let Ok(mut guard) = st.latest_rollup.lock()
    {
        *guard = Some(acc.clone());
    }
    let client = TelemetryClient::new(paths, env);
    let report = match client.submit_rollup(&acc, DEFAULT_APP_VERSION) {
        Ok(report) => report,
        Err(err) => {
            if let Some(st) = state {
                st.restore_pending_mcp_tools(drained_mcp);
            }
            return Err(sanitize_message(&format!(
                "failed to submit telemetry rollup: {err}"
            )));
        }
    };
    Ok(TelemetryFlushResult {
        sent: report.sent,
        spooled: report.spooled,
        remaining_spooled: report.remaining_spooled,
        skipped: report.skipped,
        breaker_open: report.breaker_open,
        usage_summary_updated: report.usage_summary_updated,
        block_reason: report.block_reason.map(|s| sanitize_message(&s)),
        error: report.error.map(|s| sanitize_message(&s)),
        compiled: cfg!(feature = "telemetry"),
    })
}

pub(crate) fn preview_telemetry_sample_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
    state: Option<&DesktopTelemetryState>,
) -> Result<TelemetrySamplePreview, String> {
    let env_info = detect_environment_info(ModelScaleBucket::Empty, 0);
    let mut acc = state
        .and_then(|st| st.latest_rollup.lock().ok().and_then(|g| g.clone()))
        .unwrap_or_else(|| SessionRollupAccumulator::new(env_info.clone()));
    if let Some(st) = state {
        for (tool, count) in st.snapshot_pending_mcp_tools() {
            acc.record_mcp_tool_count(&tool, count);
        }
    }

    let client = TelemetryClient::new(paths, env);
    let preview = client
        .preview_sample(&acc, DEFAULT_APP_VERSION, env_info)
        .map_err(|err| sanitize_message(&format!("failed to preview telemetry sample: {err}")))?;
    Ok(TelemetrySamplePreview {
        effective: preview.effective,
        rollup_envelope: preview.rollup_envelope,
        usage_summary: preview.usage_summary,
        otlp_payload: preview.otlp_payload,
    })
}

pub(crate) fn export_diagnostic_bundle_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
    req: Option<ExportDestinationRequest>,
) -> Result<ExportBundleResult, String> {
    let req = req.unwrap_or_default();
    cad_observe::sink::flush();
    crate::observe::flush_ui_log_sink();

    let client = TelemetryClient::new(paths.clone(), env);
    let settings = client
        .load_settings()
        .map_err(|err| sanitize_message(&format!("failed to load privacy settings: {err}")))?;
    let effective = client.evaluate_gate(&settings);

    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let default_name = format!("cad-diagnostic-bundle-{millis}.zip");
    let out_zip = match req
        .dest_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let candidate = validate_dest_path(raw)?;
            if candidate.is_dir() {
                candidate.join(&default_name)
            } else {
                candidate
            }
        }
        None => paths.telemetry_dir.join("exports").join(&default_name),
    };
    reject_symlink_path(&out_zip, "diagnostic bundle zip")
        .map_err(|err| sanitize_message(&err))?;

    let report = build_hardware_occt_report(
        &paths.log_dir,
        probe_occt(),
        probe_gpu(),
        cfg!(feature = "occt-ffi"),
        cfg!(feature = "telemetry"),
        &effective,
    );
    let builder = DiagnosticBundleBuilder::new(&paths.log_dir, &report, DEFAULT_APP_VERSION);
    let res = builder
        .write_zip(&out_zip)
        .map_err(|err| sanitize_message(&format!("failed to write diagnostic bundle: {err}")))?;

    let file_name = Path::new(&res.output_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&default_name)
        .to_owned();
    let archive_base64 = if req.include_archive_base64 == Some(true) {
        let bytes = fs::read(&out_zip).map_err(|err| {
            sanitize_message(&format!("failed to read diagnostic bundle zip: {err}"))
        })?;
        Some(encode_base64(&bytes))
    } else {
        None
    };

    Ok(ExportBundleResult {
        status: "ok".to_owned(),
        bundle_written: true,
        output_path: Some(res.output_path),
        file_name,
        file_count: res.file_count,
        total_bytes: res.total_bytes,
        files: res.files,
        report,
        archive_base64,
    })
}

pub(crate) fn export_usage_summary_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
    req: Option<ExportDestinationRequest>,
    state: Option<&DesktopTelemetryState>,
) -> Result<ExportSummaryResult, String> {
    let req = req.unwrap_or_default();
    let want_zip = match req
        .format
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("") => None,
        Some("zip") => Some(true),
        Some("directory" | "dir") => Some(false),
        Some(other) => {
            return Err(sanitize_message(&format!(
                "invalid export format `{other}` (expected directory or zip)"
            )));
        }
    };

    let out_path = match req
        .dest_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let candidate = validate_dest_path(raw)?;
            if want_zip == Some(true) && candidate.is_dir() {
                candidate.join("usage-summary.zip")
            } else {
                candidate
            }
        }
        None => {
            if want_zip == Some(true) {
                paths.telemetry_dir.join("exports").join("usage-summary.zip")
            } else {
                default_export_summary_dir(&paths.telemetry_dir)
            }
        }
    };
    reject_symlink_path(&out_path, "usage summary export destination")
        .map_err(|err| sanitize_message(&err))?;

    let client = TelemetryClient::new(paths, env);
    let env_info = detect_environment_info(ModelScaleBucket::Empty, 0);
    if let Some(st) = state {
        let settings = client
            .load_settings()
            .map_err(|err| sanitize_message(&format!("failed to load privacy settings: {err}")))?;
        let effective = client.evaluate_gate(&settings);
        if effective.local_usage_summary_enabled {
            let drained = st.drain_pending_mcp_tools();
            if !drained.is_empty() {
                let mut acc = SessionRollupAccumulator::new(env_info.clone());
                for (tool, count) in &drained {
                    acc.record_mcp_tool_count(tool, *count);
                }
                if client.submit_rollup(&acc, DEFAULT_APP_VERSION).is_err() {
                    st.restore_pending_mcp_tools(drained);
                }
            }
        }
    }
    let doc = client
        .load_usage_summary(DEFAULT_APP_VERSION, env_info)
        .map_err(|err| sanitize_message(&format!("failed to load usage summary: {err}")))?;

    let export_as_zip = want_zip.unwrap_or_else(|| {
        out_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    });
    let res = if export_as_zip {
        UsageSummaryExporter::export_to_zip(&out_path, &doc)
    } else {
        UsageSummaryExporter::export_to_dir(&out_path, &doc)
    }
    .map_err(|err| sanitize_message(&format!("failed to export usage summary: {err}")))?;

    let (usage_summary_json, readme_privacy_txt) = if res.format == "directory" {
        let dir = Path::new(&res.output_path);
        let summary = fs::read_to_string(dir.join("usage-summary.json")).ok();
        let readme = fs::read_to_string(dir.join("README_PRIVACY.txt")).ok();
        (
            summary.or_else(|| serde_json::to_string_pretty(&doc).ok()),
            readme.or_else(|| Some(UsageSummaryExporter::readme_privacy_text().to_owned())),
        )
    } else {
        (
            serde_json::to_string_pretty(&doc).ok(),
            Some(UsageSummaryExporter::readme_privacy_text().to_owned()),
        )
    };

    let archive_base64 = if res.format == "zip" && req.include_archive_base64 == Some(true) {
        fs::read(&out_path).ok().map(|bytes| encode_base64(&bytes))
    } else {
        None
    };

    Ok(ExportSummaryResult {
        status: "ok".to_owned(),
        format: res.format,
        output_path: Some(res.output_path),
        files: res.files,
        total_bytes: res.total_bytes,
        sessions_total: res.sessions_total,
        usage_summary_json,
        readme_privacy_txt,
        archive_base64,
    })
}

fn is_forbidden_telemetry_artifact(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("usage-summary")
        || lower.starts_with("usage_summary")
        || lower.contains("usage-summary")
        || lower.contains("usage_summary")
        || lower.starts_with("telemetry")
        || lower.starts_with("settings")
        || lower.starts_with("breaker")
        || lower.starts_with("spool")
        || lower == "readme_privacy.txt"
        || lower.contains("readme_privacy")
}

fn is_log_jsonl_filename(name: &str) -> bool {
    if is_forbidden_telemetry_artifact(name) {
        return false;
    }
    if name.ends_with(".jsonl") {
        return true;
    }
    if let Some((stem, suffix)) = name.rsplit_once(".jsonl.") {
        return !stem.is_empty() && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn is_ui_log_filename(name: &str) -> bool {
    is_log_jsonl_filename(name)
        && (name == "studio-ui.jsonl"
            || name.starts_with("studio-ui.")
            || name.starts_with("studio-ui-"))
}

fn is_crash_summary_filename(name: &str) -> bool {
    if is_forbidden_telemetry_artifact(name) {
        return false;
    }
    name.starts_with("crash-") && name.ends_with(".json")
}

fn scan_log_dir_entries(log_dir: &Path) -> Vec<(PathBuf, LocalLogFileEntry, bool)> {
    let Ok(entries) = fs::read_dir(log_dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let bytes = meta.len();
        if is_log_jsonl_filename(&name) {
            let is_ui = is_ui_log_filename(&name);
            items.push((
                path,
                LocalLogFileEntry {
                    name,
                    kind: "log".to_owned(),
                    bytes,
                },
                is_ui,
            ));
        } else if is_crash_summary_filename(&name) {
            items.push((
                path,
                LocalLogFileEntry {
                    name,
                    kind: "crash".to_owned(),
                    bytes,
                },
                false,
            ));
        }
    }
    items.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    items
}

pub(crate) fn get_local_log_stats_impl(
    paths: TelemetryPaths,
    env: PrivacyEnv,
) -> Result<LocalLogStats, String> {
    cad_observe::sink::flush();
    crate::observe::flush_ui_log_sink();

    let items = scan_log_dir_entries(&paths.log_dir);
    let mut log_file_count = 0_usize;
    let mut ui_log_file_count = 0_usize;
    let mut crash_file_count = 0_usize;
    let mut total_bytes = 0_u64;
    let mut files = Vec::with_capacity(items.len());

    for (_, entry, is_ui) in items {
        total_bytes = total_bytes.saturating_add(entry.bytes);
        if entry.kind == "crash" {
            crash_file_count += 1;
        } else {
            log_file_count += 1;
            if is_ui {
                ui_log_file_count += 1;
            }
        }
        files.push(entry);
    }

    let client = TelemetryClient::new(paths.clone(), env);
    let status = client.status().ok();

    Ok(LocalLogStats {
        log_dir: clean_display_path(&paths.log_dir),
        log_dir_sanitized: sanitize_path(&paths.log_dir, None),
        total_files: files.len(),
        log_file_count,
        ui_log_file_count,
        crash_file_count,
        total_bytes,
        quota_bytes: observe_limits::DEFAULT_LOG_DIR_QUOTA_BYTES,
        dropped_log_events: cad_observe::sink::dropped_count()
            .saturating_add(crate::observe::ui_log_dropped_count()),
        spool_file_count: status.as_ref().map_or(0, |s| s.spool_file_count),
        spool_total_bytes: status.as_ref().map_or(0, |s| s.spool_total_bytes),
        usage_summary_exists: paths.usage_summary_path.is_file(),
        files,
    })
}

pub(crate) fn clear_local_logs_impl(paths: TelemetryPaths) -> Result<ClearLocalLogsResult, String> {
    cad_observe::sink::flush();
    crate::observe::flush_ui_log_sink();

    let items = scan_log_dir_entries(&paths.log_dir);
    let mut removed_files = 0_usize;
    let mut truncated_files = 0_usize;
    let mut reclaimed_bytes = 0_u64;

    for (path, entry, _) in items {
        if fs::remove_file(&path).is_ok() {
            removed_files += 1;
            reclaimed_bytes = reclaimed_bytes.saturating_add(entry.bytes);
            continue;
        }
        if crate::observe::truncate_active_ui_log_if_matches(&path)
            || OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .is_ok()
        {
            truncated_files += 1;
            reclaimed_bytes = reclaimed_bytes.saturating_add(entry.bytes);
        }
    }

    let remaining = scan_log_dir_entries(&paths.log_dir);
    let remaining_bytes = remaining
        .iter()
        .fold(0_u64, |acc, (_, entry, _)| acc.saturating_add(entry.bytes));

    Ok(ClearLocalLogsResult {
        status: "ok".to_owned(),
        removed_files,
        truncated_files,
        reclaimed_bytes,
        remaining_files: remaining.len(),
        remaining_bytes,
    })
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(TABLE[(b0 >> 2) & 0x3f] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | ((b1 >> 4) & 0x0f)] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((b1 & 0x0f) << 2) | ((b2 >> 6) & 0x03)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[b2 & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

async fn spawn_telemetry_task<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|err| sanitize_message(&format!("telemetry background task failed: {err}")))?
}

#[tauri::command]
pub async fn get_privacy_settings(
    state: State<'_, DesktopTelemetryState>,
) -> Result<PrivacySettingsState, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        get_privacy_settings_impl(paths, env)
    })
    .await
}

#[tauri::command]
pub async fn update_privacy_settings(
    request: PrivacySettingsPatch,
    state: State<'_, DesktopTelemetryState>,
) -> Result<PrivacySettingsState, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        update_privacy_settings_impl(paths, env, request)
    })
    .await
}

#[tauri::command]
pub async fn reset_install_id(
    state: State<'_, DesktopTelemetryState>,
) -> Result<PrivacySettingsState, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        reset_install_id_impl(paths, env)
    })
    .await
}

#[tauri::command]
pub async fn submit_telemetry_rollup(
    request: SubmitTelemetryRollupRequest,
    state: State<'_, DesktopTelemetryState>,
) -> Result<TelemetryFlushResult, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        submit_telemetry_rollup_impl(paths, env, request, Some(&st))
    })
    .await
}

#[tauri::command]
pub async fn preview_telemetry_sample(
    state: State<'_, DesktopTelemetryState>,
) -> Result<TelemetrySamplePreview, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        preview_telemetry_sample_impl(paths, env, Some(&st))
    })
    .await
}

#[tauri::command]
pub async fn export_diagnostic_bundle(
    request: Option<ExportDestinationRequest>,
    state: State<'_, DesktopTelemetryState>,
) -> Result<ExportBundleResult, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        export_diagnostic_bundle_impl(paths, env, request)
    })
    .await
}

#[tauri::command]
pub async fn export_usage_summary(
    request: Option<ExportDestinationRequest>,
    state: State<'_, DesktopTelemetryState>,
) -> Result<ExportSummaryResult, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        export_usage_summary_impl(paths, env, request, Some(&st))
    })
    .await
}

#[tauri::command]
pub async fn get_local_log_stats(
    state: State<'_, DesktopTelemetryState>,
) -> Result<LocalLogStats, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, env) = st.resolve_paths_and_env();
        get_local_log_stats_impl(paths, env)
    })
    .await
}

#[tauri::command]
pub async fn clear_local_logs(
    state: State<'_, DesktopTelemetryState>,
) -> Result<ClearLocalLogsResult, String> {
    let st = state.inner().clone();
    spawn_telemetry_task(move || {
        let (paths, _) = st.resolve_paths_and_env();
        clear_local_logs_impl(paths)
    })
    .await
}
