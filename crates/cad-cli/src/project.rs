//! Commands for creating and exchanging hybrid `.aicad` project containers.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufWriter, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use cad_api::{
    ProfileImportFormat, ProfileImportOptions, apply_commands, build_profile_import_commands,
    parse_dxf_to_sketch, parse_svg_to_sketch,
};
use cad_container::sqlite::CommittedBranchSnapshot;
use cad_container::{
    AicadProject, BranchPurpose, CacheStatus, ContainerError, ContainerManifest, DocumentKind,
    JournalPolicy, KclProjectionPolicy, KernelFingerprint, LazyProjectReader, OplogActor,
    SqliteContainer, StorageKind, apply_patch_in_place_with_expected_seq, compute_sha256_hex,
    detect_storage_kind, pack_and_go, same_target_path, vacuum_container,
};
use cad_evaluator::{
    BRepUnfoldOptions, FsAssetResolver, GraphEvaluator, ImportFormat, ImportOptions,
    SheetMetalBodyState, collect_consumed_node_ids, evaluate_import_with_kernel,
    recognize_and_unfold_brep, unfold_sheet_metal_body,
};
use cad_implicit::{
    BoxSdf, ConstantField, CylinderSdf, LatticeInfillSdf, OrientedCylinderSdf, ScalarField,
    TpmsField, TpmsSheetField,
};
use cad_ir::{
    CanonicalGraph, ContextSliceOptions, GraphPatch, IrNode, IrType, IrValue, LengthUnit, NodeId,
    NodeKind, NodeState, OUTPUT_PORT, ParamId, ParameterDef, Quantity, extract_context_slice,
};
use cad_kcl_bridge::{diff_graphs, emit_kcl, parse_any_kcl_to_graph};
use cad_kernel_occt::GeometryKernel;
use cad_mesh_io::{
    Mesh, ThreeMfBuildItemSpec, ThreeMfExportOptions, ThreeMfMeshObject, write_3mf_objects_file,
};
use cad_render::{
    DimensionStatus, PdfRenderOptions, render_associative_sheet_svg,
    render_drawing_bundle_with_options, render_flat_pattern_dxf, resolve_drawing_sheet,
};
use cad_slicer::gpu_slicer::{
    SlicerComputeBackend, StreamingSliceConfig, TpmsDomainKind, TpmsSliceSpec, TpmsVariant,
    stream_tpms_slice_to_writer,
};
use cad_slicer::{
    FnSliceField, HatchConfig, SliceConfig, SliceStack, beam_offset_mm, export_cli_ascii,
    export_layer_svg, generate_hatch, slice_field, validate_slice_config,
    validate_streaming_slice_config, validate_tpms_slice_spec, verify_stack_contours,
};
use cad_topo::MatchTolerances;
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};

#[derive(Args)]
pub(crate) struct ProjectArgs {
    #[command(subcommand)]
    command: ProjectCommand,
    /// Emit machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum CliDocumentKind {
    Part,
    Assembly,
}

impl From<CliDocumentKind> for DocumentKind {
    fn from(value: CliDocumentKind) -> Self {
        match value {
            CliDocumentKind::Part => Self::Part,
            CliDocumentKind::Assembly => Self::Assembly,
        }
    }
}

#[derive(Args)]
struct SaveDocumentArgs {
    path: PathBuf,
    #[arg(long)]
    name: String,
    #[arg(long, required_unless_present = "graph")]
    kcl: Option<PathBuf>,
    #[arg(long)]
    graph: Option<PathBuf>,
    #[arg(long, value_enum)]
    document_kind: Option<CliDocumentKind>,
    #[arg(long)]
    expected_seq: Option<i64>,
    /// Reject the save if the active branch no longer matches.
    #[arg(long, value_name = "BRANCH")]
    expected_branch: Option<String>,
    /// Write a standalone SQLite copy of this save to a new file.
    #[arg(long, value_name = "FILE")]
    out_snapshot: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct ExportArtifactArgs {
    /// Exchange format: iges, urdf, usda, step_ap242, 3mf, dxf, or svg.
    #[arg(long)]
    format: String,
    /// Output file. URDF also writes companion STL files in a sibling meshes directory.
    #[arg(long, value_name = "PATH")]
    out: PathBuf,
    #[arg(long, value_name = "LABEL", conflicts_with = "node_id")]
    part_label: Option<String>,
    #[arg(long, value_name = "ID")]
    node_id: Option<String>,
}

impl ExportArtifactArgs {
    pub(crate) fn export_existing(
        &self,
        workspace: &Path,
        project: &Path,
    ) -> Result<Value, crate::runtime_host::HostError> {
        use crate::runtime_host::{self, HostError};
        let project = cad_runtime::resolve_in_workspace(workspace, project)
            .map_err(HostError::from_runtime)?;
        if !project.is_dir() {
            return self.export(&runtime_host::open_existing(workspace, &project)?);
        }
        // The runtime uses SQLite. Bundle the unpacked project and its references in a private snapshot.
        let stage = crate::build_exchange::StageDir::in_directory(workspace)
            .map_err(|err| HostError::new("E_IO", err.to_string()))?;
        let snapshot = stage.0.join("snapshot.aicad");
        pack_and_go(&project, workspace, &snapshot)
            .map_err(|err| HostError::new("E_IO", err.to_string()))?;
        let mut report = self.export(&runtime_host::open_existing(workspace, &snapshot)?)?;
        report["project_path"] = json!(runtime_host::strip_windows_verbatim(&project));
        Ok(report)
    }

    fn export(
        &self,
        session: &cad_runtime::DocumentSession,
    ) -> Result<Value, crate::runtime_host::HostError> {
        let report = if self.node_id.is_some() {
            session.export_artifact_selection(
                &self.format,
                &self.out,
                self.part_label.as_deref(),
                self.node_id.as_deref(),
            )
        } else {
            session.export_artifact(&self.format, &self.out, self.part_label.as_deref())
        }
        .map_err(crate::runtime_host::HostError::from_runtime)?;
        Ok(json!(report))
    }

