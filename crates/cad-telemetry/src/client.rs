//! Unified telemetry client coordinating PrivacyGate, local usage-summary,
//! bounded spool, circuit breaker, and OTLP/HTTP export.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::TelemetryError;
use crate::paths::TelemetryPaths;
use crate::policy::{
    EffectivePrivacyState, PrivacyEnv, PrivacyGate, TelemetrySettings, TelemetrySettingsStore,
};
use crate::rollup::SessionRollupAccumulator;
use crate::schema::{
    DiagnosticCounts, EnvironmentInfo, ModelScaleBucket, SessionRollup, TelemetryRollupEnvelope,
    UsageSummaryDocument, validate_rollup_envelope,
};
use crate::usage_summary::UsageSummaryStore;

#[cfg(feature = "telemetry")]
use crate::breaker::{BreakerDecision, CircuitBreaker, CircuitBreakerConfig, now_unix_ms};
#[cfg(feature = "telemetry")]
use crate::otlp::{
    OtlpHttpSender, build_otlp_metrics_payload, filter_otlp_payload_for_consent,
    resolve_otlp_metrics_url,
};
#[cfg(feature = "telemetry")]
use crate::spool::{SpoolConfig, SpoolStats, SpoolStore};

/// Status snapshot returned by [`TelemetryClient::status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryStatusReport {
    pub compiled: bool,
    pub install_id: String,
    pub effective: EffectivePrivacyState,
    pub spool_file_count: usize,
    pub spool_total_bytes: u64,
    pub breaker_state: String,
    pub breaker_consecutive_failures: u32,
    pub breaker_cooldown_remaining_ms: u64,
    pub usage_summary_exists: bool,
}

/// Preview payload returned by [`TelemetryClient::preview_sample`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryPreviewReport {
    pub effective: EffectivePrivacyState,
    pub rollup_envelope: TelemetryRollupEnvelope,
    pub usage_summary: UsageSummaryDocument,
    pub otlp_payload: Option<Value>,
}

/// Outcome of submitting a rollup or flushing the spool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryFlushReport {
    pub sent: usize,
    pub spooled: usize,
    pub remaining_spooled: usize,
    pub skipped: bool,
    pub breaker_open: bool,
    pub usage_summary_updated: bool,
    pub block_reason: Option<String>,
    pub error: Option<String>,
}

/// High-level coordinator for privacy-gated telemetry.
#[derive(Debug, Clone)]
pub struct TelemetryClient {
    paths: TelemetryPaths,
    env: PrivacyEnv,
}

impl TelemetryClient {
    #[must_use]
    pub fn new(paths: TelemetryPaths, env: PrivacyEnv) -> Self {
        Self { paths, env }
    }

    #[must_use]
    pub fn from_env(paths: TelemetryPaths) -> Self {
        Self {
            paths,
            env: PrivacyEnv::from_env(),
        }
    }

    #[must_use]
    pub fn paths(&self) -> &TelemetryPaths {
        &self.paths
    }

    #[must_use]
    pub fn env(&self) -> &PrivacyEnv {
        &self.env
    }

    pub fn load_settings(&self) -> Result<TelemetrySettings, TelemetryError> {
        TelemetrySettingsStore::load_or_default(&self.paths.settings_path)
    }

    pub fn save_settings(&self, settings: &TelemetrySettings) -> Result<(), TelemetryError> {
        #[cfg(feature = "telemetry")]
        let prev = TelemetrySettingsStore::load(&self.paths.settings_path)
            .ok()
            .flatten();
        TelemetrySettingsStore::save(&self.paths.settings_path, settings)?;
        #[cfg(feature = "telemetry")]
        self.reconcile_spool_on_settings_change(prev.as_ref(), settings);
        Ok(())
    }

    pub fn reset_install_id(&self) -> Result<TelemetrySettings, TelemetryError> {
        let updated = TelemetrySettingsStore::reset_install_id(&self.paths.settings_path)?;
        #[cfg(feature = "telemetry")]
        {
            let spool = SpoolStore::new(&self.paths.spool_dir, SpoolConfig::from_env());
            let _ = spool.clear_all();
        }
        Ok(updated)
    }

