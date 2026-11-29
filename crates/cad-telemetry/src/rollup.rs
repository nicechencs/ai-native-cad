//! In-memory Session Rollup accumulator and coarse bucketing helpers (R4.1–R4.5).

use cad_observe::schema_constants::TELEMETRY_ENVELOPE_SCHEMA_VERSION;

use crate::error::TelemetryError;
use crate::policy::RunMode;
use crate::schema::{
    ActiveRhythm, AiMcpHabits, ArchKind, CommandHabits, CpuCoresBucket, DiagnosticCounts,
    EnvironmentInfo, GpuBackend, InteropHabits, ModelScaleBucket, OsKind, OtlpScope,
    PreferencesSnapshot, SessionDurationBucket, SessionRollup, TelemetryRollupEnvelope,
    increment_safe_counter, is_safe_app_version, validate_rollup_envelope,
};

impl EnvironmentInfo {
    /// Construct an [`EnvironmentInfo`] by probing host OS/arch/CPU cores and combining caller-supplied backend info.
    #[must_use]
    pub fn detect(
        gpu_backend: GpuBackend,
        occt_available: bool,
        gpu_fallback_count: u64,
        model_scale_bucket: ModelScaleBucket,
    ) -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Self {
            os: OsKind::detect(),
            arch: ArchKind::detect(),
            cpu_cores_bucket: cpu_cores_to_bucket(cores),
            gpu_backend,
            occt_available,
            gpu_fallback_count,
            model_scale_bucket,
        }
    }
}

/// Map logical CPU core count into coarse privacy-preserving buckets.
#[must_use]
pub const fn cpu_cores_to_bucket(cores: usize) -> CpuCoresBucket {
    match cores {
        0..=2 => CpuCoresBucket::C1To2,
        3..=4 => CpuCoresBucket::C3To4,
        5..=8 => CpuCoresBucket::C5To8,
        9..=16 => CpuCoresBucket::C9To16,
        _ => CpuCoresBucket::C17Plus,
    }
}

/// Map an operation duration in milliseconds into coarse schema-safe buckets.
#[must_use]
pub const fn duration_ms_to_bucket(duration_ms: u64) -> &'static str {
    if duration_ms < 1_000 {
        "lt_1s"
    } else if duration_ms < 5_000 {
        "1s_5s"
    } else if duration_ms < 30_000 {
        "5s_30s"
    } else {
        "gt_30s"
    }
}

/// Map session duration in milliseconds into [`SessionDurationBucket`].
#[must_use]
pub const fn session_duration_ms_to_bucket(duration_ms: u64) -> SessionDurationBucket {
    if duration_ms < 60_000 {
        SessionDurationBucket::Lt1m
    } else if duration_ms < 5 * 60_000 {
        SessionDurationBucket::M1To5
    } else if duration_ms < 15 * 60_000 {
        SessionDurationBucket::M5To15
    } else if duration_ms < 60 * 60_000 {
        SessionDurationBucket::M15To60
    } else {
        SessionDurationBucket::Gt60m
    }
}

/// Map coarse geometry complexity metrics into [`ModelScaleBucket`].
#[must_use]
pub const fn model_scale_to_bucket(
    faces: usize,
    edges: usize,
    components: usize,
) -> ModelScaleBucket {
    if faces == 0 && edges == 0 && components == 0 {
        ModelScaleBucket::Empty
    } else if faces <= 64 && components <= 4 {
        ModelScaleBucket::Small
    } else if faces <= 512 && components <= 24 {
        ModelScaleBucket::Medium
    } else if faces <= 4096 && components <= 128 {
        ModelScaleBucket::Large
    } else {
        ModelScaleBucket::Xlarge
    }
}

/// Accumulates R4.1–R4.5 usage habits strictly in memory with zero per-op timestamps or paths.
#[derive(Debug, Clone)]
pub struct SessionRollupAccumulator {
    session_duration_bucket: SessionDurationBucket,
    active_rhythm: ActiveRhythm,
    commands: CommandHabits,
    preferences_snapshot: Option<PreferencesSnapshot>,
    ai_mcp_habits: AiMcpHabits,
    interop: InteropHabits,
    environment: EnvironmentInfo,
    counts: DiagnosticCounts,
}

impl SessionRollupAccumulator {
    #[must_use]
    pub fn new(environment: EnvironmentInfo) -> Self {
        Self {
            session_duration_bucket: SessionDurationBucket::Lt1m,
            active_rhythm: ActiveRhythm::default(),
            commands: CommandHabits::default(),
            preferences_snapshot: None,
            ai_mcp_habits: AiMcpHabits::default(),
            interop: InteropHabits::default(),
            environment,
            counts: DiagnosticCounts::default(),
        }
    }