    pub(crate) fn export_live(
        &self,
        live: &crate::runtime_host::LiveClient,
    ) -> Result<Value, crate::runtime_host::HostError> {
        let mut arguments = json!({ "format": self.format, "path": self.out });
        if let Some(label) = &self.part_label {
            arguments["part_label"] = json!(label);
        }
        if let Some(node_id) = &self.node_id {
            arguments["node_id"] = json!(node_id);
        }
        live.call_tool("cad_export_artifacts", arguments)
    }
}

pub(crate) fn emit_artifact_export(
    result: Result<Value, crate::runtime_host::HostError>,
    json_requested: bool,
) -> ExitCode {
    match result {
        Ok(mut report) => {
            let format = report["format"].as_str().unwrap_or("artifact");
            let path = report["requested_path"].as_str().unwrap_or_default();
            let bytes = report["bytes_written"].as_u64().unwrap_or_default();
            let message = format!("Exported {format} to {path} ({bytes} bytes)");
            report["status"] = json!("ok");
            emit_output(CommandOutput::report(message, report), json_requested)
        }
        Err(err) => crate::agent_cmd::fail(json_requested, &err),
    }
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Export geometry from the active branch of an .aicad project.
    Export {
        path: PathBuf,
        #[arg(long, value_name = "DIR", default_value = ".")]
        workspace: PathBuf,
        #[command(flatten)]
        artifact: ExportArtifactArgs,
    },
    /// Create a project container with a starter box.
    Init {
        dir: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long, value_enum, default_value_t = InitFormat::Directory)]
        format: InitFormat,
    },
    /// Open an `.aicad` container and return its canonical graph, emitted KCL source, document kind, and oplog history.
    #[command(name = "open-document")]
    OpenDocument { path: PathBuf },
    /// Save KCL source or a CanonicalGraph JSON into a new or existing `.aicad` container (preserving SQLite oplog & branches when updating).
    #[command(name = "save-document")]
    SaveDocument(SaveDocumentArgs),
    /// Pack a project into SQLite. A SQLite source contributes its active branch snapshot.
    Pack {
        src_dir: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value_t = PackFormat::Sqlite)]
        format: PackFormat,
    },
    /// Export the active branch snapshot into a standard or sharded project directory.
    Unpack {
        archive: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        sharded: bool,
    },
    /// Inspect any `.aicad` container (directory, sharded directory, or SQLite).
    Inspect {
        path: PathBuf,
        /// Read metadata and graph headers lazily without streaming or hashing binary blobs.
        #[arg(long = "metadata-only")]
        metadata_only: bool,
    },
    /// Emit the canonical `.kcl 2.0` projection.
    EmitKcl {
        path: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Apply an atomic graph patch (in-place ACID transaction for SQLite containers).
    ApplyPatch {
        path: PathBuf,
        #[arg(long)]
        patch: PathBuf,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long = "expected-seq")]
        expected_seq: Option<i64>,
    },
    /// Manage lightweight branches inside a SQLite `.aicad` container.
    Branch {
        path: PathBuf,
        #[command(subcommand)]
        action: BranchAction,
    },
    #[command(hide = true)]
    Checkout {
        path: PathBuf,
        branch_name: String,
    },
    /// Extract a closed local subgraph around focus nodes and project it to `.kcl 2.0`.
    #[command(name = "slice-context")]
    SliceContext {
        path: PathBuf,
        #[arg(long = "focus", required = true, num_args = 1.., value_delimiter = ',')]
        focus: Vec<String>,
        #[arg(long = "up", alias = "upstream-depth", default_value_t = 1)]
        up: usize,
        #[arg(long = "down", alias = "downstream-depth", default_value_t = 1)]
        down: usize,
        #[arg(long = "no-closure")]
        no_closure: bool,
        #[arg(long = "out-graph")]
        out_graph: Option<PathBuf>,
        #[arg(long = "out-kcl")]
        out_kcl: Option<PathBuf>,
    },
    /// Sweep orphan blobs, stale node caches, and discarded branches, then compact SQLite pages.
    Vacuum {
        path: PathBuf,
        #[arg(long = "keep-recent-oplog")]
        keep_recent_oplog: Option<usize>,
    },
    /// Bundle a project and all transitive `ExternalRef` containers into one standalone SQLite file.
    #[command(name = "pack-and-go")]
    PackAndGo {
        path: PathBuf,
        #[arg(long = "workspace-root")]
        workspace_root: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Merge STEP XCAF appearances, BOM, and PMI into a project.
    ImportStepXcaf {
        path: PathBuf,
        /// Read XCAF metadata from a STEP file using OCCT.
        #[arg(long, value_name = "FILE")]
        step: Option<PathBuf>,
        /// Read XCAF metadata from JSON.
        #[arg(long, value_name = "FILE")]
        xcaf_json: Option<PathBuf>,
        /// Mount the STEP file bytes as a content-addressed ImportAsset node in the project graph.
        #[arg(long)]
        mount_geometry: bool,
        /// Replace `project.graph.outputs` with the newly mounted ImportAsset node (requires --mount-geometry).
        #[arg(long)]
        replace_outputs: bool,
    },
    /// Write a STEP AP242 assembly from an XCAF export specification.
    ExportStepXcaf {
        #[arg(long, value_name = "FILE")]
        spec: PathBuf,
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Query the engineering standard library.
    Stdlib {
        kind: StdlibKind,
        query: String,
        /// Nominal size in millimeters, required for ISO 286.
        #[arg(long)]
        nominal_mm: Option<f64>,
    },
    /// Slice an implicit manufacturing field into a CLI contour stack.
    Slice(SliceArgs),
    /// Resolve an associative drawing sheet and export SVG, optionally with DXF and PDF.
    RenderDrawing {
        path: PathBuf,
        #[arg(long)]
        sheet: String,
        #[arg(long)]
        out_svg: PathBuf,
        #[arg(long)]
        out_dxf: Option<PathBuf>,
        #[arg(long)]
        out_pdf: Option<PathBuf>,
        /// How PDF text is represented. Defaults to embed-subset.
        #[arg(long, value_enum)]
        pdf_font_mode: Option<crate::drawing_cmd::PdfFontModeArg>,
        /// Language for drawing text and PDF font selection; defaults to the sheet's saved locale.
        #[arg(long)]
        drawing_lang: Option<String>,
    },
    /// Export the primary evaluated project mesh as a 3MF archive.
    #[command(name = "export-3mf")]
    Export3mf {
        path: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// TPMS sampling grid cells per axis.
        #[arg(long)]
        resolution: Option<usize>,
        /// Tessellation deflection for imported geometry, in millimeters.
        #[arg(long, value_name = "MM", allow_negative_numbers = true)]
        deflection: Option<f64>,
        /// Export preview geometry even if it is not a closed manifold.
        #[arg(long)]
        allow_non_manifold_preview: bool,
        #[arg(from_global)]
        json: bool,
    },
    /// Export evaluated project meshes and an assembly index as a cadpack.
    ExportCadpack {
        path: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Page through or search a cadpack assembly tree.
    CadpackTree {
        path: PathBuf,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        query: Option<String>,
    },
    /// Summarize cadpack components intersecting a bounding box in millimeters.
    CadpackDigest {
        path: PathBuf,
        #[arg(long, value_name = "X,Y,Z", allow_hyphen_values = true, value_parser = crate::cadpack_cmd::parse_vec3)]
        min: [f64; 3],
        #[arg(long, value_name = "X,Y,Z", allow_hyphen_values = true, value_parser = crate::cadpack_cmd::parse_vec3)]
        max: [f64; 3],
    },
    /// Check project meshes for interference, thin walls, and draft angles.
    DfmCheck {
        path: PathBuf,
        #[arg(long, default_value_t = 1.5)]
        min_wall_mm: f64,
        #[arg(long, default_value_t = 1.0, allow_negative_numbers = true)]
        min_draft_deg: f64,
        #[arg(long, default_value = "0,0,1", value_name = "X,Y,Z", allow_hyphen_values = true, value_parser = crate::cadpack_cmd::parse_vec3)]
        pull_dir: [f64; 3],
    },
    /// Import a 2D DXF or SVG cross-section profile into a StructuredSketch2D (and optionally extrude it).
    ImportProfile {
        path: PathBuf,
        #[arg(long)]
        input: PathBuf,
        #[arg(long, value_enum, default_value_t = CliProfileFormat::Auto)]
        format: CliProfileFormat,
        #[arg(long = "sketch-id", default_value = "imported_profile")]
        sketch_id: String,
        #[arg(long, value_enum, default_value_t = CliSketchPlane::Xy)]
        plane: CliSketchPlane,
        #[arg(long)]
        layer: Option<String>,
        #[arg(long, default_value_t = false)]
        center_origin: bool,
        #[arg(long = "extrude-mm")]
        extrude_mm: Option<f64>,
        #[arg(long, default_value_t = false)]
        symmetric: bool,
    },
    /// Unfold a sheet-metal `.aicad`, `.kcl`, or `.step` file to 2D flat-pattern DXF/JSON.
    Unfold {
        path: PathBuf,
        #[arg(long = "out-dxf")]
        out_dxf: Option<PathBuf>,
        #[arg(long = "out-json")]
        out_json: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = CliUnfoldMode::Auto)]
        mode: CliUnfoldMode,
        #[arg(long = "k-factor")]
        k_factor: Option<f64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum CliUnfoldMode {
    Auto,
    History,
    Brep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum CliProfileFormat {
    Auto,
    Dxf,
    Svg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum CliSketchPlane {
    Xy,
    Xz,
    Yz,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum InitFormat {
    #[value(name = "directory", alias = "single-dir", alias = "single_dir")]
    Directory,
    #[value(
        name = "sharded-dir",
        alias = "sharded_directory",
        alias = "sharded_dir",
        alias = "sharded"
    )]
    ShardedDir,
    #[value(name = "sqlite")]
    Sqlite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum PackFormat {
    #[value(name = "sqlite")]
    Sqlite,
}

#[derive(Subcommand)]
pub(crate) enum BranchAction {
    /// List all branches in the SQLite container.
    List,
    /// Create a lightweight branch forked from an existing branch.
    Create {
        branch_name: String,
        #[arg(long)]
        from: Option<String>,
        #[arg(long, value_enum)]
        purpose: Option<CliBranchPurpose>,
    },
    /// Switch the active branch of the SQLite container.
    Checkout { branch_name: String },
    /// Roll a branch back to an earlier oplog sequence number.
    Rollback {
        #[arg(long = "to-seq", allow_hyphen_values = true)]
        to_seq: i64,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long = "expected-seq")]
        expected_seq: Option<i64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum CliBranchPurpose {
    #[value(name = "user")]
    User,
    #[value(name = "ai_candidate", alias = "ai-candidate")]
    AiCandidate,
}

impl From<CliBranchPurpose> for BranchPurpose {
    fn from(value: CliBranchPurpose) -> Self {
        match value {
            CliBranchPurpose::User => Self::User,
            CliBranchPurpose::AiCandidate => Self::AiCandidate,
        }
    }
}

#[derive(Clone, ValueEnum)]
enum StdlibKind {
    Cbore,
    Csink,
    Tap,
    Bearing,
    Material,
    Profile,
    Iso286,
}

#[derive(Args)]
struct SliceArgs {
    path: PathBuf,
    #[arg(long)]
    out_cli: PathBuf,
    #[arg(long)]
    out_svg: Option<PathBuf>,
    #[arg(long, default_value_t = 1.0)]
    layer_height: f64,
    #[arg(long, default_value_t = 0.5)]
    xy_step: f64,
    /// Signed contour offset in millimeters. Positive values expand material.
    #[arg(long, value_name = "MM", allow_negative_numbers = true)]
    beam_offset_mm: Option<f64>,
    /// Generate hatch vectors in the CLI file with this spacing in millimeters.
    #[arg(long, value_name = "MM")]
    hatch_spacing_mm: Option<f64>,
    /// Hatch direction counterclockwise from X. Defaults to 0 degrees.
    #[arg(
        long,
        value_name = "DEG",
        requires = "hatch_spacing_mm",
        allow_negative_numbers = true
    )]
    hatch_angle_deg: Option<f64>,
    /// Reject invalid contours before writing output files.
    #[arg(long)]
    verify_contours: bool,
}

pub(super) enum CommandOutput {
    Kcl(String),
    Report {
        text: String,
        json: Value,
        exit_code: ExitCode,
    },
}

impl CommandOutput {
    pub(super) fn report(text: String, json: Value) -> Self {
        Self::Report {
            text,
            json,
            exit_code: ExitCode::SUCCESS,
        }
    }
}

pub(crate) fn run(args: ProjectArgs, kernel: &dyn GeometryKernel) -> ExitCode {
    let json_requested =
        args.json || matches!(&args.command, ProjectCommand::Export3mf { json: true, .. });
    match dispatch(args.command, kernel, json_requested) {
        Ok(status) => status,
        Err(error) => emit_error(error, json_requested),
    }
}

pub(super) fn emit_output(output: CommandOutput, json_requested: bool) -> ExitCode {
    match output {
        CommandOutput::Kcl(kcl) if json_requested => {
            println!("{:#}", json!({ "status": "ok", "kcl": kcl }));
        }
        CommandOutput::Kcl(kcl) => print!("{kcl}"),
        CommandOutput::Report {
            text,
            json,
            exit_code,
        } => {
            if json_requested {
                println!("{json:#}");
            } else if exit_code == ExitCode::SUCCESS {
                println!("{text}");
            } else {
                eprintln!("error: {text}");
            }
            return exit_code;
        }
    }
    ExitCode::SUCCESS
}

pub(super) fn emit_error(error: impl std::fmt::Display, json_requested: bool) -> ExitCode {
    if json_requested {
        println!(
            "{:#}",
            json!({ "status": "error", "message": format!("{error:#}") })
        );
    }
    eprintln!("error: {error:#}");
    tracing::error!(code = cad_observe::codes::R016_IO_ERROR, error_type = "IoError", "{}", format!("{error:#}"));
    ExitCode::from(2)
}

fn dispatch(
    command: ProjectCommand,
    kernel: &dyn GeometryKernel,
    json_requested: bool,
) -> Result<ExitCode> {
    let output = match command {
        ProjectCommand::Export {
            path,
            workspace,
            artifact,
        } => {
            return Ok(emit_artifact_export(
                artifact.export_existing(&workspace, &path),
                json_requested,
            ));
        }
        ProjectCommand::Init { dir, name, format } => init_project(&dir, &name, format, kernel),
        ProjectCommand::OpenDocument { path } => open_document_project(&path),
        ProjectCommand::SaveDocument(args) => save_document_project(args, kernel),
        ProjectCommand::Pack {
            src_dir,
            out,
            format,
        } => pack_project(&src_dir, &out, format),
        ProjectCommand::Unpack {
            archive,
            out,
            sharded,
        } => unpack_project(&archive, &out, sharded),
        ProjectCommand::Inspect {
            path,
            metadata_only,
        } => inspect_project(&path, metadata_only, kernel),
        ProjectCommand::EmitKcl { path, out } => emit_project_kcl(&path, out.as_deref()),
        ProjectCommand::ApplyPatch {
            path,
            patch,
            branch,
            expected_seq,
        } => apply_project_patch(&path, &patch, branch.as_deref(), expected_seq),
        ProjectCommand::Branch { path, action } => branch_project(&path, action),
        ProjectCommand::Checkout { path, branch_name } => {
            branch_project(&path, BranchAction::Checkout { branch_name })
        }
        ProjectCommand::SliceContext {
            path,
            focus,
            up,
            down,
            no_closure,
            out_graph,
            out_kcl,
        } => slice_context_project(
            &path,
            &focus,
            up,
            down,
            !no_closure,
            out_graph.as_deref(),
            out_kcl.as_deref(),
        ),
        ProjectCommand::Vacuum {
            path,
            keep_recent_oplog,
        } => vacuum_project(&path, keep_recent_oplog),
        ProjectCommand::PackAndGo {
            path,
            workspace_root,
            out,
        } => pack_and_go_project(&path, &workspace_root, &out),
        ProjectCommand::ImportStepXcaf {
            path,
            step,
            xcaf_json,
            mount_geometry,
            replace_outputs,
        } => {
            return crate::xcaf_cmd::run_import_step_xcaf(
                &path,
                step.as_deref(),
                xcaf_json.as_deref(),
                mount_geometry,
                replace_outputs,
                json_requested,
            );
        }
        ProjectCommand::ExportStepXcaf { spec, out } => {
            return crate::xcaf_cmd::run_export_step_xcaf(&spec, &out, json_requested);
        }
        ProjectCommand::Stdlib {
            kind,
            query,
            nominal_mm,
        } => stdlib_lookup(kind, &query, nominal_mm),
        ProjectCommand::Slice(args) => slice_project(args),
        ProjectCommand::RenderDrawing {
            path,
            sheet,
            out_svg,
            out_dxf,
            out_pdf,
            pdf_font_mode,
            drawing_lang,
        } => render_drawing_project(
            &path,
            &sheet,
            &out_svg,
            out_dxf.as_deref(),
            out_pdf.as_deref(),
            pdf_font_mode,
            drawing_lang.as_deref(),
            kernel,
        ),
        ProjectCommand::Export3mf {
            path,
            out,
            resolution,
            deflection,
            allow_non_manifold_preview,
            json: _,
        } => export_3mf_project(
            &path,
            &out,
            resolution,
            deflection,
            allow_non_manifold_preview,
            kernel,
        ),
        ProjectCommand::ExportCadpack { path, out } => {
            crate::cadpack_cmd::export(&path, &out, kernel)
        }
        ProjectCommand::CadpackTree {
            path,
            offset,
            limit,
            query,
        } => crate::cadpack_cmd::tree(&path, offset, limit, query.as_deref()),
        ProjectCommand::CadpackDigest { path, min, max } => {
            crate::cadpack_cmd::digest(&path, min, max)
        }
        ProjectCommand::DfmCheck {
            path,
            min_wall_mm,
            min_draft_deg,
            pull_dir,
        } => crate::cadpack_cmd::dfm_check(&path, min_wall_mm, min_draft_deg, pull_dir, kernel),
        ProjectCommand::ImportProfile {
            path,
            input,
            format,
            sketch_id,
            plane,
            layer,
            center_origin,
            extrude_mm,
            symmetric,
        } => import_profile_project(
            &path,
            &input,
            format,
            &sketch_id,
            plane,
            layer.as_deref(),
            center_origin,
            extrude_mm,
            symmetric,
        ),
        ProjectCommand::Unfold {
            path,
            out_dxf,
            out_json,
            mode,
            k_factor,
        } => unfold_project(
            &path,
            out_dxf.as_deref(),
            out_json.as_deref(),
            mode,
            k_factor,
            kernel,
        ),
    }?;
    Ok(emit_output(output, json_requested))
}

fn current_kernel(kernel: &dyn GeometryKernel) -> KernelFingerprint {
    KernelFingerprint::new(kernel.backend_name(), env!("CARGO_PKG_VERSION"))
}

pub(super) fn storage_kind_cli_name(kind: StorageKind) -> &'static str {
    match kind {
        StorageKind::UnpackedSingleGraphDir => "directory",
        StorageKind::UnpackedShardedDir => "sharded_directory",
        StorageKind::SqliteContainer => "sqlite",
    }
}

pub(super) fn load_project_auto(path: &Path) -> Result<(ProjectFormat, AicadProject)> {
    let format = ProjectFormat::detect(path)?;
    let project = format.load(path)?;
    Ok((format, project))
}

fn document_history_json(snapshot: Option<&CommittedBranchSnapshot>) -> Value {
    let history = snapshot.map(|snapshot| &snapshot.history);
    json!({
        "branch": snapshot.map(|s| &s.branch),
        "can_rollback": history.is_some_and(|h| h.can_undo),
        "oplog_len": snapshot.map_or(0, |s| s.oplog_len),
        "head_seq": history.map(|h| h.head_seq),
        "previous_seq": history.and_then(|h| h.target_seq),
    })
}

fn canonical_document_id(path: &Path) -> String {
    let resolved = path
        .canonicalize()
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy();
    let stripped = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| text.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| text.into_owned());
    #[cfg(windows)]
    {
        stripped.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped
    }
}

fn open_document_project(path: &Path) -> Result<CommandOutput> {
    let format = ProjectFormat::detect(path)?;
    let (manifest, graph, kcl_view, history, saved_revision) = if format == ProjectFormat::Sqlite {
        let container = SqliteContainer::open(path)?;
        let snapshot = container.load_verified_document_snapshot()?;
        let history = document_history_json(Some(&snapshot));
        (
            snapshot.manifest,
            snapshot.graph,
            snapshot.kcl_view,
            history,
            snapshot.history.head_seq,
        )
    } else {
        let project = format.load(path)?;
        (
            project.manifest,
            project.graph,
            project.kcl_view,
            document_history_json(None),
            0,
        )
    };
    let source = if graph.nodes.is_empty() {
        kcl_view
            .filter(|source| !source.trim().is_empty())
            .context("cannot reconstruct KCL source from empty `.aicad` project")?
    } else {
        emit_kcl(&graph).context("cannot emit KCL source from project graph")?
    };
    let document_id = canonical_document_id(path);
    let source_hash = compute_sha256_hex(source.as_bytes());
    let document_kind = manifest.document_kind;
    let payload = json!({
        "status": "ok",
        "project_path": path.display().to_string(),
        "project_name": manifest.project_name,
        "document_kind": document_kind.as_str(),
        "document_id": document_id,
        "saved_revision": saved_revision,
        "source_hash": source_hash,
        "source": source,
        "graph": graph,
        "history": history
    });
    let text = format!(
        "Opened `.aicad` {} `{}` ({})",
        document_kind.as_str(),
        manifest.project_name,
        path.display()
    );
    Ok(CommandOutput::report(text, payload))
}

fn preserve_document_blobs(existing: &CanonicalGraph, next: &mut CanonicalGraph) {
    for (handle, entry) in &existing.blobs {
        if (handle == "pmi:document"
            || handle.starts_with("drawing:")
            || entry.handle.0 == "pmi:document"
            || entry.handle.0.starts_with("drawing:"))
            && !next.blobs.contains_key(handle)
        {
            next.blobs.insert(handle.clone(), entry.clone());
        }
    }
}

fn format_container_cas_error(context: &str, err: ContainerError) -> anyhow::Error {
    match err {
        ContainerError::RevisionConflict { expected, actual }
        | ContainerError::BranchRevisionConflict {
            expected, actual, ..
        } => anyhow::anyhow!(
            "E409_REVISION_CONFLICT: {context}: expected seq {expected}, actual seq {actual}"
        ),
        ContainerError::ActiveBranchConflict { expected, actual } => anyhow::anyhow!(
            "E409_REVISION_CONFLICT: {context}: expected active branch `{expected}`, actual `{actual}`"
        ),
        other => anyhow::anyhow!("{context}: {other}"),
    }
}

fn parse_expected_cas_seq(expected_seq: Option<i64>) -> Result<Option<u64>> {
    match expected_seq {
        Some(exp) if exp < 0 => {
            bail!("E409_REVISION_CONFLICT: expected seq {exp} cannot be negative")
        }
        Some(exp) => Ok(Some(u64::try_from(exp).unwrap_or(0))),
        None => Ok(None),
    }
}

fn check_document_revision(
    branch: &str,
    head: u64,
    expected_branch: Option<&str>,
    expected_seq: Option<u64>,
) -> Result<()> {
    if let Some(expected) = expected_branch.filter(|expected| *expected != branch) {
        return Err(format_container_cas_error(
            "cannot save document",
            ContainerError::ActiveBranchConflict {
                expected: expected.into(),
                actual: branch.into(),
            },
        ));
    }
    if let Some(expected) = expected_seq.filter(|expected| *expected != head) {
        return Err(format_container_cas_error(
            "cannot save document",
            ContainerError::RevisionConflict {
                expected,
                actual: head,
            },
        ));
    }
    Ok(())
}