    #[cfg(feature = "telemetry")]
    fn reconcile_spool_on_settings_change(
        &self,
        prev: Option<&TelemetrySettings>,
        next: &TelemetrySettings,
    ) {
        if !self.paths.spool_dir.exists() {
            return;
        }
        let effective = self.evaluate_gate(next);
        let spool = SpoolStore::new(&self.paths.spool_dir, SpoolConfig::from_env());
        if effective.mode == crate::policy::RunMode::Airgapped
            || (!effective.usage_enabled && !effective.crash_report_enabled)
        {
            let _ = spool.clear_all();
            return;
        }
        let usage_revoked = prev
            .is_some_and(|p| p.usage_telemetry_enabled && !next.usage_telemetry_enabled)
            || !effective.usage_enabled;
        let crash_revoked = prev
            .is_some_and(|p| p.crash_report_enabled && !next.crash_report_enabled)
            || !effective.crash_report_enabled;
        if !usage_revoked && !crash_revoked {
            return;
        }
        let Ok(entries) = spool.list_entries() else {
            return;
        };
        for entry in &entries {
            let Ok(bytes) = std::fs::read(&entry.path) else {
                let _ = spool.remove(entry);
                continue;
            };
            let Ok(mut payload) = serde_json::from_slice::<Value>(&bytes) else {
                let _ = spool.remove(entry);
                continue;
            };
            let original = payload.clone();
            if !filter_otlp_payload_for_consent(&mut payload, &effective, &next.install_id) {
                let _ = spool.remove(entry);
            } else if payload != original
                && let Ok(updated_bytes) = serde_json::to_vec(&payload)
            {
                let _ = crate::atomic::write_file_atomic(&entry.path, &updated_bytes);
            }
        }
    }

    #[must_use]
    pub fn evaluate_gate(&self, settings: &TelemetrySettings) -> EffectivePrivacyState {
        PrivacyGate::evaluate(settings, &self.env)
    }

    /// Inspect effective privacy gate, spool stats, and circuit breaker state (read-only).
    pub fn status(&self) -> Result<TelemetryStatusReport, TelemetryError> {
        let settings = self.load_settings()?;
        let effective = self.evaluate_gate(&settings);
        let usage_summary_exists = self.paths.usage_summary_path.is_file();

        #[cfg(feature = "telemetry")]
        {
            let spool = SpoolStore::new(&self.paths.spool_dir, SpoolConfig::from_env());
            let spool_stats: SpoolStats = spool.stats()?;
            let breaker = CircuitBreaker::load(
                &self.paths.breaker_state_path,
                CircuitBreakerConfig::from_env(&self.env),
            )?;
            let now_ms = now_unix_ms();
            let decision = breaker.decision(now_ms);
            let remaining_ms = match decision {
                BreakerDecision::OpenBlocked { remaining_ms } => remaining_ms,
                _ => 0,
            };
            Ok(TelemetryStatusReport {
                compiled: true,
                install_id: settings.install_id,
                effective,
                spool_file_count: spool_stats.file_count,
                spool_total_bytes: spool_stats.total_bytes,
                breaker_state: decision.as_str().to_owned(),
                breaker_consecutive_failures: breaker.state().consecutive_failures,
                breaker_cooldown_remaining_ms: remaining_ms,
                usage_summary_exists,
            })
        }

        #[cfg(not(feature = "telemetry"))]
        {
            Ok(TelemetryStatusReport {
                compiled: false,
                install_id: settings.install_id,
                effective,
                spool_file_count: 0,
                spool_total_bytes: 0,
                breaker_state: "disabled".to_owned(),
                breaker_consecutive_failures: 0,
                breaker_cooldown_remaining_ms: 0,
                usage_summary_exists,
            })
        }
    }

    /// Preview the exact anonymous rollup, usage summary, and OTLP JSON without touching network or spool.
    pub fn preview_sample(
        &self,
        rollup: &SessionRollupAccumulator,
        app_version: &str,
        environment: EnvironmentInfo,
    ) -> Result<TelemetryPreviewReport, TelemetryError> {
        let settings = self.load_settings()?;
        let effective = self.evaluate_gate(&settings);
        let raw_envelope = rollup.build_envelope(
            &settings.install_id,
            effective.mode,
            app_version,
            None,
        )?;
        let mut summary = UsageSummaryStore::load_or_default_with_mode(
            &self.paths.usage_summary_path,
            &settings,
            effective.mode,
            app_version,
            environment,
        )?;
        UsageSummaryStore::merge_rollup(&mut summary, &raw_envelope);
        summary.run_mode = effective.mode;

        let mut otlp_envelope = raw_envelope.clone();
        sanitize_outbound_envelope(&mut otlp_envelope, &effective);

        #[cfg(feature = "telemetry")]
        let otlp_payload = Some(build_otlp_metrics_payload(&otlp_envelope));
        #[cfg(not(feature = "telemetry"))]
        let otlp_payload = None;

        // Preserve raw rollup_envelope only when purely previewing local-only summary with all remote telemetry off.
        let rollup_envelope = if effective.usage_enabled
            || effective.crash_report_enabled
            || !effective.local_usage_summary_enabled
        {
            otlp_envelope
        } else {
            raw_envelope
        };

        Ok(TelemetryPreviewReport {
            effective,
            rollup_envelope,
            usage_summary: summary,
            otlp_payload,
        })
    }

