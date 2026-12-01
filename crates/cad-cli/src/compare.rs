use super::{SourceArgs, evaluate_source_unified, exit_code, file_parent, read_source};
use cad_decompiler::{
    AlignmentMode, ComparisonVerdict, SolidComparisonOptions, SolidComparisonReport,
    compare_solids,
};
use cad_evaluator::{
    FsAssetResolver, ImportFormat, ImportOptions, evaluate_import_with_kernel,
    evaluate_source_with_kernel,
};
use cad_hir::{Diagnostic, Severity};
use cad_kcl_bridge::EvalEngineMode;
use cad_kernel_occt::{GeometryKernel, KernelError, SolidShape, SymmetricDifference};
use cad_observe::sanitize_message;
use cad_syntax::Span;
use clap::{Args, ValueEnum};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const THRESHOLD_RELATIVE_ERROR: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum CompareMode {
    Exact,
    Similarity,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum CompareAlign {
    InPlace,
    Rigid,
    Scale,
}

#[derive(Args)]
pub(crate) struct CompareArgs {
    #[command(flatten)]
    source: SourceArgs,
    /// Reference model (.step/.stp in legacy exact mode; .kcl/.aicad/.step/.stp/.brep/.iges/.igs/.stl/.3mf/.obj/.gltf/.glb in similarity/full modes)
    reference_step: String,
    /// Comparison mode (defaults to legacy exact for .kcl -> .step without similarity flags; otherwise full)
    #[arg(long, value_enum)]
    mode: Option<CompareMode>,
    /// Pose alignment strategy before surface deviation & volumetric comparison
    #[arg(long, value_enum)]
    align: Option<CompareAlign>,
    /// Geometric surface deviation tolerance in mm (default: 0.05)
    #[arg(long, default_value_t = 0.05)]
    tolerance_mm: f64,
    /// Enable scale-invariant similarity scoring and alignment
    #[arg(long)]
    scale_invariant: bool,
    /// Minimum overall similarity score in [0, 1] required to pass when not using --require-equivalent
    #[arg(long)]
    min_similarity: Option<f64>,
    /// Require ComparisonVerdict::EQUIVALENT to pass (exit 0)
    #[arg(long)]
    require_equivalent: bool,
    /// Emit a machine-readable report; exit nonzero on mismatch or error
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct Metrics {
    method: &'static str,
    candidate_only_mm3: f64,
    reference_only_mm3: f64,
    reference_volume_mm3: f64,
    symmetric_difference_mm3: f64,
    relative_error: f64,
    threshold_relative_error: f64,
    threshold_operator: &'static str,
    passed: bool,
}

impl From<SymmetricDifference> for Metrics {
    fn from(value: SymmetricDifference) -> Self {
        Self {
            method: "occt_brep_symmetric_difference",
            candidate_only_mm3: value.candidate_only_mm3,
            reference_only_mm3: value.reference_only_mm3,
            reference_volume_mm3: value.reference_volume_mm3,
            symmetric_difference_mm3: value.symmetric_difference_mm3,
            relative_error: value.relative_error,
            threshold_relative_error: THRESHOLD_RELATIVE_ERROR,
            threshold_operator: "<",
            passed: value.relative_error < THRESHOLD_RELATIVE_ERROR,
        }
    }
}

#[derive(Serialize)]
struct Report<'a> {
    status: &'static str,
    file: &'a str,
    reference_step: &'a str,
    diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metrics: Option<Metrics>,
}

#[derive(Serialize)]
struct SimilarityReportCli<'a> {
    status: &'static str,
    mode: &'static str,
    file: &'a str,
    reference: &'a str,
    diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comparison: Option<SolidComparisonReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exact_metrics: Option<Metrics>,
}

fn diagnostic(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message: sanitize_message(&message.into()),
        span: Span::default(),
        severity: Severity::Error,
    }
}