fn save_document_project(
    args: SaveDocumentArgs,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    let path = args.path.as_path();
    let kcl_path = args.kcl.as_deref();
    let graph_path = args.graph.as_deref();
    let explicit_kind = args.document_kind.map(DocumentKind::from);
    let expected_branch = args.expected_branch.as_deref();
    let out_snapshot = args.out_snapshot.as_deref();
    let trimmed_name = args.name.trim();
    if trimmed_name.is_empty() {
        bail!("project name must not be empty");
    }
    let cas_override = parse_expected_cas_seq(args.expected_seq)?;
    let source = match kcl_path {
        Some(p) => fs::read_to_string(p)
            .with_context(|| format!("cannot read KCL source `{}`", p.display()))?,
        None => String::new(),
    };
    let mut graph = match graph_path {
        Some(p) => {
            let raw = fs::read_to_string(p)
                .with_context(|| format!("cannot read canonical graph JSON `{}`", p.display()))?;
            let parsed: CanonicalGraph = serde_json::from_str(&raw)
                .with_context(|| format!("cannot parse canonical graph JSON `{}`", p.display()))?;
            cad_ir::validate_graph(&parsed)
                .map_err(|err| anyhow::anyhow!("invalid canonical graph `{}`: {err}", p.display()))?;
            parsed
        }
        None => parse_any_kcl_to_graph(&source)
            .map_err(|err| anyhow::anyhow!("cannot compile KCL into canonical graph: {err}"))?,
    };
    let emitted_source = if graph.nodes.is_empty() {
        source.clone()
    } else {
        emit_kcl(&graph).unwrap_or_else(|_| source.clone())
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create parent directory `{}`", parent.display()))?;
    }

    let (project_name, document_kind, saved_graph, final_source, history, saved_revision) = if path
        .exists()
    {
        let format = ProjectFormat::detect(path)?;
        match format {
            ProjectFormat::Sqlite => {
                let mut container = SqliteContainer::open(path)?;
                let baseline = container.load_document_snapshot()?;
                let head = u64::try_from(baseline.history.head_seq).unwrap_or(0);
                // The diff must use the same branch/head that the write will check.
                check_document_revision(&baseline.branch, head, expected_branch, cas_override)?;
                if graph_path.is_none() {
                    preserve_document_blobs(&baseline.graph, &mut graph);
                }
                let patch_id = format!(
                    "save-kcl-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                );
                let mut patch = diff_graphs(&baseline.graph, &graph, &patch_id);
                patch.description = if graph_path.is_some() {
                    "save .aicad from canonical graph".to_owned()
                } else {
                    "save .aicad from current KCL".to_owned()
                };
                let snapshot = container
                    .apply_patch_snapshot(
                        &patch,
                        Some(&baseline.branch),
                        Some(head),
                        explicit_kind,
                        out_snapshot,
                    )
                    .map_err(|err| {
                        format_container_cas_error("cannot save SQLite document", err)
                    })?;
                saved_document_result(snapshot, emitted_source)
            }
            ProjectFormat::Directory | ProjectFormat::ShardedDirectory => {
                if out_snapshot.is_some() {
                    bail!("--out-snapshot requires a SQLite `.aicad` container");
                }
                check_document_revision("main", 0, expected_branch, cas_override)?;
                let mut existing = format.load(path)?;
                let next_kind = explicit_kind.unwrap_or(existing.manifest.document_kind);
                if graph_path.is_none() {
                    preserve_document_blobs(&existing.graph, &mut graph);
                }
                let emitted_source = if graph.nodes.is_empty() {
                    source.clone()
                } else {
                    emit_kcl(&graph).unwrap_or(emitted_source)
                };
                existing.graph = graph;
                existing.manifest.document_kind = next_kind;
                existing.kcl_view = Some(emitted_source.clone());
                format.save(&existing, path)?;
                (
                    existing.manifest.project_name,
                    next_kind,
                    existing.graph,
                    emitted_source,
                    document_history_json(None),
                    0,
                )
            }
        }
    } else {
        check_document_revision("main", 0, expected_branch, cas_override)?;
        let resolved_kind = explicit_kind.unwrap_or_else(|| DocumentKind::infer_from_graph(&graph));
        let mut manifest = ContainerManifest::new(trimmed_name, current_kernel(kernel));
        manifest.document_kind = resolved_kind;
        let mut project = AicadProject::new(manifest, graph);
        project.kcl_view = Some(emitted_source.clone());
        let snapshot = SqliteContainer::create_document_snapshot(path, &project, out_snapshot)
            .map_err(|err| match &err {
                ContainerError::Io(io)
                    if io.kind() == ErrorKind::AlreadyExists && path.exists() =>
                {
                    anyhow::anyhow!("E409_REVISION_CONFLICT: project was created by another writer")
                }
                _ => err.into(),
            })?;
        saved_document_result(snapshot, emitted_source)
    };

    let document_id = canonical_document_id(path);
    let source_hash = compute_sha256_hex(final_source.as_bytes());
    let payload = json!({
        "status": "ok",
        "project_path": path.display().to_string(),
        "project_name": project_name,
        "document_kind": document_kind.as_str(),
        "document_id": document_id,
        "saved_revision": saved_revision,
        "source_hash": source_hash,
        "source": final_source,
        "graph": saved_graph,
        "history": history
    });
    let text = format!(
        "Saved `.aicad` {} `{}` -> {}",
        document_kind.as_str(),
        project_name,
        path.display()
    );
    Ok(CommandOutput::report(text, payload))
}

fn saved_document_result(
    snapshot: CommittedBranchSnapshot,
    fallback_source: String,
) -> (String, DocumentKind, CanonicalGraph, String, Value, i64) {
    let history = document_history_json(Some(&snapshot));
    let source = if snapshot.graph.nodes.is_empty() {
        fallback_source
    } else {
        emit_kcl(&snapshot.graph).unwrap_or(fallback_source)
    };
    (
        snapshot.manifest.project_name,
        snapshot.manifest.document_kind,
        snapshot.graph,
        source,
        history,
        snapshot.history.head_seq,
    )
}

fn init_project(
    target: &Path,
    name: &str,
    format: InitFormat,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    if name.trim().is_empty() {
        bail!("project name must not be empty");
    }

    match format {
        InitFormat::Directory | InitFormat::ShardedDir => {
            let existing_entry = match fs::read_dir(target) {
                Ok(mut entries) => entries.next().transpose(),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
            .with_context(|| format!("cannot read project directory `{}`", target.display()))?;
            if existing_entry.is_some() {
                bail!("project directory `{}` is not empty", target.display());
            }
        }
        InitFormat::Sqlite => {
            if fs::symlink_metadata(target).is_ok() {
                bail!("project target `{}` already exists", target.display());
            }
        }
    }

    let graph = starter_graph()?;
    let mut manifest = ContainerManifest::new(name, current_kernel(kernel));
    if matches!(format, InitFormat::ShardedDir | InitFormat::Sqlite) {
        manifest.kcl_projection_policy = KclProjectionPolicy::OnDemandDynamic;
        manifest.kcl_view = None;
    }

    let mut project = AicadProject::new(manifest, graph);
    if project.manifest.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced {
        project.kcl_view = Some(emit_kcl(&project.graph).context("cannot emit starter KCL")?);
    }

    let target_format = match format {
        InitFormat::Directory => ProjectFormat::Directory,
        InitFormat::ShardedDir => ProjectFormat::ShardedDirectory,
        InitFormat::Sqlite => ProjectFormat::Sqlite,
    };
    target_format.save(&project, target)?;

    Ok(CommandOutput::report(
        format!("Created project {name} at {}", target.display()),
        json!({
            "status": "ok",
            "project_name": name,
            "path": target.to_string_lossy(),
            "storage": target_format.name(),
        }),
    ))
}

fn starter_graph() -> Result<CanonicalGraph> {
    let mut graph = CanonicalGraph::new("main");
    let mut inputs_for_box = BTreeMap::new();
    for (name, value) in [("width", 20.0), ("height", 10.0), ("depth", 15.0)] {
        let value = Quantity::length(value, LengthUnit::Mm)?;
        graph.parameters.insert(
            name.to_owned(),
            ParameterDef {
                name: ParamId::from(name),
                ir_type: IrType::Length,
                value: IrValue::Quantity(value),
                formula: None,
            },
        );
        let id = format!("{name}_param");
        graph.nodes.insert(
            id.clone(),
            IrNode {
                id: NodeId::from(id.clone()),
                name: id.clone(),
                kind: NodeKind::ParameterRef {
                    param_id: ParamId::from(name),
                },
                inputs: BTreeMap::new(),
                output_type: IrType::Length,
                state: NodeState::Valid,
                kernel_op_version: None,
                metadata: BTreeMap::new(),
            },
        );
        inputs_for_box.insert(
            name.to_owned(),
            IrValue::NodeRef {
                node_id: NodeId::from(id),
                port: OUTPUT_PORT.to_owned(),
            },
        );
    }
    inputs_for_box.insert("origin".to_owned(), IrValue::Vec3([0.0, 0.0, 0.0]));
    graph.nodes.insert(
        "box".to_owned(),
        IrNode {
            id: NodeId::from("box"),
            name: "Starter box".to_owned(),
            kind: NodeKind::PrimitiveBox,
            inputs: inputs_for_box,
            output_type: IrType::Solid,
            state: NodeState::Valid,
            kernel_op_version: None,
            metadata: BTreeMap::new(),
        },
    );
    graph.outputs.push(NodeId::from("box"));
    Ok(graph)
}

fn ensure_distinct_snapshot_output(src: &Path, out: &Path) -> Result<()> {
    if same_target_path(src, out).context("cannot compare source and output file identity")? {
        bail!("source and output resolve to the same file");
    }
    Ok(())
}

fn load_export_snapshot(
    src: &Path,
    operation: &str,
) -> Result<(AicadProject, Option<String>, Vec<String>)> {
    let format = ProjectFormat::detect(src)?;
    if format != ProjectFormat::Sqlite {
        return Ok((format.load(src)?, None, Vec::new()));
    }

    // SQLite header bytes 18 and 19 are the write/read format versions. Version 2
    // uses WAL. Keep the on-disk journal mode when opening a snapshot source.
    let mut header = [0; 20];
    fs::File::open(src)?.read_exact(&mut header)?;
    let policy = if header[18..20] == [2, 2] {
        JournalPolicy::Wal
    } else {
        JournalPolicy::SafeRollback
    };
    let container = SqliteContainer::open_with_policy(src, policy)?;
    let branch = container.active_branch()?;
    let project = container.load_project()?;
    if container.active_branch()? != branch {
        bail!("the active branch changed while reading the SQLite snapshot");
    }
    let omitted_branches: Vec<_> = container
        .list_branches()?
        .into_iter()
        .filter(|info| info.branch_name != branch)
        .map(|info| info.branch_name)
        .collect();
    let oplog_count = container.oplog_entries(None)?.len();
    let redo_count = container.redo_entries(None)?.len();
    let mut warnings = Vec::new();
    if !omitted_branches.is_empty() || oplog_count > 0 || redo_count > 0 {
        let branch_list = if omitted_branches.is_empty() {
            "none".to_owned()
        } else {
            omitted_branches.join(", ")
        };
        warnings.push(format!(
            "`project {operation}` exports only the active branch `{branch}` snapshot; omitted {} non-active branch(es) ({branch_list}), {oplog_count} oplog entries, and {redo_count} redo entries",
            omitted_branches.len(),
        ));
    }
    let bundled_count = container.list_bundled_refs()?.len();
    if bundled_count > 0 {
        warnings.push(format!(
            "`project {operation}` omitted {bundled_count} bundled external reference(s)"
        ));
    }
    Ok((project, Some(branch), warnings))
}

fn pack_project(src: &Path, out: &Path, format: PackFormat) -> Result<CommandOutput> {
    ensure_distinct_snapshot_output(src, out)?;
    let (project, active_branch, warnings) = load_export_snapshot(src, "pack")?;
    ensure_distinct_snapshot_output(src, out)?;

    let format_name = match format {
        PackFormat::Sqlite => {
            project.save_sqlite(out).with_context(|| {
                format!("cannot save SQLite project container `{}`", out.display())
            })?;
            "sqlite"
        }
    };
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }
    let snapshot_scope = if active_branch.is_some() {
        "active_branch_flattened"
    } else {
        "lossless_bundle"
    };

    Ok(CommandOutput::report(
        format!("Packed {} to {} ({format_name})", src.display(), out.display()),
        json!({
            "status": "ok",
            "source": src.to_string_lossy(),
            "archive": out.to_string_lossy(),
            "out": out.to_string_lossy(),
            "format": format_name,
            "snapshot_scope": snapshot_scope,
            "active_branch": active_branch,
            "warnings": warnings,
        }),
    ))
}

fn unpack_project(src: &Path, out: &Path, sharded: bool) -> Result<CommandOutput> {
    ensure_distinct_snapshot_output(src, out)?;
    let (mut project, active_branch, warnings) = load_export_snapshot(src, "unpack")?;
    let target_format = if sharded {
        ProjectFormat::ShardedDirectory
    } else {
        if project.manifest.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced
            && project.kcl_view.is_none()
        {
            project.kcl_view = Some(emit_kcl(&project.graph).context("cannot project KCL view")?);
        }
        ProjectFormat::Directory
    };
    target_format.save(&project, out)?;
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }
    let mut payload = json!({
        "status": "ok",
        "archive": src.to_string_lossy(),
        "path": out.to_string_lossy(),
        "sharded": sharded,
        "storage": target_format.name(),
        "snapshot_scope": "active_branch_only",
    });
    if let Some(branch) = active_branch {
        payload["active_branch"] = json!(branch);
    }
    if !warnings.is_empty() {
        payload["warnings"] = json!(warnings);
    }
    Ok(CommandOutput::report(
        format!("Unpacked {} to {}", src.display(), out.display()),
        payload,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProjectFormat {
    Directory,
    ShardedDirectory,
    Sqlite,
}

impl ProjectFormat {
    pub(super) fn detect(path: &Path) -> Result<Self> {
        let kind = detect_storage_kind(path)
            .with_context(|| format!("cannot access project `{}`", path.display()))?;
        Ok(match kind {
            StorageKind::UnpackedSingleGraphDir => Self::Directory,
            StorageKind::UnpackedShardedDir => Self::ShardedDirectory,
            StorageKind::SqliteContainer => Self::Sqlite,
        })
    }

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Directory => "directory",
            Self::ShardedDirectory => "sharded_directory",
            Self::Sqlite => "sqlite",
        }
    }

    pub(super) fn load(self, path: &Path) -> Result<AicadProject> {
        match self {
            Self::Directory => AicadProject::load_directory(path),
            Self::ShardedDirectory => AicadProject::load_sharded_directory(path),
            Self::Sqlite => AicadProject::load_sqlite(path),
        }
        .with_context(|| format!("cannot load project {} `{}`", self.name(), path.display()))
    }

    pub(super) fn save(self, project: &AicadProject, path: &Path) -> Result<()> {
        match self {
            Self::Directory => project.save_directory(path),
            Self::ShardedDirectory => project.save_sharded_directory(path),
            Self::Sqlite => project.save_sqlite(path),
        }
        .with_context(|| format!("cannot save project {} `{}`", self.name(), path.display()))
    }
}

fn inspect_project(
    path: &Path,
    metadata_only: bool,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    let reader = LazyProjectReader::open(path)
        .with_context(|| format!("cannot inspect project `{}`", path.display()))?;
    if !metadata_only {
        for blob in reader.graph().blobs.values() {
            reader
                .stream_blob(&blob.relative_path, &mut std::io::sink())
                .with_context(|| {
                    format!(
                        "blob integrity check failed for `{}` in `{}`",
                        blob.relative_path,
                        path.display()
                    )
                })?;
        }
    }

    let summary = reader.inspect_summary(&current_kernel(kernel));
    let cache_status = cache_status_name(summary.cache_status);
    let storage = storage_kind_cli_name(summary.storage_kind);
    let project_name = &summary.project_name;
    let format_version = summary.format_version;
    let ir_schema_version = summary.ir_schema_version;
    let node_count = summary.node_count;
    let parameter_count = summary.parameter_count;
    let blob_count = summary.blob_count;
    let pmi_count = summary.pmi_count;
    let bom_count = summary.bom_count;
    let drawing_count = summary.drawing_count;

    Ok(CommandOutput::report(
        format!(
            "{project_name}\n\
             Format {format_version}, IR schema {ir_schema_version}, storage {storage}, branch {}\n\
             Nodes {node_count}, parameters {parameter_count}, blobs {blob_count}, extrefs {}\n\
             PMI {pmi_count}, BOM {bom_count}, drawings {drawing_count}\n\
             Cache {cache_status} (node caches: {}, bundled refs: {})",
            summary.active_branch,
            summary.external_ref_count,
            summary.node_brep_cache_count,
            summary.bundled_ref_count,
        ),
        json!({
            "status": "ok",
            "project_name": project_name,
            "format_version": format_version,
            "ir_schema_version": ir_schema_version,
            "active_branch": summary.active_branch,
            "node_count": node_count,
            "parameter_count": parameter_count,
            "blob_count": blob_count,
            "external_ref_count": summary.external_ref_count,
            "pmi_count": pmi_count,
            "appearance_count": summary.appearance_count,
            "bom_count": bom_count,
            "drawing_count": drawing_count,
            "node_brep_cache_count": summary.node_brep_cache_count,
            "bundled_ref_count": summary.bundled_ref_count,
            "has_cadpack": summary.has_cadpack,
            "cache_status": cache_status,
            "storage": storage,
        }),
    ))
}

fn cache_status_name(status: CacheStatus) -> &'static str {
    match status {
        CacheStatus::FreshExactMatch => "fresh_exact_match",
        CacheStatus::KernelVersionDrift { .. } => "kernel_version_drift",
        CacheStatus::GraphModified => "graph_modified",
        CacheStatus::Missing => "missing",
    }
}