    /// Load or default `usage-summary.json` without writing to disk.
    pub fn load_usage_summary(
        &self,
        app_version: &str,
        environment: EnvironmentInfo,
    ) -> Result<UsageSummaryDocument, TelemetryError> {
        let settings = self.load_settings()?;
        let effective = self.evaluate_gate(&settings);
        UsageSummaryStore::load_or_default_with_mode(
            &self.paths.usage_summary_path,
            &settings,
            effective.mode,
            app_version,
            environment,
        )
    }

    /// Record MCP tool counts strictly to local `usage-summary.json` when enabled by PrivacyGate,
    /// without incrementing `sessions_total`, creating spool entries, or performing network I/O.
    pub fn record_local_mcp_counts(
        &self,
        app_version: &str,
        environment: EnvironmentInfo,
        mcp_tool_counts: &BTreeMap<String, u64>,
    ) -> Result<bool, TelemetryError> {
        if mcp_tool_counts.is_empty() {
            return Ok(false);
        }
        let settings = self.load_settings()?;
        let effective = self.evaluate_gate(&settings);
        if !effective.local_usage_summary_enabled {
            return Ok(false);
        }
        UsageSummaryStore::merge_mcp_counts_and_save(
            &self.paths.usage_summary_path,
            &settings,
            effective.mode,
            app_version,
            environment,
            mcp_tool_counts,
        )?;
        Ok(true)
    }

    /// Submit a session rollup through the unified privacy gate.
    ///
    /// - Updates `usage-summary.json` locally ONLY if `local_usage_summary_enabled` is true.
    /// - Performs ZERO network calls and creates ZERO `spool/` entries when `network_allowed`
    ///   or `spool_allowed` is false (including `airgapped`, `AICAD_OFFLINE=1`, `DO_NOT_TRACK=1`,
    ///   `AICAD_TELEMETRY=0`, opt-out, missing endpoint, or `--no-default-features`).
    pub fn submit_rollup(
        &self,
        rollup: &SessionRollupAccumulator,
        app_version: &str,
    ) -> Result<TelemetryFlushReport, TelemetryError> {
        let settings = self.load_settings()?;
        let effective = self.evaluate_gate(&settings);
        let mut envelope = rollup.build_envelope(
            &settings.install_id,
            effective.mode,
            app_version,
            None,
        )?;
        validate_rollup_envelope(&envelope)?;

        let mut usage_summary_updated = false;
        if effective.local_usage_summary_enabled {
            UsageSummaryStore::merge_and_save(
                &self.paths.usage_summary_path,
                &envelope,
                &settings,
            )?;
            usage_summary_updated = true;
        }

        sanitize_outbound_envelope(&mut envelope, &effective);

        if !effective.network_allowed {
            return Ok(TelemetryFlushReport {
                sent: 0,
                spooled: 0,
                remaining_spooled: 0,
                skipped: true,
                breaker_open: false,
                usage_summary_updated,
                block_reason: effective.block_reason,
                error: None,
            });
        }

        if !effective.usage_enabled
            && envelope.counts == DiagnosticCounts::default()
            && envelope.environment.gpu_fallback_count == 0
        {
            #[cfg(feature = "telemetry")]
            let remaining_spooled =
                SpoolStore::new(&self.paths.spool_dir, SpoolConfig::from_env())
                    .stats()?
                    .file_count;
            #[cfg(not(feature = "telemetry"))]
            let remaining_spooled = 0_usize;

            return Ok(TelemetryFlushReport {
                sent: 0,
                spooled: 0,
                remaining_spooled,
                skipped: true,
                breaker_open: false,
                usage_summary_updated,
                block_reason: Some(
                    "usage telemetry disabled and no diagnostic counts to report".to_owned(),
                ),
                error: None,
            });
        }

        #[cfg(feature = "telemetry")]
        {
            self.deliver_envelope_with_spool(&effective, &envelope, usage_summary_updated)
        }
        #[cfg(not(feature = "telemetry"))]
        {
            Ok(TelemetryFlushReport {
                sent: 0,
                spooled: 0,
                remaining_spooled: 0,
                skipped: true,
                breaker_open: false,
                usage_summary_updated,
                block_reason: Some("telemetry feature disabled at compile time".to_owned()),
                error: None,
            })
        }
    }

