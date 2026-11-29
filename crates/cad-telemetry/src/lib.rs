#![forbid(unsafe_code)]
//! Privacy-gated CAD telemetry, decoupled diagnostic bundles, and plaintext usage summaries.
//!
//! Layer 3 workspace crate depending only on Layer 0 `cad-observe` (without `sink`).
//! Compile-time strippable via the `telemetry` Cargo feature.

mod atomic;
#[cfg(feature = "telemetry")]
pub mod breaker;
pub mod client;
pub mod diagnostic_bundle;
pub mod error;
#[cfg(feature = "telemetry")]
pub mod otlp;
pub mod paths;
pub mod policy;
pub mod rollup;
pub mod schema;
#[cfg(feature = "telemetry")]
pub mod spool;
pub mod usage_summary;

#[cfg(feature = "telemetry")]
pub use breaker::{
    BreakerDecision, CircuitBreaker, CircuitBreakerConfig, CircuitBreakerState, now_unix_ms,
};
pub use client::{
    TelemetryClient, TelemetryFlushReport, TelemetryPreviewReport, TelemetryStatusReport,
};
pub use diagnostic_bundle::{
    DiagnosticBundleBuilder, DiagnosticBundleEntry, DiagnosticBundleManifest,
    DiagnosticBundleResult, GpuProbe, HardwareOcctReport, OcctProbe, PrivacyGateSnapshot,
    build_hardware_occt_report,
};
pub use error::TelemetryError;
#[cfg(feature = "telemetry")]
pub use otlp::{OtlpHttpSender, build_otlp_metrics_payload, resolve_otlp_metrics_url};
pub use paths::{TelemetryPathInputs, TelemetryPaths};
pub use policy::{
    EffectivePrivacyState, PrivacyEnv, PrivacyGate, RunMode, TelemetrySettings,
    TelemetrySettingsStore, generate_install_id, validate_endpoint_url,
};
pub use rollup::{
    SessionRollupAccumulator, cpu_cores_to_bucket, duration_ms_to_bucket, model_scale_to_bucket,
    session_duration_ms_to_bucket,
};
pub use schema::{
    ActiveRhythm, AiMcpHabits, ArchKind, CommandHabits, CpuCoresBucket, DiagnosticCounts,
    EnvironmentInfo, GpuBackend, InteropHabits, ModelScaleBucket, OsKind, OtlpScope,
    PreferencesSnapshot, SessionDurationBucket, SessionRollup, TelemetryRollupEnvelope,
    UsageSummaryDocument, filter_safe_token, increment_safe_counter, is_safe_app_version,
    is_safe_id, is_safe_token, merge_safe_counters, validate_rollup_envelope,
    validate_usage_summary,
};
#[cfg(feature = "telemetry")]
pub use spool::{SpoolConfig, SpoolEntry, SpoolPurgeStats, SpoolStats, SpoolStore};
pub use usage_summary::{
    UsageSummaryExportResult, UsageSummaryExporter, UsageSummaryStore, default_export_summary_dir,
};