fn emit_project_kcl(path: &Path, out: Option<&Path>) -> Result<CommandOutput> {
    let reader = LazyProjectReader::open(path)
        .with_context(|| format!("cannot open project `{}`", path.display()))?;
    let kcl = emit_kcl(reader.graph()).context("cannot emit KCL")?;
    if let Some(out) = out {
        if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(out, kcl).with_context(|| format!("cannot write KCL to `{}`", out.display()))?;
        Ok(CommandOutput::report(
            format!("Wrote KCL to {}", out.display()),
            json!({ "status": "ok", "path": out.to_string_lossy() }),
        ))
    } else {
        Ok(CommandOutput::Kcl(kcl))
    }
}

fn apply_project_patch(
    path: &Path,
    patch_path: &Path,
    branch: Option<&str>,
    expected_seq: Option<i64>,
) -> Result<CommandOutput> {
    let cas_expected = parse_expected_cas_seq(expected_seq)?;
    let patch_text = fs::read_to_string(patch_path)
        .with_context(|| format!("cannot read patch `{}`", patch_path.display()))?;
    let patch: GraphPatch = serde_json::from_str(&patch_text)
        .with_context(|| format!("cannot parse patch `{}`", patch_path.display()))?;

    let storage = ProjectFormat::detect(path)?;
    if storage == ProjectFormat::Sqlite {
        let entry = apply_patch_in_place_with_expected_seq(
            path,
            &patch,
            branch,
            OplogActor::HumanGui,
            cas_expected,
        )
        .map_err(|err| {
            format_container_cas_error(&format!("cannot apply patch `{}`", patch.patch_id), err)
        })?;
        return Ok(CommandOutput::report(
            format!(
                "Applied patch {} to {} (branch {}, seq {})",
                entry.patch_id,
                path.display(),
                entry.branch_name,
                entry.seq
            ),
            json!({
                "status": "ok",
                "patch_id": entry.patch_id,
                "path": path.to_string_lossy(),
                "branch": entry.branch_name,
                "branch_name": entry.branch_name,
                "seq": entry.seq,
                "oplog_seq": entry.seq,
                "outputs_merkle": entry.outputs_merkle,
            }),
        ));
    }

    if let Some(branch_name) = branch
        && branch_name != "main"
    {
        bail!(
            "--branch `{branch_name}` requires a SQLite `.aicad` container (storage `{}` supports only `main`)",
            storage.name()
        );
    }

    let mut project = storage.load(path)?;
    project
        .graph
        .apply_patch(&patch)
        .with_context(|| format!("cannot apply patch `{}`", patch.patch_id))?;
    match project.manifest.kcl_projection_policy {
        KclProjectionPolicy::MaterializedSynced => {
            project.kcl_view = Some(emit_kcl(&project.graph).context("cannot refresh KCL view")?);
        }
        KclProjectionPolicy::OnDemandDynamic => {
            project.kcl_view = None;
        }
    }
    storage.save(&project, path)?;
    Ok(CommandOutput::report(
        format!("Applied patch {} to {}", patch.patch_id, path.display()),
        json!({
            "status": "ok",
            "patch_id": patch.patch_id,
            "path": path.to_string_lossy(),
            "branch": "main",
            "branch_name": "main",
        }),
    ))
}

fn open_sqlite_for_cli(path: &Path) -> Result<SqliteContainer> {
    let kind = detect_storage_kind(path)
        .with_context(|| format!("cannot access container `{}`", path.display()))?;
    if kind != StorageKind::SqliteContainer {
        bail!(
            "operation requires a SQLite `.aicad` container at `{}` (found `{}`)",
            path.display(),
            storage_kind_cli_name(kind)
        );
    }
    SqliteContainer::open(path)
        .with_context(|| format!("cannot open SQLite container `{}`", path.display()))
}

pub(crate) fn branch_project(path: &Path, action: BranchAction) -> Result<CommandOutput> {
    let mut container = open_sqlite_for_cli(path)?;
    match action {
        BranchAction::List => {
            let active_branch = container.active_branch()?;
            let branches = container.list_branches()?;
            let mut lines = Vec::with_capacity(branches.len());
            for info in &branches {
                let marker = if info.is_active { "*" } else { " " };
                lines.push(format!(
                    "{marker} {} (seq {}, purpose {}, status {})",
                    info.branch_name,
                    info.head_seq,
                    info.purpose.as_str(),
                    info.status.as_str()
                ));
            }
            Ok(CommandOutput::report(
                lines.join("\n"),
                json!({
                    "status": "ok",
                    "active_branch": active_branch,
                    "branches": branches,
                }),
            ))
        }
        BranchAction::Create {
            branch_name,
            from,
            purpose,
        } => {
            let info = match purpose {
                Some(purpose) => container
                    .create_branch_with_purpose(&branch_name, from.as_deref(), purpose.into())
                    .with_context(|| format!("cannot create branch `{branch_name}`"))?,
                None => container
                    .create_branch(&branch_name, from.as_deref())
                    .with_context(|| format!("cannot create branch `{branch_name}`"))?,
            };
            Ok(CommandOutput::report(
                format!(
                    "Created branch {} (seq {}, purpose {})",
                    info.branch_name,
                    info.head_seq,
                    info.purpose.as_str()
                ),
                json!({
                    "status": "ok",
                    "branch": info,
                }),
            ))
        }
        BranchAction::Checkout { branch_name } => {
            let graph = container
                .checkout_branch(&branch_name)
                .with_context(|| format!("cannot checkout branch `{branch_name}`"))?;
            let node_count = graph.nodes.len();
            Ok(CommandOutput::report(
                format!("Switched to branch {branch_name} ({node_count} nodes)"),
                json!({
                    "status": "ok",
                    "active_branch": branch_name,
                    "node_count": node_count,
                }),
            ))
        }
        BranchAction::Rollback {
            to_seq,
            branch,
            expected_seq,
        } => {
            if expected_seq.is_some_and(|exp| exp < 0) {
                bail!(
                    "E409_REVISION_CONFLICT: expected seq {} cannot be negative",
                    expected_seq.unwrap_or_default()
                );
            }
            let active = container.active_branch()?;
            let target_branch = branch.unwrap_or_else(|| active.clone());
            let head = container.branch_undo_history(&target_branch)?.head_seq;
            let expected_head = expected_seq.unwrap_or(head);
            let graph = if target_branch == active {
                container.undo_to_seq_checked(&target_branch, expected_head, to_seq)
            } else {
                container.rollback_branch_to_seq_with_expected_seq(
                    &target_branch,
                    to_seq,
                    Some(expected_head),
                )
            }
            .map_err(|err| {
                format_container_cas_error(
                    &format!("cannot roll back branch `{target_branch}` to seq {to_seq}"),
                    err,
                )
            })?;
            let node_count = graph.nodes.len();
            Ok(CommandOutput::report(
                format!(
                    "Rolled back branch {target_branch} to seq {to_seq} ({node_count} nodes)"
                ),
                json!({
                    "status": "ok",
                    "active_branch": target_branch,
                    "head_seq": to_seq,
                    "node_count": node_count,
                }),
            ))
        }
    }
}

pub(crate) fn slice_context_project(
    path: &Path,
    raw_focus: &[String],
    upstream_depth: usize,
    downstream_depth: usize,
    ensure_valid_closure: bool,
    out_graph: Option<&Path>,
    out_kcl: Option<&Path>,
) -> Result<CommandOutput> {
    let mut focus_names = Vec::new();
    let mut focus_nodes = Vec::new();
    for raw in raw_focus {
        for item in raw.split(',') {
            let trimmed = item.trim();
            if !trimmed.is_empty() && !focus_names.iter().any(|existing| existing == trimmed) {
                focus_names.push(trimmed.to_owned());
                focus_nodes.push(NodeId::from(trimmed));
            }
        }
    }
    if focus_nodes.is_empty() {
        bail!("at least one non-empty --focus node ID is required");
    }

    let reader = LazyProjectReader::open(path)
        .with_context(|| format!("cannot open project `{}`", path.display()))?;
    let total_node_count = reader.graph().nodes.len();
    let options = ContextSliceOptions {
        focus_nodes,
        upstream_depth,
        downstream_depth,
        ensure_valid_closure,
    };
    let sliced = extract_context_slice(reader.graph(), &options)
        .with_context(|| format!("cannot slice context in `{}`", path.display()))?;

    let kcl = match emit_kcl(&sliced) {
        Ok(text) => text,
        Err(err) if !ensure_valid_closure => {
            format!("// unclosed slice cannot emit standalone KCL: {err}\n")
        }
        Err(err) => return Err(err).context("cannot emit KCL for context slice"),
    };

    if let Some(out_graph) = out_graph {
        if let Some(parent) = out_graph.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&sliced)?;
        fs::write(out_graph, bytes)
            .with_context(|| format!("cannot write sliced graph `{}`", out_graph.display()))?;
    }
    if let Some(out_kcl) = out_kcl {
        if let Some(parent) = out_kcl.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(out_kcl, &kcl)
            .with_context(|| format!("cannot write sliced KCL `{}`", out_kcl.display()))?;
    }

    let kept_node_count = sliced.nodes.len();
    Ok(CommandOutput::report(
        format!(
            "Sliced {kept_node_count} of {total_node_count} nodes around {:?}",
            focus_names
        ),
        json!({
            "status": "ok",
            "focus_nodes": focus_names,
            "kept_node_count": kept_node_count,
            "total_node_count": total_node_count,
            "graph": sliced,
            "kcl": kcl,
        }),
    ))
}

fn vacuum_project(path: &Path, keep_recent_oplog: Option<usize>) -> Result<CommandOutput> {
    let report = vacuum_container(path, keep_recent_oplog)
        .with_context(|| format!("cannot vacuum container `{}`", path.display()))?;
    Ok(CommandOutput::report(
        format!(
            "Vacuumed {} ({} -> {} bytes, reclaimed {} bytes, removed {} blobs, {} node caches, {} oplog entries)",
            path.display(),
            report.bytes_before,
            report.bytes_after,
            report.reclaimed_bytes,
            report.removed_blobs,
            report.removed_node_caches,
            report.pruned_oplog_entries
        ),
        json!({
            "status": "ok",
            "bytes_before": report.bytes_before,
            "bytes_after": report.bytes_after,
            "reclaimed_bytes": report.reclaimed_bytes,
            "removed_blobs": report.removed_blobs,
            "removed_node_caches": report.removed_node_caches,
            "pruned_oplog_entries": report.pruned_oplog_entries,
        }),
    ))
}

fn pack_and_go_project(path: &Path, workspace_root: &Path, out: &Path) -> Result<CommandOutput> {
    let report = pack_and_go(path, workspace_root, out)
        .with_context(|| format!("cannot pack-and-go `{}`", path.display()))?;
    Ok(CommandOutput::report(
        format!(
            "Pack-and-Go bundled {} external refs into {}",
            report.bundled_count,
            report.output_path.display()
        ),
        json!({
            "status": "ok",
            "output_path": report.output_path.to_string_lossy(),
            "bundled_count": report.bundled_count,
            "locked_hashes": report.locked_hashes,
        }),
    ))
}

fn stdlib_lookup(kind: StdlibKind, query: &str, nominal_mm: Option<f64>) -> Result<CommandOutput> {
    if nominal_mm.is_some() && !matches!(kind, StdlibKind::Iso286) {
        bail!("--nominal-mm applies only to the iso286 lookup");
    }
    let kind_name = kind_name(&kind);
    let result = match kind {
        StdlibKind::Cbore => serde_json::to_value(cad_stdlib::lookup_iso4762_cbore(query)?),
        StdlibKind::Csink => serde_json::to_value(cad_stdlib::lookup_iso10642_csink(query)?),
        StdlibKind::Tap => Ok(json!({
            "tap_drill_mm": cad_stdlib::lookup_metric_tap_drill(query)?,
        })),
        StdlibKind::Bearing => serde_json::to_value(cad_stdlib::lookup_bearing(query)?),
        StdlibKind::Material => serde_json::to_value(cad_stdlib::lookup_material(query)?),
        StdlibKind::Profile => serde_json::to_value(cad_stdlib::build_extrusion_cross_section(query)?),
        StdlibKind::Iso286 => {
            let nominal_mm =
                nominal_mm.context("--nominal-mm is required for the iso286 lookup")?;
            serde_json::to_value(cad_stdlib::lookup_iso286(nominal_mm, query)?)
        }
    }?;
    let Value::Object(mut fields) = result else {
        bail!("standard-library result has no named fields");
    };
    let mut text = format!("{kind_name} {query}");
    for (key, value) in &fields {
        use std::fmt::Write as _;
        writeln!(text).expect("writing to a string");
        write!(text, "  {key} = ").expect("writing to a string");
        if let Some(value) = value.as_str() {
            text.push_str(value);
        } else {
            write!(text, "{value}").expect("writing to a string");
        }
    }
    fields.insert("status".to_owned(), json!("ok"));
    fields.insert("kind".to_owned(), json!(kind_name));
    fields.insert("query".to_owned(), json!(query));
    Ok(CommandOutput::report(text, Value::Object(fields)))
}

