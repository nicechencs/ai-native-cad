//! Decoupled Diagnostic Bundle ZIP builder (`logs + crashes + hardware/OCCT`).
//!
//! Strictly isolated from usage telemetry: ONLY collects `*.jsonl`, `*.jsonl.<N>`,
//! and `crash-*.json` from `log_dir`, defensively re-sanitizes all log/crash lines,
//! and explicitly excludes `usage-summary*`, `telemetry*`, `settings*`, `breaker*`,
//! and `spool*`.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cad_observe::schema_constants::TELEMETRY_ENVELOPE_SCHEMA_VERSION;
use cad_observe::{sanitize_message, sanitize_path, truncate_message};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zip::CompressionMethod;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::atomic::write_file_atomic;
use crate::error::TelemetryError;
use crate::policy::{EffectivePrivacyState, RunMode};
use crate::rollup::cpu_cores_to_bucket;
use crate::schema::{ArchKind, CpuCoresBucket, OsKind};

/// Caller-supplied OCCT runtime probe DTO (keeps Layer 3 decoupled from Layer 1 `cad-kernel-occt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcctProbe {
    pub available: bool,
    pub libraries_loaded: bool,
    pub backend_name: String,
    pub version: String,
    pub missing_libraries: Vec<String>,
    pub summary: String,
    pub fix_hints: Vec<String>,
}

/// Caller-supplied GPU compute/render probe DTO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuProbe {
    pub gpu_available: bool,
    pub gpu_backend: String,
    pub wgpu_compute_compiled: bool,
    pub wgpu_renderer_compiled: bool,
}

/// Sanitized privacy gate summary included in `hardware_occt_report.json` (no raw endpoint URLs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyGateSnapshot {
    pub run_mode: RunMode,
    pub offline_forced: bool,
    pub env_disabled: bool,
    pub network_allowed: bool,
    pub updater_allowed: bool,
    pub spool_allowed: bool,
    pub usage_enabled: bool,
    pub crash_report_enabled: bool,
    pub endpoint_configured: bool,
}

impl From<&EffectivePrivacyState> for PrivacyGateSnapshot {
    fn from(state: &EffectivePrivacyState) -> Self {
        Self {
            run_mode: state.mode,
            offline_forced: state.offline_forced,
            env_disabled: state.env_disabled,
            network_allowed: state.network_allowed,
            updater_allowed: state.updater_allowed,
            spool_allowed: state.spool_allowed,
            usage_enabled: state.usage_enabled,
            crash_report_enabled: state.crash_report_enabled,
            endpoint_configured: state.endpoint.is_some(),
        }
    }
}

/// Hardware, OCCT, and log storage diagnostic report (`hardware_occt_report.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareOcctReport {
    pub schema_version: u32,
    pub os: String,
    pub arch: String,
    pub cpu_cores: usize,
    pub cpu_cores_bucket: CpuCoresBucket,
    pub occt: OcctProbe,
    pub gpu: GpuProbe,
    pub occt_ffi_compiled: bool,
    pub telemetry_compiled: bool,
    pub log_dir: String,
    pub log_file_count: usize,
    pub crash_file_count: usize,
    pub privacy_gate: PrivacyGateSnapshot,
}

/// Build a sanitized [`HardwareOcctReport`] from host probes and `log_dir`.
#[must_use]
pub fn build_hardware_occt_report(
    log_dir: &Path,
    mut occt: OcctProbe,
    gpu: GpuProbe,
    occt_ffi_compiled: bool,
    telemetry_compiled: bool,
    privacy: &EffectivePrivacyState,
) -> HardwareOcctReport {
    occt.summary = sanitize_message(&occt.summary);
    occt.fix_hints = occt
        .fix_hints
        .into_iter()
        .map(|hint| sanitize_message(&hint))
        .collect();
    occt.missing_libraries = occt
        .missing_libraries
        .into_iter()
        .map(|lib| sanitize_message(&lib))
        .collect();

    let (logs, crashes) = scan_diagnostic_files(log_dir);
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    HardwareOcctReport {
        schema_version: TELEMETRY_ENVELOPE_SCHEMA_VERSION,
        os: OsKind::detect().as_str().to_owned(),
        arch: ArchKind::detect().as_str().to_owned(),
        cpu_cores: cores,
        cpu_cores_bucket: cpu_cores_to_bucket(cores),
        occt,
        gpu,
        occt_ffi_compiled,
        telemetry_compiled,
        log_dir: sanitize_path(log_dir, None),
        log_file_count: logs.len(),
        crash_file_count: crashes.len(),
        privacy_gate: PrivacyGateSnapshot::from(privacy),
    }
}

