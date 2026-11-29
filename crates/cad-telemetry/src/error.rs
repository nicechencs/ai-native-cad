//! Error types for `cad-telemetry`.

use thiserror::Error;

/// Errors produced by telemetry settings, schema validation, decoupled exports,
/// spool storage, circuit breaker, or OTLP/HTTP delivery.
#[derive(Debug, Error)]
pub enum TelemetryError {
    #[error("I/O failure: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization failure: {0}")]
    Json(#[from] serde_json::Error),

    #[error("ZIP archive failure: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("invalid telemetry endpoint: {0}")]
    InvalidEndpoint(String),

    #[error("schema validation failure: {0}")]
    Validation(String),

    #[error("feature `{0}` is disabled at compile time")]
    FeatureDisabled(&'static str),

    #[error("telemetry payload size {size} exceeds spool cap {max_bytes}")]
    PayloadTooLarge { size: usize, max_bytes: u64 },

    #[error("circuit breaker is open ({remaining_ms} ms remaining)")]
    BreakerOpen { remaining_ms: u64 },

    #[error("OTLP network error: {0}")]
    Network(String),

    #[error("OTLP HTTP error {status}: {body_preview}")]
    HttpStatus { status: u16, body_preview: String },
}

impl TelemetryError {
    /// Machine-readable error code for CLI and host IPC responses.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(_) | Self::Zip(_) => "E_IO",
            Self::Json(_) => "E_JSON",
            Self::InvalidEndpoint(_) => "E_INVALID_ENDPOINT",
            Self::Validation(_) => "E_SCHEMA_VALIDATION",
            Self::FeatureDisabled(_) => "E_FEATURE_DISABLED",
            Self::PayloadTooLarge { .. } => "E_PAYLOAD_TOO_LARGE",
            Self::BreakerOpen { .. } => "E_BREAKER_OPEN",
            Self::Network(_) | Self::HttpStatus { .. } => "E_NETWORK",
        }
    }
}