fn kind_name(kind: &StdlibKind) -> &'static str {
    match kind {
        StdlibKind::Cbore => "cbore",
        StdlibKind::Csink => "csink",
        StdlibKind::Tap => "tap",
        StdlibKind::Bearing => "bearing",
        StdlibKind::Material => "material",
        StdlibKind::Profile => "profile",
        StdlibKind::Iso286 => "iso286",
    }
}

#[allow(clippy::too_many_arguments)]
fn import_profile_project(
    path: &Path,
    input: &Path,
    format: CliProfileFormat,
    sketch_id: &str,
    plane: CliSketchPlane,
    layer: Option<&str>,
    center_origin: bool,
    extrude_mm: Option<f64>,
    symmetric: bool,
) -> Result<CommandOutput> {
    let resolved_format = match format {
        CliProfileFormat::Dxf => ProfileImportFormat::Dxf,
        CliProfileFormat::Svg => ProfileImportFormat::Svg,
        CliProfileFormat::Auto => ProfileImportFormat::from_extension(input).with_context(|| {
            format!(
                "cannot infer 2D profile format from `{}`; pass --format dxf or --format svg",
                input.display()
            )
        })?,
    };
    let text = fs::read_to_string(input)
        .with_context(|| format!("cannot read 2D profile input `{}`", input.display()))?;
    let datum = match plane {
        CliSketchPlane::Xy => cad_ir::DatumPlane::Xy,
        CliSketchPlane::Xz => cad_ir::DatumPlane::Xz,
        CliSketchPlane::Yz => cad_ir::DatumPlane::Yz,
    };
    let options = ProfileImportOptions {
        plane: cad_ir::SketchPlaneSpec::datum(datum),
        layer_filter: layer.map(str::to_owned),
        weld_tolerance_mm: 1.0e-2,
        center_origin,
    };
    let sketch = match resolved_format {
        ProfileImportFormat::Dxf => parse_dxf_to_sketch(&text, &options),
        ProfileImportFormat::Svg => parse_svg_to_sketch(&text, &options),
    }
    .with_context(|| format!("failed to parse 2D profile `{}`", input.display()))?;

    let loop_count = sketch.profiles.len();
    let entity_count = sketch.entities.len();
    let extrude_id = extrude_mm.map(|_| format!("{sketch_id}_body"));
    let commands = build_profile_import_commands(
        sketch,
        sketch_id,
        sketch_id,
        extrude_id
            .as_deref()
            .zip(extrude_mm)
            .map(|(id, dist)| (id, dist, symmetric)),
    )
    .context("failed to compile profile import semantic commands")?;

    let (container_format, mut project) = load_project_auto(path)?;
    let applied = apply_commands(&project.graph, &commands)
        .map_err(|err| anyhow::anyhow!("cannot apply imported profile commands: {err}"))?;
    let mut next_graph = applied.graph;
    if let Some(ref body_id) = extrude_id {
        next_graph.outputs = vec![NodeId::from(body_id.as_str())];
    }
    project.graph = next_graph;
    if project.manifest.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced {
        project.kcl_view = Some(emit_kcl(&project.graph).context("cannot project KCL view")?);
    }
    container_format.save(&project, path)?;

    Ok(CommandOutput::report(
        format!(
            "Imported {} ({loop_count} loops, {entity_count} entities) into {}",
            input.display(),
            path.display()
        ),
        json!({
            "status": "ok",
            "sketch_id": sketch_id,
            "extrude_node_id": extrude_id,
            "loop_count": loop_count,
            "entity_count": entity_count,
            "project": path.to_string_lossy(),
        }),
    ))
}

struct ImplicitFieldSpec {
    field: Box<dyn ScalarField>,
    streamable_tpms: Option<TpmsSliceSpec>,
    bbox_min_mm: [f64; 3],
    bbox_max_mm: [f64; 3],
}

struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn validate_output_file_target(target: &Path, flag: &str) -> Result<()> {
    if target.as_os_str().is_empty() {
        bail!("{flag} path must not be empty");
    }
    if target.is_dir() {
        bail!("{flag} path `{}` is a directory", target.display());
    }
    Ok(())
}

fn create_unique_temp_file(
    parent: &Path,
    target: &Path,
    suffix: &str,
) -> std::io::Result<(fs::File, PathBuf)> {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(0);
    let stem = target
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("export");
    let pid = std::process::id();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_nanos())
        .unwrap_or(0);

    for _ in 0..64 {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.{suffix}.{pid}.{stamp:x}.{seq}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((file, candidate)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        format!(
            "could not allocate unique staging file in `{}`",
            parent.display()
        ),
    ))
}

struct StagedSliceOutput<'a> {
    target: &'a Path,
    stage: TempFileGuard,
    backup: Option<TempFileGuard>,
    published: bool,
}

impl<'a> StagedSliceOutput<'a> {
    fn create(target: &'a Path) -> Result<(Self, fs::File)> {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent).context("cannot create slice output directory")?;
        let (file, path) = create_unique_temp_file(parent, target, "tmp")
            .context("cannot create slice staging file")?;
        Ok((
            Self {
                target,
                stage: TempFileGuard::new(path),
                backup: None,
                published: false,
            },
            file,
        ))
    }

    fn stage_bytes(target: &'a Path, bytes: &[u8]) -> Result<Self> {
        let (stage, mut file) = Self::create(target)?;
        file.write_all(bytes)
            .context("cannot write slice staging file")?;
        file.sync_all().context("cannot sync slice staging file")?;
        Ok(stage)
    }

    fn back_up(&mut self) -> Result<()> {
        match fs::symlink_metadata(self.target) {
            Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => {}
            Ok(_) => bail!("slice output target is not a regular file"),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        }
        let parent = self
            .stage
            .path
            .parent()
            .context("missing staging directory")?;
        let (reserve, path) = create_unique_temp_file(parent, self.target, "bak")?;
        let backup = TempFileGuard::new(path);
        drop(reserve);
        fs::rename(self.target, &backup.path).context("cannot back up existing slice output")?;
        self.backup = Some(backup);
        Ok(())
    }

    fn publish(&mut self) -> Result<()> {
        fs::rename(&self.stage.path, self.target).context("cannot publish slice output")?;
        self.stage.disarm();
        self.published = true;
        Ok(())
    }

    fn roll_back(&mut self) -> Result<()> {
        if let Some(mut backup) = self.backup.take() {
            backup.disarm();
            fs::rename(&backup.path, self.target).with_context(|| {
                format!(
                    "could not restore slice output; original retained in `{}`",
                    backup.path.display()
                )
            })?;
        } else if self.published {
            fs::remove_file(self.target).context("cannot remove newly published slice output")?;
        }
        Ok(())
    }
}