    /// Flush queued OTLP payloads from `spool/` respecting `PrivacyGate` and `CircuitBreaker`.
    pub fn flush_spool(&self) -> Result<TelemetryFlushReport, TelemetryError> {
        #[cfg(not(feature = "telemetry"))]
        {
            Err(TelemetryError::FeatureDisabled("telemetry"))
        }

        #[cfg(feature = "telemetry")]
        {
            let settings = self.load_settings()?;
            let effective = self.evaluate_gate(&settings);
            if !effective.network_allowed {
                return Ok(TelemetryFlushReport {
                    sent: 0,
                    spooled: 0,
                    remaining_spooled: 0,
                    skipped: true,
                    breaker_open: false,
                    usage_summary_updated: false,
                    block_reason: effective.block_reason,
                    error: None,
                });
            }
            let Some(raw_endpoint) = effective.endpoint.as_deref() else {
                return Ok(TelemetryFlushReport {
                    sent: 0,
                    spooled: 0,
                    remaining_spooled: 0,
                    skipped: true,
                    breaker_open: false,
                    usage_summary_updated: false,
                    block_reason: effective.block_reason,
                    error: None,
                });
            };
            let url = resolve_otlp_metrics_url(raw_endpoint)?;
            let spool = SpoolStore::new(&self.paths.spool_dir, SpoolConfig::from_env());
            let now_ms = now_unix_ms();
            let _ = spool.purge_expired_and_enforce_cap(now_ms)?;
            let entries = spool.list_entries()?;
            if entries.is_empty() {
                return Ok(TelemetryFlushReport {
                    sent: 0,
                    spooled: 0,
                    remaining_spooled: 0,
                    skipped: false,
                    breaker_open: false,
                    usage_summary_updated: false,
                    block_reason: None,
                    error: None,
                });
            }

            let mut breaker = CircuitBreaker::load(
                &self.paths.breaker_state_path,
                CircuitBreakerConfig::from_env(&self.env),
            )?;
            if let BreakerDecision::OpenBlocked { remaining_ms } = breaker.decision(now_ms) {
                return Ok(TelemetryFlushReport {
                    sent: 0,
                    spooled: 0,
                    remaining_spooled: entries.len(),
                    skipped: true,
                    breaker_open: true,
                    usage_summary_updated: false,
                    block_reason: Some(format!("circuit breaker open ({remaining_ms} ms remaining)")),
                    error: None,
                });
            }

            let sender = OtlpHttpSender::new()?;
            let mut sent = 0_usize;
            let mut last_error: Option<String> = None;

            for entry in &entries {
                let Some(payload) =
                    read_and_filter_spool_entry(&spool, entry, &effective, &settings.install_id)
                else {
                    continue;
                };
                match sender.send_json_blocking(&url, &payload) {
                    Ok(()) => {
                        spool.remove(entry)?;
                        breaker.record_success()?;
                        sent += 1;
                    }
                    Err(err) => {
                        breaker.record_failure(now_unix_ms())?;
                        last_error = Some(err.to_string());
                        break;
                    }
                }
            }

            let remaining = spool.stats()?.file_count;
            let breaker_open = matches!(
                breaker.decision(now_unix_ms()),
                BreakerDecision::OpenBlocked { .. }
            );
            Ok(TelemetryFlushReport {
                sent,
                spooled: 0,
                remaining_spooled: remaining,
                skipped: false,
                breaker_open,
                usage_summary_updated: false,
                block_reason: None,
                error: last_error,
            })
        }
    }

