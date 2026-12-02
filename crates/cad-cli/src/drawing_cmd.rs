use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use cad_container::{AicadProject, ContainerManifest, PmiAnnotation, PmiKind};
use cad_evaluator::graph_eval::component_world_to_local;
use cad_evaluator::{
    EvaluationOutput, GraphEvaluator, SheetMetalBodyState, extract_terminal_flat_pattern,
    graph_report_to_evaluation_output, select_terminal_solid_ids, snapshot_topology_from_solid,
};
use cad_ir::{
    AutoDimDetailLevel, AutoDimPolicy, AutoDimStyle, BlobHandle, BlobKind, DrawingSheet,
    DrawingSheetExt, FlatPatternDrawingMode, GdtCharacteristic, KernelFingerprint,
    MaterialModifier, NodeId, PmiAnnotation3D, PmiDimKind, PmiDocument, PmiPayload, ToleranceSpec,
};
use cad_kernel_occt::xcaf::{XcafPmiItem, try_export_solid_step_xcaf};
use cad_kernel_occt::{GeometryKernel, KernelError, KernelOperationError};
use cad_render::drawing_sheet::{
    AutoDraftOptions, DrawingStandard, GbtDrawingDocument, PdfFontMode, PdfRenderOptions,
    ProjectionStandard, auto_draft_drawing_sheet, refresh_drawing_document,
    render_drawing_bundle_with_options, render_gbt_sheet_pdf_with_options,
};
use cad_topo::{EntityKind, TopoRef, TopoSnapshot};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;

use super::project::{ProjectFormat, emit_error};
use super::{SourceArgs, file_parent, inspect_graph_eval_readiness, read_source};

const DRAWING_PREFIX: &str = "drawing:gbt:";
const PMI_HANDLE: &str = "pmi:document";

#[derive(Args)]
pub(super) struct DrawingArgs {
    #[command(subcommand)]
    command: DrawingCommand,
}

#[derive(Subcommand)]
enum DrawingCommand {
    /// Export an engineering drawing, STEP AP242 PMI, or a project containing both documents.
    Render(RenderArgs),
    /// Generate a drawing draft with automatic dimensioning and collision-free layout.
    AutoDraft(AutoDraftArgs),
    /// Refresh associative dimensions on an existing drawing against updated 3D geometry.
    Refresh(RefreshArgs),
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("outputs").required(true).multiple(true).args([
    "out_svg", "out_dxf", "out_pdf", "out_step_pmi", "out_aicad",
])))]
struct RenderArgs {
    /// KCL source or AICAD project (SQLite or directory).
    model: PathBuf,
    /// Drawing JSON; omit to use the drawing stored in the project.
    #[arg(long, value_name = "FILE")]
    drawing: Option<PathBuf>,
    /// PMI document JSON; omit to reuse the project's PMI document if present.
    #[arg(long, value_name = "FILE")]
    pmi: Option<PathBuf>,
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
    #[arg(long, value_name = "FILE")]
    out_svg: Option<PathBuf>,
    #[arg(long, value_name = "FILE")]
    out_dxf: Option<PathBuf>,
    #[arg(long, value_name = "FILE")]
    out_pdf: Option<PathBuf>,
    /// How PDF text is represented. Defaults to embed-subset.
    #[arg(long, value_enum)]
    pdf_font_mode: Option<PdfFontModeArg>,
    /// Language for drawing text and PDF font selection; defaults to the saved document locale.
    #[arg(long)]
    drawing_lang: Option<String>,
    #[arg(long, value_name = "FILE")]
    out_step_pmi: Option<PathBuf>,
    #[arg(long, value_name = "PATH")]
    out_aicad: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "UPPER")]
enum Paper {
    A4,
    A3,
    A2,
    A1,
    A0,
    #[value(name = "ANSI-A")]
    AnsiA,
    #[value(name = "ANSI-B")]
    AnsiB,
    #[value(name = "ANSI-C")]
    AnsiC,
    #[value(name = "ANSI-D")]
    AnsiD,
    #[value(name = "ANSI-E")]
    AnsiE,
}

