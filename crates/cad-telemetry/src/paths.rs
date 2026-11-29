//! Telemetry and diagnostic storage path resolution.
//!
//! Path resolution is purely computational: it performs zero filesystem I/O and
//! never creates `spool/` or `telemetry_dir/` prematurely.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use cad_observe::log_dir::{LogPlatform, default_log_dir};

/// Deterministic inputs for resolving telemetry paths without reading process env.
#[derive(Debug, Clone)]
pub struct TelemetryPathInputs {
    pub explicit_telemetry_dir: Option<PathBuf>,
    pub explicit_log_dir: Option<PathBuf>,
    pub env_telemetry_dir: Option<OsString>,
    pub env_state_dir: Option<OsString>,
    pub env_data_dir: Option<OsString>,
    pub local_app_data: Option<OsString>,
    pub app_data: Option<OsString>,
    pub home: Option<OsString>,
    pub xdg_data_home: Option<OsString>,
    pub temp_dir: PathBuf,
    pub platform: LogPlatform,
}

/// Resolved filesystem locations for telemetry state and runtime logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryPaths {
    pub telemetry_dir: PathBuf,
    pub log_dir: PathBuf,
    pub settings_path: PathBuf,
    pub usage_summary_path: PathBuf,
    pub breaker_state_path: PathBuf,
    pub spool_dir: PathBuf,
}

fn nonempty_os(value: &Option<OsString>) -> Option<&OsString> {
    value.as_ref().filter(|item| !item.is_empty())
}

fn nonempty_path(value: Option<&Path>) -> Option<PathBuf> {
    value
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

impl TelemetryPaths {
    /// Resolve paths from explicit overrides and the current process environment.
    #[must_use]
    pub fn resolve(explicit_telemetry_dir: Option<&Path>, explicit_log_dir: Option<&Path>) -> Self {
        let platform = if cfg!(windows) {
            LogPlatform::Windows
        } else if cfg!(target_os = "macos") {
            LogPlatform::Macos
        } else {
            LogPlatform::Unix
        };
        Self::resolve_with_inputs(&TelemetryPathInputs {
            explicit_telemetry_dir: nonempty_path(explicit_telemetry_dir),
            explicit_log_dir: nonempty_path(explicit_log_dir),
            env_telemetry_dir: std::env::var_os("AICAD_TELEMETRY_DIR"),
            env_state_dir: std::env::var_os("AICAD_STATE_DIR"),
            env_data_dir: std::env::var_os("AICAD_DATA_DIR"),
            local_app_data: std::env::var_os("LOCALAPPDATA"),
            app_data: std::env::var_os("APPDATA"),
            home: std::env::var_os("HOME"),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
            temp_dir: std::env::temp_dir(),
            platform,
        })
    }

    /// Resolve paths purely from explicit [`TelemetryPathInputs`].
    #[must_use]
    pub fn resolve_with_inputs(inputs: &TelemetryPathInputs) -> Self {
        let telemetry_dir = if let Some(dir) = nonempty_path(inputs.explicit_telemetry_dir.as_deref())
        {
            dir
        } else if let Some(dir) = nonempty_os(&inputs.env_telemetry_dir) {
            PathBuf::from(dir)
        } else if let Some(dir) = nonempty_os(&inputs.env_state_dir) {
            PathBuf::from(dir).join("telemetry")
        } else if let Some(dir) = nonempty_os(&inputs.env_data_dir) {
            PathBuf::from(dir).join("telemetry")
        } else {
            platform_data_base(inputs).join("aicad").join("telemetry")
        };

        let log_dir = nonempty_path(inputs.explicit_log_dir.as_deref()).unwrap_or_else(default_log_dir);

        Self {
            settings_path: telemetry_dir.join("settings.json"),
            usage_summary_path: telemetry_dir.join("usage-summary.json"),
            breaker_state_path: telemetry_dir.join("breaker-state.json"),
            spool_dir: telemetry_dir.join("spool"),
            telemetry_dir,
            log_dir,
        }
    }
}

fn platform_data_base(inputs: &TelemetryPathInputs) -> PathBuf {
    let base = match inputs.platform {
        LogPlatform::Windows => nonempty_os(&inputs.local_app_data)
            .or_else(|| nonempty_os(&inputs.app_data))
            .map(PathBuf::from),
        LogPlatform::Macos => nonempty_os(&inputs.home).map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
        }),
        LogPlatform::Unix => nonempty_os(&inputs.xdg_data_home)
            .map(PathBuf::from)
            .or_else(|| {
                nonempty_os(&inputs.home)
                    .map(|home| PathBuf::from(home).join(".local").join("share"))
            }),
    };
    base.unwrap_or_else(|| inputs.temp_dir.clone())
}
