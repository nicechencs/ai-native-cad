//! `cad-cli telemetry`: decoupled plaintext usage summary export, status, flush,
//! install_id rotation, and anonymous payload preview.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cad_gpu_compute::GpuComputeBackend;
use cad_kernel_occt::brep_kernel::diagnose_occt_runtime;
use cad_observe::sanitize_message;
use cad_telemetry::{
    ActiveRhythm, AiMcpHabits, ArchKind, CommandHabits, CpuCoresBucket, DiagnosticCounts,
    EnvironmentInfo, GpuBackend, InteropHabits, ModelScaleBucket, OsKind, PreferencesSnapshot,
    RunMode, SessionDurationBucket, SessionRollupAccumulator, TelemetryClient, TelemetryPaths,
    UsageSummaryExporter, is_safe_token, model_scale_to_bucket, validate_endpoint_url,
};
use clap::{Args, Subcommand};
use serde::Deserialize;
#[cfg(not(feature = "telemetry"))]
use serde::Serialize;

#[derive(Args)]
pub(crate) struct TelemetryArgs {
    /// Export plaintext anonymous usage summary (`usage-summary.json` + `README_PRIVACY.txt`) to `<OUT_PATH>`
    #[arg(long = "export-summary", value_name = "OUT_PATH", num_args = 0..=1, default_missing_value = "")]
    export_summary: Option<PathBuf>,
    /// Destination path when `--export-summary` is passed without a value
    #[arg(long, value_name = "PATH")]
    out: Option<PathBuf>,
    /// Print effective privacy gate, run mode, install_id, spool, and breaker status
    #[arg(long = "status")]
    status_flag: bool,
    /// Flush queued telemetry payloads respecting PrivacyGate and CircuitBreaker
    #[arg(long = "flush")]
    flush_flag: bool,
    /// Rotate the anonymous local install_id
    #[arg(long = "reset-install-id")]
    reset_install_id_flag: bool,
    /// Preview the exact anonymous rollup & usage summary payload
    #[arg(long = "preview")]
    preview_flag: bool,
    /// Submit a schema-valid anonymous session rollup sample through PrivacyGate
    #[arg(long = "submit-sample")]
    submit_sample: bool,
    /// Submit a validated anonymous session rollup JSON file through PrivacyGate
    #[arg(long = "submit-rollup")]
    submit_rollup: bool,
    /// Path to a JSON file containing a SessionRollupPayload (used with `submit-rollup` or `preview`)
    #[arg(long = "rollup-file", global = true, value_name = "PATH")]
    rollup_file: Option<PathBuf>,
    /// Persist run mode (`online`, `intranet-relay`, `airgapped`) before running the action
    #[arg(long = "set-mode", value_name = "MODE")]
    set_mode: Option<String>,
    /// Persist explicit OTLP/HTTP telemetry endpoint URL before running the action
    #[arg(long = "endpoint", value_name = "URL")]
    endpoint: Option<String>,
    /// Clear the persisted telemetry endpoint URL
    #[arg(long = "clear-endpoint")]
    clear_endpoint: bool,
    /// Enable or disable usage telemetry (`true` / `false`)
    #[arg(long = "usage", value_name = "BOOL")]
    usage: Option<bool>,
    /// Enable or disable crash reporting (`true` / `false`)
    #[arg(long = "crash-report", value_name = "BOOL")]
    crash_report: Option<bool>,
    /// Enable or disable local plaintext `usage-summary.json` (`true` / `false`)
    #[arg(long = "local-summary", value_name = "BOOL")]
    local_summary: Option<bool>,
    /// Override telemetry state directory (defaults to AICAD_TELEMETRY_DIR / per-user data dir)
    #[arg(long, global = true, value_name = "DIR")]
    telemetry_dir: Option<PathBuf>,
    /// Override runtime log directory
    #[arg(long, global = true, value_name = "DIR")]
    log_dir: Option<PathBuf>,
    /// Emit machine-readable JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<TelemetryCommand>,
}