    pub fn set_session_duration_ms(&mut self, duration_ms: u64) {
        self.session_duration_bucket = session_duration_ms_to_bucket(duration_ms);
    }

    pub fn set_session_duration_bucket(&mut self, bucket: SessionDurationBucket) {
        self.session_duration_bucket = bucket;
    }

    pub fn record_active_bucket(&mut self, active: bool) {
        if active {
            self.active_rhythm.active_buckets =
                self.active_rhythm.active_buckets.saturating_add(1);
        } else {
            self.active_rhythm.idle_buckets = self.active_rhythm.idle_buckets.saturating_add(1);
        }
    }

    pub fn record_edit_burst(&mut self) {
        self.active_rhythm.edit_burst_count =
            self.active_rhythm.edit_burst_count.saturating_add(1);
    }

    /// R4.1: Record a command execution (`command_id`, `source`, `disabled_hit`). Never accepts `args`.
    pub fn record_command(&mut self, command_id: &str, source: &str, disabled_hit: bool) {
        increment_safe_counter(&mut self.commands.counts_by_id, command_id, 1);
        increment_safe_counter(&mut self.commands.source_counts, source, 1);
        if disabled_hit {
            self.commands.disabled_hits = self.commands.disabled_hits.saturating_add(1);
        }
    }

    pub fn record_undo_within_30s(&mut self) {
        self.commands.undo_within_30s_count =
            self.commands.undo_within_30s_count.saturating_add(1);
    }

    /// R4.2: Store a sanitized allowlisted preferences snapshot.
    pub fn set_preferences_snapshot(&mut self, snapshot: PreferencesSnapshot) {
        self.preferences_snapshot = Some(snapshot.sanitized());
    }

    /// R4.3: AI & MCP habits (strictly no prompts, code, keys, or URLs).
    pub fn record_ai_generate(&mut self) {
        self.ai_mcp_habits.generate_count = self.ai_mcp_habits.generate_count.saturating_add(1);
    }

    pub fn record_ai_edit(&mut self) {
        self.ai_mcp_habits.edit_count = self.ai_mcp_habits.edit_count.saturating_add(1);
    }

    pub fn record_point_select(&mut self) {
        self.ai_mcp_habits.point_select_count =
            self.ai_mcp_habits.point_select_count.saturating_add(1);
    }

    pub fn record_preview_decision(&mut self, accepted: bool) {
        if accepted {
            self.ai_mcp_habits.preview_accept_count =
                self.ai_mcp_habits.preview_accept_count.saturating_add(1);
        } else {
            self.ai_mcp_habits.preview_discard_count =
                self.ai_mcp_habits.preview_discard_count.saturating_add(1);
        }
    }

    pub fn record_repair_rounds(&mut self, rounds: u32) {
        let key = rounds.min(99).to_string();
        increment_safe_counter(&mut self.ai_mcp_habits.repair_rounds_histogram, &key, 1);
    }

    pub fn record_tri_verdict(&mut self, verdict: &str) {
        let normalized = match verdict.trim().to_ascii_lowercase().as_str() {
            "pass" => "pass",
            "fail" => "fail",
            _ => "unknown",
        };
        increment_safe_counter(&mut self.ai_mcp_habits.tri_verdict_counts, normalized, 1);
    }

    pub fn record_mcp_tool(&mut self, tool_name: &str) {
        self.record_mcp_tool_count(tool_name, 1);
    }

    /// R4.3: Increment an MCP tool invocation count by `count` (validating safe token, ignoring zero).
    pub fn record_mcp_tool_count(&mut self, tool_name: &str, count: u64) {
        if count == 0 {
            return;
        }
        increment_safe_counter(&mut self.ai_mcp_habits.mcp_tool_counts, tool_name, count);
    }

    /// R4.4: Import/export habits (format, duration bucket, cancel count).
    pub fn record_interop_import(&mut self, format: &str, duration_ms: u64, cancelled: bool) {
        let fmt = format.trim().to_ascii_lowercase();
        increment_safe_counter(&mut self.interop.import_counts_by_format, &fmt, 1);
        increment_safe_counter(
            &mut self.interop.duration_buckets,
            duration_ms_to_bucket(duration_ms),
            1,
        );
        if cancelled {
            increment_safe_counter(&mut self.interop.cancel_counts, &fmt, 1);
        }
    }

