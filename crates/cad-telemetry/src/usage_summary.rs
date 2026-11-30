//! Decoupled plaintext local `usage-summary.json` store and anonymous export (`README_PRIVACY.txt`).
//!
//! Strictly isolated from `log_dir` and `spool_dir`: never reads logs, crash
//! summaries, timestamps, file paths, prompts, raw command args, or model IP.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use cad_observe::schema_constants::TELEMETRY_ENVELOPE_SCHEMA_VERSION;
use serde::{Deserialize, Serialize};
use zip::CompressionMethod;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::atomic::write_file_atomic;
use crate::error::TelemetryError;
use crate::policy::{RunMode, TelemetrySettings};
use crate::schema::{
    ActiveRhythm, AiMcpHabits, CommandHabits, DiagnosticCounts, EnvironmentInfo, InteropHabits,
    TelemetryRollupEnvelope, UsageSummaryDocument, is_safe_app_version, is_safe_id,
    merge_safe_counters, validate_usage_summary,
};

const README_PRIVACY_TEXT: &str = r#"AI-Native CAD — Anonymous Usage Summary Privacy & Security Audit Guide
=====================================================================

1. PURPOSE & STRICT CHANNEL ISOLATION
-------------------------------------
This export contains ONLY `usage-summary.json` and this `README_PRIVACY.txt` guide.
It is strictly decoupled from diagnostic logs (`*.jsonl`), panic crash summaries
(`crash-*.json`), and any pending network spool. Exporting this summary NEVER reads
runtime log directories or spool queues.

2. DATA CONTAINED IN `usage-summary.json`
-----------------------------------------
Conforms to `schemas/telemetry-envelope.schema.json` (`envelope_kind: "usage_summary"`):
- `schema_version`, `envelope_kind`, `install_id` (random local ID; rotatable via
  `cad-cli telemetry reset-install-id` or Settings -> Privacy & Diagnostics),
  `run_mode`, `app_version`, `sessions_total`.
- `active_rhythm`: aggregated active/idle bucket counts and edit burst count.
- `commands`: safe token command IDs (`^[A-Za-z0-9_.-]{1,64}$`), trigger sources,
  disabled hits, and 30-second undo count.
- `preferences_snapshot`: allowlisted UI preset tokens (mouse preset, selection rule,
  layout preset, theme, shortcut/radial command IDs).
- `ai_mcp_habits`: aggregate counts for generate/edit/point-select, ChangePreview
  accept/discard, repair-round histogram, tri-state verdicts, and MCP tool names.
- `interop`: aggregate import/export format counts, coarse duration buckets, and
  cancel counts.
- `environment`: OS, CPU arch, coarse CPU core bucket, GPU backend, OCCT boolean,
  GPU fallback count, and coarse model scale bucket.
- `counts`: aggregate counts of error/warn/crash/dropped events.

3. EXPLICITLY FORBIDDEN & EXCLUDED DATA
---------------------------------------
The schema and Rust encoder structurally exclude:
- User prompts (`prompt`, `aiPrompt`), quick-param inputs, and command histories
- KCL/DSL source code, geometry IR, STEP/3MF model IP, and custom font paths
- Local filesystem paths, hostnames, usernames, and IP addresses
- Raw command arguments (`args`), API keys, Bearer tokens, and URLs
- Per-operation timestamps (`ts`, `last_updated_ts`)

4. RUN MODES & ENVIRONMENT FUSES
--------------------------------
- `online` (default): telemetry opt-in toggles default to `false`; no public
  endpoint is hardcoded; bounded short-lived spool + 3-failure circuit breaker.
- `intranet-relay`: zero public requests; sends only to explicit intranet endpoint.
- `airgapped` (or `AICAD_OFFLINE=1`): physical zero network I/O, zero updater
  network requests, and zero spool creation; never leaks prior sessions on mode switch.
- `AICAD_TELEMETRY=0` / `DO_NOT_TRACK=1`: disables telemetry & local usage collection.

5. INTRANET AUDITOR VERIFICATION
--------------------------------
Inspect `usage-summary.json` directly with any JSON viewer or validate against
`schemas/telemetry-envelope.schema.json` before approving release outside your network.
"#;

/// Metadata returned when exporting the plaintext anonymous usage summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSummaryExportResult {
    pub format: String,
    pub output_path: String,
    pub files: Vec<String>,
    pub total_bytes: u64,
    pub sessions_total: u64,
}