#[derive(Subcommand)]
enum TelemetryCommand {
    /// Export plaintext anonymous usage summary (`usage-summary.json` + `README_PRIVACY.txt`)
    ExportSummary {
        /// Destination directory or `.zip` archive path
        #[arg(value_name = "OUT_PATH")]
        out_path: PathBuf,
    },
    /// Print effective privacy gate, run mode, install_id, spool, and breaker status
    Status,
    /// Flush pending telemetry spool to the configured endpoint (respecting mode & breaker)
    Flush,
    /// Rotate/reset the anonymous install_id
    ResetInstallId,
    /// Preview the sanitized anonymous payload that would be exported or sent
    Preview,
    /// Submit a validated anonymous session rollup JSON file through PrivacyGate
    SubmitRollup,
}

#[derive(Clone, Copy)]
enum TelemetryAction<'a> {
    ExportSummary(&'a Path),
    Status,
    Flush,
    ResetInstallId,
    Preview,
    SubmitSample,
    SubmitRollup,
}

#[cfg(not(feature = "telemetry"))]
#[derive(Serialize)]
struct DisabledStatusOutput {
    status: &'static str,
    compiled: bool,
    install_id: String,
    run_mode: &'static str,
    effective: cad_telemetry::EffectivePrivacyState,
    network_allowed: bool,
    updater_allowed: bool,
    spool_allowed: bool,
    usage_enabled: bool,
    crash_report_enabled: bool,
    spool_file_count: usize,
    spool_total_bytes: u64,
    breaker_state: String,
    usage_summary_exists: bool,
    reason: &'static str,
}

