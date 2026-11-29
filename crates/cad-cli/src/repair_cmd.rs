use cad_evaluator::{FsAssetResolver, ImportOptions, evaluate_import_with_kernel};
use cad_hir::{Diagnostic, Severity};
use cad_kernel_occt::{
    BBox3, GeometryKernel, NativeSolidKind, NativeSolidSummary, OcctRepairOptions,
    OcctRepairReport, SplitStepArtifact, emit_occt_progress, export_native_step_to_path,
    filter_watertight_native_solids, inspect_native_solids, repair_native_solids,
    split_native_solids_to_steps,
};
use cad_syntax::Span;
use clap::Args;
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::inspect::{
    FaceTypeSummary, SolidTopologySummary, summarize_faces, summarize_faces_from_solids,
    summarize_solids,
};
use crate::split_cmd::{
    AicadSaveFormat, AicadSaveSummary, AicadStepEntry, ExpectedStepMetrics, StepExportAnalysis,
    analyze_exported_step_file, save_step_files_to_aicad,
};

#[derive(Args)]
pub(crate) struct RepairArgs {
    asset_path: PathBuf,
    /// Restrict asset lookup to this workspace directory
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
    /// Primary sewing tolerance in millimeters
    #[arg(long, value_name = "MM", default_value_t = 0.01)]
    sewing_tol: f64,
    /// Maximum sewing and boundary matching tolerance in millimeters
    #[arg(long, value_name = "MM", default_value_t = 0.05)]
    max_tol: f64,
    /// Disable non-manifold shared-face splitting between touching bodies
    #[arg(long)]
    no_split_shared_faces: bool,
    /// Disable missing-face recovery and cap synthesis on open shells
    #[arg(long)]
    no_fill_missing_faces: bool,
    /// Disable swept-to-elementary canonical analytic surface upgrade
    #[arg(long)]
    no_convert_canonical: bool,
    /// Merge coplanar / same-domain adjacent faces after solid repair
    #[arg(long)]
    unify_same_domain: bool,
    /// Drop remaining unrepairable open shells / free faces after repair and keep only closed watertight solids
    #[arg(long)]
    watertight_only: bool,
    /// Linear tessellation deflection in millimeters (defaults to 0.05; 0.25 for files > 64 MiB)
    #[arg(long, value_name = "MM")]
    deflection: Option<f64>,
    /// Write repaired exact B-Rep geometry to an AP242 STEP file
    #[arg(long, value_name = "PATH")]
    out_step: Option<PathBuf>,
    /// Re-import --out-step and verify AP242 schema, entities, watertightness, solid count, volume, and bbox
    #[arg(long, requires = "out_step")]
    verify_roundtrip: bool,
    /// Also split repaired bodies into standalone world-placed AP242 `.stp` files in this directory
    #[arg(long, value_name = "DIR")]
    out_split_dir: Option<PathBuf>,
    /// Include open shells and free-face groups when --out-split-dir is specified
    #[arg(long, requires = "out_split_dir")]
    split_include_open: bool,
    /// Cap the number of split `.stp` bodies exported to --out-split-dir
    #[arg(long, value_name = "N", requires = "out_split_dir")]
    split_max: Option<usize>,
    /// Save the repaired STEP into a native `.aicad` project container (requires --out-step)
    #[arg(long, value_name = "PATH", requires = "out_step")]
    out_aicad: Option<PathBuf>,
    /// Storage format for --out-aicad (`sqlite`, `directory`, or `sharded-dir`)
    #[arg(long, value_enum, default_value_t = AicadSaveFormat::Sqlite)]
    aicad_format: AicadSaveFormat,
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct StageSnapshot {
    watertight: bool,
    volume_mm3: f64,
    bbox_mm: BBox3,
    component_count: usize,
    face_summary: FaceTypeSummary,
    solid_summary: SolidTopologySummary,
}

#[derive(Serialize)]
struct RepairJsonOutput<'a> {
    status: &'static str,
    file: &'a str,
    format: &'a str,
    sha256: &'a str,
    unit_detected: &'a str,
    before: StageSnapshot,
    after: StageSnapshot,
    repair_report: OcctRepairReport,
    solids_after: Vec<NativeSolidSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    out_step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    roundtrip: Option<StepExportAnalysis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    split_bodies: Option<Vec<SplitStepArtifact>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    aicad_project: Option<AicadSaveSummary>,
}

