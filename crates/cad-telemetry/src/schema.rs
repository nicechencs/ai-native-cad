//! Schema types strictly matching `schemas/telemetry-envelope.schema.json`.
//!
//! Structurally forbids prompts, file paths, model IP, raw command args, and
//! per-operation timestamps.

use std::collections::BTreeMap;

use cad_observe::schema_constants::TELEMETRY_ENVELOPE_SCHEMA_VERSION;
use serde::{Deserialize, Serialize};

use crate::error::TelemetryError;
use crate::policy::RunMode;

/// Validate `^[0-9A-Za-z_-]{8,64}$` (`safe_id` in `telemetry-envelope.schema.json`).
#[must_use]
pub fn is_safe_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (8..=64).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

fn looks_like_secret_token(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("sk-")
        || lower.starts_with("ghp_")
        || lower.starts_with("gho_")
        || lower.starts_with("ghu_")
        || lower.starts_with("ghs_")
        || lower.starts_with("ghr_")
    {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("eyj") {
        let segments: Vec<&str> = rest.split('.').collect();
        let has_three_non_empty = segments.len() >= 3
            && segments.iter().take(3).all(|s| !s.is_empty());
        if value.len() >= 11 || has_three_non_empty {
            return true;
        }
    }
    false
}

/// Validate `^[A-Za-z0-9_.-]{1,64}$` (`safe_token` in `telemetry-envelope.schema.json`).
///
/// Rejects paths (`/`, `\`, `:`), whitespace, `=`, oversized keys, and secret prefixes (`sk-`, `gh[pousr]_`, `eyJ...`).
#[must_use]
pub fn is_safe_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'.' | b'-'))
        && !looks_like_secret_token(value)
}

/// Validate `^[0-9A-Za-z_.+-]{1,32}$` (`app_version` in `telemetry-envelope.schema.json`).
#[must_use]
pub fn is_safe_app_version(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'.' | b'+' | b'-'))
}

/// Keep only tokens already conforming to `safe_token`; drop anything unsafe.
#[must_use]
pub fn filter_safe_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    is_safe_token(trimmed).then(|| trimmed.to_owned())
}

/// Insert/increment a counter in a `counter_map` only if `key` passes [`is_safe_token`].
pub fn increment_safe_counter(map: &mut BTreeMap<String, u64>, key: &str, delta: u64) {
    if let Some(safe_key) = filter_safe_token(key) {
        let entry = map.entry(safe_key).or_insert(0);
        *entry = entry.saturating_add(delta);
    }
}

