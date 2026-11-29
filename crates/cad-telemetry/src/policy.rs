//! Run modes, persistent privacy settings, environment fuses, and the unified privacy gate.

use std::fs;
use std::path::Path;

use cad_observe::schema_constants::{
    DEFAULT_TELEMETRY_RUN_MODE, TELEMETRY_ENVELOPE_SCHEMA_VERSION, telemetry_env_vars,
};
use serde::{Deserialize, Serialize};

use crate::atomic::write_file_atomic;
use crate::error::TelemetryError;
use crate::schema::is_safe_id;

/// Explicit telemetry & network run modes governed by `PrivacyGate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunMode {
    #[default]
    Online,
    IntranetRelay,
    Airgapped,
}

impl RunMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::IntranetRelay => "intranet-relay",
            Self::Airgapped => "airgapped",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "online" => Some(Self::Online),
            "intranet-relay" | "intranet_relay" => Some(Self::IntranetRelay),
            "airgapped" | "air-gapped" => Some(Self::Airgapped),
            _ => None,
        }
    }
}

/// Persisted per-user privacy and telemetry settings (`settings.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySettings {
    #[serde(default = "default_settings_schema_version")]
    pub schema_version: u32,
    #[serde(default = "generate_install_id")]
    pub install_id: String,
    #[serde(default)]
    pub run_mode: RunMode,
    #[serde(default)]
    pub usage_telemetry_enabled: bool,
    #[serde(default)]
    pub crash_report_enabled: bool,
    #[serde(default)]
    pub local_usage_summary_enabled: bool,
    #[serde(default)]
    pub endpoint: Option<String>,
}

const fn default_settings_schema_version() -> u32 {
    TELEMETRY_ENVELOPE_SCHEMA_VERSION
}

impl Default for TelemetrySettings {
    fn default() -> Self {
        let default_mode = RunMode::parse(DEFAULT_TELEMETRY_RUN_MODE).unwrap_or(RunMode::Online);
        Self {
            schema_version: TELEMETRY_ENVELOPE_SCHEMA_VERSION,
            install_id: generate_install_id(),
            run_mode: default_mode,
            usage_telemetry_enabled: false,
            crash_report_enabled: false,
            local_usage_summary_enabled: false,
            endpoint: None,
        }
    }
}

