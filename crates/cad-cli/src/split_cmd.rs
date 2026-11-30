use cad_container::{
    AicadProject, ContainerManifest, DocumentKind, KclProjectionPolicy, KernelFingerprint,
};
use cad_evaluator::{
    FsAssetResolver, ImportOptions, evaluate_import_with_kernel, merge_xcaf_into_project,
};
use cad_hir::{Diagnostic, Severity};
use cad_ir::{
    BlobHandle, BlobKind, CanonicalGraph, IrNode, IrType, IrValue, NodeId, NodeKind, NodeState,
};
use cad_kcl_bridge::emit_kcl;
use cad_kernel_occt::{
    BBox3, GeometryKernel, NativeSolidKind, NativeSolidSummary, OcctRepairOptions,
    OcctRepairReport, SplitStepArtifact, emit_occt_progress, import_step_xcaf_metadata,
    inspect_native_solids, repair_native_solids, split_native_solids_with_summary,
};
use cad_syntax::Span;
use clap::{Args, ValueEnum};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::inspect::{
    FaceTypeSummary, SolidTopologySummary, summarize_faces, summarize_faces_from_solids,
    summarize_solids,
};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum AicadSaveFormat {
    Sqlite,
    Directory,
    ShardedDir,
}

impl AicadSaveFormat {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Directory => "directory",
            Self::ShardedDir => "sharded_directory",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct StepEntityStats {
    pub file_bytes: u64,
    pub is_iso_10303_21: bool,
    pub has_end_iso_marker: bool,
    pub schema: String,
    pub is_ap242: bool,
    pub product_count: usize,
    pub manifold_solid_brep_count: usize,
    pub brep_with_voids_count: usize,
    pub closed_shell_count: usize,
    pub open_shell_count: usize,
    pub advanced_face_count: usize,
    pub plane_count: usize,
    pub cylindrical_surface_count: usize,
    pub conical_surface_count: usize,
    pub spherical_surface_count: usize,
    pub toroidal_surface_count: usize,
    pub surface_of_revolution_count: usize,
    pub bspline_surface_count: usize,
    pub analytic_surface_ratio: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct StepExportAnalysis {
    pub path: String,
    pub verdict: &'static str,
    pub passed: bool,
    pub reasons: Vec<String>,
    pub entities: StepEntityStats,
    pub watertight: bool,
    pub volume_mm3: f64,
    pub volume_delta_mm3: f64,
    pub volume_rel_error: f64,
    pub bbox_mm: BBox3,
    pub bbox_max_delta_mm: f64,
    pub component_count: usize,
    pub face_summary: FaceTypeSummary,
    pub solid_summary: SolidTopologySummary,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AicadSaveSummary {
    pub path: String,
    pub format: &'static str,
    pub document_kind: &'static str,
    pub node_count: usize,
    pub blob_count: usize,
    pub total_blob_bytes: u64,
    pub bom_count: usize,
    pub appearance_count: usize,
    pub pmi_count: usize,
    pub kcl_lines: usize,
}

pub(crate) struct AicadStepEntry<'a> {
    pub step_path: &'a Path,
    pub display_name: &'a str,
    pub solid_summary: Option<&'a NativeSolidSummary>,
    pub merge_xcaf: bool,
}

pub(crate) struct ExpectedStepMetrics {
    pub watertight: bool,
    pub closed_solids: usize,
    pub volume_mm3: f64,
    pub bbox_mm: BBox3,
    pub face_count: usize,
}

pub(crate) fn scan_step_entities(path: &Path) -> Result<StepEntityStats, Diagnostic> {
    let meta = fs::metadata(path).map_err(|e| {
        diag_error(
            "E001_IO_ERROR",
            format!("cannot stat exported STEP `{}`: {e}", path.display()),
        )
    })?;
    let file = File::open(path).map_err(|e| {
        diag_error(
            "E001_IO_ERROR",
            format!("cannot open exported STEP `{}`: {e}", path.display()),
        )
    })?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut stats = StepEntityStats {
        file_bytes: meta.len(),
        ..Default::default()
    };
    let mut header_buf = String::new();
    let mut in_header = true;
    let mut line = String::new();
    let mut first_non_empty_seen = false;
    loop {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| {
            diag_error(
                "E001_IO_ERROR",
                format!("error reading STEP `{}`: {e}", path.display()),
            )
        })?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !first_non_empty_seen {
            first_non_empty_seen = true;
            stats.is_iso_10303_21 = trimmed.starts_with("ISO-10303-21;");
        }
        if trimmed.contains("END-ISO-10303-21;") {
            stats.has_end_iso_marker = true;
        }
        if in_header {
            if header_buf.len() < 8192 {
                header_buf.push_str(trimmed);
                header_buf.push(' ');
            }
            if trimmed.starts_with("DATA;") {
                in_header = false;
            }
            continue;
        }
        if trimmed.starts_with('#')
            && let Some(eq_pos) = trimmed.find('=')
        {
            let rest = trimmed[eq_pos + 1..].trim_start();
            let entity = rest
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            match entity {
                "PRODUCT" => stats.product_count += 1,
                "MANIFOLD_SOLID_BREP" => stats.manifold_solid_brep_count += 1,
                "BREP_WITH_VOIDS" => stats.brep_with_voids_count += 1,
                "CLOSED_SHELL" => stats.closed_shell_count += 1,
                "OPEN_SHELL" => stats.open_shell_count += 1,
                "ADVANCED_FACE" => stats.advanced_face_count += 1,
                "PLANE" => stats.plane_count += 1,
                "CYLINDRICAL_SURFACE" => stats.cylindrical_surface_count += 1,
                "CONICAL_SURFACE" => stats.conical_surface_count += 1,
                "SPHERICAL_SURFACE" => stats.spherical_surface_count += 1,
                "TOROIDAL_SURFACE" => stats.toroidal_surface_count += 1,
                "SURFACE_OF_REVOLUTION" => stats.surface_of_revolution_count += 1,
                "B_SPLINE_SURFACE" | "B_SPLINE_SURFACE_WITH_KNOTS" | "RATIONAL_B_SPLINE_SURFACE" => {
                    stats.bspline_surface_count += 1;
                }
                _ => {
                    // Complex entity instances like `( BOUNDED_SURFACE() B_SPLINE_SURFACE(...) ... )`
                    if rest.starts_with('(') && rest.contains("B_SPLINE_SURFACE") {
                        stats.bspline_surface_count += 1;
                    }
                }
            }
        }
    }
    if let Some(pos) = header_buf.find("FILE_SCHEMA")
        && let Some(start) = header_buf[pos..].find('\'')
    {
        let after = &header_buf[pos + start + 1..];
        if let Some(end) = after.find('\'') {
            stats.schema = after[..end].to_owned();
            stats.is_ap242 = stats.schema.to_ascii_uppercase().contains("AP242");
        }
    }
    let analytic = stats.plane_count
        + stats.cylindrical_surface_count
        + stats.conical_surface_count
        + stats.spherical_surface_count
        + stats.toroidal_surface_count;
    let total_surfs = analytic + stats.bspline_surface_count;
    stats.analytic_surface_ratio = if total_surfs > 0 {
        analytic as f64 / total_surfs as f64
    } else {
        0.0
    };
    Ok(stats)
}

fn bbox_max_delta(a: BBox3, b: BBox3) -> f64 {
    if !a.is_valid() || !b.is_valid() {
        return 0.0;
    }
    let mut max_d: f64 = 0.0;
    for i in 0..3 {
        max_d = max_d
            .max((a.min[i] - b.min[i]).abs())
            .max((a.max[i] - b.max[i]).abs());
    }
    max_d
}

pub(crate) fn analyze_exported_step_file(
    step_path: &Path,
    expected: Option<&ExpectedStepMetrics>,
    deflection_mm: f64,
    kernel: &dyn GeometryKernel,
) -> Result<StepExportAnalysis, Diagnostic> {
    let entities = scan_step_entities(step_path)?;
    let rt_name = step_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| diag_error("E001_IO_ERROR", "invalid STEP filename for analysis"))?;
    let rt_root = super::file_parent(step_path);
    let rt_resolver = FsAssetResolver::new(rt_root.to_path_buf()).map_err(|e| {
        diag_error(
            "E001_IO_ERROR",
            format!("cannot open STEP analysis directory `{}`: {e}", rt_root.display()),
        )
    })?;
    let rt_import = evaluate_import_with_kernel(
        &rt_resolver,
        rt_name,
        &ImportOptions {
            deflection_mm,
            allow_open_shell: true,
            heal: false,
            skip_tessellation: true,
            ..Default::default()
        },
        Span::default(),
        kernel,
    )?;
    let rt_solids = inspect_native_solids(&rt_import.solid).map_err(|e| {
        diag_error(
            "E505_IMPORT_NON_MANIFOLD_OR_OPEN",
            format!("STEP analysis solid recognition failed: {e}"),
        )
    })?;
    let solid_summary = summarize_solids(&rt_solids);
    let face_summary = if rt_import.solid.faces.is_empty() && !rt_solids.is_empty() {
        summarize_faces_from_solids(&rt_solids)
    } else {
        summarize_faces(&rt_import.solid.faces)
    };
    let solid_vol_sum: f64 = rt_solids
        .iter()
        .filter(|s| matches!(s.kind, NativeSolidKind::ClosedSolid))
        .map(|s| s.volume_mm3.max(0.0))
        .sum();
    let volume_mm3 = if rt_import.check_report.volume_mm3 > 0.0 {
        rt_import.check_report.volume_mm3
    } else {
        solid_vol_sum
    };
    let bbox_mm = rt_import.check_report.bbox_mm;
    let watertight = rt_import.check_report.watertight;