pub(crate) fn run(args: TelemetryArgs) -> ExitCode {
    let paths = TelemetryPaths::resolve(args.telemetry_dir.as_deref(), args.log_dir.as_deref());
    let client = TelemetryClient::from_env(paths.clone());

    let settings_modified = args.set_mode.is_some()
        || args.endpoint.is_some()
        || args.clear_endpoint
        || args.usage.is_some()
        || args.crash_report.is_some()
        || args.local_summary.is_some();

    if settings_modified
        && let Err((code, msg, exit)) = apply_settings_patch(&client, &args)
    {
        return emit_error(args.json, code, &msg, exit);
    }

    let export_target = match resolve_export_target(
        args.export_summary.as_deref(),
        args.out.as_deref(),
        &paths.telemetry_dir,
    ) {
        Ok(target) => target,
        Err(msg) => return emit_error(args.json, "E400_INVALID_ARGUMENT", &msg, ExitCode::from(2)),
    };

    let mut chosen_actions: Vec<TelemetryAction<'_>> = Vec::new();
    if let Some(ref target) = export_target {
        chosen_actions.push(TelemetryAction::ExportSummary(target.as_path()));
    }
    if args.status_flag {
        chosen_actions.push(TelemetryAction::Status);
    }
    if args.flush_flag {
        chosen_actions.push(TelemetryAction::Flush);
    }
    if args.reset_install_id_flag {
        chosen_actions.push(TelemetryAction::ResetInstallId);
    }
    if args.preview_flag {
        chosen_actions.push(TelemetryAction::Preview);
    }
    if args.submit_sample {
        chosen_actions.push(TelemetryAction::SubmitSample);
    }
    if args.submit_rollup {
        chosen_actions.push(TelemetryAction::SubmitRollup);
    }
    if let Some(ref sub) = args.command {
        match sub {
            TelemetryCommand::ExportSummary { out_path } => {
                chosen_actions.push(TelemetryAction::ExportSummary(out_path.as_path()));
            }
            TelemetryCommand::Status => chosen_actions.push(TelemetryAction::Status),
            TelemetryCommand::Flush => chosen_actions.push(TelemetryAction::Flush),
            TelemetryCommand::ResetInstallId => chosen_actions.push(TelemetryAction::ResetInstallId),
            TelemetryCommand::Preview => chosen_actions.push(TelemetryAction::Preview),
            TelemetryCommand::SubmitRollup => chosen_actions.push(TelemetryAction::SubmitRollup),
        }
    }

    if chosen_actions.len() > 1 {
        return emit_error(
            args.json,
            "E400_INVALID_ARGUMENT",
            "pass at most one telemetry action or subcommand",
            ExitCode::from(2),
        );
    }

    let action = match chosen_actions.pop() {
        Some(action) => action,
        None if args.rollup_file.is_some() => {
            return emit_error(
                args.json,
                "E400_INVALID_ARGUMENT",
                "--rollup-file requires `submit-rollup` or `preview`",
                ExitCode::from(2),
            );
        }
        None if settings_modified => TelemetryAction::Status,
        None => {
            return emit_error(
                args.json,
                "E400_INVALID_ARGUMENT",
                "specify --export-summary <OUT_PATH> or a subcommand (status, flush, preview, submit-rollup, reset-install-id, export-summary)",
                ExitCode::from(2),
            );
        }
    };

    if matches!(action, TelemetryAction::SubmitRollup) && args.rollup_file.is_none() {
        return emit_error(
            args.json,
            "E400_INVALID_ARGUMENT",
            "submit-rollup requires --rollup-file <PATH>",
            ExitCode::from(2),
        );
    }
    if args.rollup_file.is_some()
        && !matches!(action, TelemetryAction::SubmitRollup | TelemetryAction::Preview)
    {
        return emit_error(
            args.json,
            "E400_INVALID_ARGUMENT",
            "--rollup-file can only be used with submit-rollup or preview",
            ExitCode::from(2),
        );
    }

    match action {
        TelemetryAction::Status => run_status(&client, args.json),
        TelemetryAction::ExportSummary(out_path) => run_export_summary(&client, out_path, args.json),
        TelemetryAction::Flush => run_flush(&client, args.json),
        TelemetryAction::ResetInstallId => run_reset_install_id(&client, args.json),
        TelemetryAction::Preview => run_preview(&client, args.rollup_file.as_deref(), args.json),
        TelemetryAction::SubmitSample => run_submit_sample(&client, args.json),
        TelemetryAction::SubmitRollup => {
            let Some(rollup_path) = args.rollup_file.as_deref() else {
                return emit_error(
                    args.json,
                    "E400_INVALID_ARGUMENT",
                    "submit-rollup requires --rollup-file <PATH>",
                    ExitCode::from(2),
                );
            };
            run_submit_rollup(&client, rollup_path, args.json)
        }
    }
}

fn apply_settings_patch(
    client: &TelemetryClient,
    args: &TelemetryArgs,
) -> Result<(), (&'static str, String, ExitCode)> {
    let mut settings = client
        .load_settings()
        .map_err(|err| (err.code(), err.to_string(), ExitCode::from(2)))?;

    if let Some(raw_mode) = args.set_mode.as_deref() {
        let mode = RunMode::parse(raw_mode).ok_or_else(|| {
            (
                "E400_INVALID_ARGUMENT",
                format!("unknown run mode `{raw_mode}` (expected online, intranet-relay, or airgapped)"),
                ExitCode::from(2),
            )
        })?;
        settings.run_mode = mode;
    }

    if args.clear_endpoint {
        settings.endpoint = None;
    }
    if let Some(raw_ep) = args.endpoint.as_deref() {
        let valid = validate_endpoint_url(raw_ep)
            .map_err(|err| (err.code(), err.to_string(), ExitCode::from(2)))?;
        settings.endpoint = Some(valid);
    }
    if let Some(usage) = args.usage {
        settings.usage_telemetry_enabled = usage;
    }
    if let Some(crash) = args.crash_report {
        settings.crash_report_enabled = crash;
    }
    if let Some(local) = args.local_summary {
        settings.local_usage_summary_enabled = local;
    }

    client
        .save_settings(&settings)
        .map_err(|err| (err.code(), err.to_string(), ExitCode::from(2)))?;
    Ok(())
}