fn kernel_diagnostic(error: KernelError) -> Diagnostic {
    let code = match error {
        KernelError::BackendUnavailable => "E504_UNSUPPORTED_IMPORT_FORMAT",
        KernelError::OpenShell => "E505_IMPORT_NON_MANIFOLD_OR_OPEN",
        KernelError::UnsupportedMixedBoolean => "E507_UNSUPPORTED_MIXED_BOOLEAN",
        KernelError::OperationFailed(_) => "E207_INVALID_FEATURE",
    };
    diagnostic(code, format!("Cannot compare exact solids: {error}"))
}

fn is_kcl_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("kcl"))
}

fn should_run_legacy_exact(args: &CompareArgs) -> bool {
    if args.mode == Some(CompareMode::Exact) {
        return true;
    }
    args.mode.is_none()
        && args.align.is_none()
        && !args.scale_invariant
        && args.min_similarity.is_none()
        && !args.require_equivalent
        && is_kcl_path(&args.source.file)
}

pub(crate) fn run(args: CompareArgs, kernel: &dyn GeometryKernel) -> ExitCode {
    if should_run_legacy_exact(&args) {
        return run_legacy_exact(args, kernel);
    }
    run_similarity_compare(args, kernel)
}

fn run_legacy_exact(args: CompareArgs, kernel: &dyn GeometryKernel) -> ExitCode {
    let file = args.source.file.to_string_lossy();
    let mut report = Report {
        status: "error",
        file: &file,
        reference_step: &args.reference_step,
        diagnostics: Vec::new(),
        metrics: None,
    };
    let comparison = (|| {
        let (src, resolver) =
            read_source(&args.source).map_err(|message| diagnostic("E001_IO_ERROR", message))?;
        let evaluated = evaluate_source_with_kernel(&src, &resolver, kernel);
        report.diagnostics = evaluated.diagnostics;
        if !evaluated.status_ok {
            return Ok(None);
        }
        if evaluated.is_assembly {
            return Err(diagnostic(
                "E207_INVALID_FEATURE",
                "Exact comparison requires one closed solid, not an assembly",
            ));
        }
        if ImportFormat::from_path(&args.reference_step) != Some(ImportFormat::Step) {
            return Err(diagnostic(
                "E504_UNSUPPORTED_IMPORT_FORMAT",
                "Reference must have a .step or .stp extension",
            ));
        }
        let reference = evaluate_import_with_kernel(
            &resolver,
            &args.reference_step,
            &ImportOptions::default(),
            Span::default(),
            kernel,
        )?;
        kernel
            .measure_symmetric_difference(&evaluated.solid, &reference.solid)
            .map(|result| Some(Metrics::from(result)))
            .map_err(kernel_diagnostic)
    })();
    match comparison {
        Ok(Some(metrics)) => {
            report.status = if metrics.passed { "ok" } else { "mismatch" };
            report.metrics = Some(metrics);
        }
        Ok(None) => {}
        Err(error) => report.diagnostics.push(error),
    }

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        for diagnostic in &report.diagnostics {
            eprintln!("{}: {}", diagnostic.code, diagnostic.message);
        }
        if let Some(metrics) = report.metrics {
            println!(
                "{}: relative symmetric difference {:.9}% (required < {:.3}%)",
                report.status,
                metrics.relative_error * 100.0,
                metrics.threshold_relative_error * 100.0,
            );
        }
    }
    if let Some(io) = report.diagnostics.iter().find(|d| d.code == "E001_IO_ERROR") {
        eprintln!("error: {}", io.message);
        tracing::error!(
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = "IoError",
            "{}",
            io.message
        );
        return ExitCode::from(2);
    }
    exit_code(report.status == "ok")
}

fn resolve_reference_path(args: &CompareArgs) -> PathBuf {
    let raw = PathBuf::from(&args.reference_step);
    if raw.is_absolute() || raw.exists() {
        return raw;
    }
    if let Some(ws) = &args.source.workspace_root {
        let joined = ws.join(&raw);
        if joined.exists() {
            return joined;
        }
    }
    if let Some(parent) = args.source.file.parent() {
        let joined = parent.join(&raw);
        if joined.exists() {
            return joined;
        }
    }
    raw
}