fn publish_slice_outputs(outputs: &mut [StagedSliceOutput<'_>]) -> Result<()> {
    let mut publish = || -> Result<()> {
        for output in outputs.iter_mut() {
            output.back_up()?;
        }
        for output in outputs.iter_mut() {
            output.publish()?;
        }
        Ok(())
    };
    if let Err(err) = publish() {
        let rollback_errors: Vec<_> = outputs
            .iter_mut()
            .rev()
            .filter_map(|output| output.roll_back().err())
            .map(|error| format!("{error:#}"))
            .collect();
        if !rollback_errors.is_empty() {
            bail!("{err:#}; rollback failed: {}", rollback_errors.join("; "));
        }
        return Err(err);
    }
    Ok(())
}

fn slice_project(args: SliceArgs) -> Result<CommandOutput> {
    let SliceArgs {
        path,
        out_cli,
        out_svg,
        layer_height: layer_height_mm,
        xy_step: xy_step_mm,
        beam_offset_mm: offset,
        hatch_spacing_mm,
        hatch_angle_deg,
        verify_contours,
    } = args;
    validate_output_file_target(&out_cli, "--out-cli")?;
    ensure_distinct_snapshot_output(&path, &out_cli)?;
    if let Some(svg_path) = out_svg.as_deref() {
        if same_target_path(&out_cli, svg_path).context("cannot compare slice output targets")? {
            bail!("--out-cli and --out-svg must be different files");
        }
        validate_output_file_target(svg_path, "--out-svg")?;
        ensure_distinct_snapshot_output(&path, svg_path)?;
    }
    if offset.is_some_and(|value| !value.is_finite()) {
        bail!("beam offset must be finite");
    }
    if hatch_spacing_mm.is_some_and(|value| !value.is_finite() || value <= 0.0)
        || hatch_angle_deg.is_some_and(|value| !value.is_finite())
    {
        bail!("hatch spacing must be finite and positive, and angle finite");
    }
    let project = ProjectFormat::detect(&path)?.load(&path)?;
    let output_id = project
        .graph
        .outputs
        .iter()
        .find(|id| {
            project
                .graph
                .nodes
                .get(&id.0)
                .is_some_and(|node| node.output_type == IrType::Solid)
        })
        .context("project graph has no declared primary solid output for slicing")?;
    let spec = build_implicit_node(&project.graph, output_id)?;
    if let Some(tpms) = &spec.streamable_tpms {
        validate_tpms_slice_spec(tpms).context("cannot slice implicit field")?;
    }
    let bbox_min_mm = spec.bbox_min_mm;
    let bbox_max_mm = spec.bbox_max_mm;
    // Keep the analytic domain boundary inside a sampling cell so a boundary
    // value of exactly zero cannot be emitted as an open manufacturing path.
    let xy_pad_mm = xy_step_mm * 1.5;
    let config = SliceConfig {
        bbox_min_mm: [
            bbox_min_mm[0] - xy_pad_mm,
            bbox_min_mm[1] - xy_pad_mm,
            bbox_min_mm[2],
        ],
        bbox_max_mm: [
            bbox_max_mm[0] + xy_pad_mm,
            bbox_max_mm[1] + xy_pad_mm,
            bbox_max_mm[2],
        ],
        layer_height_mm,
        xy_step_mm,
        stitch_tol_mm: xy_step_mm * 1.0e-5,
    };
    if out_svg.is_none()
        && hatch_spacing_mm.is_none()
        && offset.is_none_or(|value| value == 0.0)
        && !verify_contours
        && let Some(slice_spec) = spec.streamable_tpms
    {
        match validate_streaming_slice_config(&config) {
            Ok(()) => {
                let (mut stage, file) = StagedSliceOutput::create(&out_cli)?;
                let mut buf_writer = BufWriter::new(file);
                match stream_tpms_slice_to_writer(
                    &slice_spec,
                    &config,
                    &StreamingSliceConfig::default(),
                    &mut buf_writer,
                    |_| {},
                ) {
                    Ok(stats) => {
                        buf_writer.flush().with_context(|| {
                            format!("cannot flush CLI output `{}`", out_cli.display())
                        })?;
                        let file = buf_writer.into_inner().map_err(|err| {
                            anyhow::anyhow!(
                                "cannot flush CLI output `{}`: {}",
                                out_cli.display(),
                                err.into_error()
                            )
                        })?;
                        file.sync_all().with_context(|| {
                            format!("cannot sync CLI output `{}`", out_cli.display())
                        })?;
                        drop(file);
                        stage.publish()?;
                        let backend = match stats.backend {
                            SlicerComputeBackend::Wgpu => "wgpu",
                            SlicerComputeBackend::CpuFallback => "cpu_fallback",
                        };
                        let summary = json!({
                            "status": "ok",
                            "layer_count": stats.layer_count,
                            "total_loops": stats.total_contours,
                            "out_cli": out_cli.to_string_lossy(),
                            "out_svg": Value::Null,
                            "streaming": true,
                            "backend": backend,
                            "gpu_layer_count": stats.gpu_layer_count,
                            "cli_byte_len": stats.cli_byte_len,
                        });
                        return Ok(CommandOutput::report(
                            format!("Wrote CLI contour stack to {}", out_cli.display()),
                            summary,
                        ));
                    }
                    Err(cad_slicer::SlicerError::InvalidConfig(
                        "XY scalar grid must be smaller than 64 MiB",
                    )) => {
                        drop(buf_writer);
                        drop(stage);
                    }
                    Err(err) => {
                        drop(buf_writer);
                        drop(stage);
                        return Err(err).context("cannot slice implicit field");
                    }
                }
            }
            Err(cad_slicer::SlicerError::InvalidConfig(
                "XY scalar grid must be smaller than 64 MiB",
            )) => {}
            Err(err) => {
                return Err(err).context("cannot slice implicit field");
            }
        }
    }
    validate_slice_config(&config).context("cannot slice implicit field")?;
    let mut stack = slice_implicit_field(spec, &config).context("cannot slice implicit field")?;
    if let Some(offset) = offset {
        for layer in &mut stack.layers {
            *layer = beam_offset_mm(layer, offset).context("cannot apply beam offset")?;
            for contour in &layer.loops {
                for &[x, y] in &contour.points_mm {
                    for (axis, value) in [x, y].into_iter().enumerate() {
                        stack.config.bbox_min_mm[axis] = stack.config.bbox_min_mm[axis].min(value);
                        stack.config.bbox_max_mm[axis] = stack.config.bbox_max_mm[axis].max(value);
                    }
                }
            }
        }
    }

    let mut summary = json!({"status": "ok", "layer_count": stack.layers.len()});
    if verify_contours {
        let report = verify_stack_contours(&stack, 0.0);
        let violations: Vec<_> = report
            .layer_reports
            .iter()
            .flat_map(|layer| &layer.violations)
            .map(|violation| {
                json!({
                    "layer_index": violation.layer_index,
                    "contour_index": violation.contour_index,
                    "other_contour_index": violation.other_contour_index,
                    "segment_a": violation.segment_a,
                    "segment_b": violation.segment_b,
                    "kind": format!("{:?}", violation.kind),
                    "detail": violation.detail,
                })
            })
            .collect();
        summary["contour_verification"] = json!({
            "valid": report.is_valid(),
            "total_contours": report.total_contours,
            "total_segments": report.total_segments,
            "total_violations": report.total_violations,
            "violations": violations,
        });
        if !report.is_valid() {
            let text = format!(
                "contour verification found {} violations",
                report.total_violations
            );
            summary["status"] = json!("error");
            summary["message"] = json!(text);
            return Ok(CommandOutput::Report {
                text,
                json: summary,
                exit_code: ExitCode::from(1),
            });
        }
    }

    let mut cli = export_cli_ascii(&stack, 1.0).context("cannot export CLI v2.0 contour stack")?;
    if let Some(spacing_mm) = hatch_spacing_mm {
        let hatch = HatchConfig {
            spacing_mm,
            angle_deg: hatch_angle_deg.unwrap_or(0.0),
        };
        let (with_hatches, segment_count) = add_cli_hatches(&cli, &stack, &hatch)?;
        cli = with_hatches;
        summary["hatch_segment_count"] = json!(segment_count);
    }
    let svg = if let Some(out_svg) = out_svg.as_deref() {
        let non_empty: Vec<_> = stack
            .layers
            .iter()
            .filter(|layer| !layer.loops.is_empty())
            .collect();
        let layer = non_empty
            .get(non_empty.len() / 2)
            .context("sliced field contains no non-empty layers for SVG export")?;
        Some((
            out_svg,
            export_layer_svg(
                layer,
                [stack.config.bbox_min_mm[0], stack.config.bbox_min_mm[1]],
                [stack.config.bbox_max_mm[0], stack.config.bbox_max_mm[1]],
            ),
        ))
    } else {
        None
    };
    if let Some((svg_path, svg_bytes)) = svg {
        let mut outputs = [
            StagedSliceOutput::stage_bytes(&out_cli, cli.as_bytes())?,
            StagedSliceOutput::stage_bytes(svg_path, svg_bytes.as_bytes())?,
        ];
        if same_target_path(&out_cli, svg_path).context("cannot compare slice output targets")? {
            bail!("--out-cli and --out-svg must be different files");
        }
        publish_slice_outputs(&mut outputs)?;
    } else {
        cad_runtime::write_file_atomic(&out_cli, cli.as_bytes())
            .with_context(|| format!("cannot write CLI output `{}`", out_cli.display()))?;
    }

    let total_loops = stack
        .layers
        .iter()
        .map(|layer| layer.loops.len())
        .sum::<usize>();
    summary["total_loops"] = json!(total_loops);
    summary["out_cli"] = json!(out_cli.to_string_lossy());
    summary["out_svg"] = json!(out_svg.as_deref().map(Path::to_string_lossy));
    Ok(CommandOutput::report(
        format!("Wrote CLI contour stack to {}", out_cli.display()),
        summary,
    ))
}

fn slice_implicit_field(
    spec: ImplicitFieldSpec,
    config: &SliceConfig,
) -> Result<SliceStack, cad_slicer::SlicerError> {
    if let Some(tpms) = spec.streamable_tpms {
        let mut stack = SliceStack {
            config: *config,
            layers: Vec::new(),
        };
        // Verify after beam compensation, alongside the other slice paths.
        let mut sink = std::io::sink();
        let streamed = stream_tpms_slice_to_writer(
            &tpms,
            config,
            &StreamingSliceConfig::default(),
            &mut sink,
            |layer| stack.layers.push(layer.clone()),
        );
        // The generic CPU slicer supports larger grids and defers CLI encoding until after offset.
        if streamed.is_ok() {
            return Ok(stack);
        }
    }

    let adapter = FnSliceField::new(|x, y, z| spec.field.eval([x, y, z]));
    slice_field(&adapter, config)
}

fn add_cli_hatches(cli: &str, stack: &SliceStack, config: &HatchConfig) -> Result<(String, usize)> {
    use std::fmt::Write as _;

    let mut output = String::with_capacity(cli.len());
    let mut segment_count = 0;
    let mut layers = stack.layers.iter();
    let mut current_layer = None;
    // Hatch vectors share the contours' part ID and one-millimeter CLI units.
    for line in cli.lines() {
        let starts_layer = line.starts_with("$$LAYER/");
        if (starts_layer || line == "$$GEOMETRYEND")
            && let Some(layer) = current_layer.take()
        {
            let segments =
                generate_hatch(layer, config).context("cannot generate layer hatches")?;
            if !segments.is_empty() {
                write!(output, "$$HATCHES/1,{}", segments.len())?;
                for segment in &segments {
                    let coordinates = [
                        segment.start_mm[0],
                        segment.start_mm[1],
                        segment.end_mm[0],
                        segment.end_mm[1],
                    ]
                    .map(format_cli_hatch_coordinate);
                    if coordinates[..2] == coordinates[2..] {
                        bail!(
                            "hatch segment collapses at CLI precision on layer {}",
                            layer.layer_index
                        );
                    }
                    for coordinate in coordinates {
                        write!(output, ",{coordinate}")?;
                    }
                }
                output.push('\n');
                segment_count += segments.len();
            }
        }
        writeln!(output, "{line}")?;
        if starts_layer {
            current_layer = layers.next();
        }
    }
    Ok((output, segment_count))
}

fn format_cli_hatch_coordinate(value: f64) -> String {
    let whole_digits = value.abs().trunc().to_string().len();
    let precision = 16_usize.saturating_sub(whole_digits);
    let text = format!("{value:.precision$}");
    if text.bytes().all(|byte| matches!(byte, b'0' | b'-' | b'.')) {
        "0.0".to_owned()
    } else if precision == 0 {
        format!("{text}.")
    } else {
        text.trim_end_matches('0').to_owned()
    }
}

fn render_drawing_project(
    path: &Path,
    sheet_id: &str,
    out_svg: &Path,
    out_dxf: Option<&Path>,
    out_pdf: Option<&Path>,
    pdf_font_mode: Option<crate::drawing_cmd::PdfFontModeArg>,
    drawing_lang: Option<&str>,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    use crate::drawing_cmd::{DrawingDiagnostics, reject_colliding_outputs};

    reject_colliding_outputs([
        ("--out-svg", Some(out_svg)),
        ("--out-dxf", out_dxf),
        ("--out-pdf", out_pdf),
    ])?;
    let project = ProjectFormat::detect(path)?.load(path)?;
    let document = crate::drawing_cmd::load_gbt_document(&project, sheet_id);
    let legacy_sheet = project.drawings.get(sheet_id);
    if document.is_none() && legacy_sheet.is_none() {
        bail!("drawing sheet `{sheet_id}` was not found in project");
    }
    let is_gbt = document.is_some();
    let document = document.or_else(|| {
        if out_dxf.is_none() && out_pdf.is_none() {
            return None;
        }
        legacy_sheet.map(|sheet| crate::drawing_cmd::legacy_sheet(sheet.clone()).into())
    });
    let (solid, snapshot) = if is_gbt {
        let (eval, snapshot) =
            crate::drawing_cmd::evaluate_project_geometry(path, None, &project.graph, kernel)?;
        (eval.solid, snapshot)
    } else {
        legacy_project_drawing_geometry(path, &project, kernel)?
    };
    let (resolved_dimensions, dangling_dimensions, diagnostics) = if let Some(document) = document {
        let pdf_options = PdfRenderOptions {
            font_mode: pdf_font_mode.map(Into::into).unwrap_or_default(),
            locale: crate::drawing_cmd::resolve_drawing_locale(drawing_lang, None),
        };
        let bundle = render_drawing_bundle_with_options(
            &document,
            &solid,
            Some(&snapshot),
            kernel,
            &pdf_options,
        )
        .with_context(|| format!("cannot render GB/T drawing sheet `{sheet_id}`"))?;
        let mut errors = Vec::new();
        for (format, output) in [
            ("SVG", Some((out_svg, bundle.svg.as_bytes()))),
            ("DXF", out_dxf.map(|path| (path, bundle.dxf.as_bytes()))),
            ("PDF", out_pdf.map(|path| (path, bundle.pdf.as_slice()))),
        ] {
            if let Some((path, contents)) = output
                && let Err(error) = crate::drawing_cmd::write_output(path, contents)
            {
                errors.push(format!("cannot write drawing {format}: {error}"));
            }
        }
        if !errors.is_empty() {
            bail!("{}", errors.join("; "));
        }
        let diagnostics = DrawingDiagnostics::from_document(&document, true);
        (
            bundle.resolved_dimensions.len() + diagnostics.emitted_explicit_dimensions,
            bundle.dangling_dimensions.len(),
            diagnostics,
        )
    } else {
        let sheet = legacy_sheet.context("legacy drawing sheet is unavailable")?;
        let resolved = resolve_drawing_sheet(sheet, &snapshot, &MatchTolerances::default());
        let svg = render_associative_sheet_svg(&resolved, &solid);
        fs::write(out_svg, svg)
            .with_context(|| format!("cannot write drawing SVG `{}`", out_svg.display()))?;
        let resolved_count = resolved
            .dimensions
            .iter()
            .filter(|dimension| matches!(&dimension.status, DimensionStatus::Resolved))
            .count();
        (
            resolved_count,
            resolved.dimensions.len() - resolved_count,
            DrawingDiagnostics::default(),
        )
    };
    let mut summary = json!({
        "status": "ok",
        "sheet_id": sheet_id,
        "resolved_dimensions": resolved_dimensions,
        "dangling_dimensions": dangling_dimensions,
        "unknown_view_ids": diagnostics.unknown_view_ids,
        "emitted_explicit_dimensions": diagnostics.emitted_explicit_dimensions,
        "skipped_explicit_dimensions": diagnostics.skipped_explicit_dimensions,
        "out_svg": out_svg.to_string_lossy(),
    });
    let mut message = format!("Wrote drawing sheet {sheet_id} to {}", out_svg.display());
    for (key, path) in [("out_dxf", out_dxf), ("out_pdf", out_pdf)] {
        if let Some(path) = path {
            summary[key] = json!(path.to_string_lossy());
            message.push_str(&format!(", {}", path.display()));
        }
    }
    Ok(CommandOutput::report(message, summary))
}

fn legacy_project_drawing_geometry(
    path: &Path,
    project: &AicadProject,
    kernel: &dyn GeometryKernel,
) -> Result<(cad_kernel_occt::SolidShape, cad_topo::TopoSnapshot)> {
    let mut evaluator = GraphEvaluator::new(kernel);
    let mut report = evaluator
        .evaluate_project_at_path(path, None)
        .context("cannot evaluate project graph for drawing")?;
    let output_id = project
        .graph
        .outputs
        .iter()
        .find(|id| {
            project
                .graph
                .nodes
                .get(&id.0)
                .is_some_and(|node| node.output_type == IrType::Solid)
        })
        .context("project graph has no declared primary solid output for drawing")?;
    let node_report = report
        .node_reports
        .get(output_id)
        .context("primary drawing output was not evaluated")?;
    if !matches!(&node_report.status, NodeState::Valid) {
        let detail = node_report
            .error
            .as_deref()
            .unwrap_or("node did not evaluate to a valid solid");
        bail!("primary drawing output `{output_id}` failed evaluation: {detail}");
    }
    let solid = report
        .output_solids
        .remove(output_id)
        .context("primary drawing output solid is unavailable")?;
    let snapshot = evaluator
        .cache()
        .get(output_id)
        .and_then(|node| node.topo_snapshot.clone())
        .unwrap_or_else(|| cad_evaluator::snapshot_topology_from_solid(output_id, &solid));
    Ok((solid, snapshot))
}

fn export_3mf_project(
    path: &Path,
    out: &Path,
    resolution: Option<usize>,
    deflection: Option<f64>,
    allow_non_manifold_preview: bool,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    if resolution == Some(0) {
        bail!("--resolution must be a positive integer");
    }
    if deflection.is_some_and(|value| !value.is_finite() || value <= 0.0) {
        bail!("--deflection must be finite and positive");
    }
    let resolution = resolution
        .map(i64::try_from)
        .transpose()
        .context("--resolution is too large for the project graph")?;
    let storage = ProjectFormat::detect(path)?;
    let project = storage.load(path)?;
    let deflection = deflection.or_else(|| {
        let max_blob_bytes = project.blobs.values().map(Vec::len).max().unwrap_or(0);
        if max_blob_bytes > 64 * 1024 * 1024 {
            Some(0.5)
        } else if max_blob_bytes > 16 * 1024 * 1024 {
            Some(0.25)
        } else {
            None
        }
    });
    let mut graph = project.graph;
    let mut graph_changed = false;
    for node in graph.nodes.values_mut() {
        if node.kind == NodeKind::ImplicitLatticeInfill
            && let Some(resolution) = resolution
        {
            node.inputs
                .insert("resolution".to_owned(), IrValue::Int(resolution));
            graph_changed = true;
        }
        if node.kind == NodeKind::ImportAsset {
            if let Some(deflection) = deflection {
                node.inputs
                    .insert("deflection_mm".to_owned(), IrValue::Scalar(deflection));
                node.inputs.remove("deflection");
                graph_changed = true;
            }
            if allow_non_manifold_preview {
                node.inputs
                    .insert("allow_open_shell".to_owned(), IrValue::Bool(true));
                graph_changed = true;
            }
        }
    }
    let mut evaluator = GraphEvaluator::new(kernel);
    let report = if graph_changed {
        evaluator.set_external_ref_roots(Some(path.to_path_buf()), None);
        evaluator
            .evaluate_graph_with_blobs(&graph, &project.blobs, kernel)
            .context("cannot evaluate project graph for 3MF export")?
    } else {
        evaluator
            .evaluate_project_at_path(path, None)
            .context("cannot evaluate project graph for 3MF export")?
    };
    let (objects, build_items, track) =
        primary_export_objects(&graph, &report, &project.manifest.project_name)?;
    cad_kernel_occt::emit_occt_progress(
        "export_3mf_write",
        &out.file_name().and_then(|n| n.to_str()).unwrap_or(""),
        -1.0,
        0,
        0,
    );
    write_3mf_objects_file(
        out,
        &objects,
        &build_items,
        ThreeMfExportOptions {
            validate_manifold: !allow_non_manifold_preview,
        },
    )
    .with_context(|| format!("cannot write 3MF output `{}`", out.display()))?;
    cad_kernel_occt::emit_occt_progress("export_3mf_write", "done", 1.0, 0, 0);
    // Export IDs are assigned sequentially. Count every occurrence as the reader does.
    let (vertex_count, triangle_count) = build_items.iter().fold((0, 0), |(v, t), item| {
        let mesh = &objects[item.object_id as usize - 1].mesh;
        (v + mesh.vertices.len(), t + mesh.triangles.len())
    });
    Ok(CommandOutput::report(
        format!(
            "Wrote 3MF mesh to {} ({vertex_count} vertices, {triangle_count} triangles)",
            out.display(),
        ),
        json!({
            "status": "ok",
            "out": out.to_string_lossy(),
            "vertex_count": vertex_count,
            "triangle_count": triangle_count,
            "track": track,
            "object_count": objects.len(),
            "instance_count": build_items.len(),
            "watertight": !allow_non_manifold_preview,
            "preview_only": allow_non_manifold_preview,
        }),
    ))
}

fn unfold_project(
    path: &Path,
    out_dxf: Option<&Path>,
    out_json: Option<&Path>,
    mode: CliUnfoldMode,
    k_factor: Option<f64>,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    let ext_lower = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();

    let mut brep_options = BRepUnfoldOptions::default();
    if let Some(k) = k_factor {
        if !k.is_finite() || k <= 0.0 || k >= 1.0 {
            bail!("k-factor must lie strictly within (0, 1) (got {k})");
        }
        brep_options.k_factor = k;
    }

    let is_step = matches!(ext_lower.as_str(), "step" | "stp" | "brep");
    if is_step {
        if mode == CliUnfoldMode::History {
            bail!(
                "`--mode history` requires `.aicad` or `.kcl` parametric history (got `{}`)",
                path.display()
            );
        }
        let canonical_step = fs::canonicalize(path)
            .with_context(|| format!("cannot resolve path `{}`", path.display()))?;
        let parent_dir = canonical_step
            .parent()
            .unwrap_or_else(|| Path::new("."));
        let file_name = canonical_step
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| anyhow::anyhow!("invalid B-Rep filename `{}`", path.display()))?;
        let resolver = FsAssetResolver::new(parent_dir.to_path_buf())
            .map_err(|err| anyhow::anyhow!("cannot initialize asset resolver: {err}"))?;
        let mut import_opts = ImportOptions::default();
        import_opts.format = Some(match ext_lower.as_str() {
            "step" | "stp" => ImportFormat::Step,
            _ => ImportFormat::Brep,
        });
        let imported = evaluate_import_with_kernel(
            &resolver,
            file_name,
            &import_opts,
            cad_syntax::Span::default(),
            kernel,
        )
        .map_err(|diag| anyhow::anyhow!("cannot import B-Rep `{}`: {}", path.display(), diag.message))?;
        let (pattern, recognition) = recognize_and_unfold_brep(&imported.solid, &brep_options)
            .map_err(|err| anyhow::anyhow!("cannot unfold imported B-Rep: {err}"))?;
        return emit_unfold_outputs(pattern, "brep", Some(&recognition), out_dxf, out_json);
    }

    let mut evaluator = GraphEvaluator::new(kernel);
    let is_kcl = path.is_file() && ext_lower == "kcl";

    let (graph, report) = if is_kcl {
        let source = fs::read_to_string(path)
            .with_context(|| format!("cannot read KCL source `{}`", path.display()))?;
        let graph = parse_any_kcl_to_graph(&source)
            .map_err(|err| anyhow::anyhow!("cannot compile KCL into canonical graph: {err}"))?;
        let report = evaluator
            .evaluate(&graph)
            .context("cannot evaluate sheet-metal graph")?;
        (graph, report)
    } else {
        let (_, project) = load_project_auto(path)?;
        let report = evaluator
            .evaluate_project_at_path(path, None)
            .context("cannot evaluate sheet-metal project")?;
        (project.graph, report)
    };

    for (node_id, node_report) in &report.node_reports {
        if let NodeState::FailedWithRollback { reason, .. } = &node_report.status {
            let is_sheet_metal = graph.nodes.get(&node_id.0).is_some_and(|n| {
                matches!(
                    n.kind,
                    NodeKind::SheetMetalBaseFlange
                        | NodeKind::SheetMetalEdgeFlange
                        | NodeKind::SheetMetalCurl
                )
            });
            if is_sheet_metal || graph.outputs.contains(node_id) {
                bail!("sheet-metal node `{}` failed: {reason}", node_id.0);
            }
        }
    }

    if mode != CliUnfoldMode::Brep
        && let Some(state) = select_terminal_sheet_metal_state(&graph, &report.sheet_metal_states)
    {
        let pattern = unfold_sheet_metal_body(state)
            .map_err(|err| anyhow::anyhow!("cannot unfold sheet-metal body: {err}"))?;
        return emit_unfold_outputs(pattern, "history", None, out_dxf, out_json);
    }

    if mode == CliUnfoldMode::History {
        bail!(
            "no parametric sheet-metal history state found in `{}`",
            path.display()
        );
    }

    let solid = graph
        .outputs
        .iter()
        .rev()
        .find_map(|id| report.output_solids.get(id))
        .or_else(|| report.output_solids.values().next_back())
        .with_context(|| format!("no evaluated output solid found in `{}`", path.display()))?;
    let (pattern, recognition) = recognize_and_unfold_brep(solid, &brep_options)
        .map_err(|err| anyhow::anyhow!("cannot unfold B-Rep geometry: {err}"))?;
    emit_unfold_outputs(pattern, "brep", Some(&recognition), out_dxf, out_json)
}