fn quarantine_corrupt_usage_summary(path: &Path) {
    let mut corrupt_name = path.file_name().unwrap_or_default().to_os_string();
    corrupt_name.push(".corrupt");
    let quarantine_path = path.with_file_name(corrupt_name);
    let _ = fs::remove_file(&quarantine_path);
    if fs::rename(path, &quarantine_path).is_err() {
        let _ = fs::remove_file(path);
    }
}

fn default_usage_summary_document(
    settings: &TelemetrySettings,
    effective_mode: RunMode,
    app_version: &str,
    environment: EnvironmentInfo,
) -> Result<UsageSummaryDocument, TelemetryError> {
    let safe_version = if is_safe_app_version(app_version) {
        app_version.to_owned()
    } else {
        "0.1.0".to_owned()
    };
    let doc = UsageSummaryDocument {
        schema_version: TELEMETRY_ENVELOPE_SCHEMA_VERSION,
        envelope_kind: "usage_summary".to_owned(),
        install_id: settings.install_id.clone(),
        run_mode: effective_mode,
        app_version: safe_version,
        sessions_total: 0,
        active_rhythm: Some(ActiveRhythm::default()),
        commands: CommandHabits::default(),
        preferences_snapshot: None,
        ai_mcp_habits: AiMcpHabits::default(),
        interop: InteropHabits::default(),
        environment,
        counts: Some(DiagnosticCounts::default()),
    };
    validate_usage_summary(&doc)?;
    Ok(doc)
}

/// Persistent local store for plaintext `usage-summary.json`.
pub struct UsageSummaryStore;

impl UsageSummaryStore {
    /// Load `usage-summary.json` if present, or build an empty baseline in memory without touching disk.
    pub fn load_or_default(
        path: &Path,
        settings: &TelemetrySettings,
        app_version: &str,
        environment: EnvironmentInfo,
    ) -> Result<UsageSummaryDocument, TelemetryError> {
        Self::load_or_default_with_mode(path, settings, settings.run_mode, app_version, environment)
    }

    /// Load `usage-summary.json` if present, overriding `run_mode` with `effective_mode`.
    ///
    /// Quarantines corrupt JSON or schema-invalid files to `usage-summary.json.corrupt`
    /// and recovers with a clean default [`UsageSummaryDocument`].
    pub fn load_or_default_with_mode(
        path: &Path,
        settings: &TelemetrySettings,
        effective_mode: RunMode,
        app_version: &str,
        environment: EnvironmentInfo,
    ) -> Result<UsageSummaryDocument, TelemetryError> {
        if !is_safe_id(&settings.install_id) {
            return Err(TelemetryError::Validation(
                "install_id violates safe_id".to_owned(),
            ));
        }
        match fs::read_to_string(path) {
            Ok(raw) => {
                if let Ok(mut doc) = serde_json::from_str::<UsageSummaryDocument>(&raw) {
                    doc.run_mode = effective_mode;
                    doc.install_id = settings.install_id.clone();
                    if is_safe_app_version(app_version) {
                        doc.app_version = app_version.to_owned();
                    }
                    if validate_usage_summary(&doc).is_ok() {
                        return Ok(doc);
                    }
                }
                quarantine_corrupt_usage_summary(path);
                default_usage_summary_document(settings, effective_mode, app_version, environment)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                default_usage_summary_document(settings, effective_mode, app_version, environment)
            }
            Err(err) => Err(TelemetryError::Io(err)),
        }
    }