/// Entry metadata recorded in the diagnostic bundle `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticBundleEntry {
    pub archive_path: String,
    pub kind: String,
    pub bytes: u64,
}

/// Diagnostic bundle manifest (`manifest.json` inside the ZIP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticBundleManifest {
    pub schema_version: u32,
    pub bundle_kind: String,
    pub created_ts: String,
    pub app_version: String,
    pub run_mode: RunMode,
    pub files: Vec<DiagnosticBundleEntry>,
    pub total_source_bytes: u64,
}

/// Preview or export summary for a diagnostic bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticBundleResult {
    pub output_path: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: Vec<String>,
    pub manifest: DiagnosticBundleManifest,
}

/// Builds a decoupled diagnostic bundle ZIP (`hardware_occt_report.json`, `logs/*`, `crashes/*`, `manifest.json`).
pub struct DiagnosticBundleBuilder<'a> {
    log_dir: &'a Path,
    report: &'a HardwareOcctReport,
    app_version: String,
}

impl<'a> DiagnosticBundleBuilder<'a> {
    #[must_use]
    pub fn new(
        log_dir: &'a Path,
        report: &'a HardwareOcctReport,
        app_version: impl Into<String>,
    ) -> Self {
        Self {
            log_dir,
            report,
            app_version: app_version.into(),
        }
    }