/// Generate a fresh anonymous `install_id` (`inst_<24-hex>`) matching `safe_id`.
#[must_use]
pub fn generate_install_id() -> String {
    let mut bytes = [0_u8; 12];
    if getrandom::fill(&mut bytes).is_err() {
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        return format!("inst_{pid:08x}{:016x}", nanos as u64);
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(29);
    out.push_str("inst_");
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Persistence store for `settings.json`.
pub struct TelemetrySettingsStore;

fn quarantine_corrupt_json(path: &Path) {
    let mut corrupt_name = path.file_name().unwrap_or_default().to_os_string();
    corrupt_name.push(".corrupt");
    let quarantine_path = path.with_file_name(corrupt_name);
    let _ = fs::remove_file(&quarantine_path);
    if fs::rename(path, &quarantine_path).is_err() {
        let _ = fs::remove_file(path);
    }
}

impl TelemetrySettingsStore {
    /// Load `settings.json` if it exists; returns `Ok(None)` when absent or quarantined on corrupt JSON.
    pub fn load(path: &Path) -> Result<Option<TelemetrySettings>, TelemetryError> {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<TelemetrySettings>(&raw) {
                Ok(mut settings) => {
                    if !is_safe_id(&settings.install_id) {
                        settings.install_id = generate_install_id();
                    }
                    settings.endpoint = normalize_opt_string(settings.endpoint);
                    Ok(Some(settings))
                }
                Err(_) => {
                    quarantine_corrupt_json(path);
                    Ok(None)
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(TelemetryError::Io(err)),
        }
    }

    /// Load `settings.json` or return in-memory defaults without writing to disk.
    pub fn load_or_default(path: &Path) -> Result<TelemetrySettings, TelemetryError> {
        Ok(Self::load(path)?.unwrap_or_default())
    }

    /// Load `settings.json` or create and persist defaults atomically if missing.
    pub fn load_or_init(path: &Path) -> Result<TelemetrySettings, TelemetryError> {
        if let Some(existing) = Self::load(path)? {
            return Ok(existing);
        }
        let defaults = TelemetrySettings::default();
        Self::save(path, &defaults)?;
        Ok(defaults)
    }

    /// Atomically persist `settings.json`.
    pub fn save(path: &Path, settings: &TelemetrySettings) -> Result<(), TelemetryError> {
        let mut clean = settings.clone();
        clean.schema_version = TELEMETRY_ENVELOPE_SCHEMA_VERSION;
        if !is_safe_id(&clean.install_id) {
            return Err(TelemetryError::Validation(
                "install_id must match ^[0-9A-Za-z_-]{8,64}$".to_owned(),
            ));
        }
        clean.endpoint = normalize_opt_string(clean.endpoint);
        let json = serde_json::to_vec_pretty(&clean)?;
        write_file_atomic(path, &json)?;
        Ok(())
    }

    /// Rotate `install_id` and persist `settings.json` atomically.
    pub fn reset_install_id(path: &Path) -> Result<TelemetrySettings, TelemetryError> {
        let mut settings = Self::load_or_default(path)?;
        settings.install_id = generate_install_id();
        Self::save(path, &settings)?;
        Ok(settings)
    }
}

/// Environment variable fuses and overrides read by [`PrivacyGate`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivacyEnv {
    pub offline: Option<String>,
    pub telemetry: Option<String>,
    pub do_not_track: Option<String>,
    pub endpoint: Option<String>,
    pub breaker_cooldown_ms: Option<u64>,
}

impl PrivacyEnv {
    /// Snapshot relevant environment variables from the current process.
    #[must_use]
    pub fn from_env() -> Self {
        let var = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let breaker_cooldown_ms = var("AICAD_TELEMETRY_BREAKER_COOLDOWN_MS")
            .or_else(|| var("AICAD_COOLDOWN_MS"))
            .and_then(|v| v.parse::<u64>().ok());
        Self {
            offline: var(telemetry_env_vars::AICAD_OFFLINE),
            telemetry: var(telemetry_env_vars::AICAD_TELEMETRY),
            do_not_track: var(telemetry_env_vars::DO_NOT_TRACK),
            endpoint: var(telemetry_env_vars::AICAD_TELEMETRY_ENDPOINT),
            breaker_cooldown_ms,
        }
    }
}

/// Effective runtime privacy decision computed from settings, env fuses, and feature flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectivePrivacyState {
    pub mode: RunMode,
    pub configured_mode: RunMode,
    pub offline_forced: bool,
    pub env_disabled: bool,
    pub telemetry_feature_compiled: bool,
    pub usage_enabled: bool,
    pub crash_report_enabled: bool,
    pub local_usage_summary_enabled: bool,
    pub network_allowed: bool,
    pub updater_allowed: bool,
    pub spool_allowed: bool,
    pub endpoint: Option<String>,
    pub endpoint_source: Option<String>,
    pub endpoint_error: Option<String>,
    pub block_reason: Option<String>,
}

/// Evaluates unified privacy, offline, intranet-relay, and opt-in rules.
pub struct PrivacyGate;

impl PrivacyGate {
    #[must_use]
    pub fn evaluate(settings: &TelemetrySettings, env: &PrivacyEnv) -> EffectivePrivacyState {
        let offline_forced = env.offline.as_deref().is_some_and(is_truthy);
        let mode = if offline_forced {
            RunMode::Airgapped
        } else {
            settings.run_mode
        };

        let dnt_disabled = env.do_not_track.as_deref().is_some_and(is_truthy);
        let telemetry_env_disabled = env.telemetry.as_deref().is_some_and(is_falsy);
        let env_disabled = dnt_disabled || telemetry_env_disabled;

        let usage_enabled = settings.usage_telemetry_enabled && !env_disabled;
        let crash_report_enabled = settings.crash_report_enabled && !env_disabled;
        let local_usage_summary_enabled =
            (settings.local_usage_summary_enabled || settings.usage_telemetry_enabled)
                && !env_disabled;

        let (raw_endpoint, endpoint_source) = match env
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            Some(ep) => (Some(ep), Some("env".to_owned())),
            None => match settings
                .endpoint
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                Some(ep) => (Some(ep), Some("settings".to_owned())),
                None => (None, None),
            },
        };

        let (endpoint, endpoint_error) = match raw_endpoint {
            Some(raw) => match validate_endpoint_url(raw) {
                Ok(valid) => (Some(valid), None),
                Err(err) => (None, Some(err.to_string())),
            },
            None => (None, None),
        };

        let telemetry_feature_compiled = cfg!(feature = "telemetry");
        let updater_allowed = mode == RunMode::Online && !offline_forced;

        let network_allowed = telemetry_feature_compiled
            && mode != RunMode::Airgapped
            && !env_disabled
            && (usage_enabled || crash_report_enabled)
            && endpoint.is_some();

        let spool_allowed = network_allowed;

        let block_reason = if network_allowed {
            None
        } else if !telemetry_feature_compiled {
            Some("telemetry feature disabled at compile time".to_owned())
        } else if offline_forced {
            Some("blocked by AICAD_OFFLINE=1 (forced airgapped mode)".to_owned())
        } else if mode == RunMode::Airgapped {
            Some("blocked by airgapped run mode".to_owned())
        } else if dnt_disabled {
            Some("blocked by DO_NOT_TRACK=1".to_owned())
        } else if telemetry_env_disabled {
            Some("blocked by AICAD_TELEMETRY=0".to_owned())
        } else if !usage_enabled && !crash_report_enabled {
            Some(
                "telemetry opt-in is disabled (usage_telemetry_enabled=false, crash_report_enabled=false)"
                    .to_owned(),
            )
        } else if let Some(err) = endpoint_error.as_ref() {
            Some(format!("invalid telemetry endpoint: {err}"))
        } else {
            Some("no telemetry endpoint configured (no default public endpoint)".to_owned())
        };

        EffectivePrivacyState {
            mode,
            configured_mode: settings.run_mode,
            offline_forced,
            env_disabled,
            telemetry_feature_compiled,
            usage_enabled,
            crash_report_enabled,
            local_usage_summary_enabled,
            network_allowed,
            updater_allowed,
            spool_allowed,
            endpoint,
            endpoint_source,
            endpoint_error,
            block_reason,
        }
    }
}