    pub fn record_interop_export(&mut self, format: &str, duration_ms: u64, cancelled: bool) {
        let fmt = format.trim().to_ascii_lowercase();
        increment_safe_counter(&mut self.interop.export_counts_by_format, &fmt, 1);
        increment_safe_counter(
            &mut self.interop.duration_buckets,
            duration_ms_to_bucket(duration_ms),
            1,
        );
        if cancelled {
            increment_safe_counter(&mut self.interop.cancel_counts, &fmt, 1);
        }
    }

    pub fn set_environment(&mut self, environment: EnvironmentInfo) {
        self.environment = environment;
    }

    pub fn record_diagnostic_counts(&mut self, counts: DiagnosticCounts) {
        self.counts.error_events = self.counts.error_events.saturating_add(counts.error_events);
        self.counts.warn_events = self.counts.warn_events.saturating_add(counts.warn_events);
        self.counts.crash_summaries = self
            .counts
            .crash_summaries
            .saturating_add(counts.crash_summaries);
        self.counts.dropped_log_events = self
            .counts
            .dropped_log_events
            .saturating_add(counts.dropped_log_events);
    }

    /// Add pre-aggregated active rhythm counts in O(1), clamping each field to `max_per_key`.
    pub fn add_active_rhythm_clamped(&mut self, rhythm: &ActiveRhythm, max_per_key: u64) {
        self.active_rhythm.active_buckets = self
            .active_rhythm
            .active_buckets
            .saturating_add(rhythm.active_buckets.min(max_per_key));
        self.active_rhythm.idle_buckets = self
            .active_rhythm
            .idle_buckets
            .saturating_add(rhythm.idle_buckets.min(max_per_key));
        self.active_rhythm.edit_burst_count = self
            .active_rhythm
            .edit_burst_count
            .saturating_add(rhythm.edit_burst_count.min(max_per_key));
    }

    /// Add pre-aggregated command habits in O(K), clamping each field/entry to `max_per_key`.
    pub fn add_commands_clamped(&mut self, commands: &CommandHabits, max_per_key: u64) {
        for (cmd_id, count) in &commands.counts_by_id {
            increment_safe_counter(
                &mut self.commands.counts_by_id,
                cmd_id,
                (*count).min(max_per_key),
            );
        }
        for (source, count) in &commands.source_counts {
            increment_safe_counter(
                &mut self.commands.source_counts,
                source,
                (*count).min(max_per_key),
            );
        }
        self.commands.disabled_hits = self
            .commands
            .disabled_hits
            .saturating_add(commands.disabled_hits.min(max_per_key));
        self.commands.undo_within_30s_count = self
            .commands
            .undo_within_30s_count
            .saturating_add(commands.undo_within_30s_count.min(max_per_key));
    }

    /// Add pre-aggregated AI & MCP habits in O(K), clamping each field/entry to `max_per_key`.
    pub fn add_ai_mcp_habits_clamped(&mut self, ai_mcp: &AiMcpHabits, max_per_key: u64) {
        self.ai_mcp_habits.generate_count = self
            .ai_mcp_habits
            .generate_count
            .saturating_add(ai_mcp.generate_count.min(max_per_key));
        self.ai_mcp_habits.edit_count = self
            .ai_mcp_habits
            .edit_count
            .saturating_add(ai_mcp.edit_count.min(max_per_key));
        self.ai_mcp_habits.point_select_count = self
            .ai_mcp_habits
            .point_select_count
            .saturating_add(ai_mcp.point_select_count.min(max_per_key));
        self.ai_mcp_habits.preview_accept_count = self
            .ai_mcp_habits
            .preview_accept_count
            .saturating_add(ai_mcp.preview_accept_count.min(max_per_key));
        self.ai_mcp_habits.preview_discard_count = self
            .ai_mcp_habits
            .preview_discard_count
            .saturating_add(ai_mcp.preview_discard_count.min(max_per_key));
        for (rounds_key, count) in &ai_mcp.repair_rounds_histogram {
            if let Ok(rounds) = rounds_key.parse::<u32>() {
                let key = rounds.min(99).to_string();
                increment_safe_counter(
                    &mut self.ai_mcp_habits.repair_rounds_histogram,
                    &key,
                    (*count).min(max_per_key),
                );
            }
        }
        for (verdict, count) in &ai_mcp.tri_verdict_counts {
            let normalized = match verdict.trim().to_ascii_lowercase().as_str() {
                "pass" => "pass",
                "fail" => "fail",
                _ => "unknown",
            };
            increment_safe_counter(
                &mut self.ai_mcp_habits.tri_verdict_counts,
                normalized,
                (*count).min(max_per_key),
            );
        }
        for (tool, count) in &ai_mcp.mcp_tool_counts {
            increment_safe_counter(
                &mut self.ai_mcp_habits.mcp_tool_counts,
                tool,
                (*count).min(max_per_key),
            );
        }
    }