impl Paper {
    fn dimensions(self) -> (&'static str, f64, f64) {
        match self {
            Self::A4 => ("A4", 297.0, 210.0),
            Self::A3 => ("A3", 420.0, 297.0),
            Self::A2 => ("A2", 594.0, 420.0),
            Self::A1 => ("A1", 841.0, 594.0),
            Self::A0 => ("A0", 1189.0, 841.0),
            Self::AnsiA => ("ANSI-A", 279.4, 215.9),
            Self::AnsiB => ("ANSI-B", 431.8, 279.4),
            Self::AnsiC => ("ANSI-C", 558.8, 431.8),
            Self::AnsiD => ("ANSI-D", 863.6, 558.8),
            Self::AnsiE => ("ANSI-E", 1117.6, 863.6),
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "lowercase")]
enum DimLevelArg {
    Envelope,
    Essential,
    Full,
}

impl From<DimLevelArg> for AutoDimDetailLevel {
    fn from(value: DimLevelArg) -> Self {
        match value {
            DimLevelArg::Envelope => Self::Envelope,
            DimLevelArg::Essential => Self::Essential,
            DimLevelArg::Full => Self::Full,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "lowercase")]
enum DimStyleArg {
    Auto,
    Baseline,
    Chain,
}

impl From<DimStyleArg> for AutoDimStyle {
    fn from(value: DimStyleArg) -> Self {
        match value {
            DimStyleArg::Auto => Self::Auto,
            DimStyleArg::Baseline => Self::Baseline,
            DimStyleArg::Chain => Self::Chain,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "kebab-case")]
enum FlatPatternArg {
    Auto,
    Combined,
    FlatOnly,
    Off,
}

impl From<FlatPatternArg> for FlatPatternDrawingMode {
    fn from(value: FlatPatternArg) -> Self {
        match value {
            FlatPatternArg::Auto => Self::Auto,
            FlatPatternArg::Combined => Self::Combined,
            FlatPatternArg::FlatOnly => Self::FlatOnly,
            FlatPatternArg::Off => Self::Disabled,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "kebab-case")]
enum StandardArg {
    Gbt,
    #[value(alias = "din_iso")]
    DinIso,
    Jis,
    Asme,
}

impl From<StandardArg> for DrawingStandard {
    fn from(value: StandardArg) -> Self {
        match value {
            StandardArg::Gbt => Self::Gbt,
            StandardArg::DinIso => Self::DinIso,
            StandardArg::Jis => Self::Jis,
            StandardArg::Asme => Self::Asme,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "kebab-case")]
enum ProjectionArg {
    #[value(alias = "first_angle")]
    FirstAngle,
    #[value(alias = "third_angle")]
    ThirdAngle,
}

impl From<ProjectionArg> for ProjectionStandard {
    fn from(value: ProjectionArg) -> Self {
        match value {
            ProjectionArg::FirstAngle => Self::FirstAngle,
            ProjectionArg::ThirdAngle => Self::ThirdAngle,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub(super) enum PdfFontModeArg {
    #[value(alias = "embed_subset")]
    EmbedSubset,
    #[value(alias = "reference_only")]
    ReferenceOnly,
    #[value(alias = "outline_paths")]
    OutlinePaths,
}

impl From<PdfFontModeArg> for PdfFontMode {
    fn from(value: PdfFontModeArg) -> Self {
        match value {
            PdfFontModeArg::EmbedSubset => Self::EmbedSubset,
            PdfFontModeArg::ReferenceOnly => Self::ReferenceOnly,
            PdfFontModeArg::OutlinePaths => Self::OutlinePaths,
        }
    }
}

#[derive(Args)]
struct AutoDraftArgs {
    /// KCL source or AICAD project (SQLite or directory).
    model: PathBuf,
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
    /// Paper size. Defaults to the selected standard's paper size.
    #[arg(long, value_enum, ignore_case = true)]
    paper: Option<Paper>,
    /// Drawing standard. Defaults to GB/T.
    #[arg(long, value_enum)]
    standard: Option<StandardArg>,
    /// Projection convention. Defaults to the selected standard's projection.
    #[arg(long, value_enum)]
    projection: Option<ProjectionArg>,
    /// Language for drawing text and PDF font selection; defaults to the selected standard's locale.
    #[arg(long)]
    drawing_lang: Option<String>,
    /// How PDF text is represented. Defaults to embed-subset.
    #[arg(long, value_enum)]
    pdf_font_mode: Option<PdfFontModeArg>,
    /// Paper millimetres per model millimetre. Defaults to the largest fitting standard scale.
    #[arg(long)]
    scale: Option<f64>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    drawing_number: Option<String>,
    #[arg(long)]
    material: Option<String>,
    #[arg(long, value_name = "FILE")]
    pmi: Option<PathBuf>,
    /// Automatic dimension detail level: envelope (L/W/H), essential (default), or full.
    #[arg(long, value_enum, default_value = "essential", ignore_case = true)]
    dim_level: DimLevelArg,
    /// Preferred linear dimensioning style: auto (default), baseline, or chain.
    #[arg(long, value_enum, default_value = "auto", ignore_case = true)]
    dim_style: DimStyleArg,
    /// Automatically convert front view to Section A-A when internal features are occluded.
    #[arg(long)]
    auto_section: bool,
    /// Allow placing dimensions on hidden lines when no visible view exists.
    #[arg(long)]
    allow_hidden_dims: bool,
    /// Disable folding repeated holes/fillets/chamfers into `N×` pattern callouts.
    #[arg(long)]
    no_group_patterns: bool,
    /// Sheet-metal flat-pattern drawing mode: auto (default), combined, flat-only, or off.
    #[arg(long, value_enum, default_value = "auto", ignore_case = true)]
    flat_pattern: FlatPatternArg,
    /// Omit the GB/T bend process table on sheet-metal flat-pattern drawings.
    #[arg(long)]
    no_bend_table: bool,
    /// Disable automatic GB/T 4458.2 balloons on multi-component assemblies.
    #[arg(long)]
    no_balloons: bool,
    /// Omit the GB/T 10609.2 BOM table on multi-component assemblies.
    #[arg(long)]
    no_bom: bool,
    /// Optional path to write the structured auto-dimension quality report JSON.
    #[arg(long, value_name = "FILE")]
    dim_report: Option<PathBuf>,
    /// Optional path to render the draft as a vector PDF.
    #[arg(long, value_name = "FILE")]
    out_pdf: Option<PathBuf>,
    #[arg(long, value_name = "FILE")]
    out: PathBuf,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct RefreshArgs {
    /// KCL source or AICAD project (SQLite or directory).
    model: PathBuf,
    /// Existing drawing JSON; omit to use the drawing stored in the project.
    #[arg(long, value_name = "FILE")]
    drawing: Option<PathBuf>,
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
    /// Destination path for the refreshed drawing JSON.
    #[arg(long, value_name = "FILE")]
    out: PathBuf,
    #[arg(long)]
    json: bool,
}

pub(super) fn resolve_drawing_locale(
    drawing_lang: Option<&str>,
    cli_lang: Option<&str>,
) -> Option<String> {
    drawing_lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(cad_observe::i18n_catalog::normalize_locale)
        .or(cli_lang)
        .map(str::to_owned)
}

pub(super) fn run_drawing(
    args: DrawingArgs,
    kernel: &dyn GeometryKernel,
    explicit_locale: Option<&str>,
    env_locale: Option<&str>,
) -> ExitCode {
    let result = match args.command {
        DrawingCommand::Render(args) => {
            return match render(&args, kernel, explicit_locale) {
                Ok(report) => report.emit(args.json),
                Err(e) => emit_error(e, args.json),
            };
        }
        DrawingCommand::AutoDraft(args) => {
            let effective_locale =
                explicit_locale.or_else(|| if args.standard.is_none() { env_locale } else { None });
            let result = auto_draft(&args, kernel, effective_locale);
            (result, args.json, "Wrote drawing draft to")
        }
        DrawingCommand::Refresh(args) => {
            let result = refresh_drawing(&args, kernel);
            (result, args.json, "Wrote refreshed drawing to")
        }
    };
    match result {
        (Ok(report), true, _) => println!("{report:#}"),
        (Ok(report), false, prefix) => println!("{prefix} {}", report["out"]),
        (Err(e), json, _) => return emit_error(e, json),
    }
    ExitCode::SUCCESS
}

struct Model {
    project: AicadProject,
    eval: EvaluationOutput,
    snapshot: TopoSnapshot,
    sheet_metal_states: BTreeMap<NodeId, SheetMetalBodyState>,
}

fn evaluate_model(
    path: &Path,
    workspace_root: Option<&Path>,
    kernel: &dyn GeometryKernel,
) -> Result<Model> {
    let is_kcl = !path.is_dir()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("kcl"));
    let (project, eval, snapshot, sheet_metal_states) = if is_kcl {
        let source = SourceArgs {
            file: path.to_owned(),
            workspace_root: workspace_root.map(Path::to_owned),
        };
        let (text, resolver) = read_source(&source).map_err(anyhow::Error::msg)?;
        let readiness = inspect_graph_eval_readiness(&text);
        if let Some(error) = readiness.bridge_error {
            bail!("cannot lower {}: {error}", path.display());
        }
        if !readiness.fallback_reasons.is_empty() {
            bail!(
                "cannot evaluate {}: {}",
                path.display(),
                readiness.fallback_reasons.join("; ")
            );
        }
        let graph = readiness
            .graph
            .context("source did not produce a canonical graph")?;
        let mut evaluator = GraphEvaluator::with_resolver(kernel, &resolver);
        evaluator.set_external_ref_roots(None, workspace_root.map(Path::to_owned));
        let report = evaluator.evaluate(&graph)?;
        let sheet_metal_states = report.sheet_metal_states.clone();
        let manifest = ContainerManifest::new(
            &graph.graph_id,
            KernelFingerprint::new(kernel.backend_name(), env!("CARGO_PKG_VERSION")),
        );
        let mut project = AicadProject::new(manifest, graph);
        project.kcl_view = Some(text);
        let (eval, snapshot) = drawing_geometry(&project.graph, report, &evaluator, kernel)?;
        (project, eval, snapshot, sheet_metal_states)
    } else {
        let project = ProjectFormat::detect(path)?.load(path)?;
        let (eval, snapshot, sheet_metal_states) =
            evaluate_project_geometry_with_sheet_metal(path, workspace_root, &project.graph, kernel)?;
        (project, eval, snapshot, sheet_metal_states)
    };
    Ok(Model {
        project,
        eval,
        snapshot,
        sheet_metal_states,
    })
}

pub(super) fn evaluate_project_geometry(
    path: &Path,
    workspace_root: Option<&Path>,
    graph: &cad_ir::CanonicalGraph,
    kernel: &dyn GeometryKernel,
) -> Result<(EvaluationOutput, TopoSnapshot)> {
    let (eval, snapshot, _) =
        evaluate_project_geometry_with_sheet_metal(path, workspace_root, graph, kernel)?;
    Ok((eval, snapshot))
}

fn evaluate_project_geometry_with_sheet_metal(
    path: &Path,
    workspace_root: Option<&Path>,
    graph: &cad_ir::CanonicalGraph,
    kernel: &dyn GeometryKernel,
) -> Result<(
    EvaluationOutput,
    TopoSnapshot,
    BTreeMap<NodeId, SheetMetalBodyState>,
)> {
    let root = workspace_root.unwrap_or_else(|| file_parent(path));
    let resolver = cad_evaluator::FsAssetResolver::new(root.to_owned())
        .with_context(|| format!("invalid workspace root `{}`", root.display()))?;
    let mut evaluator = GraphEvaluator::with_resolver(kernel, &resolver);
    let report = evaluator.evaluate_project_at_path(path, workspace_root)?;
    let sheet_metal_states = report.sheet_metal_states.clone();
    let (eval, snapshot) = drawing_geometry(graph, report, &evaluator, kernel)?;
    Ok((eval, snapshot, sheet_metal_states))
}

fn drawing_geometry(
    graph: &cad_ir::CanonicalGraph,
    report: cad_evaluator::GraphEvalReport,
    evaluator: &GraphEvaluator<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<(EvaluationOutput, TopoSnapshot)> {
    let solid_ids = select_terminal_solid_ids(graph, &report.output_solids);
    let cached = solid_ids.first().and_then(|id| {
        evaluator
            .cache()
            .get(id)
            .and_then(|node| node.topo_snapshot.clone())
    });
    let eval = graph_report_to_evaluation_output(graph, report, kernel, 0.0);
    if !eval.status_ok {
        let messages = eval
            .diagnostics
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>();
        bail!("model evaluation failed: {}", messages.join("; "));
    }
    if eval.solid.faces.is_empty() || !eval.check_report.bbox_mm.is_valid() {
        bail!("model has no solid geometry for drawing or STEP export");
    }
    let primary_id = solid_ids
        .first()
        .or_else(|| graph.outputs.first())
        .context("model has no primary output")?;
    let snapshot = if solid_ids.len() == 1 && !eval.is_assembly {
        cached
    } else {
        None
    }
    .unwrap_or_else(|| snapshot_topology_from_solid(primary_id, &eval.solid));
    Ok((eval, snapshot))
}

pub(super) fn legacy_sheet(base: DrawingSheet) -> DrawingSheetExt {
    DrawingSheetExt {
        base,
        extended_views: Vec::new(),
        tables: Vec::new(),
        charts: Vec::new(),
        title_block: None,
        technical_notes: None,
        overlays: Vec::new(),
    }
}

fn read_drawing(path: &Path) -> Result<GbtDrawingDocument> {
    let bytes =
        fs::read(path).with_context(|| format!("cannot read drawing `{}`", path.display()))?;
    serde_json::from_slice::<GbtDrawingDocument>(&bytes)
        .or_else(|primary| {
            serde_json::from_slice::<DrawingSheetExt>(&bytes)
                .map(GbtDrawingDocument::from)
                .or_else(|_| {
                    serde_json::from_slice::<DrawingSheet>(&bytes)
                        .map(legacy_sheet)
                        .map(GbtDrawingDocument::from)
                })
                .map_err(|_| primary)
        })
        .with_context(|| format!("invalid drawing JSON `{}`", path.display()))
}

fn blob_bytes<'a>(project: &'a AicadProject, key: &str) -> Option<&'a [u8]> {
    let entry = project.graph.blobs.get(key)?;
    project.blobs.get(&entry.relative_path).map(Vec::as_slice)
}

pub(super) fn load_gbt_document(
    project: &AicadProject,
    sheet_id: &str,
) -> Option<GbtDrawingDocument> {
    serde_json::from_slice(blob_bytes(project, &format!("{DRAWING_PREFIX}{sheet_id}"))?).ok()
}

fn select_drawing(project: &AicadProject, path: Option<&Path>) -> Result<GbtDrawingDocument> {
    if let Some(path) = path {
        return read_drawing(path);
    }
    let mut stored = project
        .graph
        .blobs
        .keys()
        .filter_map(|key| key.strip_prefix(DRAWING_PREFIX));
    if let Some(sheet_id) = stored.next() {
        if stored.next().is_some() {
            bail!(
                "project has multiple GB/T drawings; select one with --drawing or project render-drawing"
            );
        }
        return load_gbt_document(project, sheet_id)
            .with_context(|| format!("invalid stored GB/T drawing `{sheet_id}`"));
    }
    if project.drawings.len() == 1
        && let Some(sheet) = project.drawings.values().next()
    {
        return Ok(legacy_sheet(sheet.clone()).into());
    }
    bail!("provide --drawing FILE or a project containing a single drawing")
}

pub(super) fn read_pmi(path: &Path) -> Result<PmiDocument, String> {
    let bytes = fs::read(path)
        .map_err(|e| format!("cannot read PMI document `{}`: {e}", path.display()))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid PMI JSON `{}`: {e}", path.display()))
}

// Later sources override matching IDs (e.g. a sidecar can revise a model annotation).
pub(super) fn merge_annotations(
    base: &mut Vec<PmiAnnotation3D>,
    incoming: impl IntoIterator<Item = PmiAnnotation3D>,
) {
    let mut index: HashMap<String, usize> = base
        .iter()
        .enumerate()
        .map(|(i, annotation)| (annotation.id.clone(), i))
        .collect();
    for ann in incoming {
        if let Some(&position) = index.get(&ann.id) {
            base[position] = ann;
        } else {
            index.insert(ann.id.clone(), base.len());
            base.push(ann);
        }
    }
}

fn collect_pmi(model: &Model, path: Option<&Path>) -> Result<Option<PmiDocument>> {
    let mut document = if let Some(path) = path {
        Some(read_pmi(path).map_err(anyhow::Error::msg)?)
    } else {
        blob_bytes(&model.project, PMI_HANDLE)
            .map(serde_json::from_slice)
            .transpose()
            .context("invalid stored PMI document")?
    };
    let model_pmi = &model.eval.scene_mesh.pmi_annotations;
    if !model_pmi.is_empty() {
        document.get_or_insert_with(|| PmiDocument {
            schema_version: 1,
            part_name: model.eval.part_name.clone(),
            material: None,
            general_tolerance: None,
            annotations: Vec::new(),
        });
    }
    if let Some(doc) = &mut document {
        let external = std::mem::take(&mut doc.annotations);
        merge_annotations(
            &mut doc.annotations,
            model_pmi.iter().cloned().chain(external),
        );
    }
    Ok(document)
}

fn make_parent(path: &Path) -> Result<(), String> {
    fs::create_dir_all(file_parent(path)).map_err(|e| {
        format!(
            "cannot create output directory for `{}`: {e}",
            path.display()
        )
    })
}

pub(super) fn write_output(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), String> {
    make_parent(path)?;
    fs::write(path, contents).map_err(|e| format!("cannot write `{}`: {e}", path.display()))
}

// Resolve aliases through existing ancestors even when the output does not exist yet.
fn normalized_output_path(path: &Path) -> std::io::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => {
                normalized.push(other);
                if matches!(other, Component::Normal(_))
                    && let Ok(canonical) = fs::canonicalize(&normalized)
                {
                    normalized = canonical;
                }
            }
        }
    }
    Ok(normalized)
}

pub(super) fn reject_colliding_outputs<'a>(
    outputs: impl IntoIterator<Item = (&'static str, Option<&'a Path>)>,
) -> Result<()> {
    let mut destinations = HashMap::new();
    for (flag, path) in outputs {
        let Some(path) = path else { continue };
        let normalized = normalized_output_path(path)
            .with_context(|| format!("cannot resolve output path `{}`", path.display()))?;
        #[cfg(windows)]
        let normalized = normalized.to_string_lossy().to_lowercase();
        if let Some(previous) = destinations.insert(normalized, flag) {
            bail!(
                "colliding output paths for {previous} and {flag}: `{}`",
                path.display()
            );
        }
    }
    Ok(())
}

#[derive(Default, Serialize)]
pub(super) struct DrawingDiagnostics {
    pub(super) unknown_view_ids: BTreeSet<String>,
    pub(super) emitted_explicit_dimensions: usize,
    pub(super) skipped_explicit_dimensions: usize,
}

impl DrawingDiagnostics {
    pub(super) fn from_document(doc: &GbtDrawingDocument, rendered: bool) -> Self {
        let views: HashSet<_> = doc
            .sheet
            .base
            .views
            .iter()
            .map(|view| view.view_id.as_str())
            .chain(
                doc.sheet
                    .extended_views
                    .iter()
                    .map(|view| view.view_id.as_str()),
            )
            .chain(doc.flat_pattern.as_ref().map(|fp| fp.view_id.as_str()))
            .collect();
        let dimension_views = doc
            .explicit_dimensions
            .iter()
            .map(|dim| dim.view_id.as_ref());
        let unknown_view_ids = dimension_views
            .clone()
            .chain(
                doc.sheet
                    .overlays
                    .iter()
                    .map(|overlay| overlay.view_id.as_ref()),
            )
            .chain(
                doc.section_markers
                    .iter()
                    .map(|marker| marker.view_id.as_ref()),
            )
            .flatten()
            .filter(|id| !views.contains(id.as_str()))
            .cloned()
            .collect();
        // The renderer skips a view-relative dimension when its view has no origin.
        let skipped = dimension_views
            .flatten()
            .filter(|id| !views.contains(id.as_str()))
            .count();
        Self {
            unknown_view_ids,
            emitted_explicit_dimensions: if rendered {
                doc.explicit_dimensions.len() - skipped
            } else {
                0
            },
            skipped_explicit_dimensions: if rendered { skipped } else { 0 },
        }
    }
}

#[derive(Serialize)]
struct RenderReport<'a> {
    status: &'static str,
    sheet_id: Option<String>,
    out_svg: Option<&'a Path>,
    out_dxf: Option<&'a Path>,
    out_pdf: Option<&'a Path>,
    out_step_pmi: Option<&'a Path>,
    out_aicad: Option<&'a Path>,
    resolved_dimensions: usize,
    dangling_dimensions: usize,
    #[serde(flatten)]
    drawing_diagnostics: DrawingDiagnostics,
    pmi_count: usize,
    xcaf_pmi_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<String>,
}

impl RenderReport<'_> {
    fn emit(&self, json: bool) -> ExitCode {
        if json {
            println!("{:#}", json!(self));
        } else {
            for path in [
                self.out_svg,
                self.out_dxf,
                self.out_pdf,
                self.out_step_pmi,
                self.out_aicad,
            ]
            .into_iter()
            .flatten()
            {
                println!("Wrote {}", path.display());
            }
        }
        for error in &self.errors {
            eprintln!("error: {error}");
        }
        if self.errors.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(2)
        }
    }
}