    let mut reasons = Vec::new();
    let mut hard_fail = false;
    if !entities.is_iso_10303_21 || !entities.has_end_iso_marker {
        reasons.push("missing ISO-10303-21 header/footer markers".to_owned());
        hard_fail = true;
    }
    if !entities.is_ap242 {
        reasons.push(format!("expected AP242 schema, found `{}`", entities.schema));
    }
    if face_summary.total == 0 {
        reasons.push("re-imported STEP contains zero B-Rep faces".to_owned());
        hard_fail = true;
    }

    let (volume_delta_mm3, volume_rel_error, bbox_max_delta_mm) = if let Some(exp) = expected {
        let vd = (volume_mm3 - exp.volume_mm3).abs();
        let rel = if exp.volume_mm3 > 1e-6 {
            vd / exp.volume_mm3
        } else {
            vd
        };
        let bd = bbox_max_delta(bbox_mm, exp.bbox_mm);
        let vol_tol = (exp.volume_mm3 * 1e-3).max(1e-2);
        if exp.watertight && !watertight {
            reasons.push("lost watertightness on STEP roundtrip".to_owned());
            hard_fail = true;
        }
        if solid_summary.closed_solids != exp.closed_solids {
            reasons.push(format!(
                "closed solid count mismatch: expected {}, got {}",
                exp.closed_solids, solid_summary.closed_solids
            ));
            hard_fail = true;
        }
        if vd > vol_tol {
            reasons.push(format!(
                "volume delta {:.4} mm³ exceeds tolerance {:.4} mm³ (rel {:.3}%)",
                vd,
                vol_tol,
                rel * 100.0
            ));
            hard_fail = true;
        }
        let bbox_tol = 0.25;
        if bd > bbox_tol {
            reasons.push(format!(
                "bounding box shifted by {:.4} mm (exceeds {:.2} mm)",
                bd, bbox_tol
            ));
            if exp.watertight {
                hard_fail = true;
            }
        }
        if exp.face_count > 0 && face_summary.total == 0 {
            reasons.push("lost all faces on STEP roundtrip".to_owned());
            hard_fail = true;
        }
        (vd, rel, bd)
    } else {
        if !watertight {
            reasons.push("exported STEP is not fully watertight".to_owned());
        }
        (0.0, 0.0, 0.0)
    };