    /// Merge a validated [`TelemetryRollupEnvelope`] into `doc` in memory (no timestamps).
    pub fn merge_rollup(doc: &mut UsageSummaryDocument, rollup: &TelemetryRollupEnvelope) {
        doc.schema_version = TELEMETRY_ENVELOPE_SCHEMA_VERSION;
        doc.envelope_kind = "usage_summary".to_owned();
        doc.install_id = rollup.install_id.clone();
        doc.run_mode = rollup.run_mode;
        doc.app_version = rollup.app_version.clone();
        doc.sessions_total = doc.sessions_total.saturating_add(1);

        let rhythm = doc.active_rhythm.get_or_insert_with(ActiveRhythm::default);
        rhythm.active_buckets = rhythm
            .active_buckets
            .saturating_add(rollup.session_rollup.active_rhythm.active_buckets);
        rhythm.idle_buckets = rhythm
            .idle_buckets
            .saturating_add(rollup.session_rollup.active_rhythm.idle_buckets);
        rhythm.edit_burst_count = rhythm
            .edit_burst_count
            .saturating_add(rollup.session_rollup.active_rhythm.edit_burst_count);

        merge_safe_counters(
            &mut doc.commands.counts_by_id,
            &rollup.session_rollup.commands.counts_by_id,
        );
        merge_safe_counters(
            &mut doc.commands.source_counts,
            &rollup.session_rollup.commands.source_counts,
        );
        doc.commands.disabled_hits = doc
            .commands
            .disabled_hits
            .saturating_add(rollup.session_rollup.commands.disabled_hits);
        doc.commands.undo_within_30s_count = doc
            .commands
            .undo_within_30s_count
            .saturating_add(rollup.session_rollup.commands.undo_within_30s_count);

        if let Some(prefs) = &rollup.session_rollup.preferences_snapshot {
            doc.preferences_snapshot = Some(prefs.clone().sanitized());
        }

        doc.ai_mcp_habits.generate_count = doc
            .ai_mcp_habits
            .generate_count
            .saturating_add(rollup.session_rollup.ai_mcp_habits.generate_count);
        doc.ai_mcp_habits.edit_count = doc
            .ai_mcp_habits
            .edit_count
            .saturating_add(rollup.session_rollup.ai_mcp_habits.edit_count);
        doc.ai_mcp_habits.point_select_count = doc
            .ai_mcp_habits
            .point_select_count
            .saturating_add(rollup.session_rollup.ai_mcp_habits.point_select_count);
        doc.ai_mcp_habits.preview_accept_count = doc
            .ai_mcp_habits
            .preview_accept_count
            .saturating_add(rollup.session_rollup.ai_mcp_habits.preview_accept_count);
        doc.ai_mcp_habits.preview_discard_count = doc
            .ai_mcp_habits
            .preview_discard_count
            .saturating_add(rollup.session_rollup.ai_mcp_habits.preview_discard_count);
        merge_safe_counters(
            &mut doc.ai_mcp_habits.repair_rounds_histogram,
            &rollup.session_rollup.ai_mcp_habits.repair_rounds_histogram,
        );
        merge_safe_counters(
            &mut doc.ai_mcp_habits.tri_verdict_counts,
            &rollup.session_rollup.ai_mcp_habits.tri_verdict_counts,
        );
        merge_safe_counters(
            &mut doc.ai_mcp_habits.mcp_tool_counts,
            &rollup.session_rollup.ai_mcp_habits.mcp_tool_counts,
        );

        merge_safe_counters(
            &mut doc.interop.import_counts_by_format,
            &rollup.session_rollup.interop.import_counts_by_format,
        );
        merge_safe_counters(
            &mut doc.interop.export_counts_by_format,
            &rollup.session_rollup.interop.export_counts_by_format,
        );
        merge_safe_counters(
            &mut doc.interop.duration_buckets,
            &rollup.session_rollup.interop.duration_buckets,
        );
        merge_safe_counters(
            &mut doc.interop.cancel_counts,
            &rollup.session_rollup.interop.cancel_counts,
        );

        doc.environment = rollup.environment.clone();

        let counts = doc.counts.get_or_insert_with(DiagnosticCounts::default);
        counts.error_events = counts
            .error_events
            .saturating_add(rollup.counts.error_events);
        counts.warn_events = counts.warn_events.saturating_add(rollup.counts.warn_events);
        counts.crash_summaries = counts
            .crash_summaries
            .saturating_add(rollup.counts.crash_summaries);
        counts.dropped_log_events = counts
            .dropped_log_events
            .saturating_add(rollup.counts.dropped_log_events);
    }

    /// Validate and atomically save `usage-summary.json`.
    pub fn save(path: &Path, doc: &UsageSummaryDocument) -> Result<(), TelemetryError> {
        validate_usage_summary(doc)?;
        let bytes = serde_json::to_vec_pretty(doc)?;
        write_file_atomic(path, &bytes)?;
        Ok(())
    }

    /// Load existing summary (if any), merge `rollup`, and persist atomically.
    pub fn merge_and_save(
        path: &Path,
        rollup: &TelemetryRollupEnvelope,
        settings: &TelemetrySettings,
    ) -> Result<UsageSummaryDocument, TelemetryError> {
        let mut doc = Self::load_or_default(
            path,
            settings,
            &rollup.app_version,
            rollup.environment.clone(),
        )?;
        Self::merge_rollup(&mut doc, rollup);
        Self::save(path, &doc)?;
        Ok(doc)
    }

