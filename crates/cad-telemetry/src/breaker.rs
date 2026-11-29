//! Persisted 3-failure circuit breaker with configurable cooldown (`breaker-state.json`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cad_observe::schema_constants::observe_limits;
use serde::{Deserialize, Serialize};

use crate::atomic::write_file_atomic;
use crate::error::TelemetryError;
use crate::policy::PrivacyEnv;

/// Configuration for [`CircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitBreakerConfig {
    pub failure_threshold: u32,
    pub cooldown_ms: u64,
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            failure_threshold: observe_limits::CIRCUIT_BREAKER_FAILURE_THRESHOLD,
            cooldown_ms: observe_limits::CIRCUIT_BREAKER_COOLDOWN_SECONDS.saturating_mul(1_000),
        }
    }
}

impl CircuitBreakerConfig {
    /// Build configuration honoring `AICAD_TELEMETRY_BREAKER_COOLDOWN_MS` / `AICAD_COOLDOWN_MS`.
    #[must_use]
    pub fn from_env(env: &PrivacyEnv) -> Self {
        let mut cfg = Self::default();
        if let Some(ms) = env.breaker_cooldown_ms {
            cfg.cooldown_ms = ms;
        }
        cfg
    }
}

/// Persisted state saved to `breaker-state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CircuitBreakerState {
    pub schema_version: u32,
    pub consecutive_failures: u32,
    #[serde(default)]
    pub opened_at_ms: Option<u64>,
    #[serde(default)]
    pub cooldown_until_ms: Option<u64>,
}

impl Default for CircuitBreakerState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            consecutive_failures: 0,
            opened_at_ms: None,
            cooldown_until_ms: None,
        }
    }
}

/// Decision produced before attempting an OTLP HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerDecision {
    Closed,
    HalfOpenProbe,
    OpenBlocked { remaining_ms: u64 },
}

impl BreakerDecision {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::HalfOpenProbe => "half-open",
            Self::OpenBlocked { .. } => "open",
        }
    }
}

/// Disk-backed circuit breaker preventing repeated firewall/outage hammering.
#[derive(Debug, Clone)]
pub struct CircuitBreaker {
    path: PathBuf,
    config: CircuitBreakerConfig,
    state: CircuitBreakerState,
    file_present: bool,
}

fn quarantine_corrupt_breaker(path: &Path) {
    let mut corrupt_name = path.file_name().unwrap_or_default().to_os_string();
    corrupt_name.push(".corrupt");
    let quarantine_path = path.with_file_name(corrupt_name);
    let _ = fs::remove_file(&quarantine_path);
    if fs::rename(path, &quarantine_path).is_err() {
        let _ = fs::remove_file(path);
    }
}

impl CircuitBreaker {
    /// Load persisted state from `path` if present, quarantining corrupt JSON and recovering closed.
    pub fn load(path: impl Into<PathBuf>, config: CircuitBreakerConfig) -> Result<Self, TelemetryError> {
        let path = path.into();
        match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<CircuitBreakerState>(&raw) {
                Ok(state) => Ok(Self {
                    path,
                    config,
                    state,
                    file_present: true,
                }),
                Err(_) => {
                    quarantine_corrupt_breaker(&path);
                    Ok(Self {
                        path,
                        config,
                        state: CircuitBreakerState::default(),
                        file_present: false,
                    })
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path,
                config,
                state: CircuitBreakerState::default(),
                file_present: false,
            }),
            Err(err) => Err(TelemetryError::Io(err)),
        }
    }

    #[must_use]
    pub fn state(&self) -> &CircuitBreakerState {
        &self.state
    }

    #[must_use]
    pub fn config(&self) -> CircuitBreakerConfig {
        self.config
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Evaluate whether an attempt is allowed at `now_ms`.
    #[must_use]
    pub fn decision(&self, now_ms: u64) -> BreakerDecision {
        if self.state.consecutive_failures < self.config.failure_threshold {
            return BreakerDecision::Closed;
        }
        let effective_until = match (self.state.cooldown_until_ms, self.state.opened_at_ms) {
            (Some(until), Some(opened)) => {
                Some(until.min(opened.saturating_add(self.config.cooldown_ms)))
            }
            (Some(until), None) => Some(until),
            (None, Some(opened)) => Some(opened.saturating_add(self.config.cooldown_ms)),
            (None, None) => None,
        };
        match effective_until {
            Some(until) if now_ms < until => BreakerDecision::OpenBlocked {
                remaining_ms: until.saturating_sub(now_ms),
            },
            _ => BreakerDecision::HalfOpenProbe,
        }
    }

    /// Record a successful OTLP transmission and reset failures to 0.
    pub fn record_success(&mut self) -> Result<(), TelemetryError> {
        let had_state = self.file_present
            || self.state.consecutive_failures > 0
            || self.state.opened_at_ms.is_some()
            || self.state.cooldown_until_ms.is_some();
        self.state.consecutive_failures = 0;
        self.state.opened_at_ms = None;
        self.state.cooldown_until_ms = None;
        if had_state {
            self.persist()?;
        }
        Ok(())
    }

    /// Record a network or 5xx/4xx transmission failure at `now_ms`.
    pub fn record_failure(&mut self, now_ms: u64) -> Result<(), TelemetryError> {
        let was_half_open = matches!(self.decision(now_ms), BreakerDecision::HalfOpenProbe);
        self.state.consecutive_failures = self.state.consecutive_failures.saturating_add(1);
        if was_half_open || self.state.consecutive_failures >= self.config.failure_threshold {
            self.state.opened_at_ms = Some(now_ms);
            self.state.cooldown_until_ms = Some(now_ms.saturating_add(self.config.cooldown_ms));
        }
        self.persist()?;
        Ok(())
    }

    fn persist(&mut self) -> Result<(), TelemetryError> {
        let bytes = serde_json::to_vec_pretty(&self.state)?;
        write_file_atomic(&self.path, &bytes)?;
        self.file_present = true;
        Ok(())
    }
}

/// Current Unix epoch time in milliseconds.
#[must_use]
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