    #[cfg(feature = "telemetry")]
    fn deliver_envelope_with_spool(
        &self,
        effective: &EffectivePrivacyState,
        envelope: &TelemetryRollupEnvelope,
        usage_summary_updated: bool,
    ) -> Result<TelemetryFlushReport, TelemetryError> {
        let Some(raw_endpoint) = effective.endpoint.as_deref() else {
            return Ok(TelemetryFlushReport {
                sent: 0,
                spooled: 0,
                remaining_spooled: 0,
                skipped: true,
                breaker_open: false,
                usage_summary_updated,
                block_reason: effective.block_reason.clone(),
                error: None,
            });
        };
        let url = resolve_otlp_metrics_url(raw_endpoint)?;
        let spool = SpoolStore::new(&self.paths.spool_dir, SpoolConfig::from_env());
        let now_ms = now_unix_ms();
        let _ = spool.purge_expired_and_enforce_cap(now_ms)?;

        let payload = build_otlp_metrics_payload(envelope);
        let payload_bytes = serde_json::to_vec(&payload)?;

        let mut breaker = CircuitBreaker::load(
            &self.paths.breaker_state_path,
            CircuitBreakerConfig::from_env(&self.env),
        )?;

        if let BreakerDecision::OpenBlocked { remaining_ms } = breaker.decision(now_ms) {
            let mut spooled = 0_usize;
            if effective.spool_allowed {
                spool.enqueue(&payload_bytes, now_ms)?;
                spooled = 1;
            }
            let remaining = spool.stats()?.file_count;
            return Ok(TelemetryFlushReport {
                sent: 0,
                spooled,
                remaining_spooled: remaining,
                skipped: true,
                breaker_open: true,
                usage_summary_updated,
                block_reason: Some(format!("circuit breaker open ({remaining_ms} ms remaining)")),
                error: None,
            });
        }

        let sender = OtlpHttpSender::new()?;
        let mut sent = 0_usize;
        let existing_entries = spool.list_entries()?;
        for entry in &existing_entries {
            let Some(spooled_payload) =
                read_and_filter_spool_entry(&spool, entry, effective, &envelope.install_id)
            else {
                continue;
            };
            match sender.send_json_blocking(&url, &spooled_payload) {
                Ok(()) => {
                    spool.remove(entry)?;
                    breaker.record_success()?;
                    sent += 1;
                }
                Err(err) => {
                    breaker.record_failure(now_unix_ms())?;
                    let mut spooled = 0_usize;
                    if effective.spool_allowed {
                        spool.enqueue(&payload_bytes, now_unix_ms())?;
                        spooled = 1;
                    }
                    let remaining = spool.stats()?.file_count;
                    let breaker_open = matches!(
                        breaker.decision(now_unix_ms()),
                        BreakerDecision::OpenBlocked { .. }
                    );
                    return Ok(TelemetryFlushReport {
                        sent,
                        spooled,
                        remaining_spooled: remaining,
                        skipped: false,
                        breaker_open,
                        usage_summary_updated,
                        block_reason: None,
                        error: Some(err.to_string()),
                    });
                }
            }
        }

        match sender.send_json_blocking(&url, &payload) {
            Ok(()) => {
                breaker.record_success()?;
                let remaining = spool.stats()?.file_count;
                Ok(TelemetryFlushReport {
                    sent: sent + 1,
                    spooled: 0,
                    remaining_spooled: remaining,
                    skipped: false,
                    breaker_open: false,
                    usage_summary_updated,
                    block_reason: None,
                    error: None,
                })
            }
            Err(err) => {
                breaker.record_failure(now_unix_ms())?;
                let mut spooled = 0_usize;
                if effective.spool_allowed {
                    spool.enqueue(&payload_bytes, now_unix_ms())?;
                    spooled = 1;
                }
                let remaining = spool.stats()?.file_count;
                let breaker_open = matches!(
                    breaker.decision(now_unix_ms()),
                    BreakerDecision::OpenBlocked { .. }
                );
                Ok(TelemetryFlushReport {
                    sent,
                    spooled,
                    remaining_spooled: remaining,
                    skipped: false,
                    breaker_open,
                    usage_summary_updated,
                    block_reason: None,
                    error: Some(err.to_string()),
                })
            }
        }
    }
}

fn sanitize_outbound_envelope(
    envelope: &mut TelemetryRollupEnvelope,
    effective: &EffectivePrivacyState,
) {
    if !effective.usage_enabled {
        envelope.session_rollup = SessionRollup::default();
        envelope.environment.model_scale_bucket = ModelScaleBucket::Empty;
    }
    if !effective.crash_report_enabled {
        envelope.counts = DiagnosticCounts::default();
        envelope.environment.gpu_fallback_count = 0;
    }
}

#[cfg(feature = "telemetry")]
fn read_and_filter_spool_entry(
    spool: &SpoolStore,
    entry: &crate::spool::SpoolEntry,
    effective: &EffectivePrivacyState,
    current_install_id: &str,
) -> Option<Value> {
    let Ok(bytes) = std::fs::read(&entry.path) else {
        let _ = spool.remove(entry);
        return None;
    };
    let Ok(mut payload) = serde_json::from_slice::<Value>(&bytes) else {
        let _ = spool.remove(entry);
        return None;
    };
    if !filter_otlp_payload_for_consent(&mut payload, effective, current_install_id) {
        let _ = spool.remove(entry);
        return None;
    }
    Some(payload)
}