fn resolve_export_target(
    export_summary: Option<&Path>,
    out: Option<&Path>,
    telemetry_dir: &Path,
) -> Result<Option<PathBuf>, String> {
    match (export_summary, out) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err("--out requires --export-summary".to_owned()),
        (Some(p), Some(o)) if !p.as_os_str().is_empty() && p != o => {
            Err("pass either --export-summary <OUT_PATH> or --export-summary --out <OUT_PATH>".to_owned())
        }
        (Some(p), Some(o)) if p.as_os_str().is_empty() => Ok(Some(o.to_path_buf())),
        (Some(p), _) if p.as_os_str().is_empty() => {
            Ok(Some(cad_telemetry::default_export_summary_dir(telemetry_dir)))
        }
        (Some(p), _) => Ok(Some(p.to_path_buf())),
    }
}

pub(crate) fn detect_env_info() -> EnvironmentInfo {
    let gpu = GpuComputeBackend::shared_auto();
    let gpu_backend = if gpu.is_gpu() {
        GpuBackend::Webgpu
    } else {
        GpuBackend::Cpu
    };
    let occt_available = diagnose_occt_runtime().authoritative_ready;
    EnvironmentInfo::detect(gpu_backend, occt_available, 0, ModelScaleBucket::Empty)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DiagnosticCountsPatchInput {
    error_events: Option<u64>,
    warn_events: Option<u64>,
    crash_summaries: Option<u64>,
    dropped_log_events: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SessionRollupInput {
    session_duration_bucket: Option<SessionDurationBucket>,
    active_rhythm: Option<ActiveRhythm>,
    commands: Option<CommandHabits>,
    preferences_snapshot: Option<PreferencesSnapshot>,
    ai_mcp_habits: Option<AiMcpHabits>,
    interop: Option<InteropHabits>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct EnvironmentPatchInput {
    os: Option<OsKind>,
    arch: Option<ArchKind>,
    cpu_cores_bucket: Option<CpuCoresBucket>,
    gpu_backend: Option<String>,
    occt_available: Option<bool>,
    gpu_fallback_count: Option<u64>,
    model_scale_bucket: Option<ModelScaleBucket>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SubmitTelemetryRollupRequest {
    session_rollup: Option<SessionRollupInput>,
    environment: Option<EnvironmentPatchInput>,
    counts: Option<DiagnosticCountsPatchInput>,
    session_duration_ms: Option<u64>,
    session_duration_bucket: Option<SessionDurationBucket>,
    active_rhythm: Option<ActiveRhythm>,
    commands: Option<CommandHabits>,
    preferences_snapshot: Option<PreferencesSnapshot>,
    ai_mcp_habits: Option<AiMcpHabits>,
    interop: Option<InteropHabits>,
    gpu_backend: Option<String>,
    gpu_fallback_count: Option<u64>,
    model_scale_bucket: Option<ModelScaleBucket>,
    faces: Option<usize>,
    edges: Option<usize>,
    components: Option<usize>,
}

const MAX_ROLLUP_COUNTER_MAP_KEYS: usize = 4096;
const MAX_ROLLUP_COUNT_PER_KEY: u64 = 100_000;

fn validate_safe_counter_map(name: &str, map: &BTreeMap<String, u64>) -> Result<(), String> {
    if map.len() > MAX_ROLLUP_COUNTER_MAP_KEYS {
        return Err(format!(
            "{name} exceeds maximum {MAX_ROLLUP_COUNTER_MAP_KEYS} keys"
        ));
    }
    for key in map.keys() {
        if !is_safe_token(key) {
            return Err(sanitize_message(&format!(
                "{name} contains invalid token `{key}`"
            )));
        }
    }
    Ok(())
}

fn validate_preferences_input(prefs: &PreferencesSnapshot) -> Result<(), String> {
    for (field, value) in [
        ("mouse_preset", prefs.mouse_preset.as_deref()),
        ("selection_rule", prefs.selection_rule.as_deref()),
        ("layout_preset", prefs.layout_preset.as_deref()),
        ("theme", prefs.theme.as_deref()),
    ] {
        if let Some(val) = value
            && !is_safe_token(val)
        {
            return Err(sanitize_message(&format!(
                "preferences_snapshot.{field} `{val}` violates safe_token"
            )));
        }
    }
    for (field, items) in [
        ("custom_shortcut_commands", &prefs.custom_shortcut_commands),
        ("radial_menu_commands", &prefs.radial_menu_commands),
    ] {
        if items.len() > 64 {
            return Err(format!(
                "preferences_snapshot.{field} exceeds maximum 64 items"
            ));
        }
        for item in items {
            if !is_safe_token(item) {
                return Err(sanitize_message(&format!(
                    "preferences_snapshot.{field} contains invalid token `{item}`"
                )));
            }
        }
    }
    Ok(())
}

fn build_accumulator_from_request(
    req: SubmitTelemetryRollupRequest,
) -> Result<(SessionRollupAccumulator, EnvironmentInfo), String> {
    let mut env_info = detect_env_info();
    if let Some(scale) = req.model_scale_bucket {
        env_info.model_scale_bucket = scale;
    } else if req.faces.is_some() || req.edges.is_some() || req.components.is_some() {
        env_info.model_scale_bucket = model_scale_to_bucket(
            req.faces.unwrap_or(0),
            req.edges.unwrap_or(0),
            req.components.unwrap_or(0),
        );
    }
    if let Some(gpu_fallback) = req.gpu_fallback_count {
        env_info.gpu_fallback_count = gpu_fallback;
    }
    if let Some(raw_gpu) = req.gpu_backend.as_deref() {
        env_info.gpu_backend = GpuBackend::from_probe_name(raw_gpu);
    }

    if let Some(env_patch) = req.environment {
        if let Some(os) = env_patch.os {
            env_info.os = os;
        }
        if let Some(arch) = env_patch.arch {
            env_info.arch = arch;
        }
        if let Some(cores) = env_patch.cpu_cores_bucket {
            env_info.cpu_cores_bucket = cores;
        }
        if let Some(raw_gpu) = env_patch.gpu_backend.as_deref() {
            env_info.gpu_backend = GpuBackend::from_probe_name(raw_gpu);
        }
        if let Some(occt_avail) = env_patch.occt_available {
            env_info.occt_available = occt_avail;
        }
        if let Some(fallbacks) = env_patch.gpu_fallback_count {
            env_info.gpu_fallback_count = fallbacks;
        }
        if let Some(scale) = env_patch.model_scale_bucket {
            env_info.model_scale_bucket = scale;
        }
    }

    let mut acc = SessionRollupAccumulator::new(env_info.clone());

    let nested = req.session_rollup;
    let duration_bucket = nested
        .as_ref()
        .and_then(|s| s.session_duration_bucket)
        .or(req.session_duration_bucket);
    if let Some(bucket) = duration_bucket {
        acc.set_session_duration_bucket(bucket);
    } else if let Some(ms) = req.session_duration_ms {
        acc.set_session_duration_ms(ms);
    }

    if let Some(rhythm) = nested
        .as_ref()
        .and_then(|s| s.active_rhythm.clone())
        .or(req.active_rhythm)
    {
        acc.add_active_rhythm_clamped(&rhythm, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(commands) = nested
        .as_ref()
        .and_then(|s| s.commands.clone())
        .or(req.commands)
    {
        validate_safe_counter_map("commands.counts_by_id", &commands.counts_by_id)?;
        validate_safe_counter_map("commands.source_counts", &commands.source_counts)?;
        acc.add_commands_clamped(&commands, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(prefs) = nested
        .as_ref()
        .and_then(|s| s.preferences_snapshot.clone())
        .or(req.preferences_snapshot)
    {
        validate_preferences_input(&prefs)?;
        acc.set_preferences_snapshot(prefs.sanitized());
    }

    if let Some(ai_mcp) = nested
        .as_ref()
        .and_then(|s| s.ai_mcp_habits.clone())
        .or(req.ai_mcp_habits)
    {
        validate_safe_counter_map(
            "ai_mcp_habits.repair_rounds_histogram",
            &ai_mcp.repair_rounds_histogram,
        )?;
        validate_safe_counter_map(
            "ai_mcp_habits.tri_verdict_counts",
            &ai_mcp.tri_verdict_counts,
        )?;
        validate_safe_counter_map("ai_mcp_habits.mcp_tool_counts", &ai_mcp.mcp_tool_counts)?;
        acc.add_ai_mcp_habits_clamped(&ai_mcp, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(interop) = nested
        .as_ref()
        .and_then(|s| s.interop.clone())
        .or(req.interop)
    {
        validate_safe_counter_map(
            "interop.import_counts_by_format",
            &interop.import_counts_by_format,
        )?;
        validate_safe_counter_map(
            "interop.export_counts_by_format",
            &interop.export_counts_by_format,
        )?;
        validate_safe_counter_map("interop.duration_buckets", &interop.duration_buckets)?;
        validate_safe_counter_map("interop.cancel_counts", &interop.cancel_counts)?;
        acc.add_interop_clamped(&interop, MAX_ROLLUP_COUNT_PER_KEY);
    }

    if let Some(counts) = req.counts {
        acc.record_diagnostic_counts(DiagnosticCounts {
            error_events: counts.error_events.unwrap_or(0),
            warn_events: counts.warn_events.unwrap_or(0),
            crash_summaries: counts.crash_summaries.unwrap_or(0),
            dropped_log_events: counts.dropped_log_events.unwrap_or(0),
        });
    }

    Ok((acc, env_info))
}

fn load_accumulator_from_file(
    path: &Path,
    require_session_rollup: bool,
) -> Result<(SessionRollupAccumulator, EnvironmentInfo), String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|err| sanitize_message(&format!("failed to read rollup file: {err}")))?;
    let value: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|err| sanitize_message(&format!("invalid rollup JSON: {err}")))?;
    if !value.is_object() {
        return Err("rollup file must contain a JSON object".to_owned());
    }
    let req: SubmitTelemetryRollupRequest = serde_json::from_value(value)
        .map_err(|err| sanitize_message(&format!("invalid rollup payload: {err}")))?;
    if require_session_rollup && req.session_rollup.is_none() {
        return Err("submit-rollup requires a `session_rollup` object in --rollup-file".to_owned());
    }
    build_accumulator_from_request(req)
}

fn build_sample_rollup(env_info: EnvironmentInfo) -> SessionRollupAccumulator {
    let mut acc = SessionRollupAccumulator::new(env_info);
    acc.record_active_bucket(true);
    acc.record_command("cli.telemetry_sample", "cli", false);
    acc
}

fn run_status(client: &TelemetryClient, json: bool) -> ExitCode {
    #[cfg(not(feature = "telemetry"))]
    {
        match client.status() {
            Ok(mut report) => {
                report.effective.network_allowed = false;
                report.effective.spool_allowed = false;
                report.effective.updater_allowed = false;
                let out = DisabledStatusOutput {
                    status: "disabled",
                    compiled: false,
                    install_id: report.install_id,
                    run_mode: report.effective.mode.as_str(),
                    network_allowed: false,
                    updater_allowed: false,
                    spool_allowed: false,
                    usage_enabled: report.effective.usage_enabled,
                    crash_report_enabled: report.effective.crash_report_enabled,
                    effective: report.effective,
                    spool_file_count: report.spool_file_count,
                    spool_total_bytes: report.spool_total_bytes,
                    breaker_state: report.breaker_state,
                    usage_summary_exists: report.usage_summary_exists,
                    reason: "built without telemetry feature",
                };
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
                    );
                } else {
                    println!(
                        "telemetry: disabled (built without telemetry feature) mode={} install_id={}",
                        out.run_mode, out.install_id
                    );
                }
                ExitCode::SUCCESS
            }
            Err(err) => emit_error(json, err.code(), &err.to_string(), ExitCode::from(1)),
        }
    }

    #[cfg(feature = "telemetry")]
    {
        match client.status() {
            Ok(report) => {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned())
                    );
                } else {
                    println!(
                        "telemetry: compiled={} mode={} install_id={} network_allowed={} updater_allowed={} spool_allowed={} breaker={} spool_files={}",
                        report.compiled,
                        report.effective.mode.as_str(),
                        report.install_id,
                        report.effective.network_allowed,
                        report.effective.updater_allowed,
                        report.effective.spool_allowed,
                        report.breaker_state,
                        report.spool_file_count,
                    );
                    if let Some(reason) = &report.effective.block_reason {
                        println!("block_reason: {reason}");
                    }
                }
                ExitCode::SUCCESS
            }
            Err(err) => emit_error(json, err.code(), &err.to_string(), ExitCode::from(1)),
        }
    }
}

fn run_export_summary(client: &TelemetryClient, out_path: &Path, json: bool) -> ExitCode {
    let env_info = detect_env_info();
    let doc = match client.load_usage_summary(env!("CARGO_PKG_VERSION"), env_info) {
        Ok(doc) => doc,
        Err(err) => return emit_error(json, err.code(), &err.to_string(), ExitCode::from(1)),
    };
    match UsageSummaryExporter::export_auto(out_path, &doc) {
        Ok(result) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": "ok",
                        "format": result.format,
                        "output_path": result.output_path,
                        "files": result.files,
                        "total_bytes": result.total_bytes,
                        "sessions_total": result.sessions_total,
                    }))
                    .unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                println!(
                    "exported usage summary ({}) to {} ({} bytes)",
                    result.format, result.output_path, result.total_bytes
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            let msg = sanitize_message(&format!("failed to export usage summary: {err}"));
            tracing::error!(
                code = cad_observe::codes::R016_IO_ERROR,
                error_type = "UsageSummaryExportError",
                "{msg}"
            );
            emit_error(json, err.code(), &msg, ExitCode::from(2))
        }
    }
}