    /// Inspect eligible diagnostic artifacts without writing a ZIP file.
    pub fn preview(&self) -> Result<DiagnosticBundleManifest, TelemetryError> {
        let (log_files, crash_files) = scan_diagnostic_files(self.log_dir);
        let mut entries = Vec::new();
        let report_bytes = serde_json::to_vec_pretty(self.report)?;
        entries.push(DiagnosticBundleEntry {
            archive_path: "hardware_occt_report.json".to_owned(),
            kind: "hardware_occt_report".to_owned(),
            bytes: report_bytes.len() as u64,
        });

        for path in log_files {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let sanitized = read_and_sanitize_jsonl(&path)?;
                entries.push(DiagnosticBundleEntry {
                    archive_path: format!("logs/{name}"),
                    kind: "log_jsonl".to_owned(),
                    bytes: sanitized.len() as u64,
                });
            }
        }
        for path in crash_files {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let sanitized = read_and_sanitize_crash(&path)?;
                entries.push(DiagnosticBundleEntry {
                    archive_path: format!("crashes/{name}"),
                    kind: "crash_summary".to_owned(),
                    bytes: sanitized.len() as u64,
                });
            }
        }

        let total_source_bytes = entries.iter().map(|e| e.bytes).sum();
        Ok(DiagnosticBundleManifest {
            schema_version: TELEMETRY_ENVELOPE_SCHEMA_VERSION,
            bundle_kind: "diagnostic_bundle".to_owned(),
            created_ts: now_rfc3339(),
            app_version: sanitize_message(&self.app_version),
            run_mode: self.report.privacy_gate.run_mode,
            files: entries,
            total_source_bytes,
        })
    }

    /// Build and atomically write the diagnostic ZIP bundle to `out_zip`.
    pub fn write_zip(&self, out_zip: &Path) -> Result<DiagnosticBundleResult, TelemetryError> {
        let (log_files, crash_files) = scan_diagnostic_files(self.log_dir);
        let report_bytes = serde_json::to_vec_pretty(self.report)?;

        let mut prepared_files: Vec<(String, String, Vec<u8>)> = Vec::new();
        prepared_files.push((
            "hardware_occt_report.json".to_owned(),
            "hardware_occt_report".to_owned(),
            report_bytes,
        ));

        let mut seen_paths = BTreeSet::new();
        seen_paths.insert("hardware_occt_report.json".to_owned());

        for path in log_files {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let archive_path = format!("logs/{name}");
            if !seen_paths.insert(archive_path.clone()) {
                continue;
            }
            let bytes = read_and_sanitize_jsonl(&path)?;
            prepared_files.push((archive_path, "log_jsonl".to_owned(), bytes));
        }

        for path in crash_files {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let archive_path = format!("crashes/{name}");
            if !seen_paths.insert(archive_path.clone()) {
                continue;
            }
            let bytes = read_and_sanitize_crash(&path)?;
            prepared_files.push((archive_path, "crash_summary".to_owned(), bytes));
        }

        let mut manifest_entries: Vec<DiagnosticBundleEntry> = prepared_files
            .iter()
            .map(|(archive_path, kind, bytes)| DiagnosticBundleEntry {
                archive_path: archive_path.clone(),
                kind: kind.clone(),
                bytes: bytes.len() as u64,
            })
            .collect();
        let total_source_bytes: u64 = manifest_entries.iter().map(|e| e.bytes).sum();

        let manifest = DiagnosticBundleManifest {
            schema_version: TELEMETRY_ENVELOPE_SCHEMA_VERSION,
            bundle_kind: "diagnostic_bundle".to_owned(),
            created_ts: now_rfc3339(),
            app_version: sanitize_message(&self.app_version),
            run_mode: self.report.privacy_gate.run_mode,
            files: Vec::new(),
            total_source_bytes,
        };
        let mut full_manifest = manifest.clone();
        manifest_entries.push(DiagnosticBundleEntry {
            archive_path: "manifest.json".to_owned(),
            kind: "manifest".to_owned(),
            bytes: 0,
        });
        full_manifest.files = manifest_entries;
        let manifest_bytes = serde_json::to_vec_pretty(&full_manifest)?;

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (archive_path, _, bytes) in &prepared_files {
                zip.start_file(archive_path, options)?;
                zip.write_all(bytes)?;
            }
            zip.start_file("manifest.json", options)?;
            zip.write_all(&manifest_bytes)?;
            zip.finish()?;
        }

        let zip_bytes = cursor.into_inner();
        let total_bytes = zip_bytes.len() as u64;
        write_file_atomic(out_zip, &zip_bytes)?;

        let files: Vec<String> = full_manifest
            .files
            .iter()
            .map(|entry| entry.archive_path.clone())
            .collect();
        let raw_out = out_zip.to_string_lossy();
        let clean_out = raw_out.strip_prefix(r"\\?\").unwrap_or(&raw_out).to_owned();

        Ok(DiagnosticBundleResult {
            output_path: clean_out,
            file_count: files.len(),
            total_bytes,
            files,
            manifest: full_manifest,
        })
    }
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

fn is_crash_summary_filename(name: &str) -> bool {
    if is_forbidden_telemetry_artifact(name) {
        return false;
    }
    name.starts_with("crash-") && name.ends_with(".json")
}

fn scan_diagnostic_files(log_dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut logs = Vec::new();
    let mut crashes = Vec::new();
    let Ok(entries) = fs::read_dir(log_dir) else {
        return (logs, crashes);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_log_jsonl_filename(name) {
            logs.push(path);
        } else if is_crash_summary_filename(name) {
            crashes.push(path);
        }
    }
    logs.sort();
    crashes.sort();
    (logs, crashes)
}