    if !watertight && solid_summary.open_shells + solid_summary.free_face_groups > 0 {
        reasons.push(format!(
            "{} open shell(s) and {} free-face group(s) remain",
            solid_summary.open_shells, solid_summary.free_face_groups
        ));
    }

    let passed = !hard_fail && (expected.is_some() || watertight);
    let verdict = if hard_fail {
        "FAIL"
    } else if passed && watertight && reasons.is_empty() {
        "PASS"
    } else if passed {
        "PARTIAL"
    } else {
        "FAIL"
    };

    Ok(StepExportAnalysis {
        path: step_path.to_string_lossy().into_owned(),
        verdict,
        passed,
        reasons,
        entities,
        watertight,
        volume_mm3,
        volume_delta_mm3,
        volume_rel_error,
        bbox_mm,
        bbox_max_delta_mm,
        component_count: rt_import.component_count,
        face_summary,
        solid_summary,
    })
}

pub(crate) fn save_step_files_to_aicad(
    out_path: &Path,
    format: AicadSaveFormat,
    project_name: &str,
    entries: &[AicadStepEntry<'_>],
    kernel: &dyn GeometryKernel,
) -> Result<AicadSaveSummary, Diagnostic> {
    if entries.is_empty() {
        return Err(diag_error(
            "E207_INVALID_FEATURE",
            "cannot save `.aicad` container with zero STEP entries",
        ));
    }
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            diag_error(
                "E001_IO_ERROR",
                format!("cannot create `.aicad` parent directory `{}`: {e}", parent.display()),
            )
        })?;
    }

    let graph_id = sanitize_ident(project_name, "imported_model");
    let graph = CanonicalGraph::new(graph_id);
    let mut manifest = ContainerManifest::new(
        project_name,
        KernelFingerprint::new(kernel.backend_name(), env!("CARGO_PKG_VERSION")),
    );
    let is_assembly = entries.len() > 1;
    manifest.document_kind = if is_assembly {
        DocumentKind::Assembly
    } else {
        DocumentKind::Part
    };
    if matches!(format, AicadSaveFormat::Sqlite | AicadSaveFormat::ShardedDir) {
        manifest.kcl_projection_policy = KclProjectionPolicy::OnDemandDynamic;
        manifest.kcl_view = None;
    }

    let mut project = AicadProject::new(manifest, graph);
    let mut total_blob_bytes = 0u64;

    for (idx, entry) in entries.iter().enumerate() {
        let bytes = fs::read(entry.step_path).map_err(|e| {
            diag_error(
                "E001_IO_ERROR",
                format!(
                    "cannot read STEP `{}` for `.aicad` packaging: {e}",
                    entry.step_path.display()
                ),
            )
        })?;
        total_blob_bytes += bytes.len() as u64;

        let base_ident = sanitize_ident(
            entry
                .step_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(entry.display_name),
            &format!("body_{}", idx + 1),
        );
        let node_id_str = unique_key(&format!("step_{base_ident}"), |k| {
            project.graph.nodes.contains_key(k)
        });
        let blob_handle_str = unique_key(&format!("{node_id_str}_blob"), |k| {
            project.graph.blobs.contains_key(k)
        });
        let blob_handle = BlobHandle::from(blob_handle_str);
        project
            .put_blob(blob_handle.clone(), BlobKind::Import, bytes)
            .map_err(|e| {
                diag_error(
                    "E001_IO_ERROR",
                    format!("cannot store STEP blob in `.aicad`: {e}"),
                )
            })?;

        let source_file = entry
            .step_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("model.stp")
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':'))
            .collect::<String>();

        let mut inputs = BTreeMap::new();
        inputs.insert("blob".to_owned(), IrValue::BlobRef(blob_handle));
        inputs.insert("format".to_owned(), IrValue::String("step".to_owned()));
        inputs.insert("allow_open_shell".to_owned(), IrValue::Bool(true));

        let mut metadata = BTreeMap::new();
        metadata.insert("source_file".to_owned(), source_file);
        metadata.insert("format".to_owned(), "step".to_owned());
        if let Some(solid) = entry.solid_summary {
            metadata.insert("solid_index".to_owned(), solid.solid_index.to_string());
            if !solid.part_name.is_empty() {
                metadata.insert("part_name".to_owned(), solid.part_name.clone());
            }
            metadata.insert("watertight".to_owned(), solid.watertight.to_string());
            metadata.insert("volume_mm3".to_owned(), format!("{:.6}", solid.volume_mm3));
            metadata.insert("face_count".to_owned(), solid.face_count.to_string());
        }

        let node_id = NodeId::from(node_id_str.clone());
        project.graph.nodes.insert(
            node_id_str,
            IrNode {
                id: node_id.clone(),
                name: entry.display_name.to_owned(),
                kind: NodeKind::ImportAsset,
                inputs,
                output_type: IrType::Solid,
                state: NodeState::Valid,
                kernel_op_version: None,
                metadata,
            },
        );
        project.graph.outputs.push(node_id);

        if entry.merge_xcaf
            && let Ok(xcaf_meta) = import_step_xcaf_metadata(entry.step_path)
        {
            merge_xcaf_into_project(&mut project, &xcaf_meta);
        }
    }

    let emitted_kcl = emit_kcl(&project.graph).map_err(|e| {
        diag_error(
            "E001_IO_ERROR",
            format!("failed to emit KCL 2.0 projection for `.aicad`: {e}"),
        )
    })?;
    let kcl_lines = emitted_kcl.lines().count();
    if project.manifest.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced {
        project.kcl_view = Some(emitted_kcl);
    }

    match format {
        AicadSaveFormat::Sqlite => {
            save_sqlite_atomic(&project, out_path)?;
        }
        AicadSaveFormat::Directory => {
            project.save_directory(out_path).map_err(|e| {
                diag_error(
                    "E001_IO_ERROR",
                    format!(
                        "cannot save directory `.aicad` `{}`: {e}",
                        out_path.display()
                    ),
                )
            })?;
        }
        AicadSaveFormat::ShardedDir => {
            project.save_sharded_directory(out_path).map_err(|e| {
                diag_error(
                    "E001_IO_ERROR",
                    format!(
                        "cannot save sharded `.aicad` `{}`: {e}",
                        out_path.display()
                    ),
                )
            })?;
        }
    }

    Ok(AicadSaveSummary {
        path: out_path.to_string_lossy().into_owned(),
        format: format.as_str(),
        document_kind: if is_assembly { "assembly" } else { "part" },
        node_count: project.graph.nodes.len(),
        blob_count: project.graph.blobs.len(),
        total_blob_bytes,
        bom_count: project.engineering.bom.len(),
        appearance_count: project.engineering.appearances.len(),
        pmi_count: project.engineering.pmi.len(),
        kcl_lines,
    })
}