/// Validate an explicit telemetry endpoint URL (`http://` or `https://`, non-empty host, no userinfo).
pub fn validate_endpoint_url(raw: &str) -> Result<String, TelemetryError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TelemetryError::InvalidEndpoint(
            "endpoint must not be empty".to_owned(),
        ));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(TelemetryError::InvalidEndpoint(
            "endpoint must not contain whitespace or control characters".to_owned(),
        ));
    }

    #[cfg(feature = "telemetry")]
    {
        let parsed = url::Url::parse(trimmed)
            .map_err(|err| TelemetryError::InvalidEndpoint(format!("invalid URL: {err}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(TelemetryError::InvalidEndpoint(format!(
                "unsupported scheme `{}` (expected http or https)",
                parsed.scheme()
            )));
        }
        if !parsed.has_host() || parsed.host_str().is_none_or(str::is_empty) {
            return Err(TelemetryError::InvalidEndpoint(
                "endpoint URL must include a host".to_owned(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(TelemetryError::InvalidEndpoint(
                "endpoint URL must not contain embedded userinfo credentials".to_owned(),
            ));
        }
        Ok(parsed.to_string())
    }

    #[cfg(not(feature = "telemetry"))]
    {
        let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
            TelemetryError::InvalidEndpoint("endpoint URL must start with http:// or https://".to_owned())
        })?;
        let scheme_lower = scheme.to_ascii_lowercase();
        if !matches!(scheme_lower.as_str(), "http" | "https") {
            return Err(TelemetryError::InvalidEndpoint(format!(
                "unsupported scheme `{scheme}` (expected http or https)"
            )));
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() {
            return Err(TelemetryError::InvalidEndpoint(
                "endpoint URL must include a host".to_owned(),
            ));
        }
        if authority.contains('@') {
            return Err(TelemetryError::InvalidEndpoint(
                "endpoint URL must not contain embedded userinfo credentials".to_owned(),
            ));
        }
        let host = if authority.starts_with('[') {
            authority
                .split_once(']')
                .map(|(h, _)| h.trim_start_matches('['))
                .unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        if host.is_empty() {
            return Err(TelemetryError::InvalidEndpoint(
                "endpoint URL must include a host".to_owned(),
            ));
        }
        Ok(trimmed.to_owned())
    }
}

fn normalize_opt_string(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn is_truthy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn is_falsy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}