fn render<'a>(
    args: &'a RenderArgs,
    kernel: &dyn GeometryKernel,
    locale: Option<&str>,
) -> Result<RenderReport<'a>> {
    reject_colliding_outputs([
        ("--out-svg", args.out_svg.as_deref()),
        ("--out-dxf", args.out_dxf.as_deref()),
        ("--out-pdf", args.out_pdf.as_deref()),
        ("--out-step-pmi", args.out_step_pmi.as_deref()),
        ("--out-aicad", args.out_aicad.as_deref()),
    ])?;
    let mut model = evaluate_model(&args.model, args.workspace_root.as_deref(), kernel)?;
    let vectors = args.out_svg.is_some() || args.out_dxf.is_some() || args.out_pdf.is_some();
    let mut errors = Vec::new();
    let drawing = if vectors || args.out_aicad.is_some() || args.drawing.is_some() {
        match select_drawing(&model.project, args.drawing.as_deref()) {
            Ok(doc) => Some(doc),
            Err(error) => {
                errors.push(format!("{error:#}"));
                None
            }
        }
    } else {
        None
    };
    let pmi = collect_pmi(&model, args.pmi.as_deref());
    let (pmi, pmi_valid) = match pmi {
        Ok(doc) => (doc, true),
        Err(error) => {
            errors.push(format!("{error:#}"));
            (None, false)
        }
    };
    let mut report = RenderReport {
        status: "ok",
        sheet_id: None,
        out_svg: None,
        out_dxf: None,
        out_pdf: None,
        out_step_pmi: None,
        out_aicad: None,
        resolved_dimensions: 0,
        dangling_dimensions: 0,
        drawing_diagnostics: DrawingDiagnostics::default(),
        pmi_count: pmi.as_ref().map_or(0, |doc| doc.annotations.len()),
        xcaf_pmi_count: 0,
        errors,
    };
    if let Some(doc) = &drawing {
        report.sheet_id = Some(doc.sheet.base.sheet_id.clone());
        let mut rendered = false;
        if vectors {
            match render_drawing_bundle_with_options(
                doc,
                &model.eval.solid,
                Some(&model.snapshot),
                kernel,
                &PdfRenderOptions {
                    font_mode: args.pdf_font_mode.map(Into::into).unwrap_or_default(),
                    locale: resolve_drawing_locale(args.drawing_lang.as_deref(), locale),
                },
            ) {
                Ok(bundle) => {
                    rendered = true;
                    report.resolved_dimensions = bundle.resolved_dimensions.len();
                    report.dangling_dimensions = bundle.dangling_dimensions.len();
                    for (requested, written, bytes) in [
                        (
                            args.out_svg.as_deref(),
                            &mut report.out_svg,
                            bundle.svg.as_bytes(),
                        ),
                        (
                            args.out_dxf.as_deref(),
                            &mut report.out_dxf,
                            bundle.dxf.as_bytes(),
                        ),
                        (
                            args.out_pdf.as_deref(),
                            &mut report.out_pdf,
                            bundle.pdf.as_slice(),
                        ),
                    ] {
                        if let Some(path) = requested {
                            match write_output(path, bytes) {
                                Ok(()) => *written = Some(path),
                                Err(error) => report.errors.push(error),
                            }
                        }
                    }
                }
                Err(error) => report
                    .errors
                    .push(format!("cannot render drawing: {error}")),
            }
        }
        report.drawing_diagnostics = DrawingDiagnostics::from_document(doc, rendered);
        report.resolved_dimensions += report.drawing_diagnostics.emitted_explicit_dimensions;
        if pmi_valid && let Some(path) = args.out_aicad.as_deref() {
            match save_project(&mut model, doc, pmi.as_ref(), path) {
                Ok(()) => report.out_aicad = Some(path),
                Err(error) => report.errors.push(format!("{error:#}")),
            }
        }
    }
    if pmi_valid && let Some(path) = args.out_step_pmi.as_deref() {
        let result = xcaf_items(&model, pmi.as_ref()).and_then(|items| {
            export_step(path, &model, pmi.as_ref(), &items)?;
            Ok(items.len())
        });
        match result {
            Ok(count) => {
                report.out_step_pmi = Some(path);
                report.xcaf_pmi_count = count;
            }
            Err(error) => report.errors.push(format!("{error:#}")),
        }
    }
    if !report.errors.is_empty() {
        report.status = "error";
    }
    Ok(report)
}