fn run_flush(client: &TelemetryClient, json: bool) -> ExitCode {
    match client.flush_spool() {
        Ok(report) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": if report.error.is_some() { "error" } else { "ok" },
                        "sent": report.sent,
                        "spooled": report.spooled,
                        "remaining_spooled": report.remaining_spooled,
                        "skipped": report.skipped,
                        "breaker_open": report.breaker_open,
                        "block_reason": report.block_reason,
                        "error": report.error,
                    }))
                    .unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                println!(
                    "telemetry flush: sent={} remaining_spooled={} skipped={} breaker_open={}",
                    report.sent, report.remaining_spooled, report.skipped, report.breaker_open
                );
                if let Some(reason) = &report.block_reason {
                    println!("reason: {reason}");
                }
                if let Some(err) = &report.error {
                    eprintln!("error: {err}");
                }
            }
            if report.error.is_some() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(err) => emit_error(json, err.code(), &err.to_string(), ExitCode::from(1)),
    }
}

fn run_reset_install_id(client: &TelemetryClient, json: bool) -> ExitCode {
    match client.reset_install_id() {
        Ok(settings) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": "ok",
                        "install_id": settings.install_id,
                        "run_mode": settings.run_mode.as_str(),
                    }))
                    .unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                println!("install_id rotated: {}", settings.install_id);
            }
            ExitCode::SUCCESS
        }
        Err(err) => emit_error(json, err.code(), &err.to_string(), ExitCode::from(2)),
    }
}