fn load_solid_from_path(
    path: &Path,
    workspace_root: Option<&Path>,
    kernel: &dyn GeometryKernel,
) -> Result<SolidShape, Vec<Diagnostic>> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if ext == "kcl" {
        let source_args = SourceArgs {
            file: path.to_path_buf(),
            workspace_root: workspace_root.map(Path::to_path_buf),
        };
        let (src, resolver) =
            read_source(&source_args).map_err(|msg| vec![diagnostic("E001_IO_ERROR", msg)])?;
        let ws_root = workspace_root.unwrap_or_else(|| file_parent(path));
        let unified =
            evaluate_source_unified(&src, &resolver, Some(ws_root), kernel, EvalEngineMode::Auto);
        if !unified.output.status_ok {
            let diags = if unified.output.diagnostics.is_empty() {
                vec![diagnostic(
                    "E207_INVALID_FEATURE",
                    "failed to evaluate .kcl input",
                )]
            } else {
                unified.output.diagnostics
            };
            return Err(diags);
        }
        if unified.output.is_assembly {
            return Err(vec![diagnostic(
                "E207_INVALID_FEATURE",
                "solid comparison requires a single closed solid, not an assembly",
            )]);
        }
        return Ok(unified.output.solid);
    }

    if ext == "aicad" {
        if !path.is_file() {
            return Err(vec![diagnostic(
                "E001_IO_ERROR",
                format!("project file `{}` does not exist", path.display()),
            )]);
        }
        let (ws, rel) = if let Some(root) = workspace_root {
            (root, path)
        } else {
            let name = path.file_name().ok_or_else(|| {
                vec![diagnostic("E502_UNSAFE_ASSET_PATH", "expected a project filename")]
            })?;
            (file_parent(path), Path::new(name))
        };
        let mut session = crate::runtime_host::open_existing(ws, rel)
            .map_err(|err| vec![diagnostic(&err.code, err.message)])?;
        if let Some((_, solid)) = session.terminal_solids().into_iter().next() {
            return Ok(solid.clone());
        }
        let branch = session.context().active_branch.clone();
        let branch_solids = session
            .evaluate_branch_terminal_solids(&branch)
            .map_err(|err| vec![diagnostic("E207_INVALID_FEATURE", err.to_string())])?;
        return branch_solids
            .into_iter()
            .next()
            .map(|(_, s)| s)
            .ok_or_else(|| {
                vec![diagnostic(
                    "E207_INVALID_FEATURE",
                    "project has no evaluated terminal solid",
                )]
            });
    }

    let supported_import = matches!(
        ext.as_str(),
        "step" | "stp" | "brep" | "iges" | "igs" | "stl" | "3mf" | "obj" | "gltf" | "glb"
    );
    if !supported_import {
        return Err(vec![diagnostic(
            "E504_UNSUPPORTED_IMPORT_FORMAT",
            format!("unsupported compare input extension `.{ext}`"),
        )]);
    }

    let (root, rel_path) = if let Some(root) = workspace_root {
        (root, path.as_os_str())
    } else {
        let name = path
            .file_name()
            .ok_or_else(|| vec![diagnostic("E502_UNSAFE_ASSET_PATH", "expected an asset filename")])?;
        (file_parent(path), name)
    };
    let check_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(rel_path)
    };
    if !check_path.is_file() && !path.is_file() {
        return Err(vec![diagnostic(
            "E001_IO_ERROR",
            format!("input file `{}` does not exist", path.display()),
        )]);
    }
    let rel_str = rel_path
        .to_str()
        .ok_or_else(|| vec![diagnostic("E502_UNSAFE_ASSET_PATH", "expected a UTF-8 asset path")])?;
    let resolver = FsAssetResolver::new(root.to_path_buf()).map_err(|e| {
        vec![diagnostic(
            e.code(),
            format!("cannot open workspace root `{}`: {e}", root.display()),
        )]
    })?;
    let options = ImportOptions {
        allow_open_shell: true,
        ..Default::default()
    };
    let imported = evaluate_import_with_kernel(&resolver, rel_str, &options, Span::default(), kernel)
        .map_err(|d| vec![d])?;
    Ok(imported.solid)
}