fn save_project(
    model: &mut Model,
    doc: &GbtDrawingDocument,
    pmi: Option<&PmiDocument>,
    path: &Path,
) -> Result<()> {
    let sheet = &doc.sheet.base;
    model
        .project
        .drawings
        .insert(sheet.sheet_id.clone(), sheet.clone());
    model.project.put_blob(
        BlobHandle::from(format!("{DRAWING_PREFIX}{}", sheet.sheet_id)),
        BlobKind::Import,
        serde_json::to_vec(doc)?,
    )?;
    if let Some(pmi) = pmi {
        model.project.put_blob(
            BlobHandle::from(PMI_HANDLE),
            BlobKind::Import,
            serde_json::to_vec(pmi)?,
        )?;
        let fallback = model
            .snapshot
            .candidates
            .iter()
            .find(|candidate| candidate.fingerprint.entity_kind == EntityKind::Face)
            .or_else(|| model.snapshot.candidates.first())
            .map(|candidate| TopoRef::Lineage(candidate.to_lineage_ref()));
        let ids: HashSet<_> = pmi.annotations.iter().map(|ann| ann.id.as_str()).collect();
        model
            .project
            .engineering
            .pmi
            .retain(|ann| !ids.contains(ann.id.as_str()));
        model.project.engineering.pmi.extend(
            pmi.annotations
                .iter()
                .filter_map(|ann| compatible_pmi(ann, fallback.as_ref())),
        );
    }
    make_parent(path).map_err(anyhow::Error::msg)?;
    let format = if !path.is_dir()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("aicad"))
    {
        ProjectFormat::Sqlite
    } else {
        ProjectFormat::Directory
    };
    format.save(&model.project, path)
}