fn sanitize_ident(raw: &str, fallback: &str) -> String {
    let mut slug = String::new();
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if slug.len() >= 40 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !slug.is_empty() {
            slug.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = slug.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("m_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

fn unique_key(base: &str, mut exists: impl FnMut(&str) -> bool) -> String {
    if !exists(base) {
        return base.to_owned();
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !exists(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn save_sqlite_atomic(project: &AicadProject, out_path: &Path) -> Result<(), Diagnostic> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            diag_error(
                "E001_IO_ERROR",
                format!("cannot create parent directory `{}`: {e}", parent.display()),
            )
        })?;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stem = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("split.aicad");
    let tmp_path = out_path.with_file_name(format!(".{stem}.tmp.{}.{}", std::process::id(), nanos));
    let _ = fs::remove_file(&tmp_path);
    if let Err(err) = project.save_sqlite(&tmp_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(diag_error(
            "E001_IO_ERROR",
            format!("cannot save SQLite `.aicad` `{}`: {err}", out_path.display()),
        ));
    }
    if out_path.exists() {
        let bak_path =
            out_path.with_file_name(format!(".{stem}.bak.{}.{}", std::process::id(), nanos));
        let _ = fs::remove_file(&bak_path);
        fs::rename(out_path, &bak_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            diag_error(
                "E001_IO_ERROR",
                format!("cannot stage replacement for `{}`: {e}", out_path.display()),
            )
        })?;
        if let Err(err) = fs::rename(&tmp_path, out_path) {
            let _ = fs::rename(&bak_path, out_path);
            let _ = fs::remove_file(&tmp_path);
            return Err(diag_error(
                "E001_IO_ERROR",
                format!("cannot commit SQLite `.aicad` `{}`: {err}", out_path.display()),
            ));
        }
        let _ = fs::remove_file(&bak_path);
    } else if let Err(err) = fs::rename(&tmp_path, out_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(diag_error(
            "E001_IO_ERROR",
            format!("cannot save SQLite `.aicad` `{}`: {err}", out_path.display()),
        ));
    }
    Ok(())
}

fn diag_error(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity: Severity::Error,
        message: message.into(),
        span: Span::default(),
    }
}

#[derive(Args)]
pub(crate) struct SplitArgs {
    asset_path: PathBuf,
    /// Restrict asset lookup to this workspace directory
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
    /// Output directory for split standalone AP242 `.stp` files and `split_manifest.json`
    #[arg(long, value_name = "DIR")]
    out_dir: PathBuf,
    /// Repair open shells and shared-face missing faces before splitting into bodies
    #[arg(long)]
    repair: bool,
    /// Primary sewing tolerance in millimeters (used with --repair)
    #[arg(long, value_name = "MM", default_value_t = 0.01)]
    sewing_tol: f64,
    /// Maximum sewing and boundary matching tolerance in millimeters (used with --repair)
    #[arg(long, value_name = "MM", default_value_t = 0.05)]
    max_tol: f64,
    /// Also export open shells and free-face groups in addition to closed solids
    #[arg(long)]
    include_open: bool,
    /// Maximum number of split bodies to export (useful for giant multi-thousand-body assemblies)
    #[arg(long, value_name = "N")]
    max_bodies: Option<usize>,
    /// Linear tessellation deflection in millimeters
    #[arg(long, value_name = "MM")]
    deflection: Option<f64>,
    /// Re-import and analyze every exported split `.stp` file and emit a pass/fail verdict
    #[arg(long)]
    verify_split: bool,
    /// Save all split solids into a native `.aicad` project container (each body mounted as an ImportAsset)
    #[arg(long, value_name = "PATH")]
    out_aicad: Option<PathBuf>,
    /// Storage format for --out-aicad (`sqlite`, `directory`, or `sharded-dir`)
    #[arg(long, value_enum, default_value_t = AicadSaveFormat::Sqlite)]
    aicad_format: AicadSaveFormat,
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
pub(crate) struct SplitBodyRecord {
    #[serde(flatten)]
    pub artifact: SplitStepArtifact,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<StepExportAnalysis>,
}

#[derive(Serialize)]
struct SplitVerificationSummary {
    checked: usize,
    passed: usize,
    partial: usize,
    failed: usize,
    all_passed: bool,
}

#[derive(Serialize)]
struct SplitJsonOutput<'a> {
    status: &'static str,
    file: &'a str,
    format: &'a str,
    sha256: &'a str,
    unit_detected: &'a str,
    out_dir: String,
    manifest_path: String,
    repaired_before_split: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair_report: Option<OcctRepairReport>,
    source_solid_summary: SolidTopologySummary,
    source_face_summary: FaceTypeSummary,
    source_volume_mm3: f64,
    exported_count: usize,
    split_volume_sum_mm3: f64,
    volume_conservation_delta_mm3: f64,
    volume_conservation_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification_summary: Option<SplitVerificationSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    aicad_project: Option<AicadSaveSummary>,
    bodies: Vec<SplitBodyRecord>,
}

pub(crate) fn run(args: SplitArgs, kernel: &dyn GeometryKernel) -> ExitCode {
    let file = args.asset_path.to_string_lossy();
    let result = (|| -> Result<u8, Diagnostic> {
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

        let default_deflection = match fs::metadata(root.join(path)).ok().map(|m| m.len()) {
            Some(len) if len > 256 * 1024 * 1024 => 1.0,
            Some(len) if len > 64 * 1024 * 1024 => 0.5,
            _ => 0.05,
        };
        let deflection_mm = args.deflection.unwrap_or(default_deflection);
        let import = evaluate_import_with_kernel(
            &resolver,
            path,
            &ImportOptions {
                deflection_mm,
                allow_open_shell: true,
                heal: false,
                skip_tessellation: true,
                ..Default::default()
            },
            Span::default(),
            kernel,
        )?;
        if !matches!(
            import.format,
            cad_evaluator::ImportFormat::Step
                | cad_evaluator::ImportFormat::Iges
                | cad_evaluator::ImportFormat::Brep
        ) {
            return Err(diag_error(
                "E504_UNSUPPORTED_IMPORT_FORMAT",
                format!(
                    "solid splitting only supports exact B-Rep formats (STEP, IGES, BREP); got {}",
                    import.format.as_str()
                ),
            ));
        }

        let (working_solid, repair_report) = if args.repair {
            let opts = OcctRepairOptions {
                sewing_tol_mm: args.sewing_tol,
                max_tol_mm: args.max_tol.max(args.sewing_tol),
                split_shared_faces: 1,
                fill_missing_faces: 1,
                convert_canonical: 1,
                unify_same_domain: 0,
            };
            let (repaired, rep) = repair_native_solids(&import.solid, &opts, Span::default())
                .map_err(|e| diag_error("E505_IMPORT_NON_MANIFOLD_OR_OPEN", e.to_string()))?;
            (repaired, Some(rep))
        } else {
            (import.solid, None)
        };

        let (source_solids, artifacts) = split_native_solids_with_summary(
            &working_solid,
            &args.out_dir,
            args.include_open,
            args.max_bodies,
        )
        .map_err(|e| diag_error("E001_IO_ERROR", format!("solid splitting failed: {e}")))?;
        let source_solid_summary = summarize_solids(&source_solids);
        let source_face_summary = if working_solid.faces.is_empty() {
            summarize_faces_from_solids(&source_solids)
        } else {
            summarize_faces(&working_solid.faces)
        };
        let check_vol = kernel.check_solid(&working_solid).volume_mm3.max(0.0);
        let source_volume_mm3 = if check_vol > 0.0 {
            check_vol
        } else {
            source_solids
                .iter()
                .filter(|s| matches!(s.kind, NativeSolidKind::ClosedSolid))
                .map(|s| s.volume_mm3.max(0.0))
                .sum()
        };

        let split_volume_sum_mm3: f64 = artifacts
            .iter()
            .filter(|a| matches!(a.solid.kind, NativeSolidKind::ClosedSolid))
            .map(|a| a.solid.volume_mm3.max(0.0))
            .sum();
        let volume_conservation_delta_mm3 = (split_volume_sum_mm3 - source_volume_mm3).abs();
        let capped = args
            .max_bodies
            .is_some_and(|limit| source_solid_summary.closed_solids > limit);
        let vol_tol = (source_volume_mm3 * 1e-3).max(1e-2);
        let volume_conservation_ok = capped || volume_conservation_delta_mm3 <= vol_tol;

        let mut bodies = Vec::with_capacity(artifacts.len());
        let mut ver_passed = 0usize;
        let mut ver_partial = 0usize;
        let mut ver_failed = 0usize;
        let verify_total = artifacts.len() as i64;
        for (idx, artifact) in artifacts.into_iter().enumerate() {
            let verification = if args.verify_split {
                emit_occt_progress(
                    "verify_split",
                    &artifact.file_name,
                    (idx as f64) / (verify_total.max(1) as f64),
                    idx as i64,
                    verify_total,
                );
                let expected = ExpectedStepMetrics {
                    watertight: artifact.solid.watertight,
                    closed_solids: usize::from(matches!(
                        artifact.solid.kind,
                        NativeSolidKind::ClosedSolid
                    )),
                    volume_mm3: artifact.solid.volume_mm3.max(0.0),
                    bbox_mm: artifact.solid.bbox_mm,
                    face_count: artifact.solid.face_count,
                };
                let analysis = analyze_exported_step_file(
                    Path::new(&artifact.path),
                    Some(&expected),
                    0.05,
                    kernel,
                )?;
                match analysis.verdict {
                    "PASS" => ver_passed += 1,
                    "PARTIAL" => ver_partial += 1,
                    _ => ver_failed += 1,
                }
                Some(analysis)
            } else {
                None
            };
            bodies.push(SplitBodyRecord {
                artifact,
                verification,
            });
        }
        if args.verify_split && verify_total > 0 {
            emit_occt_progress("verify_split", "done", 1.0, verify_total, verify_total);
        }

        let verification_summary = args.verify_split.then_some(SplitVerificationSummary {
            checked: bodies.len(),
            passed: ver_passed,
            partial: ver_partial,
            failed: ver_failed,
            all_passed: ver_failed == 0 && !bodies.is_empty(),
        });

        let aicad_project = if let Some(aicad_path) = args.out_aicad.as_deref() {
            let proj_name = args
                .asset_path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("SplitModel");
            emit_occt_progress("save_aicad", proj_name, -1.0, 0, 0);
            let step_paths: Vec<PathBuf> = bodies
                .iter()
                .map(|b| PathBuf::from(&b.artifact.path))
                .collect();
            let display_names: Vec<String> = bodies
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    if b.artifact.solid.part_name.trim().is_empty() {
                        format!("Body {}", i + 1)
                    } else {
                        format!("{} (#{})", b.artifact.solid.part_name, i + 1)
                    }
                })
                .collect();
            let entries: Vec<AicadStepEntry<'_>> = bodies
                .iter()
                .enumerate()
                .map(|(i, b)| AicadStepEntry {
                    step_path: &step_paths[i],
                    display_name: &display_names[i],
                    solid_summary: Some(&b.artifact.solid),
                    merge_xcaf: bodies.len() <= 32,
                })
                .collect();
            let saved = save_step_files_to_aicad(
                aicad_path,
                args.aicad_format,
                proj_name,
                &entries,
                kernel,
            )?;
            emit_occt_progress("save_aicad", proj_name, 1.0, 0, 0);
            Some(saved)
        } else {
            None
        };

        let manifest_path = args.out_dir.join("split_manifest.json");
        let ver_ok = verification_summary
            .as_ref()
            .is_none_or(|v| v.failed == 0);
        let ok = !bodies.is_empty() && volume_conservation_ok && ver_ok;

        let output = SplitJsonOutput {
            status: if ok { "ok" } else { "partial" },
            file: &file,
            format: import.format.as_str(),
            sha256: &import.sha256,
            unit_detected: &import.unit_detected,
            out_dir: args.out_dir.to_string_lossy().into_owned(),
            manifest_path: manifest_path.to_string_lossy().into_owned(),
            repaired_before_split: args.repair,
            repair_report,
            source_solid_summary,
            source_face_summary,
            source_volume_mm3,
            exported_count: bodies.len(),
            split_volume_sum_mm3,
            volume_conservation_delta_mm3,
            volume_conservation_ok,
            verification_summary,
            aicad_project,
            bodies,
        };

        let manifest_json = serde_json::to_string_pretty(&output).unwrap();
        fs::write(&manifest_path, &manifest_json).map_err(|e| {
            diag_error(
                "E001_IO_ERROR",
                format!("cannot write `{}`: {e}", manifest_path.display()),
            )
        })?;

        if args.json {
            println!("{manifest_json}");
        } else {
            let tag = if ok { "[OK]" } else { "[PARTIAL]" };
            println!(
                "{tag} {} -> split {} bodies into {} (source vol={:.3} mm³, split sum={:.3} mm³, delta={:.6} mm³)",
                output.file,
                output.exported_count,
                output.out_dir,
                output.source_volume_mm3,
                output.split_volume_sum_mm3,
                output.volume_conservation_delta_mm3,
            );
            if let Some(vs) = &output.verification_summary {
                println!(
                    "  split STEP verification: checked={}, pass={}, partial={}, fail={}",
                    vs.checked, vs.passed, vs.partial, vs.failed
                );
            }
            if let Some(proj) = &output.aicad_project {
                println!(
                    "  saved native .aicad ({}): {} ({} nodes, {} blobs, {} bytes)",
                    proj.format, proj.path, proj.node_count, proj.blob_count, proj.total_blob_bytes
                );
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