fn read_and_sanitize_jsonl(path: &Path) -> Result<Vec<u8>, TelemetryError> {
    let content = fs::read_to_string(path)?;
    let mut out = String::with_capacity(content.len());
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let sanitized_line = match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Object(obj)) => {
                let clean_obj = sanitize_jsonl_object(obj);
                serde_json::to_string(&Value::Object(clean_obj))
                    .unwrap_or_else(|_| sanitize_message(trimmed))
            }
            _ => sanitize_message(trimmed),
        };
        out.push_str(&sanitized_line);
        out.push('\n');
    }
    Ok(out.into_bytes())
}

fn sanitize_jsonl_object(obj: Map<String, Value>) -> Map<String, Value> {
    const ALLOWED_KEYS: [&str; 17] = [
        "ts",
        "level",
        "trace_id",
        "span_id",
        "parent_span_id",
        "component",
        "operation",
        "message",
        "duration_ms",
        "exit_code",
        "diagnostic_code",
        "code",
        "error_type",
        "node_id",
        "session_id",
        "native_status",
        "path",
    ];
    let mut clean = Map::new();
    for (key, value) in obj {
        if !ALLOWED_KEYS.contains(&key.as_str()) {
            continue;
        }
        let clean_val = match value {
            Value::String(s) if key == "path" => Value::String(sanitize_path(&s, None)),
            Value::String(s) if key == "ts" => Value::String(sanitize_message(&s)),
            Value::String(s) => Value::String(sanitize_message(&s)),
            Value::Number(_) | Value::Bool(_) | Value::Null => value,
            _ => continue,
        };
        clean.insert(key, clean_val);
    }
    clean
}

const MAX_BACKTRACE_CHARS: usize = 2048;

fn sanitize_crash_backtrace(raw: &str) -> String {
    let lines: Vec<String> = raw.lines().map(sanitize_message).collect();
    let joined = lines.join("\n");
    truncate_message(&joined, MAX_BACKTRACE_CHARS)
}

fn sanitize_crash_object(obj: Map<String, Value>) -> Map<String, Value> {
    const ALLOWED_CRASH_KEYS: [&str; 10] = [
        "schema_version",
        "ts",
        "component",
        "version",
        "pid",
        "trace_id",
        "message",
        "location",
        "backtrace",
        "dropped_log_events",
    ];
    let mut clean = Map::new();
    for (key, value) in obj {
        if !ALLOWED_CRASH_KEYS.contains(&key.as_str()) {
            continue;
        }
        let clean_val = match key.as_str() {
            "schema_version" | "pid" | "dropped_log_events" => match value {
                Value::Number(_) | Value::Bool(_) | Value::Null => value,
                Value::String(s) => Value::String(sanitize_message(&s)),
                _ => continue,
            },
            "backtrace" => match value {
                Value::String(s) => Value::String(sanitize_crash_backtrace(&s)),
                Value::Null => Value::Null,
                _ => continue,
            },
            _ => match value {
                Value::String(s) => Value::String(sanitize_message(&s)),
                Value::Number(_) | Value::Bool(_) | Value::Null => value,
                _ => continue,
            },
        };
        clean.insert(key, clean_val);
    }
    clean
}

fn read_and_sanitize_crash(path: &Path) -> Result<Vec<u8>, TelemetryError> {
    let content = fs::read_to_string(path)?;
    let value = match serde_json::from_str::<Value>(&content) {
        Ok(Value::Object(obj)) => Value::Object(sanitize_crash_object(obj)),
        _ => serde_json::json!({ "raw": sanitize_message(&content) }),
    };
    Ok(serde_json::to_vec_pretty(&value)?)
}

fn now_rfc3339() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = d.as_secs();
    let millis = d.subsec_millis();
    let (year, month, day, hour, min, sec) = civil_utc_parts(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

fn civil_utc_parts(unix_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (unix_secs / 86_400) as i64;
    let sod = (unix_secs % 86_400) as u32;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;
    (year, m as u32, d as u32, hour, min, sec)
}