fn compatible_pmi(ann: &PmiAnnotation3D, fallback: Option<&TopoRef>) -> Option<PmiAnnotation> {
    let target = ann.anchor.topo_ref.as_ref().or(fallback)?.clone();
    let (kind, value_mm, datum_refs) = match &ann.payload {
        PmiPayload::Datum { flatness_mm, .. } => (PmiKind::Datum, *flatness_mm, Vec::new()),
        PmiPayload::Dimension {
            dim_kind, nominal, ..
        } => (
            if *dim_kind == PmiDimKind::Thread {
                PmiKind::ThreadCallout
            } else {
                PmiKind::ToleranceBand
            },
            Some(*nominal),
            Vec::new(),
        ),
        PmiPayload::Gdt {
            characteristic,
            tolerance_mm,
            datums,
            ..
        } => (
            match characteristic {
                GdtCharacteristic::Flatness => PmiKind::Flatness,
                GdtCharacteristic::Perpendicularity => PmiKind::Perpendicularity,
                GdtCharacteristic::Position => PmiKind::Position,
                _ => PmiKind::ToleranceBand,
            },
            Some(*tolerance_mm),
            datums.iter().map(|datum| datum.label.clone()).collect(),
        ),
        PmiPayload::Roughness(spec) => (
            PmiKind::SurfaceFinish,
            spec.value_um.map(|value| value / 1000.0),
            Vec::new(),
        ),
        // The legacy schema has no honest representation for these kinds.
        PmiPayload::Note { .. } | PmiPayload::Weld(_) | PmiPayload::Balloon { .. } => return None,
    };
    Some(PmiAnnotation {
        id: ann.id.clone(),
        kind,
        label: payload_text(&ann.payload),
        value_mm,
        datum_refs,
        target,
    })
}