    /// Load existing summary (if any), merge ONLY `mcp_tool_counts`, and persist atomically
    /// without incrementing `sessions_total` or touching network spool queues.
    pub fn merge_mcp_counts_and_save(
        path: &Path,
        settings: &TelemetrySettings,
        effective_mode: RunMode,
        app_version: &str,
        environment: EnvironmentInfo,
        mcp_tool_counts: &BTreeMap<String, u64>,
    ) -> Result<UsageSummaryDocument, TelemetryError> {
        let mut doc = Self::load_or_default_with_mode(
            path,
            settings,
            effective_mode,
            app_version,
            environment,
        )?;
        merge_safe_counters(&mut doc.ai_mcp_habits.mcp_tool_counts, mcp_tool_counts);
        Self::save(path, &doc)?;
        Ok(doc)
    }
}

/// Exporter for the decoupled anonymous usage feedback package (`usage-summary.json` + `README_PRIVACY.txt`).
pub struct UsageSummaryExporter;

impl UsageSummaryExporter {
    #[must_use]
    pub const fn readme_privacy_text() -> &'static str {
        README_PRIVACY_TEXT
    }

    /// Export `usage-summary.json` and `README_PRIVACY.txt` to a directory atomically.
    pub fn export_to_dir(
        dir: &Path,
        doc: &UsageSummaryDocument,
    ) -> Result<UsageSummaryExportResult, TelemetryError> {
        validate_usage_summary(doc)?;
        fs::create_dir_all(dir)?;

        let summary_bytes = serde_json::to_vec_pretty(doc)?;
        let readme_bytes = README_PRIVACY_TEXT.as_bytes();

        let summary_path = dir.join("usage-summary.json");
        let readme_path = dir.join("README_PRIVACY.txt");
        write_file_atomic(&summary_path, &summary_bytes)?;
        write_file_atomic(&readme_path, readme_bytes)?;

        let total_bytes = (summary_bytes.len() + readme_bytes.len()) as u64;
        Ok(UsageSummaryExportResult {
            format: "directory".to_owned(),
            output_path: display_clean_path(dir),
            files: vec![
                "usage-summary.json".to_owned(),
                "README_PRIVACY.txt".to_owned(),
            ],
            total_bytes,
            sessions_total: doc.sessions_total,
        })
    }

    /// Export `usage-summary.json` and `README_PRIVACY.txt` into a `.zip` archive atomically.
    pub fn export_to_zip(
        zip_path: &Path,
        doc: &UsageSummaryDocument,
    ) -> Result<UsageSummaryExportResult, TelemetryError> {
        validate_usage_summary(doc)?;
        let summary_bytes = serde_json::to_vec_pretty(doc)?;
        let readme_bytes = README_PRIVACY_TEXT.as_bytes();

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zip.start_file("usage-summary.json", options)?;
            zip.write_all(&summary_bytes)?;
            zip.start_file("README_PRIVACY.txt", options)?;
            zip.write_all(readme_bytes)?;
            zip.finish()?;
        }
        let zip_bytes = cursor.into_inner();
        let total_bytes = zip_bytes.len() as u64;
        write_file_atomic(zip_path, &zip_bytes)?;

        Ok(UsageSummaryExportResult {
            format: "zip".to_owned(),
            output_path: display_clean_path(zip_path),
            files: vec![
                "usage-summary.json".to_owned(),
                "README_PRIVACY.txt".to_owned(),
            ],
            total_bytes,
            sessions_total: doc.sessions_total,
        })
    }

    /// Export as `.zip` if `out_path` ends with `.zip` (case-insensitive), else as a directory.
    pub fn export_auto(
        out_path: &Path,
        doc: &UsageSummaryDocument,
    ) -> Result<UsageSummaryExportResult, TelemetryError> {
        let is_zip = out_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        if is_zip {
            Self::export_to_zip(out_path, doc)
        } else {
            Self::export_to_dir(out_path, doc)
        }
    }
}

fn display_clean_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
}

/// Normalize path helper for callers choosing default export paths.
#[must_use]
pub fn default_export_summary_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("exports").join("usage-summary")
}