fn run_preview(client: &TelemetryClient, rollup_file: Option<&Path>, json: bool) -> ExitCode {
    let (acc, env_info) = match rollup_file {
        Some(path) => match load_accumulator_from_file(path, false) {
            Ok(res) => res,
            Err(msg) => return emit_error(json, "E400_INVALID_ARGUMENT", &msg, ExitCode::from(2)),
        },
        None => {
            let env_info = detect_env_info();
            let acc = build_sample_rollup(env_info.clone());
            (acc, env_info)
        }
    };
    match client.preview_sample(&acc, env!("CARGO_PKG_VERSION"), env_info) {
        Ok(preview) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&preview).unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&preview.usage_summary)
                        .unwrap_or_else(|_| "{}".to_owned())
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => emit_error(
            json,
            err.code(),
            &sanitize_message(&err.to_string()),
            ExitCode::from(1),
        ),
    }
}

fn run_submit_rollup(client: &TelemetryClient, rollup_path: &Path, json: bool) -> ExitCode {
    let (acc, _env_info) = match load_accumulator_from_file(rollup_path, true) {
        Ok(res) => res,
        Err(msg) => return emit_error(json, "E400_INVALID_ARGUMENT", &msg, ExitCode::from(2)),
    };
    match client.submit_rollup(&acc, env!("CARGO_PKG_VERSION")) {
        Ok(report) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": if report.error.is_some() { "error" } else { "ok" },
                        "sent": report.sent,
                        "spooled": report.spooled,
                        "remaining_spooled": report.remaining_spooled,
                        "skipped": report.skipped,
                        "breaker_open": report.breaker_open,
                        "usage_summary_updated": report.usage_summary_updated,
                        "block_reason": report.block_reason,
                        "error": report.error,
                        "compiled": cfg!(feature = "telemetry"),
                    }))
                    .unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                println!(
                    "telemetry submit-rollup: compiled={} sent={} spooled={} remaining={} skipped={} breaker_open={}",
                    cfg!(feature = "telemetry"),
                    report.sent,
                    report.spooled,
                    report.remaining_spooled,
                    report.skipped,
                    report.breaker_open
                );
            }
            if report.error.is_some() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(err) => emit_error(
            json,
            err.code(),
            &sanitize_message(&err.to_string()),
            ExitCode::from(1),
        ),
    }
}