fn export_step(
    path: &Path,
    model: &Model,
    pmi: Option<&PmiDocument>,
    items: &[XcafPmiItem],
) -> Result<()> {
    make_parent(path).map_err(anyhow::Error::msg)?;
    let part = pmi
        .map(|doc| doc.part_name.as_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&model.eval.part_name);
    match try_export_solid_step_xcaf(path, &model.eval.solid, part, items) {
        Err(KernelOperationError::Kernel(KernelError::BackendUnavailable)) => {
            bail!(
                "STEP AP242 PMI export is unavailable; build cad-cli with --features occt-ffi and install the OCCT runtime"
            )
        }
        result => {
            result.with_context(|| format!("cannot export STEP AP242 PMI to `{}`", path.display()))
        }
    }
}

fn xcaf_items(model: &Model, pmi: Option<&PmiDocument>) -> Result<Vec<XcafPmiItem>> {
    let Some(doc) = pmi else {
        return Ok(Vec::new());
    };
    let components = &model.eval.solid.components;
    let part_indices: HashMap<_, _> = components
        .iter()
        .enumerate()
        .map(|(index, part)| (part.component_id.as_str(), index))
        .collect();
    let mut pending = Vec::new();
    let mut labels = HashSet::new();
    for ann in &doc.annotations {
        let part_index = match ann.anchor.component_id.as_deref() {
            Some(id) if !components.is_empty() => {
                Some(*part_indices.get(id).with_context(|| {
                    format!(
                        "PMI `{}` references unknown assembly component `{id}`",
                        ann.id
                    )
                })?)
            }
            _ => None,
        };
        let anchor = ann.anchor.point_mm;
        let anchor_mm = components
            .get(part_index.unwrap_or(0))
            .map_or(anchor, |component| {
                component_world_to_local(component).transform_point(anchor)
            });
        let item = XcafPmiItem {
            name: if ann.id.is_empty() {
                "PMI".into()
            } else {
                ann.id.clone()
            },
            part_index,
            anchor_mm: Some(anchor_mm),
            ..Default::default()
        };
        if let PmiPayload::Datum { label, .. } = &ann.payload {
            if label.trim().is_empty() || !labels.insert((part_index.unwrap_or(0), label.as_str()))
            {
                continue;
            }
        }
        pending.push((ann, item));
    }
    let mut items = Vec::with_capacity(pending.len());
    for (ann, mut item) in pending {
        let text = payload_text(&ann.payload);
        let mut kind = "note";
        item.value_text = text.clone();
        match &ann.payload {
            PmiPayload::Datum { label, .. } => {
                kind = "datum";
                item.value_text = label.clone();
            }
            // Legacy fit and thread callouts carry text, not a measured zero length.
            PmiPayload::Dimension {
                dim_kind,
                nominal,
                tolerance,
                display_text,
                ..
            } if nominal.is_finite()
                && *nominal >= 0.0
                && !(*nominal == 0.0
                    && display_text.is_some()
                    && (*dim_kind == PmiDimKind::Thread
                        || matches!(tolerance, ToleranceSpec::IsoFit { .. }))) =>
            {
                kind = "dimension";
                item.value_text = if *nominal == 0.0 {
                    "0".into()
                } else {
                    nominal.to_string()
                };
                (item.upper_tol, item.lower_tol) = tolerance_offsets(tolerance);
                item.display_text = Some(text);
            }
            PmiPayload::Gdt {
                characteristic,
                tolerance_mm,
                datums,
                diameter_zone,
                ..
            } => {
                let (gdt_kind, requires_datum) = xcaf_gdt(*characteristic);
                let part = item.part_index.unwrap_or(0);
                let mut used = HashSet::new();
                let references_valid = datums.iter().all(|datum| {
                    let label = datum.label.as_str();
                    if labels.contains(&(part, label)) {
                        used.insert(label)
                    } else {
                        label
                            .split("--")
                            .all(|token| labels.contains(&(part, token)) && used.insert(token))
                    }
                });
                if tolerance_mm.is_finite()
                    && *tolerance_mm > 0.0
                    && (!requires_datum || !datums.is_empty())
                    && references_valid
                {
                    kind = gdt_kind;
                    item.diameter_zone = *diameter_zone;
                    item.value_text = tolerance_mm.to_string();
                    item.datum_refs = datums.iter().map(|datum| datum.label.clone()).collect();
                    item.display_text = Some(text);
                }
            }
            PmiPayload::Roughness(_) => kind = "roughness",
            _ => {}
        }
        item.kind = kind.into();
        items.push(item);
    }
    Ok(items)
}