    /// Add pre-aggregated interop habits in O(K), clamping each entry to `max_per_key`.
    pub fn add_interop_clamped(&mut self, interop: &InteropHabits, max_per_key: u64) {
        let mut cancel_remaining = interop.cancel_counts.clone();
        let mut total_ops = 0_u64;

        for (fmt, count) in &interop.import_counts_by_format {
            let clamped = (*count).min(max_per_key);
            let norm = fmt.trim().to_ascii_lowercase();
            increment_safe_counter(&mut self.interop.import_counts_by_format, &norm, clamped);
            total_ops = total_ops.saturating_add(clamped);

            let cancel_key = if cancel_remaining.contains_key(&norm) {
                Some(norm.clone())
            } else if cancel_remaining.contains_key(fmt) {
                Some(fmt.clone())
            } else {
                None
            };
            if let Some(key) = cancel_key
                && let Some(slot) = cancel_remaining.get_mut(&key)
            {
                let cancel_delta = (*slot).min(clamped);
                *slot = slot.saturating_sub(cancel_delta);
                if cancel_delta > 0 {
                    increment_safe_counter(&mut self.interop.cancel_counts, &norm, cancel_delta);
                }
            }
        }

        for (fmt, count) in &interop.export_counts_by_format {
            let clamped = (*count).min(max_per_key);
            let norm = fmt.trim().to_ascii_lowercase();
            increment_safe_counter(&mut self.interop.export_counts_by_format, &norm, clamped);
            total_ops = total_ops.saturating_add(clamped);

            let cancel_key = if cancel_remaining.contains_key(&norm) {
                Some(norm.clone())
            } else if cancel_remaining.contains_key(fmt) {
                Some(fmt.clone())
            } else {
                None
            };
            if let Some(key) = cancel_key
                && let Some(slot) = cancel_remaining.get_mut(&key)
            {
                let cancel_delta = (*slot).min(clamped);
                *slot = slot.saturating_sub(cancel_delta);
                if cancel_delta > 0 {
                    increment_safe_counter(&mut self.interop.cancel_counts, &norm, cancel_delta);
                }
            }
        }

        let mut explicit_durations = 0_u64;
        for (bucket, count) in &interop.duration_buckets {
            if matches!(bucket.as_str(), "lt_1s" | "1s_5s" | "5s_30s" | "gt_30s") && *count > 0 {
                let clamped = (*count).min(max_per_key);
                increment_safe_counter(&mut self.interop.duration_buckets, bucket, clamped);
                explicit_durations = explicit_durations.saturating_add(clamped);
            }
        }
        if total_ops > explicit_durations {
            increment_safe_counter(
                &mut self.interop.duration_buckets,
                "lt_1s",
                total_ops - explicit_durations,
            );
        }
    }

    /// Build and validate a [`TelemetryRollupEnvelope`].
    pub fn build_envelope(
        &self,
        install_id: &str,
        run_mode: RunMode,
        app_version: &str,
        otlp_scope: Option<OtlpScope>,
    ) -> Result<TelemetryRollupEnvelope, TelemetryError> {
        let safe_version = if is_safe_app_version(app_version) {
            app_version.to_owned()
        } else {
            "0.1.0".to_owned()
        };
        let envelope = TelemetryRollupEnvelope {
            schema_version: TELEMETRY_ENVELOPE_SCHEMA_VERSION,
            envelope_kind: "telemetry_rollup".to_owned(),
            install_id: install_id.to_owned(),
            run_mode,
            app_version: safe_version,
            otlp_scope,
            session_rollup: SessionRollup {
                session_duration_bucket: self.session_duration_bucket,
                active_rhythm: self.active_rhythm.clone(),
                commands: self.commands.clone(),
                preferences_snapshot: self.preferences_snapshot.clone(),
                ai_mcp_habits: self.ai_mcp_habits.clone(),
                interop: self.interop.clone(),
            },
            environment: self.environment.clone(),
            counts: self.counts.clone(),
        };
        validate_rollup_envelope(&envelope)?;
        Ok(envelope)
    }
}