fn run_submit_sample(client: &TelemetryClient, json: bool) -> ExitCode {
    #[cfg(not(feature = "telemetry"))]
    {
        let _ = client;
        emit_error(
            json,
            "E_FEATURE_DISABLED",
            "telemetry feature is disabled at compile time",
            ExitCode::from(1),
        )
    }

    #[cfg(feature = "telemetry")]
    {
        let env_info = detect_env_info();
        let acc = build_sample_rollup(env_info);
        match client.submit_rollup(&acc, env!("CARGO_PKG_VERSION")) {
            Ok(report) => {
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "status": if report.error.is_some() { "error" } else { "ok" },
                            "sent": report.sent,
                            "spooled": report.spooled,
                            "remaining_spooled": report.remaining_spooled,
                            "skipped": report.skipped,
                            "breaker_open": report.breaker_open,
                            "usage_summary_updated": report.usage_summary_updated,
                            "block_reason": report.block_reason,
                            "error": report.error,
                        }))
                        .unwrap_or_else(|_| "{}".to_owned())
                    );
                } else {
                    println!(
                        "telemetry submit-sample: sent={} spooled={} remaining={} skipped={} breaker_open={}",
                        report.sent,
                        report.spooled,
                        report.remaining_spooled,
                        report.skipped,
                        report.breaker_open
                    );
                }
                if report.error.is_some() {
                    ExitCode::from(1)
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(err) => emit_error(json, err.code(), &err.to_string(), ExitCode::from(1)),
        }
    }
}

fn emit_error(json: bool, code: &str, message: &str, exit_code: ExitCode) -> ExitCode {
    if json {
        println!(
            "{}",
            serde_json::json!({
                "status": "error",
                "code": code,
                "message": message,
            })
        );
    }
    eprintln!("error: {code}: {message}");
    exit_code
}