fn emit_unfold_outputs(
    pattern: cad_ir::FlatPattern2D,
    unfold_mode: &'static str,
    recognition: Option<&cad_evaluator::BRepSheetRecognition>,
    out_dxf: Option<&Path>,
    out_json: Option<&Path>,
) -> Result<CommandOutput> {
    if let Some(dxf_path) = out_dxf {
        ensure_parent_dir(dxf_path)?;
        let dxf = render_flat_pattern_dxf(&pattern);
        fs::write(dxf_path, dxf)
            .with_context(|| format!("cannot write flat-pattern DXF `{}`", dxf_path.display()))?;
    }
    if let Some(json_path) = out_json {
        ensure_parent_dir(json_path)?;
        let json_text = serde_json::to_string_pretty(&pattern)
            .context("cannot serialize flat-pattern JSON")?;
        fs::write(json_path, json_text)
            .with_context(|| format!("cannot write flat-pattern JSON `{}`", json_path.display()))?;
    }

    let text = format!(
        "Unfolded sheet-metal body ({unfold_mode}): T={:.2}mm flat={:.2}x{:.2}mm area={:.2}mm^2 bends={}",
        pattern.thickness_mm,
        pattern.flat_width_mm,
        pattern.flat_height_mm,
        pattern.flat_area_mm2,
        pattern.bend_lines.len()
    );
    let mut payload = json!({
        "status": "ok",
        "unfold_mode": unfold_mode,
        "thickness_mm": pattern.thickness_mm,
        "flat_width_mm": pattern.flat_width_mm,
        "flat_height_mm": pattern.flat_height_mm,
        "flat_area_mm2": pattern.flat_area_mm2,
        "bend_count": pattern.bend_lines.len(),
        "bend_lines": pattern.bend_lines,
        "dxf_path": out_dxf.map(|p| p.to_string_lossy().into_owned()),
        "json_path": out_json.map(|p| p.to_string_lossy().into_owned()),
    });
    if let Some(rec) = recognition
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("recognized_walls".to_owned(), json!(rec.recognized_walls));
        obj.insert("recognized_bends".to_owned(), json!(rec.recognized_bends));
        obj.insert("unfolded_walls".to_owned(), json!(rec.unfolded_walls));
        obj.insert("unvisited_walls".to_owned(), json!(rec.unvisited_walls));
    }
    Ok(CommandOutput::report(text, payload))
}

fn select_terminal_sheet_metal_state<'a>(
    graph: &CanonicalGraph,
    states: &'a BTreeMap<NodeId, SheetMetalBodyState>,
) -> Option<&'a SheetMetalBodyState> {
    let mut consumed = std::collections::BTreeSet::new();
    for node in graph.nodes.values() {
        collect_consumed_node_ids(node, &mut consumed);
    }
    if let Some(state) = graph
        .outputs
        .iter()
        .rev()
        .filter(|id| !consumed.contains(*id))
        .find_map(|id| states.get(id))
    {
        return Some(state);
    }
    if let Some(state) = graph.outputs.iter().rev().find_map(|id| states.get(id)) {
        return Some(state);
    }
    states
        .iter()
        .find(|(id, _)| !consumed.contains(*id))
        .map(|(_, state)| state)
        .or_else(|| states.values().next_back())
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create parent directory `{}`", parent.display()))?;
    }
    Ok(())
}

fn primary_export_objects(
    graph: &CanonicalGraph,
    report: &cad_evaluator::GraphEvalReport,
    project_name: &str,
) -> Result<(
    Vec<ThreeMfMeshObject>,
    Vec<ThreeMfBuildItemSpec>,
    &'static str,
)> {
    const MAX_3MF_INSTANCES: u64 = 50_000;

    let (terminal_solids, terminal_patterns) = report.terminal_solid_and_pattern_ids(graph);
    let mut candidate_ids: Vec<NodeId> = Vec::new();
    for id in graph.outputs.iter().rev() {
        if (report.output_implicit_meshes.contains_key(id)
            || report.output_subd_meshes.contains_key(id)
            || terminal_patterns.contains(id)
            || terminal_solids.contains(id))
            && !candidate_ids.contains(id)
        {
            candidate_ids.push(id.clone());
        }
    }
    for id in &graph.outputs {
        if graph.nodes.get(&id.0).is_some_and(|node| {
            matches!(
                node.output_type,
                IrType::Solid | IrType::Surface | IrType::SubD
            )
        }) && !candidate_ids.contains(id)
        {
            candidate_ids.push(id.clone());
        }
    }
    let id = candidate_ids
        .first()
        .context("project graph has no declared mesh output")?;
    let node_report = report
        .node_reports
        .get(id)
        .with_context(|| format!("primary output `{id}` was not evaluated"))?;
    if !matches!(&node_report.status, NodeState::Valid) {
        let detail = node_report
            .error
            .as_deref()
            .unwrap_or("output node did not evaluate successfully");
        bail!("primary output `{id}` failed evaluation: {detail}");
    }
    if let Some(pat) = report.output_instanced_patterns.get(id) {
        if pat.total_instances > MAX_3MF_INSTANCES {
            bail!(
                "instanced pattern `{id}` has {} instances (exceeds 3MF export cap of {MAX_3MF_INSTANCES}); \
                 export a smaller subset or slice directly",
                pat.total_instances
            );
        }
        let (objects, base_items) = solid_export_objects(&pat.prototype, project_name)?;
        if objects.is_empty() || base_items.is_empty() {
            bail!("instanced pattern `{id}` prototype produced no mesh objects");
        }
        let base_object_id = base_items[0].object_id;
        let mut build_items = Vec::with_capacity(pat.total_instances as usize);
        for idx in 0..pat.total_instances {
            let mat = pat.rule.mat4_at(idx);
            // Convert column-vector Mat4 m[row][col] into 3MF row-vector affine matrix [row_x, row_y, row_z, translation].
            let transform = [
                mat.m[0][0],
                mat.m[1][0],
                mat.m[2][0],
                mat.m[0][1],
                mat.m[1][1],
                mat.m[2][1],
                mat.m[0][2],
                mat.m[1][2],
                mat.m[2][2],
                mat.m[0][3],
                mat.m[1][3],
                mat.m[2][3],
            ];
            build_items.push(ThreeMfBuildItemSpec {
                object_id: base_object_id,
                transform: Some(transform),
            });
        }
        return Ok((objects, build_items, "instanced_brep"));
    }
    let (mesh, track) = if let Some(output) = report.output_implicit_meshes.get(id) {
        if !output.materialized || (output.mesh.vertices.is_empty() && output.total_cells > 0) {
            bail!(
                "implicit TPMS output `{id}` ({} cells) is in lazy field mode and cannot be \
                 exported as a dense 3MF mesh; use `cad-cli project slice` for direct zero-mesh slicing \
                 or set an explicit small resolution",
                output.total_cells
            );
        }
        let (tri_chunks, rem) = output.mesh.indices.as_chunks::<3>();
        if !rem.is_empty() {
            bail!("implicit output `{id}` has an incomplete triangle index list");
        }
        (
            Mesh {
                vertices: output.mesh.vertices.clone(),
                triangles: tri_chunks.to_vec(),
            },
            "tpms",
        )
    } else if let Some(output) = report.output_subd_meshes.get(id) {
        (
            Mesh {
                vertices: output.vertices.clone(),
                triangles: output.triangles.clone(),
            },
            "subd",
        )
    } else if let Some(output) = report.output_solids.get(id) {
        let (objects, build_items) = solid_export_objects(output, project_name)?;
        return Ok((objects, build_items, "brep"));
    } else {
        bail!("project graph did not produce a primary mesh output");
    };
    Ok((
        vec![ThreeMfMeshObject {
            id: 1,
            name: project_name.to_owned(),
            mesh,
        }],
        vec![ThreeMfBuildItemSpec {
            object_id: 1,
            transform: None,
        }],
        track,
    ))
}

fn solid_export_objects(
    solid: &cad_kernel_occt::SolidShape,
    project_name: &str,
) -> Result<(Vec<ThreeMfMeshObject>, Vec<ThreeMfBuildItemSpec>)> {
    let slots: HashMap<_, _> = solid
        .components
        .iter()
        .enumerate()
        .map(|(index, component)| (component.component_id.as_str(), index))
        .collect();
    let fallback = solid.components.len();
    let mut meshes = vec![Mesh::default(); fallback + 1];
    for (face_index, face) in solid.faces.iter().enumerate() {
        let slot = face
            .component_id
            .as_deref()
            .and_then(|id| slots.get(id).copied())
            .unwrap_or(fallback);
        append_face_mesh(&mut meshes[slot], face, face_index)?;
    }

    let mesh_total = meshes.len() as i64;
    let mut objects: Vec<ThreeMfMeshObject> = Vec::new();
    let mut build_items = Vec::new();
    let mut object_minima = Vec::new();
    for (slot, mut mesh) in meshes.into_iter().enumerate() {
        if mesh.vertices.is_empty() && mesh.triangles.is_empty() {
            continue;
        }
        let comp_name = solid
            .components
            .get(slot)
            .map_or(project_name, |component| component.part_name.as_str());
        cad_kernel_occt::emit_occt_progress(
            "export_3mf_mesh",
            comp_name,
            (slot as f64) / (mesh_total.max(1) as f64),
            slot as i64,
            mesh_total,
        );
        // Welding also strips triangles that are degenerate after remapping.
        mesh.weld_vertices(1e-6);
        if mesh.triangles.is_empty() {
            bail!("B-Rep component mesh has no triangles after welding");
        }
        let min = mesh.vertices.iter().fold([f64::INFINITY; 3], |min, point| {
            std::array::from_fn(|axis| min[axis].min(point[axis]))
        });
        if slot != fallback
            && let Some((object, offset)) =
                objects
                    .iter()
                    .zip(&object_minima)
                    .find_map(|(object, &original_min)| {
                        translation_between_meshes(&object.mesh, original_min, &mesh, min)
                            .map(|offset| (object, offset))
                    })
        {
            let [dx, dy, dz] = offset;
            build_items.push(ThreeMfBuildItemSpec {
                object_id: object.id,
                transform: Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, dx, dy, dz]),
            });
            continue;
        }
        let id = u32::try_from(objects.len() + 1).context("too many 3MF objects")?;
        let name = solid
            .components
            .get(slot)
            .map_or(project_name, |component| component.part_name.as_str());
        objects.push(ThreeMfMeshObject {
            id,
            name: name.to_owned(),
            mesh,
        });
        object_minima.push(min);
        build_items.push(ThreeMfBuildItemSpec {
            object_id: id,
            transform: None,
        });
    }
    Ok((objects, build_items))
}