fn diag_error(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity: Severity::Error,
        message: message.into(),
        span: Span::default(),
    }
}

pub(crate) fn run(args: RepairArgs, kernel: &dyn GeometryKernel) -> ExitCode {
    let file = args.asset_path.to_string_lossy();
    let result = (|| -> Result<u8, Diagnostic> {
        if !args.sewing_tol.is_finite()
            || args.sewing_tol <= 0.0
            || !args.max_tol.is_finite()
            || args.max_tol <= 0.0
        {
            return Err(diag_error(
                "E207_INVALID_FEATURE",
                "repair tolerances must be finite and positive",
            ));
        }

        let (root, path) = if let Some(root) = args.workspace_root.as_deref() {
            (root, args.asset_path.as_os_str())
        } else {
            let name = args
                .asset_path
                .file_name()
                .ok_or_else(|| diag_error("E502_UNSAFE_ASSET_PATH", "expected an asset filename"))?;
            (super::file_parent(&args.asset_path), name)
        };
        let path = path
            .to_str()
            .ok_or_else(|| diag_error("E502_UNSAFE_ASSET_PATH", "expected a UTF-8 asset path"))?;
        let resolver = FsAssetResolver::new(root.to_path_buf()).map_err(|e| {
            diag_error(
                e.code(),
                format!("cannot open asset directory `{}`: {e}", root.display()),
            )
        })?;

        let default_deflection = match std::fs::metadata(root.join(path)).ok().map(|m| m.len()) {
            Some(len) if len > 256 * 1024 * 1024 => 1.0,
            Some(len) if len > 64 * 1024 * 1024 => 0.5,
            _ => 0.05,
        };
        let import_options = ImportOptions {
            deflection_mm: args.deflection.unwrap_or(default_deflection),
            allow_open_shell: true,
            heal: false,
            skip_tessellation: true,
            ..Default::default()
        };
        let import =
            evaluate_import_with_kernel(&resolver, path, &import_options, Span::default(), kernel)?;
        if !matches!(
            import.format,
            cad_evaluator::ImportFormat::Step
                | cad_evaluator::ImportFormat::Iges
                | cad_evaluator::ImportFormat::Brep
        ) {
            return Err(diag_error(
                "E504_UNSUPPORTED_IMPORT_FORMAT",
                format!(
                    "solid repair only supports exact B-Rep formats (STEP, IGES, BREP); got {}",
                    import.format.as_str()
                ),
            ));
        }

        let before_solids = inspect_native_solids(&import.solid).map_err(|e| {
            diag_error(
                "E504_UNSUPPORTED_IMPORT_FORMAT",
                format!("solid recognition failed: {e}"),
            )
        })?;
        let before_snapshot = StageSnapshot {
            watertight: import.check_report.watertight,
            volume_mm3: import.check_report.volume_mm3.max(0.0),
            bbox_mm: import.check_report.bbox_mm,
            component_count: import.component_count,
            face_summary: if import.solid.faces.is_empty() && !before_solids.is_empty() {
                summarize_faces_from_solids(&before_solids)
            } else {
                summarize_faces(&import.solid.faces)
            },
            solid_summary: summarize_solids(&before_solids),
        };

        let repair_opts = OcctRepairOptions {
            sewing_tol_mm: args.sewing_tol,
            max_tol_mm: args.max_tol.max(args.sewing_tol),
            split_shared_faces: i32::from(!args.no_split_shared_faces),
            fill_missing_faces: i32::from(!args.no_fill_missing_faces),
            convert_canonical: i32::from(!args.no_convert_canonical),
            unify_same_domain: i32::from(args.unify_same_domain),
        };
        let (mut repaired, mut report) =
            repair_native_solids(&import.solid, &repair_opts, Span::default())
                .map_err(|e| diag_error("E505_IMPORT_NON_MANIFOLD_OR_OPEN", e.to_string()))?;
        if args.watertight_only && !report.repaired_watertight {
            emit_occt_progress("filter_watertight", "", -1.0, 0, 0);
            repaired = filter_watertight_native_solids(&repaired, Span::default())
                .map_err(|e| diag_error("E505_IMPORT_NON_MANIFOLD_OR_OPEN", e.to_string()))?;
            emit_occt_progress("filter_watertight", "done", 1.0, 0, 0);
        }
        let after_check = kernel.check_solid(&repaired);
        let after_solids = inspect_native_solids(&repaired).map_err(|e| {
            diag_error(
                "E505_IMPORT_NON_MANIFOLD_OR_OPEN",
                format!("post-repair solid recognition failed: {e}"),
            )
        })?;
        if args.watertight_only {
            let filtered_summary = summarize_solids(&after_solids);
            report.solids_after = filtered_summary.closed_solids;
            report.open_shells_after = filtered_summary.open_shells;
            report.free_faces_after = filtered_summary.free_face_groups;
            report.free_edges_after = filtered_summary.total_free_edges;
            report.non_manifold_edges_after = filtered_summary.total_non_manifold_edges;
            report.repaired_watertight = after_check.watertight;
        }
        let after_solid_vol_sum: f64 = after_solids
            .iter()
            .filter(|s| matches!(s.kind, NativeSolidKind::ClosedSolid))
            .map(|s| s.volume_mm3.max(0.0))
            .sum();
        let after_volume_mm3 = if after_check.volume_mm3 > 0.0 {
            after_check.volume_mm3
        } else {
            after_solid_vol_sum
        };
        let after_snapshot = StageSnapshot {
            watertight: after_check.watertight,
            volume_mm3: after_volume_mm3,
            bbox_mm: after_check.bbox_mm,
            component_count: repaired.components.len().max(1),
            face_summary: if repaired.faces.is_empty() && !after_solids.is_empty() {
                summarize_faces_from_solids(&after_solids)
            } else {
                summarize_faces(&repaired.faces)
            },
            solid_summary: summarize_solids(&after_solids),
        };

        let out_step_str = if let Some(out_path) = args.out_step.as_deref() {
            if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent).map_err(|e| {
                    diag_error(
                        "E001_IO_ERROR",
                        format!("cannot create output directory `{}`: {e}", parent.display()),
                    )
                })?;
            }
            export_native_step_to_path(&repaired, out_path).map_err(|e| {
                diag_error(
                    "E001_IO_ERROR",
                    format!("failed to export repaired STEP `{}`: {e}", out_path.display()),
                )
            })?;
            Some(out_path.to_string_lossy().into_owned())
        } else {
            None
        };

        let roundtrip = if args.verify_roundtrip {
            let out_path = args.out_step.as_deref().expect("clap requires --out-step");
            emit_occt_progress(
                "verify_roundtrip",
                &out_path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                -1.0,
                0,
                0,
            );
            let expected = ExpectedStepMetrics {
                watertight: after_snapshot.watertight,
                closed_solids: after_snapshot.solid_summary.closed_solids,
                volume_mm3: after_snapshot.volume_mm3,
                bbox_mm: after_snapshot.bbox_mm,
                face_count: after_snapshot.face_summary.total,
            };
            let rt = analyze_exported_step_file(
                out_path,
                Some(&expected),
                args.deflection.unwrap_or(default_deflection),
                kernel,
            )?;
            emit_occt_progress("verify_roundtrip", rt.verdict, 1.0, 0, 0);
            Some(rt)
        } else {
            None
        };

        let split_bodies = if let Some(split_dir) = args.out_split_dir.as_deref() {
            Some(
                split_native_solids_to_steps(
                    &repaired,
                    split_dir,
                    args.split_include_open,
                    args.split_max,
                )
                .map_err(|e| diag_error("E001_IO_ERROR", format!("solid split failed: {e}")))?,
            )
        } else {
            None
        };

        let aicad_project = if let Some(aicad_path) = args.out_aicad.as_deref() {
            let out_step = args.out_step.as_deref().expect("clap requires --out-step");
            let proj_name = args
                .asset_path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("RepairedModel");
            emit_occt_progress("save_aicad", proj_name, -1.0, 0, 0);
            let entry = AicadStepEntry {
                step_path: out_step,
                display_name: proj_name,
                solid_summary: None,
                merge_xcaf: true,
            };
            let saved = save_step_files_to_aicad(
                aicad_path,
                args.aicad_format,
                proj_name,
                &[entry],
                kernel,
            )?;
            emit_occt_progress("save_aicad", proj_name, 1.0, 0, 0);
            Some(saved)
        } else {
            None
        };

        let roundtrip_ok = roundtrip.as_ref().is_none_or(|rt| rt.passed);
        let ok = report.repaired_watertight && roundtrip_ok;
        let output = RepairJsonOutput {
            status: if ok { "ok" } else { "partial" },
            file: &file,
            format: import.format.as_str(),
            sha256: &import.sha256,
            unit_detected: &import.unit_detected,
            before: before_snapshot,
            after: after_snapshot,
            repair_report: report,
            solids_after: after_solids,
            out_step: out_step_str,
            roundtrip,
            split_bodies,
            aicad_project,
        };

        if args.json {
            println!("{}", serde_json::to_string_pretty(&output).unwrap());
        } else {
            let tag = if ok { "[OK]" } else { "[PARTIAL]" };
            println!(
                "{tag} {} ({}; watertight: {} -> {}; volume: {:.3} -> {:.3} mm³)",
                output.file,
                output.format,
                output.before.watertight,
                output.after.watertight,
                output.before.volume_mm3,
                output.after.volume_mm3,
            );
            println!(
                "  solids: {} -> {} closed, {} -> {} open shells, {} -> {} free faces | edges: {} -> {} free, {} -> {} non-manifold",
                output.repair_report.solids_before,
                output.repair_report.solids_after,
                output.repair_report.open_shells_before,
                output.repair_report.open_shells_after,
                output.repair_report.free_faces_before,
                output.repair_report.free_faces_after,
                output.repair_report.free_edges_before,
                output.repair_report.free_edges_after,
                output.repair_report.non_manifold_edges_before,
                output.repair_report.non_manifold_edges_after,
            );
            println!(
                "  repaired faces: {} shared duplicated, {} cap synthesized, {} canonical upgraded",
                output.repair_report.duplicated_shared_faces,
                output.repair_report.synthesized_cap_faces,
                output.repair_report.canonical_faces_converted,
            );
            let fs = &output.after.face_summary;
            println!(
                "  faces ({}): plane={}, cylinder={}, cone={}, sphere={}, torus={}, bspline={}, other={}",
                fs.total, fs.plane, fs.cylinder, fs.cone, fs.sphere, fs.torus, fs.bspline, fs.other,
            );
            if let Some(step_path) = &output.out_step {
                println!("  exported STEP: {step_path}");
            }
            if let Some(rt) = &output.roundtrip {
                println!(
                    "  roundtrip verify [{}]: passed={} (schema={}, watertight={}, closed_solids={}, vol_delta={:.6} mm³, bbox_delta={:.4} mm, analytic={:.1}%)",
                    rt.verdict,
                    rt.passed,
                    rt.entities.schema,
                    rt.watertight,
                    rt.solid_summary.closed_solids,
                    rt.volume_delta_mm3,
                    rt.bbox_max_delta_mm,
                    rt.entities.analytic_surface_ratio * 100.0,
                );
            }
            if let Some(splits) = &output.split_bodies {
                println!("  split bodies exported: {}", splits.len());
            }
            if let Some(proj) = &output.aicad_project {
                println!(
                    "  saved native .aicad ({}): {} ({} nodes, {} blobs, {} bytes)",
                    proj.format, proj.path, proj.node_count, proj.blob_count, proj.total_blob_bytes
                );
            }
            let open_remaining: Vec<&NativeSolidSummary> = output
                .solids_after
                .iter()
                .filter(|s| !matches!(s.kind, NativeSolidKind::ClosedSolid) || !s.watertight)
                .take(10)
                .collect();
            if !open_remaining.is_empty() {
                println!("  remaining open/non-watertight bodies (up to 10):");
                for s in open_remaining {
                    println!(
                        "    - #{} [{}] part='{}' faces={} free_edges={} nm_edges={}",
                        s.solid_index,
                        match s.kind {
                            NativeSolidKind::ClosedSolid => "solid",
                            NativeSolidKind::OpenShell => "open_shell",
                            NativeSolidKind::FreeFaceGroup => "free_faces",
                        },
                        s.part_name,
                        s.face_count,
                        s.free_edge_count,
                        s.non_manifold_edge_count,
                    );
                }
            }
        }
        Ok(u8::from(!ok))
    })();

    match result {
        Ok(code) => ExitCode::from(code),
        Err(diagnostic) => {
            if args.json {
                let mut report = serde_json::json!({
                    "status": "error", "file": file, "diagnostics": [diagnostic]
                });
                if let Some(trace_id) = cad_observe::current_trace_id() {
                    report["trace_id"] = serde_json::Value::String(trace_id.to_owned());
                }
                println!("{report}");
            } else {
                eprintln!("[ERROR] {file}: [{}] {}", diagnostic.code, diagnostic.message);
            }
            ExitCode::from(1)
        }
    }
}