/// Merge counters from `src` into `dst`, skipping any key failing [`is_safe_token`].
pub fn merge_safe_counters(dst: &mut BTreeMap<String, u64>, src: &BTreeMap<String, u64>) {
    for (k, v) in src {
        increment_safe_counter(dst, k, *v);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtlpScope {
    pub service_name: String,
    pub service_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrumentation_scope: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveRhythm {
    pub active_buckets: u64,
    pub idle_buckets: u64,
    pub edit_burst_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandHabits {
    pub counts_by_id: BTreeMap<String, u64>,
    pub source_counts: BTreeMap<String, u64>,
    pub disabled_hits: u64,
    pub undo_within_30s_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreferencesSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_shortcut_commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub radial_menu_commands: Vec<String>,
}

impl PreferencesSnapshot {
    /// Strip any non-`safe_token` entries and cap command lists at 64 items.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let clean_list = |items: Vec<String>| -> Vec<String> {
            items
                .into_iter()
                .filter_map(|item| filter_safe_token(&item))
                .take(64)
                .collect()
        };
        Self {
            mouse_preset: self.mouse_preset.and_then(|v| filter_safe_token(&v)),
            selection_rule: self.selection_rule.and_then(|v| filter_safe_token(&v)),
            layout_preset: self.layout_preset.and_then(|v| filter_safe_token(&v)),
            theme: self.theme.and_then(|v| filter_safe_token(&v)),
            custom_shortcut_commands: clean_list(self.custom_shortcut_commands),
            radial_menu_commands: clean_list(self.radial_menu_commands),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiMcpHabits {
    pub generate_count: u64,
    pub edit_count: u64,
    pub point_select_count: u64,
    pub preview_accept_count: u64,
    pub preview_discard_count: u64,
    pub repair_rounds_histogram: BTreeMap<String, u64>,
    pub tri_verdict_counts: BTreeMap<String, u64>,
    pub mcp_tool_counts: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteropHabits {
    pub import_counts_by_format: BTreeMap<String, u64>,
    pub export_counts_by_format: BTreeMap<String, u64>,
    pub duration_buckets: BTreeMap<String, u64>,
    pub cancel_counts: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionDurationBucket {
    #[default]
    #[serde(rename = "<1m")]
    Lt1m,
    #[serde(rename = "1-5m")]
    M1To5,
    #[serde(rename = "5-15m")]
    M5To15,
    #[serde(rename = "15-60m")]
    M15To60,
    #[serde(rename = ">60m")]
    Gt60m,
}

impl SessionDurationBucket {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lt1m => "<1m",
            Self::M1To5 => "1-5m",
            Self::M5To15 => "5-15m",
            Self::M15To60 => "15-60m",
            Self::Gt60m => ">60m",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRollup {
    pub session_duration_bucket: SessionDurationBucket,
    pub active_rhythm: ActiveRhythm,
    pub commands: CommandHabits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferences_snapshot: Option<PreferencesSnapshot>,
    pub ai_mcp_habits: AiMcpHabits,
    pub interop: InteropHabits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsKind {
    Windows,
    Macos,
    Linux,
    Other,
}

impl OsKind {
    #[must_use]
    pub const fn detect() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Macos => "macos",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchKind {
    #[serde(rename = "x86_64")]
    X86_64,
    #[serde(rename = "aarch64")]
    Aarch64,
    #[serde(rename = "other")]
    Other,
}

impl ArchKind {
    #[must_use]
    pub const fn detect() -> Self {
        if cfg!(target_arch = "x86_64") {
            Self::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Self::Aarch64
        } else {
            Self::Other
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CpuCoresBucket {
    #[serde(rename = "1-2")]
    C1To2,
    #[serde(rename = "3-4")]
    C3To4,
    #[serde(rename = "5-8")]
    C5To8,
    #[serde(rename = "9-16")]
    C9To16,
    #[serde(rename = "17+")]
    C17Plus,
}

impl CpuCoresBucket {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::C1To2 => "1-2",
            Self::C3To4 => "3-4",
            Self::C5To8 => "5-8",
            Self::C9To16 => "9-16",
            Self::C17Plus => "17+",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuBackend {
    Vulkan,
    Dx12,
    Metal,
    Gl,
    Webgpu,
    Cpu,
    #[default]
    Unknown,
}

impl GpuBackend {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vulkan => "vulkan",
            Self::Dx12 => "dx12",
            Self::Metal => "metal",
            Self::Gl => "gl",
            Self::Webgpu => "webgpu",
            Self::Cpu => "cpu",
            Self::Unknown => "unknown",
        }
    }

    #[must_use]
    pub fn from_probe_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "vulkan" => Self::Vulkan,
            "dx12" | "d3d12" => Self::Dx12,
            "metal" => Self::Metal,
            "gl" | "opengl" | "gles" => Self::Gl,
            "webgpu" | "wgpu" => Self::Webgpu,
            "cpu" | "cpu-lbvh" => Self::Cpu,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelScaleBucket {
    #[default]
    Empty,
    Small,
    Medium,
    Large,
    Xlarge,
}

impl ModelScaleBucket {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
            Self::Xlarge => "xlarge",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentInfo {
    pub os: OsKind,
    pub arch: ArchKind,
    pub cpu_cores_bucket: CpuCoresBucket,
    pub gpu_backend: GpuBackend,
    pub occt_available: bool,
    pub gpu_fallback_count: u64,
    pub model_scale_bucket: ModelScaleBucket,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticCounts {
    pub error_events: u64,
    pub warn_events: u64,
    pub crash_summaries: u64,
    pub dropped_log_events: u64,
}

/// Anonymous per-session telemetry envelope (`schemas/telemetry-envelope.schema.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryRollupEnvelope {
    pub schema_version: u32,
    pub envelope_kind: String,
    pub install_id: String,
    pub run_mode: RunMode,
    pub app_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otlp_scope: Option<OtlpScope>,
    pub session_rollup: SessionRollup,
    pub environment: EnvironmentInfo,
    pub counts: DiagnosticCounts,
}

/// Plaintext local & exportable aggregated usage summary (`schemas/telemetry-envelope.schema.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageSummaryDocument {
    pub schema_version: u32,
    pub envelope_kind: String,
    pub install_id: String,
    pub run_mode: RunMode,
    pub app_version: String,
    pub sessions_total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_rhythm: Option<ActiveRhythm>,
    pub commands: CommandHabits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferences_snapshot: Option<PreferencesSnapshot>,
    pub ai_mcp_habits: AiMcpHabits,
    pub interop: InteropHabits,
    pub environment: EnvironmentInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<DiagnosticCounts>,
}

fn validate_counter_map(name: &str, map: &BTreeMap<String, u64>) -> Result<(), TelemetryError> {
    for key in map.keys() {
        if !is_safe_token(key) {
            return Err(TelemetryError::Validation(format!(
                "{name} key `{key}` violates safe_token"
            )));
        }
    }
    Ok(())
}

fn validate_preferences(prefs: &PreferencesSnapshot) -> Result<(), TelemetryError> {
    for (field, val) in [
        ("mouse_preset", prefs.mouse_preset.as_deref()),
        ("selection_rule", prefs.selection_rule.as_deref()),
        ("layout_preset", prefs.layout_preset.as_deref()),
        ("theme", prefs.theme.as_deref()),
    ] {
        if let Some(v) = val
            && !is_safe_token(v)
        {
            return Err(TelemetryError::Validation(format!(
                "preferences_snapshot.{field} `{v}` violates safe_token"
            )));
        }
    }
    for (field, items) in [
        ("custom_shortcut_commands", &prefs.custom_shortcut_commands),
        ("radial_menu_commands", &prefs.radial_menu_commands),
    ] {
        if items.len() > 64 {
            return Err(TelemetryError::Validation(format!(
                "preferences_snapshot.{field} exceeds maxItems 64"
            )));
        }
        for item in items {
            if !is_safe_token(item) {
                return Err(TelemetryError::Validation(format!(
                    "preferences_snapshot.{field} item `{item}` violates safe_token"
                )));
            }
        }
    }
    Ok(())
}

fn validate_commands(commands: &CommandHabits) -> Result<(), TelemetryError> {
    validate_counter_map("commands.counts_by_id", &commands.counts_by_id)?;
    validate_counter_map("commands.source_counts", &commands.source_counts)?;
    Ok(())
}

fn validate_ai_mcp(habits: &AiMcpHabits) -> Result<(), TelemetryError> {
    validate_counter_map(
        "ai_mcp_habits.repair_rounds_histogram",
        &habits.repair_rounds_histogram,
    )?;
    validate_counter_map("ai_mcp_habits.tri_verdict_counts", &habits.tri_verdict_counts)?;
    validate_counter_map("ai_mcp_habits.mcp_tool_counts", &habits.mcp_tool_counts)?;
    Ok(())
}

fn validate_interop(interop: &InteropHabits) -> Result<(), TelemetryError> {
    validate_counter_map("interop.import_counts_by_format", &interop.import_counts_by_format)?;
    validate_counter_map("interop.export_counts_by_format", &interop.export_counts_by_format)?;
    validate_counter_map("interop.duration_buckets", &interop.duration_buckets)?;
    validate_counter_map("interop.cancel_counts", &interop.cancel_counts)?;
    Ok(())
}

/// Validate a [`TelemetryRollupEnvelope`] against `schemas/telemetry-envelope.schema.json`.
pub fn validate_rollup_envelope(envelope: &TelemetryRollupEnvelope) -> Result<(), TelemetryError> {
    if envelope.schema_version != TELEMETRY_ENVELOPE_SCHEMA_VERSION {
        return Err(TelemetryError::Validation(format!(
            "unexpected schema_version {} (expected {TELEMETRY_ENVELOPE_SCHEMA_VERSION})",
            envelope.schema_version
        )));
    }
    if envelope.envelope_kind != "telemetry_rollup" {
        return Err(TelemetryError::Validation(format!(
            "unexpected envelope_kind `{}`",
            envelope.envelope_kind
        )));
    }
    if !is_safe_id(&envelope.install_id) {
        return Err(TelemetryError::Validation(
            "install_id violates safe_id".to_owned(),
        ));
    }
    if !is_safe_app_version(&envelope.app_version) {
        return Err(TelemetryError::Validation(
            "app_version violates app_version pattern".to_owned(),
        ));
    }
    if let Some(scope) = &envelope.otlp_scope {
        if !is_safe_token(&scope.service_name) {
            return Err(TelemetryError::Validation(
                "otlp_scope.service_name violates safe_token".to_owned(),
            ));
        }
        if !is_safe_app_version(&scope.service_version) {
            return Err(TelemetryError::Validation(
                "otlp_scope.service_version violates app_version pattern".to_owned(),
            ));
        }
        if let Some(inst) = scope.instrumentation_scope.as_deref()
            && !is_safe_token(inst)
        {
            return Err(TelemetryError::Validation(
                "otlp_scope.instrumentation_scope violates safe_token".to_owned(),
            ));
        }
    }
    validate_commands(&envelope.session_rollup.commands)?;
    if let Some(prefs) = &envelope.session_rollup.preferences_snapshot {
        validate_preferences(prefs)?;
    }
    validate_ai_mcp(&envelope.session_rollup.ai_mcp_habits)?;
    validate_interop(&envelope.session_rollup.interop)?;
    Ok(())
}

/// Validate a [`UsageSummaryDocument`] against `schemas/telemetry-envelope.schema.json`.
pub fn validate_usage_summary(doc: &UsageSummaryDocument) -> Result<(), TelemetryError> {
    if doc.schema_version != TELEMETRY_ENVELOPE_SCHEMA_VERSION {
        return Err(TelemetryError::Validation(format!(
            "unexpected schema_version {} (expected {TELEMETRY_ENVELOPE_SCHEMA_VERSION})",
            doc.schema_version
        )));
    }
    if doc.envelope_kind != "usage_summary" {
        return Err(TelemetryError::Validation(format!(
            "unexpected envelope_kind `{}`",
            doc.envelope_kind
        )));
    }
    if !is_safe_id(&doc.install_id) {
        return Err(TelemetryError::Validation(
            "install_id violates safe_id".to_owned(),
        ));
    }
    if !is_safe_app_version(&doc.app_version) {
        return Err(TelemetryError::Validation(
            "app_version violates app_version pattern".to_owned(),
        ));
    }
    validate_commands(&doc.commands)?;
    if let Some(prefs) = &doc.preferences_snapshot {
        validate_preferences(prefs)?;
    }
    validate_ai_mcp(&doc.ai_mcp_habits)?;
    validate_interop(&doc.interop)?;
    Ok(())
}