fn xcaf_gdt(characteristic: GdtCharacteristic) -> (&'static str, bool) {
    use GdtCharacteristic::*;
    match characteristic {
        Flatness => ("flatness", false),
        Perpendicularity => ("perpendicularity", true),
        Parallelism => ("parallelism", true),
        Cylindricity => ("cylindricity", false),
        Circularity => ("circularity", false),
        Straightness => ("straightness", false),
        Position => ("position", false),
        Concentricity => ("concentricity", true),
        Angularity => ("angularity", true),
        CircularRunout => ("circular_runout", true),
        TotalRunout => ("total_runout", true),
        ProfileOfSurface => ("profile_surface", false),
        ProfileOfLine => ("profile_line", false),
        Symmetry => ("symmetry", true),
    }
}

fn tolerance_offsets(tolerance: &ToleranceSpec) -> (Option<f64>, Option<f64>) {
    let (upper, lower) = match tolerance {
        ToleranceSpec::Symmetric { plus_minus_mm } => {
            (Some(plus_minus_mm.abs()), Some(-plus_minus_mm.abs()))
        }
        ToleranceSpec::Limits { upper_mm, lower_mm } => (Some(*upper_mm), Some(*lower_mm)),
        ToleranceSpec::IsoFit {
            upper_mm, lower_mm, ..
        } => (*upper_mm, *lower_mm),
        _ => (None, None),
    };
    (
        upper.filter(|value| value.is_finite()),
        lower.filter(|value| value.is_finite()),
    )
}

fn modifier_text(modifier: Option<MaterialModifier>) -> &'static str {
    match modifier {
        Some(MaterialModifier::Rfs) => " RFS",
        Some(MaterialModifier::Mmc) => " MMC",
        Some(MaterialModifier::Lmc) => " LMC",
        None => "",
    }
}

fn payload_text(payload: &PmiPayload) -> String {
    match payload {
        PmiPayload::Dimension {
            dim_kind,
            nominal,
            unit,
            prefix,
            suffix,
            tolerance,
            display_text,
        } => {
            let tolerance = match tolerance {
                ToleranceSpec::Symmetric { plus_minus_mm } => format!(" ±{plus_minus_mm}"),
                ToleranceSpec::Limits { upper_mm, lower_mm } => {
                    format!(" {upper_mm:+}/{lower_mm:+}")
                }
                ToleranceSpec::IsoFit { code, .. } => format!(" {code}"),
                ToleranceSpec::Reference => " REF".into(),
                ToleranceSpec::None => String::new(),
            };
            let caption = format!(
                "{dim_kind:?}: {}{nominal}{} {unit}{tolerance}",
                prefix.as_deref().unwrap_or_default(),
                suffix.as_deref().unwrap_or_default()
            );
            match display_text.as_deref().filter(|text| !text.is_empty()) {
                Some(text) => format!("{text} ({caption})"),
                None => caption,
            }
        }
        PmiPayload::Datum { label, .. } => label.clone(),
        PmiPayload::Gdt {
            characteristic,
            tolerance_mm,
            diameter_zone,
            modifier,
            datums,
        } => {
            let mut text = format!(
                "{} {}{tolerance_mm} mm{}",
                characteristic.code(),
                if *diameter_zone { "⌀" } else { "" },
                modifier_text(*modifier)
            );
            for datum in datums {
                text.push_str(" | ");
                text.push_str(&datum.label);
                text.push_str(modifier_text(datum.modifier));
            }
            text
        }
        PmiPayload::Roughness(spec) => {
            let mut text = spec.parameter.clone();
            if let Some(value) = spec.value_um {
                text.push_str(&format!(" {value}"));
            }
            if let Some(note) = &spec.extra_note {
                text.push_str(&format!(" {note}"));
            }
            if text.trim().is_empty() {
                "Surface finish".into()
            } else {
                text
            }
        }
        PmiPayload::Weld(spec) => {
            let mut text = format!("{:?} weld", spec.weld_type);
            for (label, value, unit) in [
                ("leg", spec.leg_size_mm, "mm"),
                ("pitch", spec.pitch_mm, "mm"),
                ("angle", spec.angle_deg, "deg"),
                ("root gap", spec.root_gap_mm, "mm"),
            ] {
                if let Some(value) = value {
                    text.push_str(&format!(", {label} {value} {unit}"));
                }
            }
            for label in [
                if spec.both_sides {
                    "both sides"
                } else if spec.arrow_side {
                    "arrow side"
                } else {
                    "other side"
                },
                if spec.all_around { "all around" } else { "" },
                if spec.field_weld { "field weld" } else { "" },
                spec.tail_note.as_deref().unwrap_or_default(),
            ] {
                if !label.is_empty() {
                    text.push_str(&format!(", {label}"));
                }
            }
            text
        }
        PmiPayload::Balloon {
            item_number,
            part_name,
        } => format!(
            "Item {item_number} {}",
            part_name.as_deref().unwrap_or_default()
        )
        .trim_end()
        .into(),
        PmiPayload::Note { text } => {
            if text.is_empty() {
                "Note".into()
            } else {
                text.clone()
            }
        }
    }
}

