//! `cad-cli doctor`: hardware, OCCT, GPU, privacy gate, and decoupled diagnostic ZIP bundle.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use cad_gpu_compute::GpuComputeBackend;
use cad_kernel_occt::brep_kernel::diagnose_occt_runtime;
use cad_kernel_occt::default_brep_kernel;
use cad_observe::sanitize_message;
use cad_telemetry::{
    DiagnosticBundleBuilder, GpuProbe, OcctProbe, PrivacyEnv, PrivacyGate, TelemetryPaths,
    TelemetrySettingsStore, build_hardware_occt_report,
};
use clap::Args;
use serde::Serialize;

#[derive(Args)]
pub(crate) struct DoctorArgs {
    /// Export a decoupled diagnostic ZIP bundle (sanitized logs, crash summaries, hardware/OCCT report)
    #[arg(long, value_name = "OUT_ZIP", num_args = 0..=1, default_missing_value = "")]
    bundle: Option<PathBuf>,
    /// Output `.zip` path when `--bundle` is passed without a path
    #[arg(long, value_name = "PATH")]
    out: Option<PathBuf>,
    /// Override the runtime log directory (defaults to AICAD_LOG_DIR / per-user log dir)
    #[arg(long, value_name = "DIR")]
    log_dir: Option<PathBuf>,
    /// Override the telemetry settings directory (used only to read privacy gate status)
    #[arg(long, value_name = "DIR")]
    telemetry_dir: Option<PathBuf>,
    /// Emit machine-readable JSON
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct DoctorJsonOutput {
    status: &'static str,
    bundle_written: bool,
    bundle_path: Option<String>,
    file_count: usize,
    total_bytes: u64,
    files: Vec<String>,
    report: cad_telemetry::HardwareOcctReport,
}

pub(crate) fn run(args: DoctorArgs) -> ExitCode {
    let bundle_target = match resolve_bundle_target(args.bundle.as_deref(), args.out.as_deref()) {
        Ok(target) => target,
        Err(msg) => return emit_error(args.json, "E400_INVALID_ARGUMENT", &msg, ExitCode::from(2)),
    };

    let paths = TelemetryPaths::resolve(args.telemetry_dir.as_deref(), args.log_dir.as_deref());
    let settings = TelemetrySettingsStore::load_or_default(&paths.settings_path).unwrap_or_default();
    let effective = PrivacyGate::evaluate(&settings, &PrivacyEnv::from_env());

    let kernel = default_brep_kernel();
    let meta = kernel.metadata();
    let occt_diag = diagnose_occt_runtime();
    let occt_probe = OcctProbe {
        available: occt_diag.authoritative_ready,
        libraries_loaded: occt_diag.libraries_loaded,
        backend_name: kernel.backend_name().to_owned(),
        version: meta.version,
        missing_libraries: occt_diag.missing_libraries,
        summary: sanitize_message(&occt_diag.summary),
        fix_hints: occt_diag
            .fix_hints
            .into_iter()
            .map(|h| sanitize_message(&h))
            .collect(),
    };

    let gpu = GpuComputeBackend::shared_auto();
    let gpu_probe = GpuProbe {
        gpu_available: gpu.is_gpu(),
        gpu_backend: if gpu.is_gpu() { "webgpu" } else { "cpu" }.to_owned(),
        wgpu_compute_compiled: cfg!(feature = "wgpu-compute"),
        wgpu_renderer_compiled: cfg!(feature = "wgpu-renderer"),
    };

    let report = build_hardware_occt_report(
        &paths.log_dir,
        occt_probe,
        gpu_probe,
        cfg!(feature = "occt-ffi"),
        cfg!(feature = "telemetry"),
        &effective,
    );

    if let Some(out_zip) = bundle_target {
        cad_observe::sink::flush();
        let builder = DiagnosticBundleBuilder::new(&paths.log_dir, &report, env!("CARGO_PKG_VERSION"));
        match builder.write_zip(&out_zip) {
            Ok(result) => {
                let output = DoctorJsonOutput {
                    status: "ok",
                    bundle_written: true,
                    bundle_path: Some(result.output_path.clone()),
                    file_count: result.file_count,
                    total_bytes: result.total_bytes,
                    files: result.files.clone(),
                    report,
                };
                print_output(&output, args.json);
                ExitCode::SUCCESS
            }
            Err(err) => {
                let msg = sanitize_message(&format!("failed to write diagnostic bundle: {err}"));
                tracing::error!(
                    code = cad_observe::codes::R016_IO_ERROR,
                    error_type = "DiagnosticBundleIoError",
                    "{msg}"
                );
                emit_error(args.json, err.code(), &msg, ExitCode::from(2))
            }
        }
    } else {
        let builder = DiagnosticBundleBuilder::new(&paths.log_dir, &report, env!("CARGO_PKG_VERSION"));
        let preview = builder.preview().ok();
        let files: Vec<String> = preview
            .as_ref()
            .map(|m| m.files.iter().map(|f| f.archive_path.clone()).collect())
            .unwrap_or_default();
        let total_bytes = preview.as_ref().map(|m| m.total_source_bytes).unwrap_or(0);
        let output = DoctorJsonOutput {
            status: "ok",
            bundle_written: false,
            bundle_path: None,
            file_count: files.len(),
            total_bytes,
            files,
            report,
        };
        print_output(&output, args.json);
        ExitCode::SUCCESS
    }
}

fn resolve_bundle_target(
    bundle: Option<&Path>,
    out: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    match (bundle, out) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err("--out requires --bundle".to_owned()),
        (Some(p), Some(o)) if !p.as_os_str().is_empty() && p != o => {
            Err("pass either --bundle <OUT_ZIP> or --bundle --out <OUT_ZIP>, not two different paths".to_owned())
        }
        (Some(p), Some(o)) if p.as_os_str().is_empty() => Ok(Some(o.to_path_buf())),
        (Some(p), _) if p.as_os_str().is_empty() => Ok(Some(default_bundle_zip_path())),
        (Some(p), _) => Ok(Some(p.to_path_buf())),
    }
}

fn default_bundle_zip_path() -> PathBuf {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    PathBuf::from(format!("cad-diagnostic-bundle-{millis}.zip"))
}

fn print_output(output: &DoctorJsonOutput, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(output).unwrap_or_else(|_| "{}".to_owned())
        );
        return;
    }
    println!("os/arch: {}/{} (cores={})", output.report.os, output.report.arch, output.report.cpu_cores);
    println!(
        "occt: {} (available={}, libraries_loaded={}, occt_ffi_compiled={})",
        output.report.occt.backend_name,
        output.report.occt.available,
        output.report.occt.libraries_loaded,
        output.report.occt_ffi_compiled
    );
    println!(
        "gpu: {} (available={}, wgpu_compute={}, wgpu_renderer={})",
        output.report.gpu.gpu_backend,
        output.report.gpu.gpu_available,
        output.report.gpu.wgpu_compute_compiled,
        output.report.gpu.wgpu_renderer_compiled
    );
    println!(
        "privacy gate: mode={} network_allowed={} updater_allowed={} spool_allowed={}",
        output.report.privacy_gate.run_mode.as_str(),
        output.report.privacy_gate.network_allowed,
        output.report.privacy_gate.updater_allowed,
        output.report.privacy_gate.spool_allowed
    );
    println!(
        "logs: {} (jsonl={}, crashes={})",
        output.report.log_dir, output.report.log_file_count, output.report.crash_file_count
    );
    if let Some(bundle) = &output.bundle_path {
        println!(
            "diagnostic bundle: {bundle} ({} files, {} bytes)",
            output.file_count, output.total_bytes
        );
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