pub(crate) fn append_face_mesh(
    mesh: &mut Mesh,
    face: &cad_kernel_occt::BRepFace,
    face_index: usize,
) -> Result<()> {
    let (vertices, vertex_remainder) = face.vertices.as_chunks::<3>();
    if !vertex_remainder.is_empty() {
        bail!("B-Rep face {face_index} has incomplete vertex coordinates");
    }
    let (triangles, index_remainder) = face.indices.as_chunks::<3>();
    if !index_remainder.is_empty() {
        bail!("B-Rep face {face_index} has incomplete triangle indices");
    }
    let offset = mesh.vertices.len();
    u32::try_from(offset + vertices.len()).context("B-Rep mesh has too many vertices")?;
    if vertices.iter().flatten().any(|value| !value.is_finite()) {
        bail!("B-Rep face {face_index} has non-finite vertex coordinates");
    }
    mesh.vertices.extend_from_slice(vertices);
    for &[a, b, c] in triangles {
        if [a, b, c]
            .iter()
            .any(|&index| index as usize >= vertices.len())
        {
            bail!("B-Rep face {face_index} references an invalid vertex");
        }
        mesh.triangles
            .push([a, b, c].map(|index| offset as u32 + index));
    }
    Ok(())
}

fn translation_between_meshes(
    first: &Mesh,
    first_min: [f64; 3],
    next: &Mesh,
    next_min: [f64; 3],
) -> Option<[f64; 3]> {
    if first.vertices.len() != next.vertices.len() || first.triangles != next.triangles {
        return None;
    }
    let offset = std::array::from_fn(|axis| next_min[axis] - first_min[axis]);
    if offset.iter().any(|value: &f64| !value.is_finite()) {
        return None;
    }
    first
        .vertices
        .iter()
        .zip(&next.vertices)
        .all(|(a, b)| {
            (0..3).all(|axis| {
                ((a[axis] - first_min[axis]) - (b[axis] - next_min[axis])).abs() <= 1e-9
            })
        })
        .then_some(offset)
}

fn build_implicit_node(graph: &CanonicalGraph, id: &NodeId) -> Result<ImplicitFieldSpec> {
    let node = graph
        .nodes
        .get(&id.0)
        .with_context(|| format!("implicit field references missing node `{id}`"))?;
    if matches!(&node.state, NodeState::Suppressed) {
        bail!("implicit field node `{id}` is suppressed");
    }
    match &node.kind {
        NodeKind::PrimitiveBox => {
            let [width, depth, height] = if let Some(value) = node.inputs.get("size") {
                implicit_vec3(graph, value, "size")?
            } else {
                [
                    input_length(graph, node, &["width"])?,
                    input_length(graph, node, &["depth", "length"])?,
                    input_length(graph, node, &["height"])?,
                ]
            };
            let width = positive_implicit(width, "box width")?;
            let depth = positive_implicit(depth, "box depth")?;
            let height = positive_implicit(height, "box height")?;
            let origin = input_vec3(graph, node, "origin")?.unwrap_or([0.0; 3]);
            Ok(ImplicitFieldSpec {
                streamable_tpms: None,
                field: Box::new(BoxSdf::new(
                    [
                        origin[0] + width * 0.5,
                        origin[1] + depth * 0.5,
                        origin[2] + height * 0.5,
                    ],
                    [width * 0.5, depth * 0.5, height * 0.5],
                )),
                bbox_min_mm: origin,
                bbox_max_mm: [origin[0] + width, origin[1] + depth, origin[2] + height],
            })
        }
        NodeKind::PrimitiveCylinder => {
            let diameter = if node.inputs.contains_key("d") || node.inputs.contains_key("diameter")
            {
                input_length(graph, node, &["d", "diameter"])?
            } else {
                2.0 * input_length(graph, node, &["radius"])?
            };
            let diameter = positive_implicit(diameter, "cylinder diameter")?;
            let height = positive_implicit(
                input_length(graph, node, &["h", "height"])?,
                "cylinder height",
            )?;
            let origin = input_vec3(graph, node, "origin")?.unwrap_or([0.0; 3]);
            let raw_axis = input_vec3(graph, node, "axis")?.unwrap_or([0.0, 0.0, 1.0]);
            let axis_len = (raw_axis[0] * raw_axis[0]
                + raw_axis[1] * raw_axis[1]
                + raw_axis[2] * raw_axis[2])
                .sqrt();
            let axis = if axis_len > 1e-12 {
                [
                    raw_axis[0] / axis_len,
                    raw_axis[1] / axis_len,
                    raw_axis[2] / axis_len,
                ]
            } else {
                bail!("cylinder axis must be non-zero");
            };
            let radius = diameter * 0.5;
            let end = [
                origin[0] + axis[0] * height,
                origin[1] + axis[1] * height,
                origin[2] + axis[2] * height,
            ];
            let center = [
                origin[0] + axis[0] * (height * 0.5),
                origin[1] + axis[1] * (height * 0.5),
                origin[2] + axis[2] * (height * 0.5),
            ];
            let rad_extent: [f64; 3] = std::array::from_fn(|k| {
                radius * (1.0 - axis[k] * axis[k]).max(0.0).sqrt()
            });
            let bbox_min_mm: [f64; 3] =
                std::array::from_fn(|k| origin[k].min(end[k]) - rad_extent[k]);
            let bbox_max_mm: [f64; 3] =
                std::array::from_fn(|k| origin[k].max(end[k]) + rad_extent[k]);
            let z_aligned =
                axis[0].abs() <= 1e-6 && axis[1].abs() <= 1e-6 && axis[2].abs() > 0.999;
            let field: Box<dyn ScalarField> = if z_aligned {
                Box::new(CylinderSdf::new(center, radius, height * 0.5))
            } else {
                Box::new(OrientedCylinderSdf::new(center, axis, radius, height * 0.5))
            };
            Ok(ImplicitFieldSpec {
                streamable_tpms: None,
                field,
                bbox_min_mm,
                bbox_max_mm,
            })
        }
        NodeKind::FieldTpms { .. } => bail!(
            "FieldTpms is a scalar field and must be consumed by an ImplicitLatticeInfill output"
        ),
        NodeKind::ImplicitLatticeInfill => {
            let domain_ref = input_node_ref(node, &["solid", "domain", "base", "target", "body"])?;
            let domain = build_implicit_node(graph, &domain_ref)?;
            let field_ref = input_node_ref(node, &["field", "lattice"])?;
            let field_node = graph
                .nodes
                .get(&field_ref.0)
                .with_context(|| format!("lattice field references missing node `{field_ref}`"))?;
            let NodeKind::FieldTpms { family } = &field_node.kind else {
                bail!("implicit lattice field must reference a FieldTpms node")
            };
            if matches!(&field_node.state, NodeState::Suppressed) {
                bail!("implicit lattice field node `{field_ref}` is suppressed");
            }
            let tpms = build_tpms(graph, field_node, *family)?;
            let wall_thickness = optional_input_length(graph, node, &["wall_thickness"])?
                .map(|value| positive_implicit(value, "TPMS wall thickness"))
                .transpose()?;
            let explicit_skin = optional_input_length(graph, node, &["skin_thickness_mm"])?
                .map(|value| {
                    if value.is_finite() && value >= 0.0 {
                        Ok(value)
                    } else {
                        bail!("lattice skin thickness must be finite and nonnegative")
                    }
                })
                .transpose()?;
            let has_field_thickness = tpms.thickness_mm.is_some();
            let sheet_thickness = tpms.thickness_mm.or(wall_thickness).unwrap_or(0.5);
            let skin_thickness = explicit_skin
                .or_else(|| has_field_thickness.then_some(wall_thickness).flatten())
                .filter(|value| *value > 0.0);
            let sheet_thickness = positive_implicit(sheet_thickness, "TPMS sheet thickness")?;
            let bbox_min_mm = domain.bbox_min_mm;
            let bbox_max_mm = domain.bbox_max_mm;
            let domain_kind = match &graph.nodes[&domain_ref.0].kind {
                NodeKind::PrimitiveBox => Some(TpmsDomainKind::Box),
                NodeKind::PrimitiveCylinder => {
                    let axis = input_vec3(graph, &graph.nodes[&domain_ref.0], "axis")?
                        .unwrap_or([0.0, 0.0, 1.0]);
                    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
                    (len > 1e-12
                        && (axis[0] / len).abs() <= 1e-6
                        && (axis[1] / len).abs() <= 1e-6)
                        .then_some(TpmsDomainKind::Cylinder)
                }
                _ => None,
            };
            let streamable_tpms = domain_kind.map(|domain| {
                let kind = match family {
                    cad_ir::TpmsFamily::Gyroid => TpmsVariant::Gyroid,
                    cad_ir::TpmsFamily::Diamond => TpmsVariant::Diamond,
                    cad_ir::TpmsFamily::SchwarzP => TpmsVariant::SchwarzP,
                    cad_ir::TpmsFamily::Lidinoid => TpmsVariant::Lidinoid,
                };
                TpmsSliceSpec {
                    kind,
                    domain,
                    bbox_min_mm,
                    bbox_max_mm,
                    period_mm: tpms.period_mm,
                    wall_thickness_mm: sheet_thickness,
                    skin_thickness_mm: skin_thickness.unwrap_or(0.0),
                }
            });
            let field = LatticeInfillSdf::new(
                domain.field,
                TpmsSheetField::new(tpms.field, Box::new(ConstantField(sheet_thickness * 0.5))),
            );
            let field = if let Some(skin) = skin_thickness {
                field.with_skin(skin)
            } else {
                field
            };
            Ok(ImplicitFieldSpec {
                field: Box::new(field),
                streamable_tpms,
                bbox_min_mm,
                bbox_max_mm,
            })
        }
        other => bail!("unsupported implicit slicing node `{id}` of kind {other:?}"),
    }
}

fn build_tpms(
    graph: &CanonicalGraph,
    node: &cad_ir::IrNode,
    family: cad_ir::TpmsFamily,
) -> Result<TpmsSpec> {
    if matches!(&node.state, NodeState::Suppressed) {
        bail!("TPMS field node `{}` is suppressed", node.id);
    }
    let period = match node
        .inputs
        .get("period")
        .or_else(|| node.inputs.get("period_mm"))
        .or_else(|| node.inputs.get("cell_size"))
    {
        Some(value) => match resolve_implicit_value(graph, value)? {
            IrValue::Vec3(period) => *period,
            other => {
                let value = implicit_number(other, "TPMS period")?;
                [value; 3]
            }
        },
        None => [10.0; 3],
    };
    if period
        .iter()
        .any(|value| !value.is_finite() || *value <= 0.0)
    {
        bail!("TPMS period must be finite and positive")
    }
    if period
        .iter()
        .any(|value| !(std::f64::consts::TAU / *value).is_finite())
    {
        bail!("TPMS period is too small for finite wave numbers")
    }
    let thickness_mm = if let Some(value) = node.inputs.get("thickness_mm") {
        let value = implicit_number(resolve_implicit_value(graph, value)?, "TPMS thickness")?;
        Some(positive_implicit(value, "TPMS thickness")?)
    } else if let Some(value) = node.inputs.get("thickness_field") {
        let resolved = resolve_implicit_value(graph, value).with_context(|| {
            format!(
                "TPMS node `{}` uses a non-constant `thickness_field`, which is not supported by the streaming slicer",
                node.id
            )
        })?;
        let value = implicit_number(resolved, "TPMS thickness")?;
        Some(positive_implicit(value, "TPMS thickness")?)
    } else if let Some(value) = node.inputs.get("thickness") {
        let value = implicit_number(resolve_implicit_value(graph, value)?, "TPMS thickness")?;
        Some(positive_implicit(value, "TPMS thickness")?)
    } else {
        None
    };
    Ok(TpmsSpec {
        field: TpmsField::new(family, period),
        period_mm: period,
        thickness_mm,
    })
}

struct TpmsSpec {
    field: TpmsField,
    period_mm: [f64; 3],
    thickness_mm: Option<f64>,
}

fn input_node_ref(node: &cad_ir::IrNode, aliases: &[&str]) -> Result<NodeId> {
    for alias in aliases {
        if let Some(IrValue::NodeRef { node_id, .. }) = node.inputs.get(*alias) {
            return Ok(node_id.clone());
        }
    }
    bail!("node `{}` is missing one of inputs {:?}", node.id, aliases)
}

fn input_length(graph: &CanonicalGraph, node: &cad_ir::IrNode, aliases: &[&str]) -> Result<f64> {
    for alias in aliases {
        if let Some(value) = node.inputs.get(*alias) {
            return implicit_number(resolve_implicit_value(graph, value)?, alias);
        }
    }
    bail!("node `{}` is missing input `{}`", node.id, aliases[0])
}

fn optional_input_length(
    graph: &CanonicalGraph,
    node: &cad_ir::IrNode,
    aliases: &[&str],
) -> Result<Option<f64>> {
    for alias in aliases {
        if node.inputs.contains_key(*alias) {
            return Ok(Some(input_length(graph, node, aliases)?));
        }
    }
    Ok(None)
}

pub(super) fn input_vec3(
    graph: &CanonicalGraph,
    node: &cad_ir::IrNode,
    name: &str,
) -> Result<Option<[f64; 3]>> {
    let Some(value) = node.inputs.get(name) else {
        return Ok(None);
    };
    Ok(Some(implicit_vec3(graph, value, name)?))
}

fn implicit_vec3(graph: &CanonicalGraph, value: &IrValue, label: &str) -> Result<[f64; 3]> {
    match resolve_implicit_value(graph, value)? {
        IrValue::Vec3(value) => Ok(*value),
        IrValue::List(values) if values.len() == 3 => Ok([
            implicit_number(resolve_implicit_value(graph, &values[0])?, label)?,
            implicit_number(resolve_implicit_value(graph, &values[1])?, label)?,
            implicit_number(resolve_implicit_value(graph, &values[2])?, label)?,
        ]),
        _ => bail!("{label} must be a Vec3 or a three-item length list"),
    }
}

fn resolve_implicit_value<'a>(
    graph: &'a CanonicalGraph,
    value: &'a IrValue,
) -> Result<&'a IrValue> {
    let IrValue::NodeRef { node_id, .. } = value else {
        return Ok(value);
    };
    let node = graph
        .nodes
        .get(&node_id.0)
        .with_context(|| format!("value references missing node `{node_id}`"))?;
    if matches!(&node.state, NodeState::Suppressed) {
        bail!("parameter node `{node_id}` is suppressed");
    }
    let NodeKind::ParameterRef { param_id } = &node.kind else {
        bail!("node reference `{node_id}` is not a parameter value")
    };
    let parameter = graph
        .parameters
        .get(&param_id.0)
        .with_context(|| format!("parameter `{param_id}` is missing"))?;
    resolve_implicit_value(graph, &parameter.value)
}

fn implicit_number(value: &IrValue, label: &str) -> Result<f64> {
    let number = match value {
        IrValue::Quantity(quantity) if quantity.ir_type() == IrType::Length => {
            quantity.canonical_value()
        }
        IrValue::Quantity(_) => bail!("{label} must be a length quantity"),
        IrValue::Scalar(value) => *value,
        IrValue::Int(value) => *value as f64,
        _ => bail!("{label} must be a scalar length"),
    };
    if number.is_finite() {
        Ok(number)
    } else {
        bail!("{label} must be finite")
    }
}

fn positive_implicit(value: f64, label: &str) -> Result<f64> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        bail!("{label} must be finite and positive")
    }
}