fn auto_draft(
    args: &AutoDraftArgs,
    kernel: &dyn GeometryKernel,
    locale: Option<&str>,
) -> Result<serde_json::Value> {
    if args.out_pdf.is_some() {
        reject_colliding_outputs([
            ("--out", Some(args.out.as_path())),
            ("--out-pdf", args.out_pdf.as_deref()),
            ("--dim-report", args.dim_report.as_deref()),
        ])?;
    }
    let model = evaluate_model(&args.model, args.workspace_root.as_deref(), kernel)?;
    let pmi = collect_pmi(&model, args.pmi.as_deref())?;
    let title = args
        .title
        .clone()
        .unwrap_or_else(|| model.eval.part_name.clone());
    let standard: DrawingStandard = args.standard.map(Into::into).unwrap_or_default();
    let paper = args.paper.map_or_else(
        || standard.default_paper_size(),
        |paper| paper.dimensions().0,
    );
    let flat_pattern_mode: FlatPatternDrawingMode = args.flat_pattern.into();
    let policy = AutoDimPolicy {
        detail_level: args.dim_level.into(),
        style: args.dim_style.into(),
        allow_hidden_line_dims: args.allow_hidden_dims,
        group_patterns: !args.no_group_patterns,
        auto_add_section: args.auto_section,
        flat_pattern_mode,
        include_bend_table: !args.no_bend_table,
        assembly_balloons: !args.no_balloons,
        include_bom_table: !args.no_bom,
        ..AutoDimPolicy::default()
    };
    let flat_pattern = if flat_pattern_mode == FlatPatternDrawingMode::Disabled {
        None
    } else {
        let allow_brep = matches!(
            flat_pattern_mode,
            FlatPatternDrawingMode::Combined | FlatPatternDrawingMode::FlatOnly
        );
        extract_terminal_flat_pattern(
            &model.project.graph,
            &model.sheet_metal_states,
            &model.eval.solid,
            allow_brep,
        )
    };
    let options = AutoDraftOptions {
        paper_size: paper.into(),
        standard,
        projection: args.projection.map(Into::into),
        locale: resolve_drawing_locale(args.drawing_lang.as_deref(), locale),
        requested_scale: args.scale,
        title,
        drawing_number: args.drawing_number.clone().unwrap_or_default(),
        material: args.material.clone().unwrap_or_default(),
        policy,
        flat_pattern,
    };
    let output = auto_draft_drawing_sheet(
        Some(&model.project.graph),
        &model.eval.solid,
        Some(&model.snapshot),
        pmi.as_ref(),
        kernel,
        &options,
    )
    .map_err(anyhow::Error::msg)?;
    write_output(&args.out, serde_json::to_vec_pretty(&output.document)?)
        .map_err(anyhow::Error::msg)?;
    if let Some(report_path) = &args.dim_report {
        write_output(report_path, serde_json::to_vec_pretty(&output.report)?)
            .map_err(anyhow::Error::msg)?;
    }
    let mut report = json!({
        "status": "ok",
        "out": args.out,
        "sheet_id": output.document.sheet.base.sheet_id,
        "paper": paper,
        "scale": output.scale,
        "scale_label": output.scale_label,
        "pmi_count": pmi.as_ref().map_or(0, |doc| doc.annotations.len()),
        "auto_dim_report": output.report,
    });
    if let Some(pdf_path) = &args.out_pdf {
        let pdf = render_gbt_sheet_pdf_with_options(
            &output.document,
            &model.eval.solid,
            Some(&model.snapshot),
            kernel,
            &PdfRenderOptions {
                font_mode: args.pdf_font_mode.map(Into::into).unwrap_or_default(),
                locale: options.locale,
            },
        )?;
        write_output(pdf_path, pdf).map_err(anyhow::Error::msg)?;
        report["out_pdf"] = json!(pdf_path);
    }
    Ok(report)
}

fn refresh_drawing(args: &RefreshArgs, kernel: &dyn GeometryKernel) -> Result<serde_json::Value> {
    let model = evaluate_model(&args.model, args.workspace_root.as_deref(), kernel)?;
    let mut doc = select_drawing(&model.project, args.drawing.as_deref())?;
    let report = refresh_drawing_document(&mut doc, &model.eval.solid, &model.snapshot, kernel)
        .map_err(anyhow::Error::msg)?;
    write_output(&args.out, serde_json::to_vec_pretty(&doc)?).map_err(anyhow::Error::msg)?;
    Ok(json!({
        "status": "ok",
        "out": args.out,
        "sheet_id": doc.sheet.base.sheet_id,
        "refresh_report": report,
    }))
}