fn run_similarity_compare(args: CompareArgs, kernel: &dyn GeometryKernel) -> ExitCode {
    let file = args.source.file.to_string_lossy();
    let mode_label = match args.mode {
        Some(CompareMode::Similarity) => "similarity",
        _ => "full",
    };
    let mut out = SimilarityReportCli {
        status: "error",
        mode: mode_label,
        file: &file,
        reference: &args.reference_step,
        diagnostics: Vec::new(),
        comparison: None,
        exact_metrics: None,
    };

    if !args.tolerance_mm.is_finite() || args.tolerance_mm <= 0.0 {
        out.diagnostics.push(diagnostic(
            "E400_INVALID_ARGUMENT",
            "--tolerance-mm must be finite and positive",
        ));
        return finish_similarity(&args, &out);
    }
    if let Some(min_sim) = args.min_similarity
        && (!min_sim.is_finite() || !(0.0..=1.0).contains(&min_sim))
    {
        out.diagnostics.push(diagnostic(
            "E400_INVALID_ARGUMENT",
            "--min-similarity must be finite and within [0.0, 1.0]",
        ));
        return finish_similarity(&args, &out);
    }

    let ws = args.source.workspace_root.as_deref();
    let cand = match load_solid_from_path(&args.source.file, ws, kernel) {
        Ok(solid) => solid,
        Err(diags) => {
            out.diagnostics = diags;
            return finish_similarity(&args, &out);
        }
    };
    let ref_path = resolve_reference_path(&args);
    let reference = match load_solid_from_path(&ref_path, ws, kernel) {
        Ok(solid) => solid,
        Err(diags) => {
            out.diagnostics = diags;
            return finish_similarity(&args, &out);
        }
    };

    let scale_invariant = args.scale_invariant || args.align == Some(CompareAlign::Scale);
    let alignment = match args.align {
        Some(CompareAlign::InPlace) => AlignmentMode::InPlace,
        Some(CompareAlign::Rigid) => AlignmentMode::AutoRigid,
        Some(CompareAlign::Scale) => AlignmentMode::AutoSimilarity,
        None if scale_invariant => AlignmentMode::AutoSimilarity,
        None => AlignmentMode::AutoRigid,
    };

    let opts = SolidComparisonOptions {
        alignment,
        tolerance_mm: args.tolerance_mm,
        scale_invariant,
        include_sample_cloud: false,
        ..Default::default()
    };
    let report = compare_solids(&cand, &reference, Some(kernel), &opts);

    if args.mode != Some(CompareMode::Similarity)
        && alignment == AlignmentMode::InPlace
        && let Ok(sym) = kernel.measure_symmetric_difference(&cand, &reference)
    {
        out.exact_metrics = Some(Metrics::from(sym));
    }

    let passed = if args.require_equivalent {
        report.verdict == ComparisonVerdict::Equivalent
    } else if let Some(min_sim) = args.min_similarity {
        report.overall_similarity >= min_sim
    } else {
        matches!(
            report.verdict,
            ComparisonVerdict::Equivalent | ComparisonVerdict::Similar
        )
    };
    out.status = if passed { "ok" } else { "mismatch" };
    out.comparison = Some(report);

    finish_similarity(&args, &out)
}

fn finish_similarity(args: &CompareArgs, out: &SimilarityReportCli<'_>) -> ExitCode {
    if args.json {
        println!("{}", serde_json::to_string_pretty(out).unwrap());
    } else {
        for diagnostic in &out.diagnostics {
            eprintln!("{}: {}", diagnostic.code, diagnostic.message);
        }
        if let Some(cmp) = &out.comparison {
            println!(
                "{}: verdict={:?} overall_similarity={:.4} hausdorff={:.4}mm rms={:.4}mm",
                out.status,
                cmp.verdict,
                cmp.overall_similarity,
                cmp.surface_deviation.hausdorff_mm,
                cmp.surface_deviation.rms_mm,
            );
        }
    }
    if let Some(io) = out.diagnostics.iter().find(|d| d.code == "E001_IO_ERROR") {
        eprintln!("error: {}", io.message);
        tracing::error!(
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = "IoError",
            "{}",
            io.message
        );
        return ExitCode::from(2);
    }
    exit_code(out.status == "ok")
}
