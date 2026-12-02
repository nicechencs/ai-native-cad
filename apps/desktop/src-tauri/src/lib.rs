#![forbid(unsafe_code)]

use cad_evaluator::MerkleEvalCache;
use cad_kernel_occt::{GeometryKernel, default_brep_kernel};
use cad_observe::{DisplayLaunchDecision, tracing};
use launch_args::PendingOpenProjectState;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{Emitter, Manager};

#[derive(Clone)]
pub struct DesktopWorkspace {
    configured_root: PathBuf,
    root: PathBuf,
    kernel: Arc<dyn GeometryKernel + Send + Sync>,
    cadpack_cache: session_commands::CadpackSessionCache,
    merkle_cache: Arc<MerkleEvalCache>,
}

impl DesktopWorkspace {
    /// Create a desktop workspace with the kernel used by UI and runtime requests.
    pub fn with_kernel(
        root: PathBuf,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
    ) -> Result<Self, std::io::Error> {
        let configured_root = std::path::absolute(root)?;
        fs::create_dir_all(&configured_root)?;
        Ok(Self {
            root: fs::canonicalize(&configured_root)?,
            configured_root,
            kernel,
            cadpack_cache: session_commands::new_cadpack_session_cache(),
            merkle_cache: Arc::new(MerkleEvalCache::with_limits(
                cad_evaluator::merkle_cache::DEFAULT_MAX_CACHE_ENTRIES,
                Some(128 * 1024 * 1024),
            )),
        })
    }

    fn graph_evaluator(&self) -> cad_evaluator::GraphEvaluator<'_> {
        let kernel = self.kernel.as_ref();
        let mut evaluator = cad_evaluator::GraphEvaluator::with_shared_merkle_cache(
            kernel,
            Arc::clone(&self.merkle_cache),
        );
        evaluator.set_kernel_fingerprint(cad_container::KernelFingerprint::new(
            kernel.backend_name(),
            kernel.kernel_metadata().version,
        ));
        evaluator
    }

    pub(crate) fn cadpack_cache(&self) -> &session_commands::CadpackSessionCache {
        &self.cadpack_cache
    }

    fn root_for(&self, requested: Option<&str>) -> Result<&Path, String> {
        // A webview can identify the workspace selected by the native host, not select one.
        // Avoid canonicalizing untrusted IPC paths (which could themselves access remote shares).
        if requested.is_some_and(|path| {
            let path = Path::new(path);
            path != self.root && path != self.configured_root
        }) {
            return Err("Workspace is not authorized by the desktop host".into());
        }
        if fs::canonicalize(&self.root).ok().as_ref() != Some(&self.root) {
            return Err("The desktop workspace is no longer available".into());
        }
        Ok(&self.root)
    }

    pub(crate) fn authorized_root(&self, requested: Option<&str>) -> Result<&Path, String> {
        self.root_for(requested)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineStatus {
    pub runtime: &'static str,
    pub engine_version: &'static str,
    pub occt_available: bool,
    pub wgpu_backend: &'static str,
    pub offline_ready: bool,
    pub kernel_backend: String,
    pub kernel_authoritative: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CompileKclRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub file_name: String,
    pub source: String,
    pub workspace_root: Option<String>,
    pub component_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegisterWorkspaceAssetHandleRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    #[serde(alias = "path")]
    pub relative_path: String,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExportRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub file_name: String,
    pub source: String,
    pub workspace_root: Option<String>,
    pub out_path: String,
    pub component_id: Option<String>,
    pub include_pmi: Option<bool>,
    pub views: Option<Vec<String>>,
    #[serde(default)]
    pub allow_non_authoritative_preview: Option<bool>,
    #[serde(default, alias = "drawingStandard")]
    pub drawing_standard: Option<String>,
    #[serde(default, alias = "pdfFontMode")]
    pub pdf_font_mode: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default, alias = "drawingJson")]
    pub drawing_json: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExchangeFormat {
    Iges,
    Urdf,
    Usda,
}

impl ExchangeFormat {
    fn runtime_name(self) -> &'static str {
        match self {
            Self::Iges => "iges",
            Self::Urdf => "urdf",
            Self::Usda => "usda",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Iges => "IGES",
            Self::Urdf => "URDF",
            Self::Usda => "USDA",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ExchangeExportRequest {
    format: ExchangeFormat,
    #[serde(flatten)]
    export: ExportRequest,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyKclRequest {
    pub trace_id: Option<String>,
    pub source: String,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectWorkspaceAssetRequest {
    pub trace_id: Option<String>,
    pub path: String,
    pub workspace_root: Option<String>,
    pub source_unit: Option<String>,
    pub heal: Option<bool>,
    pub sewing_tol: Option<f64>,
    pub detailed: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeKclLspRequest {
    pub trace_id: Option<String>,
    pub file_name: Option<String>,
    pub source: String,
    pub workspace_root: Option<String>,
    pub line: Option<u32>,
    pub col: Option<u32>,
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompileGraphIrRequest {
    pub trace_id: Option<String>,
    pub file_name: String,
    pub graph: cad_runtime::CanonicalGraph,
    pub workspace_root: Option<String>,
    pub component_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderProjectDrawingSheetRequest {
    #[serde(default, alias = "trace_id")]
    pub trace_id: Option<String>,
    #[serde(alias = "project_path")]
    pub project_path: String,
    #[serde(default, alias = "sheet_id")]
    pub sheet_id: Option<String>,
    #[serde(default, alias = "workspace_root")]
    pub workspace_root: Option<String>,
    #[serde(default, alias = "include_dxf")]
    pub include_dxf: Option<bool>,
    #[serde(default, alias = "include_pdf")]
    pub include_pdf: Option<bool>,
    #[serde(default, alias = "pdf_font_mode")]
    pub pdf_font_mode: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenderedSheetViewMeta {
    pub id: String,
    pub kind: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedSheetDimensionMeta {
    pub id: String,
    pub label: String,
    pub nominal_mm: f64,
    pub tolerance_text: String,
    pub status: &'static str,
    pub topo_ref_id: String,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_lock: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoDraftDrawingSheetRequest {
    #[serde(default, alias = "trace_id")]
    pub trace_id: Option<String>,
    pub source: String,
    #[serde(alias = "file_name")]
    pub file_name: String,
    #[serde(default, alias = "paper_size")]
    pub paper_size: Option<String>,
    #[serde(default, alias = "drawing_standard")]
    pub drawing_standard: Option<String>,
    #[serde(default)]
    pub projection: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default, alias = "pdf_font_mode")]
    pub pdf_font_mode: Option<String>,
    #[serde(default, alias = "dim_level")]
    pub dim_level: Option<cad_ir::AutoDimDetailLevel>,
    #[serde(default, alias = "dim_style")]
    pub dim_style: Option<cad_ir::AutoDimStyle>,
    #[serde(default, alias = "auto_section")]
    pub auto_section: Option<bool>,
    #[serde(default, alias = "allow_hidden_dims")]
    pub allow_hidden_dims: Option<bool>,
    #[serde(default, alias = "group_patterns")]
    pub group_patterns: Option<bool>,
    #[serde(default, alias = "flat_pattern_mode")]
    pub flat_pattern_mode: Option<cad_ir::FlatPatternDrawingMode>,
    #[serde(default, alias = "include_bend_table")]
    pub include_bend_table: Option<bool>,
    #[serde(default, alias = "assembly_balloons")]
    pub assembly_balloons: Option<bool>,
    #[serde(default, alias = "include_bom_table")]
    pub include_bom_table: Option<bool>,
    #[serde(default, alias = "existing_drawing_json")]
    pub existing_drawing_json: Option<String>,
    #[serde(default, alias = "workspace_root")]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AutoDraftDrawingSheetResult {
    pub status: &'static str,
    pub sheet_id: String,
    pub title: String,
    pub paper_size: String,
    pub scale_label: String,
    pub svg: String,
    pub drawing_json: String,
    pub resolved_dimensions: usize,
    pub dangling_dimensions: usize,
    pub views: Vec<RenderedSheetViewMeta>,
    pub dimensions: Vec<RenderedSheetDimensionMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_block_meta: Option<std::collections::BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub summary_notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_dim_report: Option<cad_ir::AutoDimReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_report: Option<cad_render::RefreshReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenderProjectDrawingSheetResult {
    pub status: &'static str,
    pub sheet_id: String,
    pub title: String,
    pub paper_size: String,
    pub scale_label: String,
    pub svg: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dxf: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_base64: Option<String>,
    pub resolved_dimensions: usize,
    pub dangling_dimensions: usize,
    pub views: Vec<RenderedSheetViewMeta>,
    pub dimensions: Vec<RenderedSheetDimensionMeta>,
    pub available_sheet_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_block_meta: Option<std::collections::BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub summary_notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
}

/// Protocol string shared with the web compile abort path. Not an R-code.
/// STEP, DXF, drawing SVG/PDF, and 3MF publication all return this when a trace is
/// cancelled before the target file is replaced.
pub(crate) const EXPORT_CLIENT_ABORTED: &str = "CLIENT_ABORTED";

/// Cancel or discard one desktop export publication. Fields stay snake_case,
/// matching `ExportRequest`; the only invoke argument is `request`.
/// STEP, DXF, and drawing SVG share this payload.
#[derive(Debug, Clone, Deserialize)]
pub struct ExportControlRequest {
    pub trace_id: String,
    #[serde(default)]
    pub out_path: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CancelActiveExportsRequest {
    #[serde(default, alias = "traceId")]
    pub trace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    pub format: &'static str,
    pub out_path: String,
    pub bytes_written: u64,
    pub pmi_entity_count: usize,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authoritative: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_backend: Option<String>,
}

fn is_authoritative_kernel_backend(name: &str) -> bool {
    // Evaluator reports live OCCT solids as `occt-ffi`; the kernel's backend_name is `occt`.
    matches!(name, "occt" | "occt-ffi")
}

fn engine_status_from_runtime() -> EngineStatus {
    let kernel = default_brep_kernel();
    let occt_available = kernel.supports_authoritative_delivery();
    let kernel_backend = kernel.backend_name().to_string();
    let fallback_reason = if occt_available {
        None
    } else if cfg!(feature = "occt-ffi") {
        Some("OCCT 桥接库未就绪或 ABI 握手失败，已回退到解析预览内核。".to_string())
    } else {
        Some("此构建未启用 occt-ffi，当前为解析预览内核。".to_string())
    };
    EngineStatus {
        runtime: "tauri-v2",
        engine_version: env!("CARGO_PKG_VERSION"),
        occt_available,
        wgpu_backend: "webview-webgpu",
        offline_ready: true,
        kernel_backend,
        kernel_authoritative: occt_available,
        fallback_reason,
    }
}

pub mod ai_bridge;
pub mod file_drop;
pub mod launch_args;
pub mod live_attach;
pub mod mcp_setup;
mod observe;
pub mod private_fs;
pub mod project_commands;
pub mod session_commands;
pub mod telemetry;
pub mod updater;
#[path = "../../../../crates/cad-cli/src/urdf_archive.rs"]
mod urdf_archive;

const MAX_ASSET_BYTES: usize = 32 * 1024 * 1024;

fn is_windows_device_stem(stem: &str) -> bool {
    let first = stem.split('.').next().unwrap_or(stem).trim_end_matches(' ');
    if first.is_empty() {
        return true;
    }
    let upper = first.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn validate_safe_asset_name(name: &str, allow_cadpack: bool) -> Option<(&str, &str)> {
    if name.is_empty() || name.len() > 240 {
        return None;
    }
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty()
        || stem.chars().count() > 128
        || !extension.is_ascii()
        || !extension.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    if stem.starts_with(['.', ' '])
        || stem.ends_with(['.', ' '])
        || stem.contains("..")
        || stem.chars().any(|c| {
            c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        || is_windows_device_stem(stem)
    {
        return None;
    }
    let ext_lower = extension.to_ascii_lowercase();
    let valid_ext = matches!(
        ext_lower.as_str(),
        "step" | "stp" | "brep" | "iges" | "igs" | "stl" | "3mf" | "obj" | "gltf" | "glb"
    ) || (allow_cadpack && ext_lower == "cadpack");
    valid_ext.then_some((stem, extension))
}

fn decode_uri_component_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn normalized_asset_name(name: &str) -> Option<String> {
    let (stem, extension) = validate_safe_asset_name(name, false)?;
    let stem_lower = stem.to_ascii_lowercase();
    let ext_lower = extension.to_ascii_lowercase();
    Some(format!("{stem_lower}.{ext_lower}"))
}

fn normalized_handle_asset_name(name: &str) -> Option<String> {
    let _ = validate_safe_asset_name(name, true)?;
    Some(name.to_owned())
}

fn describe_asset_at_path(
    name: &str,
    rel_posix: &str,
    size: u64,
    sha256: Option<&str>,
) -> serde_json::Value {
    let extension = name
        .rsplit_once('.')
        .expect("validated asset name")
        .1
        .to_ascii_lowercase();
    let format = match extension.as_str() {
        "stp" => "step",
        "igs" => "iges",
        "glb" => "gltf",
        other => other,
    };
    let (expression, source) = if format == "cadpack" {
        (String::new(), String::new())
    } else {
        let exact = matches!(format, "step" | "brep" | "iges");
        let expression = format!(
            "import::{}(path = \"{rel_posix}\")",
            if exact { "step" } else { "mesh" }
        );
        let source = format!("part ImportedAsset() -> Solid {{\n    return {expression}\n}}\n");
        (expression, source)
    };
    let mut payload = serde_json::json!({
        "name": name,
        "path": rel_posix,
        "sizeBytes": size,
        "format": format,
        "expression": expression,
        "source": source,
    });
    if let (Some(digest), Some(obj)) = (sha256, payload.as_object_mut()) {
        obj.insert("sha256".into(), serde_json::json!(digest));
    }
    payload
}

fn describe_asset(name: &str, size: u64) -> serde_json::Value {
    describe_asset_at_path(name, &format!("assets/{name}"), size, None)
}

fn workspace_asset_directory(workspace: &DesktopWorkspace) -> Result<PathBuf, String> {
    let dir = workspace.root_for(None)?.join("assets");
    if let Err(err) = fs::create_dir(&dir)
        && err.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err("Could not create the workspace assets directory".into());
    }
    let info = fs::symlink_metadata(&dir)
        .map_err(|_| "Could not access the workspace assets directory")?;
    if !info.is_dir()
        || info.file_type().is_symlink()
        || fs::canonicalize(&dir).ok().as_ref() != Some(&dir)
    {
        return Err(
            "The workspace assets directory must be a real directory inside the workspace".into(),
        );
    }
    Ok(dir)
}

pub mod commands {
    use super::{
        AnalyzeKclLspRequest, AutoDraftDrawingSheetRequest, AutoDraftDrawingSheetResult,
        CancelActiveExportsRequest, CompileGraphIrRequest, CompileKclRequest, DesktopWorkspace,
        EXPORT_CLIENT_ABORTED, EngineStatus, ExchangeExportRequest, ExchangeFormat,
        ExportControlRequest, ExportRequest, ExportResult, InspectWorkspaceAssetRequest,
        MAX_ASSET_BYTES, RegisterWorkspaceAssetHandleRequest, RenderProjectDrawingSheetRequest,
        RenderProjectDrawingSheetResult, RenderedSheetDimensionMeta, RenderedSheetViewMeta,
        VerifyKclRequest, describe_asset, describe_asset_at_path, engine_status_from_runtime,
        is_authoritative_kernel_backend, normalized_asset_name, normalized_handle_asset_name,
        workspace_asset_directory,
    };
    use cad_evaluator::graph_eval::{
        build_scene_mesh_with_pmi, component_world_to_local, transform_pmi_anchor,
    };
    use cad_evaluator::{
        EvaluationOutput, FsAssetResolver, ImportOptions, LengthUnit, evaluate_graph_source_output,
        evaluate_import_with_kernel, extract_source_edit_handles,
        graph_report_to_evaluation_output,
    };
    use cad_hir::{Diagnostic, Severity};
    use cad_kcl_bridge::{
        EvalEngineMode, EvalPath, KclSourceFlavor, bridge_error_diagnostic, diagnostic_error,
        inspect_graph_eval_readiness,
    };
    use cad_kernel_occt::{BBox3, CheckReport, GeometryKernel, SolidShape, StepExportPolicy};
    use cad_observe::tracing;
    use cad_render::drawing_sheet::{
        DrawingStandard, PdfFontMode, PdfRenderOptions, ProjectionStandard,
        render_drawing_bundle_with_options, render_drawing_preview_with_kernel,
        render_gbt_sheet_pdf_with_options,
    };
    use cad_render::{
        CompactScene, DrawingOptions, EditHandle, HoleOffsetHandle, SceneMeshPayload,
        build_scene_mesh, encode_cms2_envelope, render_dxf, try_render_drawing_svg_with_kernel,
    };
    use serde::Serialize;
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;
    use tauri::State;

    struct UnifiedEvalResult {
        output: EvaluationOutput,
        eval_path: EvalPath,
        fallback_reasons: Vec<String>,
    }

    fn empty_error_output(
        part_name: impl Into<String>,
        diagnostics: Vec<Diagnostic>,
        kernel: &dyn GeometryKernel,
        started: Instant,
    ) -> EvaluationOutput {
        let part_name = part_name.into();
        let empty = SolidShape::empty(&part_name);
        let chk = kernel.check_solid(&empty);
        let mesh = build_scene_mesh(&empty, Vec::new());
        EvaluationOutput {
            status_ok: false,
            part_name,
            is_assembly: false,
            diagnostics,
            check_report: CheckReport {
                watertight: false,
                volume_mm3: 0.0,
                surface_area_mm2: 0.0,
                bbox_mm: BBox3::default(),
                face_count: 0,
                edge_count: 0,
                open_edge_count: 0,
                issues: chk.issues,
            },
            solid: empty,
            component_solids: HashMap::new(),
            scene_mesh: mesh,
            compile_time_ms: started.elapsed().as_secs_f64() * 1000.0,
            kernel_backend: kernel.backend_name().to_string(),
        }
    }

    fn evaluate_cached_graph(
        source: &str,
        flavor: KclSourceFlavor,
        graph: &cad_ir::CanonicalGraph,
        resolver: &FsAssetResolver,
        root: &Path,
        workspace: &DesktopWorkspace,
        started: Instant,
    ) -> EvaluationOutput {
        let kernel = workspace.kernel.as_ref();
        // Referenced files can change independently of the graph's Merkle hashes.
        if !graph.external_refs.is_empty()
            || graph
                .nodes
                .values()
                .any(|node| node.kind == cad_ir::NodeKind::ImportAsset)
        {
            return evaluate_graph_source_output(
                source,
                flavor,
                graph,
                resolver,
                Some(root),
                kernel,
                started,
            );
        }
        let mut evaluator = workspace.graph_evaluator();
        evaluator.set_resolver(resolver);
        evaluator.set_external_ref_roots(None, Some(root.to_path_buf()));
        let report = match evaluator.evaluate(graph) {
            Ok(report) => report,
            Err(err) => {
                return empty_error_output(
                    graph.graph_id.clone(),
                    vec![diagnostic_error("E002_SYNTAX_ERROR", err.to_string())],
                    kernel,
                    started,
                );
            }
        };
        let mut output = graph_report_to_evaluation_output(
            graph,
            report,
            kernel,
            started.elapsed().as_secs_f64() * 1000.0,
        );
        if flavor == KclSourceFlavor::DslV02 {
            if !output.is_assembly && !output.scene_mesh.hole_offsets.is_empty() {
                // The source adapter attaches the original DSL return expression span.
                let enriched = evaluate_graph_source_output(
                    source,
                    flavor,
                    graph,
                    resolver,
                    Some(root),
                    kernel,
                    started,
                );
                output.scene_mesh.edit_handles = enriched.scene_mesh.edit_handles;
                output.scene_mesh.hole_offsets = enriched.scene_mesh.hole_offsets;
            } else {
                let mut resolved = graph.clone();
                let _ = resolved.evaluate_formulas();
                output.scene_mesh.edit_handles =
                    extract_source_edit_handles(source.trim_start_matches('\u{feff}'), &resolved);
            }
        }
        output
    }

    const MAX_KCL_SOURCE_BYTES: usize = 1024 * 1024;

    fn validate_kcl_source(source: &str) -> Result<(), String> {
        if source.trim().is_empty() || source.len() > MAX_KCL_SOURCE_BYTES {
            return Err("KCL source must be non-empty and at most 1 MiB".into());
        }
        Ok(())
    }

    fn evaluate_non_empty(
        source: &str,
        workspace: &DesktopWorkspace,
        requested: Option<&str>,
    ) -> Result<UnifiedEvalResult, String> {
        let mode = EvalEngineMode::from_env()?;
        evaluate_non_empty_with_mode(source, workspace, requested, mode)
    }

    fn evaluate_non_empty_with_mode(
        source: &str,
        workspace: &DesktopWorkspace,
        requested: Option<&str>,
        mode: EvalEngineMode,
    ) -> Result<UnifiedEvalResult, String> {
        validate_kcl_source(source)?;
        let root = workspace.root_for(requested)?;
        let resolver = FsAssetResolver::new(root.to_path_buf()).map_err(|err| err.to_string())?;
        let kernel = workspace.kernel.as_ref();
        let started = Instant::now();
        let readiness = inspect_graph_eval_readiness(source);

        if readiness.is_graph_ready()
            && let Some(graph) = readiness.graph.as_ref()
        {
            let output = evaluate_cached_graph(
                source,
                readiness.flavor,
                graph,
                &resolver,
                root,
                workspace,
                started,
            );
            tracing::info!(
                component = "desktop",
                operation = "evaluate_unified",
                eval_path = EvalPath::GraphEvaluator.as_str(),
                eval_engine_mode = mode.as_str(),
                source_flavor = readiness.flavor.as_str(),
                kernel_backend = kernel.backend_name(),
                status_ok = output.status_ok,
                duration_ms = output.compile_time_ms,
                "evaluated via unified GraphEvaluator path"
            );
            return Ok(UnifiedEvalResult {
                output,
                eval_path: EvalPath::GraphEvaluator,
                fallback_reasons: Vec::new(),
            });
        }

        let mut diagnostics = Vec::new();
        if let Some(diag) = readiness.bridge_diagnostic.as_ref() {
            diagnostics.push(diag.clone());
        } else if let Some(err) = readiness.bridge_error.as_ref() {
            diagnostics.push(bridge_error_diagnostic(err));
        } else {
            diagnostics.push(diagnostic_error(
                "E402_GRAPH_EVAL_UNSUPPORTED",
                format!(
                    "GraphEvaluator cannot evaluate unsupported constructs: {}",
                    readiness.fallback_reasons.join("; ")
                ),
            ));
        }
        let part_name = readiness
            .graph
            .as_ref()
            .map(|g| g.graph_id.clone())
            .unwrap_or_else(|| "unknown".to_owned());
        tracing::warn!(
            component = "desktop",
            operation = "evaluate_unified",
            eval_path = EvalPath::GraphEvaluator.as_str(),
            eval_engine_mode = mode.as_str(),
            source_flavor = readiness.flavor.as_str(),
            fallback_reason_count = readiness.fallback_reasons.len(),
            fallback_reasons = %readiness.fallback_reasons.join("; "),
            "graph evaluation rejected unsupported or invalid source"
        );
        Ok(UnifiedEvalResult {
            output: empty_error_output(part_name, diagnostics, kernel, started),
            eval_path: EvalPath::GraphEvaluator,
            fallback_reasons: readiness.fallback_reasons,
        })
    }

    fn select_component(
        unified: &mut UnifiedEvalResult,
        component_id: Option<&str>,
        kernel: &dyn GeometryKernel,
    ) {
        let eval = &mut unified.output;
        let Some(id) = component_id.filter(|_| eval.status_ok) else {
            return;
        };
        if let Some(solid) = eval.component_solids.remove(id) {
            let mut annotations = std::mem::take(&mut eval.scene_mesh.pmi_annotations);
            annotations.retain(|annotation| annotation.anchor.component_id.as_deref() == Some(id));
            if let Some(component) = eval
                .scene_mesh
                .components
                .iter()
                .find(|c| c.component_id == id)
            {
                // The assembly mesh stores world-space anchors. The selected solid is local.
                let local_from_world = component_world_to_local(component);
                for annotation in &mut annotations {
                    transform_pmi_anchor(&mut annotation.anchor, local_from_world);
                }
            }
            eval.part_name = solid.part_name.clone();
            eval.check_report = kernel.check_solid(&solid);
            eval.scene_mesh = build_scene_mesh_with_pmi(&solid, Vec::new(), annotations);
            eval.solid = solid;
            eval.is_assembly = false;
            if eval.check_report.watertight {
                return;
            }
            eval.diagnostics.push(diagnostic_error(
                "E410_NOT_WATERTIGHT",
                format!("Component `{id}` is not watertight"),
            ));
        } else {
            eval.diagnostics.push(diagnostic_error(
                "E402_GRAPH_EVAL_UNSUPPORTED",
                if eval.is_assembly {
                    format!("Unknown assembly component `{id}`")
                } else {
                    "Selecting a component requires an assembly target".to_owned()
                },
            ));
            eval.solid = SolidShape::empty(&eval.part_name);
            eval.scene_mesh = build_scene_mesh(&eval.solid, Vec::new());
            eval.check_report = kernel.check_solid(&eval.solid);
        }
        eval.status_ok = false;
    }

    fn evaluate_require_ok(
        request: &ExportRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<EvaluationOutput, String> {
        let file_name = &request.file_name;
        let mut unified = evaluate_non_empty(
            &request.source,
            workspace,
            request.workspace_root.as_deref(),
        )?;
        select_component(
            &mut unified,
            request.component_id.as_deref(),
            workspace.kernel.as_ref(),
        );
        let eval_out = unified.output;
        if !eval_out.status_ok {
            let errors: Vec<String> = eval_out
                .diagnostics
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .map(|d| format!("[{}] {}", d.code, d.message))
                .collect();
            let detail = if errors.is_empty() {
                "evaluation failed geometry/watertight gate".to_string()
            } else {
                errors.join("; ")
            };
            return Err(format!("Cannot export `{file_name}`: {detail}"));
        }
        Ok(eval_out)
    }

    fn build_diagnostics_json(file_name: &str, unified: &UnifiedEvalResult) -> serde_json::Value {
        let eval_out = &unified.output;
        let status = if eval_out.status_ok { "ok" } else { "error" };
        let kind = if eval_out.is_assembly {
            "assembly"
        } else {
            "part"
        };
        let chk = &eval_out.check_report;
        let mut metrics = serde_json::json!({
            "watertight": chk.watertight,
            "open_edge_count": chk.open_edge_count,
            "volume_mm3": chk.volume_mm3,
            "surface_area_mm2": chk.surface_area_mm2,
            "bbox_mm": {
                "min": chk.bbox_mm.min,
                "max": chk.bbox_mm.max,
            },
            "face_count": chk.face_count,
            "edge_count": chk.edge_count,
            "compile_time_ms": eval_out.compile_time_ms,
            "kernel_backend": eval_out.kernel_backend,
            "kernel_authoritative": is_authoritative_kernel_backend(&eval_out.kernel_backend),
            "eval_path": unified.eval_path.as_str(),
        });
        if let Some(obj) = metrics.as_object_mut() {
            if !is_authoritative_kernel_backend(&eval_out.kernel_backend) {
                let reason = if !unified.fallback_reasons.is_empty() {
                    unified.fallback_reasons.join("; ")
                } else if !cfg!(feature = "occt-ffi") {
                    "此构建未启用 occt-ffi，当前为解析预览内核。".to_string()
                } else {
                    "当前内核不是权威 OCCT B-Rep。".to_string()
                };
                obj.insert("kernel_fallback_reason".into(), serde_json::json!(reason));
            }
            if !unified.fallback_reasons.is_empty() {
                obj.insert(
                    "fallback_reasons".into(),
                    serde_json::json!(unified.fallback_reasons),
                );
            }
        }
        serde_json::json!({
            "status": status,
            "file": file_name,
            "part_name": eval_out.part_name,
            "kind": kind,
            "diagnostics": eval_out.diagnostics,
            "components": eval_out.solid.components,
            "compile_time_ms": eval_out.compile_time_ms,
            "metrics": metrics,
        })
    }

    fn resolve_export_path(workspace_root: &Path, out_path: &str) -> Result<PathBuf, String> {
        let trimmed = out_path.trim();
        if trimmed.is_empty() {
            return Err("Export path must not be empty".to_string());
        }
        if trimmed.contains('\0') {
            return Err("Export path must not contain NUL bytes".to_string());
        }
        cad_runtime::resolve_in_workspace(workspace_root, Path::new(trimmed))
            .map_err(|err| err.to_string())
    }

    const MAX_CANCELLED_EXPORT_IDS: usize = 512;

    // Desktop export commands run inside `invoke`, which has no AbortSignal.
    // The webview cancels a trace id or calls `cancel_active_exports` at a
    // model commit boundary. This gate is the publication boundary for STEP,
    // DXF, drawing SVG/PDF, and 3MF. Each invocation receives a monotonic token
    // and snapshots the current mutation epoch; superseding exports targeting the
    // same normalized output path or backend document mutations invalidate prior
    // active tokens before any disk write occurs.
    struct ActiveExport {
        workspace_key: String,
        trace_id: Option<String>,
        cancelled: Arc<AtomicBool>,
    }

    struct ExportPublication {
        next_token: u64,
        global_epoch: u64,
        workspace_epochs: HashMap<String, u64>,
        cancelled: HashSet<String>,
        active: HashMap<u64, ActiveExport>,
        latest_by_path: HashMap<String, u64>,
        writers: HashMap<String, String>, // Only newly created files are eligible for discard.
    }

    fn publication_gate() -> &'static Mutex<ExportPublication> {
        static GATE: OnceLock<Mutex<ExportPublication>> = OnceLock::new();
        GATE.get_or_init(|| {
            Mutex::new(ExportPublication {
                next_token: 0,
                global_epoch: 0,
                workspace_epochs: HashMap::new(),
                cancelled: HashSet::new(),
                active: HashMap::new(),
                latest_by_path: HashMap::new(),
                writers: HashMap::new(),
            })
        })
    }

    fn lock_publication_gate() -> std::sync::MutexGuard<'static, ExportPublication> {
        publication_gate()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn export_trace_id(trace_id: Option<&str>) -> Option<&str> {
        match trace_id.map(str::trim) {
            Some(id) if !id.is_empty() => Some(id),
            _ => None,
        }
    }

    fn export_path_key(path: &Path) -> String {
        #[cfg(windows)]
        {
            crate::live_attach::normalize_windows_like_path(path)
        }
        #[cfg(not(windows))]
        {
            crate::private_fs::strip_verbatim_prefix(path)
                .to_string_lossy()
                .into_owned()
        }
    }

    fn resolved_export_path_key(
        workspace_root: &Path,
        out_path: &str,
    ) -> Result<Option<String>, String> {
        let trimmed = out_path.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let resolved = resolve_export_path(workspace_root, trimmed)?;
        Ok(Some(export_path_key(&resolved)))
    }

    struct ExportGuard {
        token_id: u64,
        workspace_key: String,
        trace_id: Option<String>,
        out_path_key: Option<String>,
        start_global_epoch: u64,
        start_workspace_epoch: u64,
        cancelled: Arc<AtomicBool>,
    }

    impl ExportGuard {
        fn begin(
            workspace_root: &Path,
            trace_id: Option<&str>,
            out_path_key: Option<String>,
        ) -> Result<Self, String> {
            let workspace_key = export_path_key(workspace_root);
            let mut gate = lock_publication_gate();
            let trace = export_trace_id(trace_id).map(str::to_owned);
            if let Some(id) = trace.as_deref()
                && gate.cancelled.remove(id)
            {
                return Err(EXPORT_CLIENT_ABORTED.to_string());
            }
            gate.next_token = gate.next_token.wrapping_add(1).max(1);
            let token_id = gate.next_token;
            let start_global_epoch = gate.global_epoch;
            let start_workspace_epoch = *gate.workspace_epochs.get(&workspace_key).unwrap_or(&0);
            let cancelled = Arc::new(AtomicBool::new(false));
            if let Some(ref key) = out_path_key {
                if let Some(&prior_id) = gate.latest_by_path.get(key)
                    && let Some(prior) = gate.active.get(&prior_id)
                {
                    prior.cancelled.store(true, Ordering::SeqCst);
                }
                gate.latest_by_path.insert(key.clone(), token_id);
            }
            gate.active.insert(
                token_id,
                ActiveExport {
                    workspace_key: workspace_key.clone(),
                    trace_id: trace.clone(),
                    cancelled: Arc::clone(&cancelled),
                },
            );
            Ok(Self {
                token_id,
                workspace_key,
                trace_id: trace,
                out_path_key,
                start_global_epoch,
                start_workspace_epoch,
                cancelled,
            })
        }

        fn ensure_active(&self) -> Result<(), String> {
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(EXPORT_CLIENT_ABORTED.to_string());
            }
            let mut gate = lock_publication_gate();
            if self.is_aborted_under_gate(&mut gate, false) {
                return Err(EXPORT_CLIENT_ABORTED.to_string());
            }
            Ok(())
        }

        fn is_aborted_under_gate(
            &self,
            gate: &mut ExportPublication,
            consume_trace_cancel: bool,
        ) -> bool {
            let current_ws_epoch = *gate.workspace_epochs.get(&self.workspace_key).unwrap_or(&0);
            if self.cancelled.load(Ordering::SeqCst)
                || gate.global_epoch != self.start_global_epoch
                || current_ws_epoch != self.start_workspace_epoch
            {
                if consume_trace_cancel && let Some(id) = self.trace_id.as_deref() {
                    gate.cancelled.remove(id);
                }
                return true;
            }
            if let Some(ref key) = self.out_path_key
                && gate.latest_by_path.get(key) != Some(&self.token_id)
            {
                if consume_trace_cancel && let Some(id) = self.trace_id.as_deref() {
                    gate.cancelled.remove(id);
                }
                return true;
            }
            if let Some(id) = self.trace_id.as_deref() {
                let cancelled = if consume_trace_cancel {
                    gate.cancelled.remove(id)
                } else {
                    gate.cancelled.contains(id)
                };
                if cancelled {
                    return true;
                }
            }
            false
        }
    }

    impl Drop for ExportGuard {
        fn drop(&mut self) {
            let mut gate = lock_publication_gate();
            gate.active.remove(&self.token_id);
            if let Some(ref key) = self.out_path_key
                && gate.latest_by_path.get(key) == Some(&self.token_id)
            {
                gate.latest_by_path.remove(key);
            }
        }
    }

    // Publication hooks: run once, after export bytes exist and before they are written.
    // Each format has its own slot so a STEP hook cannot fire inside DXF or SVG.
    macro_rules! publication_hook {
        ($slot:ident, $arm:ident, $clear:ident, $fire:ident) => {
            thread_local! {
                static $slot: std::cell::RefCell<Option<Box<dyn Fn()>>> =
                    const { std::cell::RefCell::new(None) };
            }

            #[allow(dead_code)]
            pub(super) fn $arm(callback: impl Fn() + 'static) {
                $slot.with(|slot| *slot.borrow_mut() = Some(Box::new(callback)));
            }

            #[allow(dead_code)]
            pub(super) fn $clear() {
                $slot.with(|slot| *slot.borrow_mut() = None);
            }

            fn $fire() {
                if let Some(callback) = $slot.with(|slot| slot.borrow_mut().take()) {
                    callback();
                }
            }
        };
    }

    publication_hook!(
        STEP_EXPORT_BEFORE_COMMIT,
        arm_step_export_before_commit,
        clear_step_export_before_commit,
        before_step_commit
    );
    publication_hook!(
        DXF_EXPORT_BEFORE_COMMIT,
        arm_dxf_export_before_commit,
        clear_dxf_export_before_commit,
        before_dxf_commit
    );
    publication_hook!(
        DRAWING_SVG_EXPORT_BEFORE_COMMIT,
        arm_drawing_svg_export_before_commit,
        clear_drawing_svg_export_before_commit,
        before_drawing_svg_commit
    );
    publication_hook!(
        DRAWING_PDF_EXPORT_BEFORE_COMMIT,
        arm_drawing_pdf_export_before_commit,
        clear_drawing_pdf_export_before_commit,
        before_drawing_pdf_commit
    );
    publication_hook!(
        THREEMF_EXPORT_BEFORE_COMMIT,
        arm_3mf_export_before_commit,
        clear_3mf_export_before_commit,
        before_3mf_commit
    );
    publication_hook!(
        EXCHANGE_EXPORT_BEFORE_COMMIT,
        arm_exchange_export_before_commit,
        clear_exchange_export_before_commit,
        before_exchange_commit
    );

    fn cancel_publication(trace_id: &str) {
        let Some(id) = export_trace_id(Some(trace_id)) else {
            return;
        };
        let mut gate = lock_publication_gate();
        if gate.cancelled.len() >= MAX_CANCELLED_EXPORT_IDS && !gate.cancelled.contains(id) {
            gate.cancelled.clear();
        }
        gate.cancelled.insert(id.to_string());
        for export in gate.active.values() {
            if export.trace_id.as_deref() == Some(id) {
                export.cancelled.store(true, Ordering::SeqCst);
            }
        }
    }

    pub(crate) fn cancel_workspace_exports(workspace_root: &Path) {
        let workspace_key = export_path_key(workspace_root);
        let mut gate = lock_publication_gate();
        let epoch = gate.workspace_epochs.entry(workspace_key.clone()).or_insert(0);
        *epoch = epoch.wrapping_add(1);
        for export in gate.active.values() {
            if export.workspace_key == workspace_key {
                export.cancelled.store(true, Ordering::SeqCst);
            }
        }
    }

    pub(crate) fn cancel_all_active_exports() {
        let mut gate = lock_publication_gate();
        gate.global_epoch = gate.global_epoch.wrapping_add(1);
        for export in gate.active.values() {
            export.cancelled.store(true, Ordering::SeqCst);
        }
    }

    #[tauri::command]
    pub async fn cancel_active_exports(
        request: Option<CancelActiveExportsRequest>,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<(), String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(trace_id) = request
                .as_ref()
                .and_then(|req| req.trace_id.as_deref())
                .and_then(|id| export_trace_id(Some(id)))
            {
                cancel_publication(trace_id);
            } else if let Ok(root) = workspace.root_for(None) {
                cancel_workspace_exports(root);
            } else {
                cancel_all_active_exports();
            }
        })
        .await
        .map_err(|err| err.to_string())
    }

    #[allow(dead_code)]
    fn commit_publication(
        workspace_root: &Path,
        trace_id: Option<&str>,
        out_path: &str,
        content: &str,
    ) -> Result<u64, String> {
        commit_publication_guarded(workspace_root, None, trace_id, out_path, content)
    }

    fn commit_publication_guarded(
        workspace_root: &Path,
        guard: Option<&ExportGuard>,
        trace_id: Option<&str>,
        out_path: &str,
        content: &str,
    ) -> Result<u64, String> {
        publish_output(
            workspace_root,
            guard,
            trace_id,
            out_path,
            content.as_bytes(),
        )
    }

    #[allow(dead_code)]
    fn commit_publication_bytes(
        workspace_root: &Path,
        trace_id: Option<&str>,
        out_path: &str,
        content: &[u8],
    ) -> Result<u64, String> {
        commit_publication_bytes_guarded(workspace_root, None, trace_id, out_path, content)
    }

    fn commit_publication_bytes_guarded(
        workspace_root: &Path,
        guard: Option<&ExportGuard>,
        trace_id: Option<&str>,
        out_path: &str,
        content: &[u8],
    ) -> Result<u64, String> {
        if out_path.trim().is_empty() {
            return Err("Binary export requires out_path".to_owned());
        }
        publish_output(workspace_root, guard, trace_id, out_path, content)
    }

    fn publish_output(
        workspace_root: &Path,
        guard: Option<&ExportGuard>,
        trace_id: Option<&str>,
        out_path: &str,
        content: &[u8],
    ) -> Result<u64, String> {
        let mut gate = lock_publication_gate();
        if let Some(guard) = guard
            && guard.is_aborted_under_gate(&mut gate, true)
        {
            return Err(EXPORT_CLIENT_ABORTED.to_string());
        }
        let trace_id = export_trace_id(trace_id);
        if trace_id.is_some_and(|id| gate.cancelled.remove(id)) {
            return Err(EXPORT_CLIENT_ABORTED.to_string());
        }
        let trimmed = out_path.trim();
        let bytes = content.len() as u64;
        if trimmed.is_empty() {
            return Ok(bytes);
        }
        let path = resolve_export_path(workspace_root, trimmed)?;
        let key = export_path_key(&path);
        if guard.is_none()
            && let Some(prior_id) = gate.latest_by_path.remove(&key)
            && let Some(prior) = gate.active.get(&prior_id)
        {
            prior.cancelled.store(true, Ordering::SeqCst);
        }
        let created = publish_export_file(&path, content)
            .map_err(|err| format!("Failed to write export file `{trimmed}`: {err}"))?;
        if let Some(id) = trace_id.filter(|_| created) {
            gate.writers.insert(key, id.to_owned());
        } else {
            gate.writers.remove(&key);
        }
        Ok(bytes)
    }

    // Only a no-replace publication can prove that it created the target.
    fn publish_export_file(path: &Path, content: &[u8]) -> std::io::Result<bool> {
        use std::io::{ErrorKind, Write};
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
        match fs::symlink_metadata(path) {
            Ok(_) => {
                cad_runtime::write_file_atomic(path, content)?;
                return Ok(false);
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let (stage, mut file) = loop {
            let sequence = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let stage =
                path.with_file_name(format!(".aicad-export-{}-{sequence}", std::process::id()));
            match fs::File::create_new(&stage) {
                Ok(file) => break (stage, file),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        };
        let staged = file.write_all(content).and_then(|()| file.sync_all());
        drop(file);
        let linked = staged.map(|()| fs::hard_link(&stage, path));
        let _ = fs::remove_file(&stage);
        if linked?.is_ok() {
            return Ok(true);
        }
        // A competing creator or a filesystem without hard links needs the
        // normal replacement path. Its output is ineligible for late discard.
        cad_runtime::write_file_atomic(path, content)?;
        Ok(false)
    }

    fn discard_publication(
        workspace_root: &Path,
        trace_id: &str,
        out_path: &str,
    ) -> Result<bool, String> {
        let Some(id) = export_trace_id(Some(trace_id)) else {
            return Ok(false);
        };
        let trimmed = out_path.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let resolved = resolve_export_path(workspace_root, trimmed)?;
        let key = export_path_key(&resolved);
        let mut gate = lock_publication_gate();
        gate.cancelled.remove(id);
        if gate.writers.get(&key).map(String::as_str) != Some(id) {
            return Ok(false);
        }
        match fs::remove_file(&resolved) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!("Failed to discard export file `{trimmed}`: {err}"));
            }
        }
        gate.writers.remove(&key);
        Ok(true)
    }

    pub(super) fn cancel_export_step_ap242_in(trace_id: &str) {
        cancel_publication(trace_id);
    }

    #[allow(dead_code)]
    pub(super) fn commit_step_export(
        workspace_root: &Path,
        trace_id: Option<&str>,
        out_path: &str,
        content: &str,
    ) -> Result<u64, String> {
        commit_publication(workspace_root, trace_id, out_path, content)
    }

    pub(super) fn discard_export_step_ap242_in(
        workspace: &DesktopWorkspace,
        trace_id: &str,
        out_path: &str,
    ) -> Result<bool, String> {
        discard_publication(workspace.root_for(None)?, trace_id, out_path)
    }

    pub(super) fn cancel_export_dxf_drawing_in(trace_id: &str) {
        cancel_publication(trace_id);
    }

    #[allow(dead_code)]
    pub(super) fn commit_dxf_export(
        workspace_root: &Path,
        trace_id: Option<&str>,
        out_path: &str,
        content: &str,
    ) -> Result<u64, String> {
        commit_publication(workspace_root, trace_id, out_path, content)
    }

    pub(super) fn discard_export_dxf_drawing_in(
        workspace: &DesktopWorkspace,
        trace_id: &str,
        out_path: &str,
    ) -> Result<bool, String> {
        discard_publication(workspace.root_for(None)?, trace_id, out_path)
    }

    pub(super) fn cancel_export_drawing_svg_in(trace_id: &str) {
        cancel_publication(trace_id);
    }

    #[allow(dead_code)]
    pub(super) fn commit_drawing_svg_export(
        workspace_root: &Path,
        trace_id: Option<&str>,
        out_path: &str,
        content: &str,
    ) -> Result<u64, String> {
        commit_publication(workspace_root, trace_id, out_path, content)
    }

    pub(super) fn discard_export_drawing_svg_in(
        workspace: &DesktopWorkspace,
        trace_id: &str,
        out_path: &str,
    ) -> Result<bool, String> {
        discard_publication(workspace.root_for(None)?, trace_id, out_path)
    }

    #[tauri::command]
    pub async fn list_workspace_assets(
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<Vec<serde_json::Value>, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || list_workspace_assets_in(&workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    pub(super) fn list_workspace_assets_in(
        workspace: &DesktopWorkspace,
    ) -> Result<Vec<serde_json::Value>, String> {
        let dir = workspace_asset_directory(workspace)?;
        let mut assets = Vec::new();
        for entry in fs::read_dir(dir)
            .map_err(|_| "Could not list workspace assets")?
            .flatten()
        {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Some((_, ext)) = super::validate_safe_asset_name(&name, false) else {
                continue;
            };
            let max_bytes = asset_limit(&ext.to_ascii_lowercase());
            let Ok(info) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if info.is_file()
                && !info.file_type().is_symlink()
                && (1..=max_bytes).contains(&info.len())
            {
                assets.push((name, info.len()));
            }
            if assets.len() == 256 {
                break;
            }
        }
        assets.sort_unstable();
        Ok(assets
            .into_iter()
            .map(|(name, size)| describe_asset(&name, size))
            .collect())
    }

    #[tauri::command]
    pub async fn upload_workspace_asset(
        request: tauri::ipc::Request<'_>,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<serde_json::Value, String> {
        let raw_name = request
            .headers()
            .get("x-asset-name")
            .and_then(|v| v.to_str().ok())
            .ok_or(
                "Use a valid filename without path/reserved characters and a STEP, BREP, IGES, STL, 3MF, OBJ, glTF or GLB extension",
            )?;
        let decoded_name = if request
            .headers()
            .get("x-asset-name-encoding")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|enc| enc.eq_ignore_ascii_case("uri"))
        {
            super::decode_uri_component_strict(raw_name)
                .ok_or("Invalid percent-encoded asset filename")?
        } else {
            raw_name.to_owned()
        };
        let name = normalized_asset_name(&decoded_name).ok_or(
            "Use a valid filename without path/reserved characters and a STEP, BREP, IGES, STL, 3MF, OBJ, glTF or GLB extension",
        )?;
        let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
            return Err("Expected raw asset bytes".into());
        };
        if bytes.is_empty() || bytes.len() > MAX_ASSET_BYTES {
            return Err("Asset must be non-empty and at most 32 MiB".into());
        }
        let bytes = bytes.to_vec();
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            use std::{
                io::Write,
                sync::atomic::{AtomicU64, Ordering},
            };
            static NEXT_UPLOAD: AtomicU64 = AtomicU64::new(0);
            let dir = workspace_asset_directory(&workspace)?;
            let stage = dir.join(format!(
                ".upload-{}-{}",
                std::process::id(),
                NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed)
            ));
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&stage)
                .map_err(|_| "Could not stage the workspace asset")?;
            let write_result = out.write_all(&bytes);
            drop(out);
            let result = write_result.and_then(|()| fs::hard_link(&stage, dir.join(&name)));
            let _ = fs::remove_file(&stage);
            match result {
                Ok(()) => Ok(describe_asset(&name, bytes.len() as u64)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    Err("An asset with this name already exists".into())
                }
                Err(_) => Err("Could not save the workspace asset".into()),
            }
        })
        .await
        .map_err(|err| err.to_string())?
    }

    #[tauri::command]
    pub async fn verify_kcl_document(
        request: VerifyKclRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<serde_json::Value, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || verify_kcl_document_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    pub(super) fn verify_kcl_document_in(
        request: VerifyKclRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<serde_json::Value, String> {
        crate::observe::traced("verify_kcl_document", request.trace_id.as_deref(), |_| {
            validate_kcl_source(&request.source)?;
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            crate::live_attach::verify_kcl_source(root, &request.source, workspace)
        })
    }

    #[tauri::command]
    pub async fn analyze_kcl_lsp(
        request: AnalyzeKclLspRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<serde_json::Value, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || analyze_kcl_lsp_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    pub(super) fn analyze_kcl_lsp_in(
        request: AnalyzeKclLspRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<serde_json::Value, String> {
        crate::observe::traced("analyze_kcl_lsp", request.trace_id.as_deref(), |_| {
            workspace.root_for(request.workspace_root.as_deref())?;
            if request.source.len() > MAX_KCL_SOURCE_BYTES {
                return Err("KCL source must be at most 1 MiB".into());
            }
            let (line, col) = (request.line.unwrap_or(1), request.col.unwrap_or(1));
            if line == 0 || col == 0 {
                return Err("LSP line and col must be positive 1-based integers".into());
            }
            let locale = validate_locale_tag(request.locale.as_deref())?;
            let file = request.file_name.as_deref().unwrap_or("query.kcl");
            let mut server =
                cad_lsp::LspServerState::new().with_locale(locale.as_deref().unwrap_or("en"));
            server.open_or_update(file, &request.source);
            let result = server
                .query(
                    file,
                    Some(cad_lsp::LspPosition {
                        line: line - 1,
                        character: col - 1,
                    }),
                )
                .ok_or("KCL document was not available to the language server")?;
            let status = if result.diagnostics.iter().any(|d| d.severity == 1) {
                "error"
            } else {
                "ok"
            };
            #[derive(Serialize)]
            struct LspResponse<'a> {
                status: &'static str,
                file: &'a str,
                backend: &'static str,
                #[serde(flatten)]
                result: cad_lsp::QueryResult,
            }
            serde_json::to_value(LspResponse {
                status,
                file,
                backend: "cad-lsp",
                result,
            })
            .map_err(|err| err.to_string())
        })
    }

    fn workspace_file<'a>(
        workspace: &'a DesktopWorkspace,
        requested: Option<&str>,
        relative: &str,
    ) -> Result<(&'a Path, PathBuf, String, u64), String> {
        let relative = relative.trim();
        let path = Path::new(relative);
        if relative.is_empty()
            || path.is_absolute()
            || relative.starts_with(['/', '\\'])
            || relative.contains(':')
            || relative.chars().any(char::is_control)
        {
            return Err("Asset handle path must be relative to the workspace root".into());
        }
        let root = workspace.root_for(requested)?;
        let path = cad_runtime::resolve_in_workspace(root, path)
            .map_err(|_| "Asset path is not inside the workspace")?;
        let info = fs::symlink_metadata(&path).map_err(|_| "Cannot access workspace asset")?;
        if !info.is_file()
            || crate::private_fs::is_symlink_or_reparse_point(&info)
            || info.len() == 0
        {
            return Err("Workspace asset must be a non-empty regular file".into());
        }
        let rel_posix = path
            .strip_prefix(root)
            .map_err(|_| "Asset path escaped the workspace")?
            .iter()
            .map(|part| part.to_str().ok_or("Asset path is not valid UTF-8"))
            .collect::<Result<Vec<_>, _>>()?
            .join("/");
        Ok((root, path, rel_posix, info.len()))
    }

    fn asset_limit(ext: &str) -> u64 {
        match ext {
            "step" | "stp" | "brep" | "iges" | "igs" | "cadpack" => {
                cad_evaluator::MAX_EXACT_ASSET_BYTES
            }
            "kcl" => MAX_KCL_SOURCE_BYTES as u64,
            _ => cad_evaluator::MAX_ASSET_BYTES,
        }
    }

    #[tauri::command]
    pub async fn inspect_workspace_asset(
        request: InspectWorkspaceAssetRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<serde_json::Value, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            inspect_workspace_asset_in(request, &workspace)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn inspect_workspace_asset_in(
        request: InspectWorkspaceAssetRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<serde_json::Value, String> {
        crate::observe::traced(
            "inspect_workspace_asset",
            request.trace_id.as_deref(),
            |_| {
                let (root, path, relative, size) =
                    workspace_file(workspace, request.workspace_root.as_deref(), &request.path)?;
                let extension = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if size > asset_limit(&extension) {
                    return Err("Workspace asset exceeds the size limit".into());
                }
                let source_unit = request
                    .source_unit
                    .as_deref()
                    .map(|unit| {
                        unit.parse::<LengthUnit>()
                            .ok()
                            .filter(|parsed| parsed.symbol() == unit)
                            .ok_or("Unsupported source unit")
                    })
                    .transpose()?;
                if request
                    .sewing_tol
                    .is_some_and(|tol| !tol.is_finite() || tol <= 0.0)
                {
                    return Err("sewingTol must be a finite positive number".into());
                }
                let detailed = request.detailed.unwrap_or(false);
                if extension == "cadpack" {
                    let file =
                        fs::File::open(&path).map_err(|_| "Cannot open workspace CADPack")?;
                    let reader =
                        cad_cadpack::CadpackReader::new(file).map_err(|err| err.to_string())?;
                    let directory = reader.directory();
                    let chunks: Vec<_> = directory
                        .iter()
                        .take(256)
                        .map(|entry| {
                            serde_json::json!({
                                "id": entry.chunk_id, "kind": entry.kind as u32,
                                "offset": entry.offset, "length": entry.length,
                            })
                        })
                        .collect();
                    return Ok(serde_json::json!({
                        "status": "ok", "file": relative, "format": "CADPACK",
                        "size_bytes": reader.total_size(),
                        "chunk_count": directory.len(), "chunks": chunks,
                        "chunks_truncated": directory.len() > chunks.len(),
                    }));
                }
                if extension == "kcl" {
                    use std::io::Read;
                    let file = fs::File::open(&path).map_err(|_| "Cannot open workspace KCL")?;
                    let mut source = String::new();
                    file.take(MAX_KCL_SOURCE_BYTES as u64 + 1)
                        .read_to_string(&mut source)
                        .map_err(|_| "Cannot read workspace KCL")?;
                    let eval =
                        evaluate_non_empty(&source, workspace, request.workspace_root.as_deref())?
                            .output;
                    return Ok(inspection_report(
                        (
                            &relative,
                            "KCL",
                            &cad_runtime::sha256_hex(source.as_bytes()),
                            "mm",
                        ),
                        &eval.solid,
                        &eval.check_report,
                        &eval.diagnostics,
                        detailed,
                    ));
                }
                let resolver = FsAssetResolver::new(root.to_path_buf())
                    .map_err(|_| "Cannot open workspace asset directory")?;
                let heal = request.heal.unwrap_or(false);
                let options = ImportOptions {
                    source_unit,
                    heal,
                    sewing_tol_mm: request.sewing_tol.filter(|_| heal),
                    deflection_mm: if size > 256 * 1024 * 1024 {
                        1.0
                    } else if size > 64 * 1024 * 1024 {
                        0.5
                    } else {
                        0.05
                    },
                    allow_open_shell: true,
                    ..Default::default()
                };
                let imported = evaluate_import_with_kernel(
                    &resolver,
                    &relative,
                    &options,
                    Default::default(),
                    workspace.kernel.as_ref(),
                )
                .map_err(|diag| {
                    format!(
                        "[{}] {}",
                        diag.code,
                        cad_observe::sanitize_message(&diag.message)
                    )
                })?;
                let unit =
                    source_unit.map_or(imported.unit_detected.as_str(), |unit| unit.symbol());
                Ok(inspection_report(
                    (&relative, imported.format.as_str(), &imported.sha256, unit),
                    &imported.solid,
                    &imported.check_report,
                    &imported.diagnostics,
                    detailed,
                ))
            },
        )
    }

    fn inspection_report(
        (file, format, sha256, unit): (&str, &str, &str, &str),
        solid: &SolidShape,
        check: &CheckReport,
        diagnostics: &[Diagnostic],
        detailed: bool,
    ) -> serde_json::Value {
        use cad_kernel_occt::SurfaceType;
        let datum_planes: Vec<_> = solid
            .faces
            .iter()
            .filter(|face| face.surface_type == SurfaceType::Plane)
            .map(|face| {
                serde_json::json!({
                    "id": face.face_id, "normal": face.normal_hint,
                    "origin_mm": face.center_hint, "area_mm2": face.area_mm2,
                })
            })
            .collect();
        let components: Vec<_> = solid
            .components
            .iter()
            .map(|c| {
                serde_json::json!({
                    "component_id": c.component_id, "part_name": c.part_name, "bbox_mm": c.bbox_mm,
                })
            })
            .collect();
        let exact_open_shell = matches!(format, "STEP" | "BREP" | "IGES") && !check.watertight;
        let mut report = serde_json::json!({
            "status": if exact_open_shell || diagnostics.iter().any(|d| d.severity == Severity::Error) { "error" } else { "ok" },
            "file": file, "format": format, "sha256": sha256, "unit_detected": unit,
            "watertight": check.watertight, "bbox_mm": check.bbox_mm, "volume_mm3": check.volume_mm3.max(0.0),
            "components": components, "datum_planes": datum_planes, "diagnostics": diagnostics,
        });
        if detailed {
            let mut types = [0_usize; 7];
            for face in &solid.faces {
                types[match face.surface_type {
                    SurfaceType::Plane => 0,
                    SurfaceType::Cylinder => 1,
                    SurfaceType::Cone => 2,
                    SurfaceType::Sphere => 3,
                    SurfaceType::Torus => 4,
                    SurfaceType::Bspline => 5,
                    SurfaceType::Mesh => 6,
                }] += 1;
            }
            report["face_summary"] = serde_json::json!({
                "total": solid.faces.len(), "plane": types[0], "cylinder": types[1],
                "cone": types[2], "sphere": types[3], "torus": types[4], "bspline": types[5], "other": types[6],
            });
            if let Ok(solids) = cad_kernel_occt::inspect_native_solids(solid) {
                use cad_kernel_occt::NativeSolidKind::*;
                report["solid_summary"] = serde_json::json!({
                    "total_bodies": solids.len(),
                    "closed_solids": solids.iter().filter(|s| s.kind == ClosedSolid).count(),
                    "watertight_solids": solids.iter().filter(|s| s.kind == ClosedSolid && s.watertight).count(),
                    "open_shells": solids.iter().filter(|s| s.kind == OpenShell).count(),
                    "free_face_groups": solids.iter().filter(|s| s.kind == FreeFaceGroup).count(),
                    "total_free_edges": solids.iter().map(|s| s.free_edge_count).sum::<usize>(),
                    "total_non_manifold_edges": solids.iter().map(|s| s.non_manifold_edge_count).sum::<usize>(),
                });
                report["solids"] = serde_json::json!(solids);
            }
        }
        report
    }

    #[tauri::command]
    pub async fn register_workspace_asset_handle(
        request: RegisterWorkspaceAssetHandleRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<serde_json::Value, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            register_workspace_asset_handle_in(request, &workspace)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn register_workspace_asset_handle_in(
        request: RegisterWorkspaceAssetHandleRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<serde_json::Value, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced(
            "register_workspace_asset_handle",
            trace_id.as_deref(),
            |_| {
                let (_, resolved, rel_posix, size) = workspace_file(
                    workspace,
                    request.workspace_root.as_deref(),
                    &request.relative_path,
                )?;
                let file_name = resolved
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(normalized_handle_asset_name)
                .ok_or("Unsupported asset handle extension; expected STEP, BREP, IGES, STL, 3MF, OBJ, glTF/GLB, or CADPack")?;
                let ext = file_name.rsplit_once('.').map_or("", |(_, ext)| ext);
                if size > asset_limit(ext) {
                    return Err("Workspace asset exceeds the size limit".into());
                }
                let (size_bytes, sha256) = cad_runtime::sha256_file_streaming(&resolved)
                    .map_err(|err| format!("Cannot hash workspace asset `{rel_posix}`: {err}"))?;
                Ok(describe_asset_at_path(
                    &file_name,
                    &rel_posix,
                    size_bytes,
                    Some(&sha256),
                ))
            },
        )
    }

    #[tauri::command]
    pub fn get_engine_status() -> EngineStatus {
        engine_status_from_runtime()
    }

    #[tauri::command]
    pub async fn compile_kcl(
        request: CompileKclRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<serde_json::Value, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || compile_kcl_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    pub(super) fn compile_kcl_in(
        request: CompileKclRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<serde_json::Value, String> {
        let mode = EvalEngineMode::from_env()?;
        compile_kcl_with_mode(request, workspace, mode)
    }

    pub(super) fn compile_kcl_with_mode(
        request: CompileKclRequest,
        workspace: &DesktopWorkspace,
        mode: EvalEngineMode,
    ) -> Result<serde_json::Value, String> {
        crate::observe::traced("compile_kcl", request.trace_id.as_deref(), |trace_id| {
            let mut eval_out = evaluate_non_empty_with_mode(
                &request.source,
                workspace,
                request.workspace_root.as_deref(),
                mode,
            )?;
            select_component(
                &mut eval_out,
                request.component_id.as_deref(),
                workspace.kernel.as_ref(),
            );
            let mut value = build_diagnostics_json(&request.file_name, &eval_out);
            if let Some(object) = value.as_object_mut() {
                object.insert("trace_id".into(), trace_id.into());
            }
            Ok(value)
        })
    }

    #[tauri::command]
    pub async fn build_cad_artifact(
        request: CompileKclRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<serde_json::Value, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || build_cad_artifact_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    pub(super) fn build_cad_artifact_in(
        request: CompileKclRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<serde_json::Value, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("build_cad_artifact", trace_id.as_deref(), |_| {
            serde_json::to_value(evaluate_artifact(request, workspace)?)
                .map_err(|err| err.to_string())
        })
    }

    #[derive(Serialize)]
    struct BuildArtifact {
        diagnostics: serde_json::Value,
        scene_mesh: SceneMeshPayload,
        elapsed_ms: f64,
    }

    fn evaluate_artifact(
        request: CompileKclRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<BuildArtifact, String> {
        let mut unified = evaluate_non_empty(
            &request.source,
            workspace,
            request.workspace_root.as_deref(),
        )?;
        select_component(
            &mut unified,
            request.component_id.as_deref(),
            workspace.kernel.as_ref(),
        );
        let diagnostics = build_diagnostics_json(&request.file_name, &unified);
        Ok(BuildArtifact {
            diagnostics,
            scene_mesh: unified.output.scene_mesh,
            elapsed_ms: unified.output.compile_time_ms,
        })
    }

    #[tauri::command]
    pub async fn build_cad_artifact_binary(
        request: CompileKclRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<tauri::ipc::Response, String> {
        let workspace = workspace.inner().clone();
        let bytes = tauri::async_runtime::spawn_blocking(move || {
            build_cad_artifact_binary_in(request, &workspace)
        })
        .await
        .map_err(|err| err.to_string())??;
        Ok(tauri::ipc::Response::new(bytes))
    }

    pub(super) fn build_cad_artifact_binary_in(
        request: CompileKclRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<Vec<u8>, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("build_cad_artifact_binary", trace_id.as_deref(), |_| {
            encode_artifact(evaluate_artifact(request, workspace)?)
        })
    }

    // CMS1: magic, u32 JSON offset, packed mesh arrays, then UTF-8 JSON metadata.
    // Each array has a u32 element count and padding to the element's alignment.
    // Arrays follow face order (vertices, normals, indices) and then edge order (polyline).
    // All numeric values are little-endian. The JSON keeps the arrays as empty placeholders.
    fn encode_artifact(mut artifact: BuildArtifact) -> Result<Vec<u8>, String> {
        let mut bytes = b"CMS1\0\0\0\0".to_vec();
        for face in &mut artifact.scene_mesh.faces {
            write_f64_array(&mut bytes, std::mem::take(&mut face.vertices))?;
            write_f64_array(&mut bytes, std::mem::take(&mut face.normals))?;
            write_u32(&mut bytes, face.indices.len())?;
            let indices = std::mem::take(&mut face.indices);
            bytes.reserve(indices.len() * size_of::<u32>());
            for index in indices {
                bytes.extend_from_slice(&index.to_le_bytes());
            }
        }
        for edge in &mut artifact.scene_mesh.edges {
            write_f64_array(&mut bytes, std::mem::take(&mut edge.polyline))?;
        }
        let metadata_offset = u32::try_from(bytes.len()).map_err(|_| "Scene mesh is too large")?;
        bytes[4..8].copy_from_slice(&metadata_offset.to_le_bytes());
        serde_json::to_writer(&mut bytes, &artifact).map_err(|err| err.to_string())?;
        Ok(bytes)
    }

    #[derive(Serialize)]
    struct Cms2ArtifactMetadata<'a, D> {
        diagnostics: serde_json::Value,
        elapsed_ms: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_id: Option<String>,
        format_version: &'static str,
        edit_handles: Vec<EditHandle>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hole_offsets: Vec<HoleOffsetHandle>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        components: Vec<cad_kernel_occt::ComponentMeta>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        topo_node_ids: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pmi_annotations: Vec<cad_ir::PmiAnnotation3D>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        datum_overlay: Option<D>,
        #[serde(skip_serializing_if = "Option::is_none")]
        kcl: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        graph: Option<&'a cad_runtime::CanonicalGraph>,
    }

    #[tauri::command]
    pub async fn build_cad_artifact_cms2(
        request: CompileKclRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<tauri::ipc::Response, String> {
        let workspace = workspace.inner().clone();
        let bytes = tauri::async_runtime::spawn_blocking(move || {
            build_cad_artifact_cms2_in(request, &workspace)
        })
        .await
        .map_err(|err| err.to_string())??;
        Ok(tauri::ipc::Response::new(bytes))
    }

    pub(super) fn build_cad_artifact_cms2_in(
        request: CompileKclRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<Vec<u8>, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("build_cad_artifact_cms2", trace_id.as_deref(), |tid| {
            let mut unified = evaluate_non_empty(
                &request.source,
                workspace,
                request.workspace_root.as_deref(),
            )?;
            select_component(
                &mut unified,
                request.component_id.as_deref(),
                workspace.kernel.as_ref(),
            );
            encode_cms2_artifact(&request.file_name, tid, unified, None)
        })
    }

    #[tauri::command]
    pub async fn compile_graph_ir(
        request: CompileGraphIrRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<tauri::ipc::Response, String> {
        let workspace = workspace.inner().clone();
        let bytes =
            tauri::async_runtime::spawn_blocking(move || compile_graph_ir_in(request, &workspace))
                .await
                .map_err(|err| err.to_string())??;
        Ok(tauri::ipc::Response::new(bytes))
    }

    /// Compile graph IR using the same workspace as the desktop IPC command.
    pub fn compile_graph_ir_in(
        request: CompileGraphIrRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<Vec<u8>, String> {
        crate::observe::traced("compile_graph_ir", request.trace_id.as_deref(), |tid| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            let resolver = FsAssetResolver::new(root.to_path_buf())
                .map_err(|_| "Cannot open workspace asset directory")?;
            let kcl = cad_kcl_bridge::emit_kcl(&request.graph).map_err(|err| err.to_string())?;
            let kernel = workspace.kernel.as_ref();
            let output = evaluate_cached_graph(
                &kcl,
                KclSourceFlavor::CanonicalKclV2,
                &request.graph,
                &resolver,
                root,
                workspace,
                Instant::now(),
            );
            let mut unified = UnifiedEvalResult {
                output,
                eval_path: EvalPath::GraphEvaluator,
                fallback_reasons: Vec::new(),
            };
            select_component(&mut unified, request.component_id.as_deref(), kernel);
            encode_cms2_artifact(
                &request.file_name,
                tid,
                unified,
                Some((&kcl, &request.graph)),
            )
        })
    }

    fn encode_cms2_artifact(
        file_name: &str,
        trace_id: &str,
        unified: UnifiedEvalResult,
        projection: Option<(&str, &cad_runtime::CanonicalGraph)>,
    ) -> Result<Vec<u8>, String> {
        let diagnostics = build_diagnostics_json(file_name, &unified);
        let compact = CompactScene::from_solid_shape(&unified.output.solid);
        let cms2_bytes = compact.encode_cms2();
        let metadata = Cms2ArtifactMetadata {
            diagnostics,
            elapsed_ms: unified.output.compile_time_ms,
            trace_id: Some(trace_id.to_owned()),
            format_version: "0.1",
            edit_handles: unified.output.scene_mesh.edit_handles,
            hole_offsets: unified.output.scene_mesh.hole_offsets,
            components: unified.output.scene_mesh.components,
            topo_node_ids: unified.output.scene_mesh.topo_node_ids,
            pmi_annotations: unified.output.scene_mesh.pmi_annotations,
            datum_overlay: unified.output.scene_mesh.datum_overlay,
            kcl: projection.map(|(kcl, _)| kcl),
            graph: projection.map(|(_, graph)| graph),
        };
        let metadata_json = serde_json::to_vec(&metadata).map_err(|err| err.to_string())?;
        encode_cms2_envelope(&metadata_json, &cms2_bytes)
    }

    fn write_u32(bytes: &mut Vec<u8>, value: usize) -> Result<(), String> {
        let value = u32::try_from(value).map_err(|_| "Scene mesh array is too large")?;
        bytes.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn write_f64_array(bytes: &mut Vec<u8>, values: Vec<f64>) -> Result<(), String> {
        write_u32(bytes, values.len())?;
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        bytes.reserve(values.len() * size_of::<f64>());
        for value in values {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[tauri::command]
    pub async fn export_step_ap242(
        request: ExportRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<ExportResult, String> {
        // Keep the IPC thread free to receive cancellation while the native
        // kernel runs and before publication takes the gate.
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || export_step_ap242_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    #[cfg(all(windows, debug_assertions))]
    fn hold_publication_for_e2e(
        request: &ExportRequest,
        kernel_backend: &str,
        env_var: &str,
        guard: &ExportGuard,
    ) {
        let Some(dir) = std::env::var_os(env_var) else {
            return;
        };
        let Some(trace_id) = export_trace_id(request.trace_id.as_deref()) else {
            return;
        };
        if dir.is_empty() {
            return;
        }
        let dir = PathBuf::from(dir);
        let ready = serde_json::json!({
            "phase": "before-final-write",
            "kernel": kernel_backend,
            "trace_id": trace_id,
            "out_path": request.out_path,
        });
        if cad_runtime::write_file_atomic(&dir.join("ready"), ready.to_string().as_bytes()).is_err()
        {
            return;
        }

        // Leave the cancellation flag for the real publication gate to consume.
        use std::time::Duration;
        let release = dir.join("release");
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && !release.is_file() {
            if guard.ensure_active().is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[tauri::command]
    pub fn cancel_export_step_ap242(request: ExportControlRequest) {
        cancel_export_step_ap242_in(&request.trace_id);
    }

    #[tauri::command]
    pub async fn discard_export_step_ap242(
        request: ExportControlRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<bool, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            discard_export_step_ap242_in(&workspace, &request.trace_id, &request.out_path)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn export_step_ap242_in(
        request: ExportRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<ExportResult, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("export_step_ap242", trace_id.as_deref(), |trace_id| {
            let workspace_root = workspace.root_for(request.workspace_root.as_deref())?;
            let out_key = resolved_export_path_key(workspace_root, &request.out_path)?;
            let guard = ExportGuard::begin(workspace_root, request.trace_id.as_deref(), out_key)?;
            let eval_out = cad_kernel_occt::with_occt_cancel_flag(Some(&guard.cancelled), || {
                evaluate_require_ok(&request, workspace)
            });
            guard.ensure_active()?;
            let eval_out = eval_out?;
            let policy = if request.allow_non_authoritative_preview.unwrap_or(false) {
                StepExportPolicy::AllowNonAuthoritativePreview
            } else {
                StepExportPolicy::RequireAuthoritative
            };
            cad_kernel_occt::check_step_export_policy(
                workspace.kernel.as_ref(),
                &eval_out.solid,
                policy,
            )?;
            let outcome = cad_kernel_occt::with_occt_cancel_flag(Some(&guard.cancelled), || {
                cad_kernel_occt::export_step_with_policy(
                    workspace.kernel.as_ref(),
                    &eval_out.solid,
                    &eval_out.part_name,
                    request.include_pmi.unwrap_or(true),
                    policy,
                )
            });
            guard.ensure_active()?;
            let outcome = outcome?;
            before_step_commit();
            #[cfg(all(windows, debug_assertions, feature = "occt-ffi"))]
            hold_publication_for_e2e(
                &request,
                &outcome.kernel_backend,
                "CAD_DESKTOP_STEP_EXPORT_TEST_HOLD",
                &guard,
            );
            let bytes_written = commit_publication_guarded(
                workspace_root,
                Some(&guard),
                request.trace_id.as_deref(),
                &request.out_path,
                &outcome.step_text,
            )?;
            Ok(ExportResult {
                format: "STEP_AP242",
                out_path: request.out_path,
                bytes_written,
                pmi_entity_count: outcome.pmi_entity_count,
                trace_id: Some(trace_id.to_owned()),
                message: outcome.message,
                authoritative: Some(outcome.authoritative),
                kernel_backend: Some(outcome.kernel_backend),
            })
        })
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DrawingView {
        Front,
        Top,
        Right,
        Iso,
    }

    impl DrawingView {
        const ALL: [Self; 4] = [Self::Front, Self::Top, Self::Right, Self::Iso];

        fn name(self) -> &'static str {
            match self {
                Self::Front => "FRONT",
                Self::Top => "TOP",
                Self::Right => "RIGHT",
                Self::Iso => "ISO",
            }
        }

        fn axes(self) -> ([f64; 3], [f64; 3]) {
            match self {
                Self::Front => ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
                Self::Top => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
                Self::Right => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
                Self::Iso => ([1.0, 1.0, 1.0], [-1.0, 1.0, 0.0]),
            }
        }

        fn project(
            self,
            kernel: &dyn GeometryKernel,
            solid: &SolidShape,
        ) -> Result<Option<cad_kernel_occt::hlr::HlrProjection>, String> {
            let (toward_eye, view_x) = self.axes();
            let view = self.name();
            kernel
                .compute_hlr(solid, toward_eye, view_x, 0.01)
                .map_err(|err| format!("{view}: {err}"))
        }

        fn wireframe(self, solid: &SolidShape) -> cad_kernel_occt::hlr::HlrProjection {
            let unit = |v: [f64; 3]| {
                let length = v.iter().map(|x| x * x).sum::<f64>().sqrt();
                v.map(|x| x / length)
            };
            let (z, x) = self.axes();
            let x = unit(x);
            let y = unit([
                z[1] * x[2] - z[2] * x[1],
                z[2] * x[0] - z[0] * x[2],
                z[0] * x[1] - z[1] * x[0],
            ]);
            let project =
                |p: &[f64; 3]| [x, y].map(|axis| axis.iter().zip(p).map(|(a, b)| a * b).sum());
            cad_kernel_occt::hlr::HlrProjection {
                visible: solid
                    .edges
                    .iter()
                    .map(|edge| {
                        edge.polyline
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .map(project)
                            .collect()
                    })
                    .collect(),
                hidden: Vec::new(),
                curves: Vec::new(),
            }
        }
    }

    fn requested_drawing_views(
        views: Option<&[String]>,
    ) -> Result<Option<Vec<DrawingView>>, String> {
        let Some(views) = views else { return Ok(None) };
        if views.is_empty() || views.len() > DrawingView::ALL.len() {
            return Err("Select one to four drawing views".into());
        }
        let mut selected = Vec::with_capacity(views.len());
        for value in views {
            let view = DrawingView::ALL
                .into_iter()
                .find(|view| view.name().eq_ignore_ascii_case(value))
                .ok_or("Unknown drawing view; expected front, top, right, or iso")?;
            if selected.contains(&view) {
                return Err("Drawing views must not repeat".into());
            }
            selected.push(view);
        }
        Ok(Some(selected))
    }

    fn bounds_of_projection(
        projection: &cad_kernel_occt::hlr::HlrProjection,
    ) -> Result<([f64; 2], [f64; 2]), String> {
        if !projection.visible.iter().any(|path| path.len() >= 2) {
            return Err("Exact HLR produced no visible edges".into());
        }
        let mut low = [f64::INFINITY; 2];
        let mut high = [f64::NEG_INFINITY; 2];
        for point in projection
            .visible
            .iter()
            .chain(&projection.hidden)
            .flatten()
        {
            for axis in 0..2 {
                if !point[axis].is_finite() {
                    return Err("Exact HLR produced invalid drawing coordinates".into());
                }
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
        if (0..2).any(|axis| !(high[axis] - low[axis]).is_finite()) {
            return Err("Exact HLR drawing bounds are too large".into());
        }
        Ok((low, high))
    }

    fn render_selected_dxf(
        kernel: &dyn GeometryKernel,
        solid: &SolidShape,
        views: &[DrawingView],
    ) -> Result<(String, bool), String> {
        use std::fmt::Write;
        // Place selected views side by side, at 1:1 scale in millimetres.
        let mut out = String::from(
            "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$INSUNITS\n70\n4\n9\n$MEASUREMENT\n70\n1\n0\nENDSEC\n",
        );
        out.push_str("0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLTYPE\n70\n2\n0\nLTYPE\n2\nCONTINUOUS\n70\n0\n3\nSolid line\n72\n65\n73\n0\n40\n0.0\n0\nLTYPE\n2\nHIDDEN\n70\n0\n3\nHidden edges\n72\n65\n73\n2\n40\n3.0\n49\n2.0\n74\n0\n49\n-1.0\n74\n0\n0\nENDTAB\n0\nTABLE\n2\nLAYER\n");
        let _ = write!(out, "70\n{}\n", views.len() * 3 + 1);
        out.push_str("0\nLAYER\n2\n0\n70\n0\n62\n7\n6\nCONTINUOUS\n");
        for view in views {
            let name = view.name();
            for (kind, color, ltype) in [
                ("VISIBLE", 7, "CONTINUOUS"),
                ("HIDDEN", 8, "HIDDEN"),
                ("WIREFRAME", 7, "CONTINUOUS"),
            ] {
                let _ = write!(
                    out,
                    "0\nLAYER\n2\n{name}_{kind}\n70\n0\n62\n{color}\n6\n{ltype}\n"
                );
            }
        }
        out.push_str("0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n");
        let mut x_offset = 0.0;
        let mut used_hlr = true;
        for view in views {
            let exact = view.project(kernel, solid)?;
            let kind = if exact.is_some() {
                "VISIBLE"
            } else {
                "WIREFRAME"
            };
            used_hlr &= exact.is_some();
            let projection = exact.unwrap_or_else(|| view.wireframe(solid));
            let (low, high) = bounds_of_projection(&projection)?;
            let name = view.name();
            for (kind, paths) in [("HIDDEN", projection.hidden), (kind, projection.visible)] {
                for path in paths.into_iter().filter(|path| path.len() >= 2) {
                    let _ = write!(
                        out,
                        "0\nLWPOLYLINE\n100\nAcDbEntity\n8\n{name}_{kind}\n100\nAcDbPolyline\n90\n{}\n70\n128\n",
                        path.len()
                    );
                    for [x, y] in path {
                        let _ = write!(
                            out,
                            "10\n{:.9}\n20\n{:.9}\n",
                            x - low[0] + x_offset,
                            y - low[1]
                        );
                    }
                }
            }
            x_offset += (high[0] - low[0]) + 10.0;
        }
        out.push_str("0\nENDSEC\n0\nEOF\n");
        Ok((out.replace('\n', "\r\n"), used_hlr))
    }

    fn render_selected_svg(
        kernel: &dyn GeometryKernel,
        output: &EvaluationOutput,
        views: &[DrawingView],
    ) -> Result<String, String> {
        use std::fmt::Write;
        let rendered = cad_render::try_render_views_svg_with_kernel(
            kernel,
            &output.solid,
            &output.check_report,
        )
        .map_err(|err| cad_observe::sanitize_message(&err))?;
        let mut sheet = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"640\" height=\"{}\">\n",
            views.len() * 480
        );
        for (i, view) in views.iter().enumerate() {
            let svg = match view {
                DrawingView::Front => &rendered.front_svg,
                DrawingView::Top => &rendered.top_svg,
                DrawingView::Right => &rendered.right_svg,
                DrawingView::Iso => &rendered.iso_svg,
            };
            let _ = writeln!(sheet, "<g transform=\"translate(0 {})\">{svg}</g>", i * 480);
        }
        sheet.push_str("</svg>\n");
        Ok(sheet)
    }

    #[tauri::command]
    pub async fn export_dxf_drawing(
        request: ExportRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<ExportResult, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || export_dxf_drawing_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    #[tauri::command]
    pub fn cancel_export_dxf_drawing(request: ExportControlRequest) {
        cancel_export_dxf_drawing_in(&request.trace_id);
    }

    #[tauri::command]
    pub async fn discard_export_dxf_drawing(
        request: ExportControlRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<bool, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            discard_export_dxf_drawing_in(&workspace, &request.trace_id, &request.out_path)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn export_dxf_drawing_in(
        request: ExportRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<ExportResult, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("export_dxf_drawing", trace_id.as_deref(), |trace_id| {
            let workspace_root = workspace.root_for(request.workspace_root.as_deref())?;
            let out_key = resolved_export_path_key(workspace_root, &request.out_path)?;
            let guard = ExportGuard::begin(workspace_root, request.trace_id.as_deref(), out_key)?;
            let eval_out = evaluate_require_ok(&request, workspace)?;
            guard.ensure_active()?;
            let views = requested_drawing_views(request.views.as_deref())?;
            let (dxf_text, description) = match views.as_deref() {
                None | Some([DrawingView::Top]) => (
                    render_dxf(&eval_out.solid, &eval_out.check_report)
                        .map_err(|err| cad_observe::sanitize_message(&err))?,
                    "1:1 XY cut profile",
                ),
                Some(views) => {
                    let (dxf, is_exact) =
                        render_selected_dxf(workspace.kernel.as_ref(), &eval_out.solid, views)?;
                    (
                        dxf,
                        if is_exact {
                            "HLR engineering view"
                        } else {
                            "wireframe preview"
                        },
                    )
                }
            };
            // Drawing render is not interruptible. Re-check immediately before
            // the file becomes visible to anything else.
            before_dxf_commit();
            let bytes_written = commit_publication_guarded(
                workspace_root,
                Some(&guard),
                request.trace_id.as_deref(),
                &request.out_path,
                &dxf_text,
            )?;
            Ok(ExportResult {
                format: "DXF",
                out_path: request.out_path,
                bytes_written,
                pmi_entity_count: eval_out.solid.pmi.len(),
                message: format!(
                    "Exported {description} DXF for {} ({} bytes)",
                    eval_out.part_name, bytes_written
                ),
                trace_id: Some(trace_id.to_owned()),
                authoritative: None,
                kernel_backend: None,
            })
        })
    }

    #[tauri::command]
    pub async fn export_drawing_svg(
        request: ExportRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<ExportResult, String> {
        // Leave IPC free to receive cancellation while rendering the drawing.
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || export_drawing_svg_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    #[tauri::command]
    pub fn cancel_export_drawing_svg(request: ExportControlRequest) {
        cancel_export_drawing_svg_in(&request.trace_id);
    }

    #[tauri::command]
    pub async fn discard_export_drawing_svg(
        request: ExportControlRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<bool, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            discard_export_drawing_svg_in(&workspace, &request.trace_id, &request.out_path)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn export_drawing_svg_in(
        request: ExportRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<ExportResult, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("export_drawing_svg", trace_id.as_deref(), |trace_id| {
            let workspace_root = workspace.root_for(request.workspace_root.as_deref())?;
            let out_key = resolved_export_path_key(workspace_root, &request.out_path)?;
            let guard = ExportGuard::begin(workspace_root, request.trace_id.as_deref(), out_key)?;
            let eval_out = evaluate_require_ok(&request, workspace)?;
            guard.ensure_active()?;
            let views = requested_drawing_views(request.views.as_deref())?;
            let svg_text = match views.as_deref() {
                None => try_render_drawing_svg_with_kernel(
                    workspace.kernel.as_ref(),
                    &eval_out.solid,
                    &eval_out.check_report,
                    DrawingOptions::default(),
                )
                .map_err(|err| cad_observe::sanitize_message(&err))?,
                Some(views) => render_selected_svg(workspace.kernel.as_ref(), &eval_out, views)?,
            };
            // Drawing render is not interruptible. Re-check immediately before
            // the file becomes visible to anything else.
            before_drawing_svg_commit();
            #[cfg(all(windows, debug_assertions))]
            hold_publication_for_e2e(
                &request,
                &eval_out.kernel_backend,
                "CAD_DESKTOP_SVG_EXPORT_TEST_HOLD",
                &guard,
            );
            let bytes_written = commit_publication_guarded(
                workspace_root,
                Some(&guard),
                request.trace_id.as_deref(),
                &request.out_path,
                &svg_text,
            )?;
            Ok(ExportResult {
                format: "DRAWING_SVG",
                out_path: request.out_path,
                bytes_written,
                pmi_entity_count: eval_out.solid.pmi.len(),
                message: format!(
                    "Exported 2D engineering drawing SVG for {} ({} bytes)",
                    eval_out.part_name, bytes_written
                ),
                trace_id: Some(trace_id.to_owned()),
                authoritative: None,
                kernel_backend: None,
            })
        })
    }

    #[tauri::command]
    pub async fn export_drawing_pdf(
        request: ExportRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<ExportResult, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || export_drawing_pdf_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    #[tauri::command]
    pub fn cancel_export_drawing_pdf(request: ExportControlRequest) {
        cancel_publication(&request.trace_id);
    }

    #[tauri::command]
    pub async fn discard_export_drawing_pdf(
        request: ExportControlRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<bool, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            discard_export_drawing_pdf_in(&workspace, &request.trace_id, &request.out_path)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn discard_export_drawing_pdf_in(
        workspace: &DesktopWorkspace,
        trace_id: &str,
        out_path: &str,
    ) -> Result<bool, String> {
        let root = workspace.root_for(None)?;
        let path = drawing_pdf_path(root, out_path)?;
        discard_publication(root, trace_id, &path)
    }

    fn drawing_pdf_path(root: &Path, out_path: &str) -> Result<String, String> {
        let path = resolve_export_path(root, out_path)?;
        let out = root.join("out");
        let is_pdf = |path: &Path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        };
        if !path.starts_with(&out) || !is_pdf(Path::new(out_path.trim())) || !is_pdf(&path) {
            return Err("Drawing PDF export requires a .pdf path inside workspace out/".into());
        }
        path.strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .map(str::to_owned)
            .ok_or_else(|| "Invalid drawing PDF output path".into())
    }

    fn parse_drawing_standard(value: Option<&str>) -> Result<DrawingStandard, String> {
        match value {
            Some(value) => DrawingStandard::parse_loose(value)
                .ok_or_else(|| format!("Unknown drawing standard: {value}")),
            None => Ok(DrawingStandard::default()),
        }
    }

    pub(super) fn validate_locale_tag(locale: Option<&str>) -> Result<Option<String>, String> {
        let Some(trimmed) = locale.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let valid = (2..=35).contains(&trimmed.len())
            && trimmed
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic())
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        if !valid {
            return Err("Invalid 'locale'".to_string());
        }
        Ok(Some(trimmed.to_owned()))
    }

    fn drawing_pdf_options(
        font_mode: Option<&str>,
        locale: Option<String>,
    ) -> Result<PdfRenderOptions, String> {
        let font_mode = match font_mode.map(str::trim).filter(|s| !s.is_empty()) {
            Some(value) => PdfFontMode::parse_loose(value)
                .ok_or_else(|| format!("Unknown PDF font mode: {value}"))?,
            None => PdfFontMode::default(),
        };
        let locale = validate_locale_tag(locale.as_deref())?;
        Ok(PdfRenderOptions { font_mode, locale })
    }

    pub(super) fn export_drawing_pdf_in(
        request: ExportRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<ExportResult, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("export_drawing_pdf", trace_id.as_deref(), |trace_id| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            let path = drawing_pdf_path(root, &request.out_path)?;
            let out_key = resolved_export_path_key(root, &path)?;
            let guard = ExportGuard::begin(root, request.trace_id.as_deref(), out_key)?;
            let selected = requested_drawing_views(request.views.as_deref())?;
            let views = selected.as_deref().unwrap_or(&DrawingView::ALL);
            let eval = evaluate_require_ok(&request, workspace)?;
            guard.ensure_active()?;
            let kernel = workspace.kernel.as_ref();
            if !kernel.supports_authoritative_delivery() {
                return Err(
                    "Drawing PDF requires authoritative OCCT B-Rep hidden-line removal".into(),
                );
            }
            if !matches!(eval.solid.payload, cad_kernel_occt::KernelPayload::Occt(_)) {
                // Native assemblies may carry constituent B-Reps in their CSG payload.
                let probe_view = views.first().copied().unwrap_or(DrawingView::Front);
                if probe_view.project(kernel, &eval.solid)?.is_none() {
                    return Err("Drawing PDF requires native B-Rep hidden-line removal".into());
                }
            }
            guard.ensure_active()?;
            let standard = parse_drawing_standard(request.drawing_standard.as_deref())?;
            let pdf_options =
                drawing_pdf_options(request.pdf_font_mode.as_deref(), request.locale.clone())?;
            let (view_count, bytes) = if let Some(raw_drawing_json) = request
                .drawing_json
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let doc: cad_render::drawing_sheet::GbtDrawingDocument =
                    serde_json::from_str(raw_drawing_json).map_err(|err| {
                        cad_observe::sanitize_message(&format!("Invalid drawing JSON: {err}"))
                    })?;
                let snapshot = cad_evaluator::snapshot_topology_from_solid(
                    &cad_ir::NodeId::from(eval.part_name.as_str()),
                    &eval.solid,
                );
                let count = doc.sheet.base.views.len();
                let bytes = render_gbt_sheet_pdf_with_options(
                    &doc,
                    &eval.solid,
                    Some(&snapshot),
                    kernel,
                    &pdf_options,
                )
                .map_err(|err| {
                    cad_observe::sanitize_message(&format!("Cannot render drawing PDF: {err}"))
                })?;
                (count, bytes)
            } else {
                let drawing = source_drawing_sheet(
                    &eval,
                    views,
                    kernel,
                    standard,
                    pdf_options.locale.clone(),
                )?;
                let bytes = render_gbt_sheet_pdf_with_options(
                    &drawing,
                    &eval.solid,
                    None,
                    kernel,
                    &pdf_options,
                )
                .map_err(|err| {
                    cad_observe::sanitize_message(&format!("Cannot render drawing PDF: {err}"))
                })?;
                (views.len(), bytes)
            };
            before_drawing_pdf_commit();
            #[cfg(all(windows, debug_assertions, feature = "occt-ffi"))]
            hold_publication_for_e2e(
                &request,
                &eval.kernel_backend,
                "CAD_DESKTOP_PDF_EXPORT_TEST_HOLD",
                &guard,
            );
            let bytes_written = commit_publication_bytes_guarded(
                root,
                Some(&guard),
                request.trace_id.as_deref(),
                &path,
                &bytes,
            )?;
            Ok(ExportResult {
                trace_id: Some(trace_id.to_owned()),
                format: "DRAWING_PDF",
                out_path: request.out_path,
                bytes_written,
                pmi_entity_count: 0,
                message: format!("Exported {view_count} exact HLR vector drawing view(s)"),
                authoritative: Some(true),
                kernel_backend: Some(eval.kernel_backend),
            })
        })
    }

    fn source_drawing_sheet(
        eval: &EvaluationOutput,
        views: &[DrawingView],
        kernel: &dyn cad_kernel_occt::GeometryKernel,
        standard: DrawingStandard,
        locale: Option<String>,
    ) -> Result<cad_render::drawing_sheet::GbtDrawingDocument, String> {
        use cad_ir::{AutoDimPolicy, DrawingSheet, DrawingSheetExt, DrawingViewKind, DrawingViewSpec};
        use cad_render::drawing_sheet::{
            AutoDraftOptions, GbtDrawingDocument, GbtStandardTitleBlock, GeneralRoughnessCorner,
            auto_dimension_existing_document, auto_draft_drawing_sheet,
        };

        let bbox = eval.check_report.bbox_mm;
        if !bbox.is_valid() {
            return Err("Model has no solid geometry for drawing sheet".into());
        }
        let snapshot = cad_evaluator::snapshot_topology_from_solid(
            &cad_ir::NodeId::from(eval.part_name.as_str()),
            &eval.solid,
        );
        if views.len() == DrawingView::ALL.len()
            && DrawingView::ALL.iter().all(|v| views.contains(v))
        {
            let options = AutoDraftOptions {
                standard,
                locale,
                title: eval.part_name.clone(),
                ..AutoDraftOptions::default()
            };
            return auto_draft_drawing_sheet(
                None,
                &eval.solid,
                Some(&snapshot),
                None,
                kernel,
                &options,
            )
            .map(|output| output.document)
            .map_err(|err| cad_observe::sanitize_message(&err));
        }

        let paper_size = standard.default_paper_size();
        let (paper_w, paper_h) = match paper_size {
            "ANSI-B" => (431.8, 279.4),
            _ => (420.0, 297.0),
        };
        let (left, right, top, bottom) = standard.frame_margins_mm(paper_w, paper_h);
        let title_block_h = match standard {
            DrawingStandard::Gbt => 56.0,
            DrawingStandard::DinIso => 54.0,
            DrawingStandard::Jis => 55.0,
            DrawingStandard::Asme => 50.8,
        };
        let x_min = left + 4.0;
        let x_max = paper_w - right - 4.0;
        let y_min = bottom + title_block_h + 6.0;
        let y_max = paper_h - top - 12.0;
        let col_w = (x_max - x_min - 16.0) * 0.5;
        let row_h = (y_max - y_min - 16.0) * 0.5;
        let x_left = x_min + col_w * 0.5;
        let x_right = x_max - col_w * 0.5;
        let y_bottom = y_min + row_h * 0.5;
        let y_top = y_max - row_h * 0.5;
        let x_center = (x_min + x_max) * 0.5;
        let y_center = (y_min + y_max) * 0.5;
        let cell_w = if views.len() == 1 {
            (x_max - x_min - 24.0).max(20.0)
        } else {
            (col_w - 22.0).max(20.0)
        };
        let cell_h = if views.len() == 1 {
            (y_max - y_min - 20.0).max(20.0)
        } else {
            (row_h - 18.0).max(20.0)
        };

        let [width, depth, height] = std::array::from_fn(|axis| bbox.max[axis] - bbox.min[axis]);
        let iso_width = (width + depth) / 2.0_f64.sqrt();
        let iso_height = (width + depth + 2.0 * height) / 6.0_f64.sqrt();
        let scale_limit = (cell_w / width.max(depth).max(iso_width))
            .min(cell_h / depth.max(height).max(iso_height));
        let (scale, scale_label) = [
            (2.0, "2:1"),
            (1.0, "1:1"),
            (0.5, "1:2"),
            (0.2, "1:5"),
            (0.1, "1:10"),
        ]
        .into_iter()
        .find(|(scale, _)| *scale <= scale_limit)
        .map(|(scale, label)| (scale, label.to_owned()))
        .unwrap_or_else(|| (scale_limit, format!("1:{:.4}", 1.0 / scale_limit)));
        if !scale.is_finite() || scale <= 0.0 {
            return Err(format!("Model bounds do not fit on a {paper_size} drawing sheet"));
        }
        let title = eval.part_name.clone();
        let projection = standard.default_projection();
        let sheet_views = views
            .iter()
            .map(|view| {
                let (kind, placement) = match (projection, view) {
                    (ProjectionStandard::FirstAngle, DrawingView::Front) => {
                        (DrawingViewKind::Front, [x_right, y_top])
                    }
                    (ProjectionStandard::FirstAngle, DrawingView::Top) => {
                        (DrawingViewKind::Top, [x_right, y_bottom])
                    }
                    (ProjectionStandard::FirstAngle, DrawingView::Right) => {
                        (DrawingViewKind::Right, [x_left, y_top])
                    }
                    (ProjectionStandard::FirstAngle, DrawingView::Iso) => {
                        (DrawingViewKind::Isometric, [x_left, y_bottom])
                    }
                    (ProjectionStandard::ThirdAngle, DrawingView::Front) => {
                        (DrawingViewKind::Front, [x_left, y_bottom])
                    }
                    (ProjectionStandard::ThirdAngle, DrawingView::Top) => {
                        (DrawingViewKind::Top, [x_left, y_top])
                    }
                    (ProjectionStandard::ThirdAngle, DrawingView::Right) => {
                        (DrawingViewKind::Right, [x_right, y_bottom])
                    }
                    (ProjectionStandard::ThirdAngle, DrawingView::Iso) => {
                        (DrawingViewKind::Isometric, [x_right, y_top])
                    }
                };
                DrawingViewSpec::new(
                    view.name().to_ascii_lowercase(),
                    kind,
                    if views.len() == 1 {
                        [x_center, y_center]
                    } else {
                        placement
                    },
                    scale,
                )
            })
            .collect();
        let mut drawing = GbtDrawingDocument::from(DrawingSheetExt {
            base: DrawingSheet {
                sheet_id: "sheet-1".into(),
                title: title.clone(),
                paper_size: paper_size.into(),
                views: sheet_views,
                dimensions: Vec::new(),
            },
            extended_views: Vec::new(),
            tables: Vec::new(),
            charts: Vec::new(),
            title_block: None,
            technical_notes: None,
            overlays: Vec::new(),
        });
        drawing.standard = standard;
        drawing.projection = projection;
        drawing.locale = locale;
        drawing.gbt_title_block = Some(GbtStandardTitleBlock {
            part_name: title,
            scale: scale_label,
            ..GbtStandardTitleBlock::default()
        });
        drawing.general_roughness = Some(GeneralRoughnessCorner {
            spec: cad_ir::RoughnessSpec {
                process: cad_ir::RoughnessProcess::Any,
                parameter: String::new(),
                value_um: None,
                extra_note: None,
            },
            has_other_surfaces: false,
            placement_mm: None,
        });
        let _ = auto_dimension_existing_document(
            &mut drawing,
            None,
            &eval.solid,
            Some(&snapshot),
            None,
            kernel,
            &AutoDimPolicy::default(),
        )
        .map_err(|err| cad_observe::sanitize_message(&err))?;
        Ok(drawing)
    }

    // Compatibility fixture for lib_tests.rs, which checks the retired encoder's
    // byte layout. Desktop exports must use the shared GB/T renderer above.
    #[allow(dead_code, reason = "legacy PDF fixture is called only by the external unit tests")]
    pub(super) fn encode_vector_pdf(streams: &[String]) -> Vec<u8> {
        use std::io::Write;
        let mut bytes = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let mut offsets = vec![0];
        let mut object = |content: &str| {
            let id = offsets.len();
            offsets.push(bytes.len());
            let _ = writeln!(bytes, "{id} 0 obj\n{content}\nendobj");
        };
        object("<< /Type /Catalog /Pages 2 0 R >>");
        let kids = (0..streams.len())
            .map(|i| format!("{} 0 R", 4 + i * 2))
            .collect::<Vec<_>>()
            .join(" ");
        object(&format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} >>",
            streams.len()
        ));
        object("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        for (i, stream) in streams.iter().enumerate() {
            object(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 792 612] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
                5 + i * 2
            ));
            object(&format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ));
        }
        let xref = bytes.len();
        let count = offsets.len();
        let _ = write!(bytes, "xref\n0 {count}\n0000000000 65535 f \n");
        for offset in offsets.into_iter().skip(1) {
            let _ = writeln!(bytes, "{offset:010} 00000 n ");
        }
        let _ = write!(
            bytes,
            "trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        );
        bytes
    }

    #[tauri::command]
    pub async fn export_3mf(
        request: ExportRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<ExportResult, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || export_3mf_in(request, &workspace))
            .await
            .map_err(|err| err.to_string())?
    }

    #[tauri::command]
    pub fn cancel_export_3mf(request: ExportControlRequest) {
        cancel_export_3mf_in(&request.trace_id);
    }

    #[tauri::command]
    pub async fn discard_export_3mf(
        request: ExportControlRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<bool, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            discard_export_3mf_in(&workspace, &request.trace_id, &request.out_path)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn cancel_export_3mf_in(trace_id: &str) {
        cancel_publication(trace_id);
    }

    pub(super) fn discard_export_3mf_in(
        workspace: &DesktopWorkspace,
        trace_id: &str,
        out_path: &str,
    ) -> Result<bool, String> {
        discard_publication(workspace.root_for(None)?, trace_id, out_path)
    }

    pub(super) fn export_3mf_in(
        request: ExportRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<ExportResult, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("export_3mf", trace_id.as_deref(), |trace_id| {
            if request.out_path.trim().is_empty() {
                return Err("3MF export requires out_path".to_string());
            }
            let workspace_root = workspace.root_for(request.workspace_root.as_deref())?;
            let out_key = resolved_export_path_key(workspace_root, &request.out_path)?;
            let guard = ExportGuard::begin(workspace_root, request.trace_id.as_deref(), out_key)?;
            let eval_out = evaluate_require_ok(&request, workspace)?;
            guard.ensure_active()?;
            let archive_bytes =
                crate::live_attach::encode_solid_3mf(&eval_out.solid, &eval_out.part_name)
                    .map_err(|err| format!("Failed to encode 3MF archive: {err}"))?;
            // 3MF encoding is in-process and non-interruptible; re-check cancel
            // right before the file becomes visible on disk.
            before_3mf_commit();
            let bytes_written = commit_publication_bytes_guarded(
                workspace_root,
                Some(&guard),
                request.trace_id.as_deref(),
                &request.out_path,
                &archive_bytes,
            )?;
            Ok(ExportResult {
                format: "3MF",
                out_path: request.out_path,
                bytes_written,
                pmi_entity_count: 0,
                trace_id: Some(trace_id.to_owned()),
                message: format!(
                    "Exported 3MF for {} ({} bytes)",
                    eval_out.part_name, bytes_written
                ),
                authoritative: None,
                kernel_backend: None,
            })
        })
    }

    #[tauri::command]
    pub async fn export_exchange_artifact(
        request: ExchangeExportRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<ExportResult, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            export_exchange_artifact_in(request, &workspace)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    #[tauri::command]
    pub fn cancel_export_exchange_artifact(request: ExportControlRequest) {
        cancel_publication(&request.trace_id);
    }

    #[tauri::command]
    pub async fn discard_export_exchange_artifact(
        request: ExportControlRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<bool, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            discard_export_exchange_artifact_in(&workspace, &request.trace_id, &request.out_path)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn discard_export_exchange_artifact_in(
        workspace: &DesktopWorkspace,
        trace_id: &str,
        out_path: &str,
    ) -> Result<bool, String> {
        discard_publication(workspace.root_for(None)?, trace_id, out_path)
    }

    pub(super) fn export_exchange_artifact_in(
        request: ExchangeExportRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<ExportResult, String> {
        let ExchangeExportRequest { format, export } = request;
        let trace = export.trace_id.clone();
        crate::observe::traced(
            "export_exchange_artifact",
            trace.as_deref(),
            |trace_id| {
                let root = workspace.root_for(export.workspace_root.as_deref())?;
                let out_key = resolved_export_path_key(root, &export.out_path)?;
                let guard = ExportGuard::begin(root, export.trace_id.as_deref(), out_key)?;
                let file_name = match format {
                    ExchangeFormat::Iges => "model.igs",
                    ExchangeFormat::Usda => "model.usda",
                    ExchangeFormat::Urdf => Path::new(export.out_path.trim())
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.strip_suffix(".urdf.zip"))
                        .filter(|stem| !stem.is_empty())
                        .ok_or("URDF export requires a .urdf.zip output path")?,
                };
                let checked =
                    cad_kernel_occt::with_occt_cancel_flag(Some(&guard.cancelled), || {
                        evaluate_require_ok(&export, workspace)
                    });
                guard.ensure_active()?;
                checked?;
                let stage = crate::project_commands::ExportStage::new(root)?;
                let snapshot = stage.save_source_snapshot(workspace, &export.source)?;
                let session = crate::live_attach::open_headless_session_for_export(
                    root,
                    &snapshot,
                    workspace,
                );
                guard.ensure_active()?;
                let session = session?;
                let staged_name = if matches!(format, ExchangeFormat::Urdf) {
                    format!("{file_name}.urdf")
                } else {
                    file_name.to_owned()
                };
                let staged = stage.output(&staged_name);
                let report = cad_kernel_occt::with_occt_cancel_flag(Some(&guard.cancelled), || {
                    session.export_artifact_selection(
                        format.runtime_name(),
                        &staged,
                        None,
                        export.component_id.as_deref(),
                    )
                });
                guard.ensure_active()?;
                let report =
                    report.map_err(|err| format!("{} export failed: {err}", format.label()))?;
                let bytes = if matches!(format, ExchangeFormat::Urdf) {
                    crate::urdf_archive::encode_urdf_archive(
                        staged.parent().expect("staged URDF has a parent directory"),
                        std::iter::once(staged_name.as_str())
                            .chain(report.companion_files.iter().map(String::as_str)),
                    )
                    .map_err(|err| format!("Cannot write URDF ZIP: {err}"))?
                } else {
                    fs::read(&staged).map_err(|err| format!("Cannot read staged export: {err}"))?
                };
                before_exchange_commit();
                let bytes_written = commit_publication_bytes_guarded(
                    root,
                    Some(&guard),
                    export.trace_id.as_deref(),
                    &export.out_path,
                    &bytes,
                )?;
                Ok(ExportResult {
                    format: format.label(),
                    out_path: export.out_path,
                    bytes_written,
                    pmi_entity_count: 0,
                    trace_id: Some(trace_id.to_owned()),
                    message: format!("Exported {} ({} bytes)", format.label(), bytes_written),
                    authoritative: matches!(format, ExchangeFormat::Iges)
                        .then_some(report.kernel_authoritative),
                    kernel_backend: Some(report.kernel_backend),
                })
            },
        )
    }

    #[tauri::command]
    pub fn window_minimize(window: tauri::WebviewWindow) -> Result<(), String> {
        window.minimize().map_err(|err| err.to_string())
    }

    #[tauri::command]
    pub fn window_toggle_maximize(window: tauri::WebviewWindow) -> Result<bool, String> {
        let currently_maximized = window.is_maximized().map_err(|err| err.to_string())?;
        if currently_maximized {
            window.unmaximize().map_err(|err| err.to_string())?;
        } else {
            window.maximize().map_err(|err| err.to_string())?;
        }
        Ok(!currently_maximized)
    }

    #[tauri::command]
    pub fn window_is_maximized(window: tauri::WebviewWindow) -> Result<bool, String> {
        window.is_maximized().map_err(|err| err.to_string())
    }

    #[tauri::command]
    pub fn window_close(window: tauri::WebviewWindow) -> Result<(), String> {
        window.close().map_err(|err| err.to_string())
    }

    #[tauri::command]
    pub fn window_start_dragging(window: tauri::WebviewWindow) -> Result<(), String> {
        window.start_dragging().map_err(|err| err.to_string())
    }

    #[tauri::command]
    pub async fn auto_draft_drawing_sheet(
        request: AutoDraftDrawingSheetRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<AutoDraftDrawingSheetResult, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            auto_draft_drawing_sheet_in(request, &workspace)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn auto_draft_drawing_sheet_in(
        request: AutoDraftDrawingSheetRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<AutoDraftDrawingSheetResult, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("auto_draft_drawing_sheet", trace_id.as_deref(), |trace_id| {
            let export_req = ExportRequest {
                file_name: request.file_name.clone(),
                source: request.source.clone(),
                workspace_root: request.workspace_root.clone(),
                out_path: String::new(),
                component_id: None,
                include_pmi: Some(true),
                views: None,
                trace_id: Some(trace_id.to_owned()),
                allow_non_authoritative_preview: Some(true),
                drawing_standard: None,
                pdf_font_mode: None,
                locale: None,
                drawing_json: None,
            };
            let pdf_options =
                drawing_pdf_options(request.pdf_font_mode.as_deref(), request.locale.clone())?;
            let eval_out = evaluate_require_ok(&export_req, workspace)?;
            let kernel = workspace.kernel.as_ref();
            let snapshot = cad_evaluator::snapshot_topology_from_solid(
                &cad_ir::NodeId::from(eval_out.part_name.clone()),
                &eval_out.solid,
            );

            let (doc, auto_dim_report, refresh_report) =
                if let Some(existing_raw) = request
                    .existing_drawing_json
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let mut doc: cad_render::drawing_sheet::GbtDrawingDocument =
                        serde_json::from_str(existing_raw).map_err(|err| {
                            cad_observe::sanitize_message(&format!("Invalid drawing JSON: {err}"))
                        })?;
                    let refresh = cad_render::refresh_drawing_document(
                        &mut doc,
                        &eval_out.solid,
                        &snapshot,
                        kernel,
                    )
                    .map_err(|err| cad_observe::sanitize_message(&err))?;
                    (doc, None, Some(refresh))
                } else {
                    let mut policy = cad_ir::AutoDimPolicy::default();
                    if let Some(level) = request.dim_level {
                        policy.detail_level = level;
                    }
                    if let Some(style) = request.dim_style {
                        policy.style = style;
                    }
                    if let Some(auto_sec) = request.auto_section {
                        policy.auto_add_section = auto_sec;
                    }
                    if let Some(allow_hidden) = request.allow_hidden_dims {
                        policy.allow_hidden_line_dims = allow_hidden;
                    }
                    if let Some(group) = request.group_patterns {
                        policy.group_patterns = group;
                    }
                    if let Some(fp_mode) = request.flat_pattern_mode {
                        policy.flat_pattern_mode = fp_mode;
                    }
                    if let Some(include_bend) = request.include_bend_table {
                        policy.include_bend_table = include_bend;
                    }
                    if let Some(balloons) = request.assembly_balloons {
                        policy.assembly_balloons = balloons;
                    }
                    if let Some(include_bom) = request.include_bom_table {
                        policy.include_bom_table = include_bom;
                    }
                    let flat_pattern = if policy.flat_pattern_mode
                        == cad_ir::FlatPatternDrawingMode::Disabled
                    {
                        None
                    } else {
                        let allow_brep = matches!(
                            policy.flat_pattern_mode,
                            cad_ir::FlatPatternDrawingMode::Combined
                                | cad_ir::FlatPatternDrawingMode::FlatOnly
                        );
                        if allow_brep {
                            cad_evaluator::recognize_and_unfold_brep(
                                &eval_out.solid,
                                &cad_evaluator::BRepUnfoldOptions::default(),
                            )
                            .ok()
                            .map(|(pat, _)| pat)
                        } else {
                            None
                        }
                    };
                    let projection = match request.projection.as_deref().map(str::trim) {
                        None => None,
                        Some("first_angle" | "first-angle") => Some(ProjectionStandard::FirstAngle),
                        Some("third_angle" | "third-angle") => Some(ProjectionStandard::ThirdAngle),
                        Some(value) => return Err(format!("Unknown drawing projection: {value}")),
                    };
                    let opts = cad_render::AutoDraftOptions {
                        paper_size: request.paper_size.unwrap_or_default(),
                        standard: parse_drawing_standard(request.drawing_standard.as_deref())?,
                        projection,
                        locale: pdf_options.locale,
                        title: eval_out.part_name.clone(),
                        policy,
                        flat_pattern,
                        ..cad_render::AutoDraftOptions::default()
                    };
                    let output = cad_render::auto_draft_drawing_sheet(
                        None,
                        &eval_out.solid,
                        Some(&snapshot),
                        None,
                        kernel,
                        &opts,
                    )
                    .map_err(|err| cad_observe::sanitize_message(&err))?;
                    (output.document, Some(output.report), None)
                };

            let bundle = render_drawing_preview_with_kernel(
                &doc,
                &eval_out.solid,
                Some(&snapshot),
                kernel,
            )
            .map_err(|err| {
                cad_observe::sanitize_message(&format!(
                    "cannot render auto-draft drawing sheet: {err}"
                ))
            })?;
            let drawing_json = serde_json::to_string(&doc)
                .map_err(|err| format!("cannot serialize drawing JSON: {err}"))?;
            let views = collect_rendered_view_meta(&doc);
            let dimensions = collect_rendered_dimension_meta(&doc, &bundle, &views);
            let title_block_meta = collect_title_block_meta(&doc);
            let summary_notes = doc
                .sheet
                .technical_notes
                .as_ref()
                .map(|notes| notes.notes.clone())
                .unwrap_or_default();
            let scale_label = resolve_sheet_scale_label(&doc);
            let resolved_dimensions = dimensions
                .iter()
                .filter(|dim| dim.status == "resolved")
                .count();
            let dangling_dimensions = dimensions
                .iter()
                .filter(|dim| dim.status != "resolved")
                .count();

            Ok(AutoDraftDrawingSheetResult {
                status: "ok",
                sheet_id: doc.sheet.base.sheet_id.clone(),
                title: doc.sheet.base.title.clone(),
                paper_size: doc.sheet.base.paper_size.clone(),
                scale_label,
                svg: bundle.svg,
                drawing_json,
                resolved_dimensions,
                dangling_dimensions,
                views,
                dimensions,
                title_block_meta,
                summary_notes,
                auto_dim_report,
                refresh_report,
                trace_id: Some(trace_id.to_owned()),
            })
        })
    }

    #[tauri::command]
    pub async fn render_project_drawing_sheet(
        request: RenderProjectDrawingSheetRequest,
        workspace: State<'_, DesktopWorkspace>,
    ) -> Result<RenderProjectDrawingSheetResult, String> {
        let workspace = workspace.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            render_project_drawing_sheet_in(request, &workspace)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    pub(super) fn render_project_drawing_sheet_in(
        request: RenderProjectDrawingSheetRequest,
        workspace: &DesktopWorkspace,
    ) -> Result<RenderProjectDrawingSheetResult, String> {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("render_project_drawing_sheet", trace_id.as_deref(), |trace_id| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            let path = crate::project_commands::resolve_project_path(root, &request.project_path)?;
            let storage = cad_container::detect_storage_kind(&path)
                .map_err(|err| format!("cannot detect project container format: {err}"))?;
            let project = match storage {
                cad_container::StorageKind::UnpackedSingleGraphDir => {
                    cad_container::AicadProject::load_directory(&path)
                }
                cad_container::StorageKind::UnpackedShardedDir => {
                    cad_container::AicadProject::load_sharded_directory(&path)
                }
                cad_container::StorageKind::SqliteContainer => {
                    cad_container::AicadProject::load_sqlite(&path)
                }
            }
            .map_err(|err| format!("cannot load project: {err}"))?;

            let mut available_set = std::collections::BTreeSet::new();
            for key in project.graph.blobs.keys() {
                if let Some(id) = key.strip_prefix("drawing:gbt:") {
                    if !id.trim().is_empty() {
                        available_set.insert(id.to_owned());
                    }
                } else if let Some(id) = key.strip_prefix("drawing:")
                    && !id.trim().is_empty()
                {
                    available_set.insert(id.to_owned());
                }
            }
            for id in project.drawings.keys() {
                if !id.trim().is_empty() {
                    available_set.insert(id.clone());
                }
            }
            let available_sheet_ids: Vec<String> = available_set.into_iter().collect();

            let sheet_id = match request.sheet_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => id.to_owned(),
                None => match available_sheet_ids.as_slice() {
                    [only] => only.clone(),
                    [] => return Err("No drawing sheets stored in project".into()),
                    _ => {
                        return Err(format!(
                            "Project has multiple drawing sheets ({}); specify sheetId",
                            available_sheet_ids.join(", ")
                        ));
                    }
                },
            };

            let doc = load_gbt_drawing_doc(&project, &sheet_id)?;
            let resolver = FsAssetResolver::new(root.to_path_buf()).map_err(|err| err.to_string())?;
            let kernel = workspace.kernel.as_ref();
            let mut evaluator = workspace.graph_evaluator();
            evaluator.set_resolver(&resolver);
            let report = evaluator
                .evaluate_project_at_path(&path, Some(root))
                .map_err(|err| format!("Failed to evaluate project geometry for drawing: {err}"))?;
            let solid_ids =
                cad_evaluator::select_terminal_solid_ids(&project.graph, &report.output_solids);
            let cached_snapshot = solid_ids.first().and_then(|id| {
                evaluator
                    .cache()
                    .get(id)
                    .and_then(|node| node.topo_snapshot.clone())
            });
            let eval = cad_evaluator::graph_report_to_evaluation_output(
                &project.graph,
                report,
                kernel,
                0.0,
            );
            if !eval.status_ok {
                let messages: Vec<&str> = eval
                    .diagnostics
                    .iter()
                    .map(|d| d.message.as_str())
                    .collect();
                return Err(format!("Model evaluation failed: {}", messages.join("; ")));
            }
            if eval.solid.faces.is_empty() || !eval.check_report.bbox_mm.is_valid() {
                return Err("Model has no solid geometry for drawing sheet".into());
            }
            let primary_id = solid_ids
                .first()
                .or_else(|| project.graph.outputs.first())
                .ok_or_else(|| "Project has no primary solid output".to_string())?;
            let snapshot = if solid_ids.len() == 1 && !eval.is_assembly {
                cached_snapshot
            } else {
                None
            }
            .unwrap_or_else(|| cad_evaluator::snapshot_topology_from_solid(primary_id, &eval.solid));

            let pdf_options =
                drawing_pdf_options(request.pdf_font_mode.as_deref(), request.locale.clone())?;
            let bundle = if request.include_dxf == Some(true) || request.include_pdf == Some(true) {
                render_drawing_bundle_with_options(
                    &doc,
                    &eval.solid,
                    Some(&snapshot),
                    kernel,
                    &pdf_options,
                )
            } else {
                render_drawing_preview_with_kernel(&doc, &eval.solid, Some(&snapshot), kernel)
            }
            .map_err(|err| {
                cad_observe::sanitize_message(&format!(
                    "cannot render GB/T drawing sheet `{sheet_id}`: {err}"
                ))
            })?;

            let views = collect_rendered_view_meta(&doc);
            let dimensions = collect_rendered_dimension_meta(&doc, &bundle, &views);
            let title_block_meta = collect_title_block_meta(&doc);
            let summary_notes = doc
                .sheet
                .technical_notes
                .as_ref()
                .map(|notes| notes.notes.clone())
                .unwrap_or_default();
            let scale_label = resolve_sheet_scale_label(&doc);
            let dxf = if request.include_dxf == Some(true) {
                Some(bundle.dxf)
            } else {
                None
            };
            let pdf_base64 = if request.include_pdf == Some(true) {
                Some(encode_base64_bytes(&bundle.pdf))
            } else {
                None
            };
            let resolved_dimensions = bundle.resolved_dimensions.len()
                + dimensions
                    .iter()
                    .filter(|dim| dim.view_id.is_some() && dim.status == "resolved")
                    .count();
            let dangling_dimensions = bundle.dangling_dimensions.len();

            Ok(RenderProjectDrawingSheetResult {
                status: "ok",
                sheet_id: doc.sheet.base.sheet_id.clone(),
                title: doc.sheet.base.title.clone(),
                paper_size: doc.sheet.base.paper_size.clone(),
                scale_label,
                svg: bundle.svg,
                dxf,
                pdf_base64,
                resolved_dimensions,
                dangling_dimensions,
                views,
                dimensions,
                available_sheet_ids,
                title_block_meta,
                summary_notes,
                trace_id: Some(trace_id.to_owned()),
            })
        })
    }

    fn decode_gbt_doc_bytes(bytes: &[u8]) -> Option<cad_render::drawing_sheet::GbtDrawingDocument> {
        serde_json::from_slice::<cad_render::drawing_sheet::GbtDrawingDocument>(bytes)
            .ok()
            .or_else(|| {
                serde_json::from_slice::<cad_ir::DrawingSheetExt>(bytes)
                    .ok()
                    .map(cad_render::drawing_sheet::GbtDrawingDocument::from)
            })
            .or_else(|| {
                serde_json::from_slice::<cad_ir::DrawingSheet>(bytes)
                    .ok()
                    .map(|base| {
                        cad_render::drawing_sheet::GbtDrawingDocument::from(
                            cad_ir::DrawingSheetExt {
                                base,
                                extended_views: Vec::new(),
                                tables: Vec::new(),
                                charts: Vec::new(),
                                title_block: None,
                                technical_notes: None,
                                overlays: Vec::new(),
                            },
                        )
                    })
            })
    }

    fn load_gbt_drawing_doc(
        project: &cad_container::AicadProject,
        sheet_id: &str,
    ) -> Result<cad_render::drawing_sheet::GbtDrawingDocument, String> {
        for key in [format!("drawing:gbt:{sheet_id}"), format!("drawing:{sheet_id}")] {
            if let Some(entry) = project.graph.blobs.get(&key)
                && let Some(bytes) = project.blobs.get(&entry.relative_path)
            {
                return decode_gbt_doc_bytes(bytes)
                    .ok_or_else(|| format!("Invalid stored GB/T drawing `{sheet_id}`"));
            }
        }
        if let Some(base) = project.drawings.get(sheet_id) {
            return Ok(cad_render::drawing_sheet::GbtDrawingDocument::from(
                cad_ir::DrawingSheetExt {
                    base: base.clone(),
                    extended_views: Vec::new(),
                    tables: Vec::new(),
                    charts: Vec::new(),
                    title_block: None,
                    technical_notes: None,
                    overlays: Vec::new(),
                },
            ));
        }
        Err(format!("Drawing sheet `{sheet_id}` was not found in project"))
    }

    fn collect_rendered_view_meta(
        doc: &cad_render::drawing_sheet::GbtDrawingDocument,
    ) -> Vec<RenderedSheetViewMeta> {
        let mut out = Vec::new();
        for view in &doc.sheet.base.views {
            let (kind, label) = match &view.kind {
                cad_ir::DrawingViewKind::Front => ("front".to_owned(), "主视".to_owned()),
                cad_ir::DrawingViewKind::Top => ("top".to_owned(), "俯视".to_owned()),
                cad_ir::DrawingViewKind::Right => ("right".to_owned(), "右视".to_owned()),
                cad_ir::DrawingViewKind::Isometric => ("iso".to_owned(), "轴测".to_owned()),
                cad_ir::DrawingViewKind::Section { label, .. } => (
                    "section_aa".to_owned(),
                    if label.trim().is_empty() {
                        view.view_id.clone()
                    } else {
                        format!("剖面 {}", label.trim())
                    },
                ),
                cad_ir::DrawingViewKind::Detail { .. } => {
                    ("detail".to_owned(), "局部放大".to_owned())
                }
            };
            out.push(RenderedSheetViewMeta {
                id: view.view_id.clone(),
                kind,
                label,
            });
        }
        for view in &doc.sheet.extended_views {
            let (kind, label) = match &view.kind {
                cad_ir::ExtendedViewKind::Left => ("left".to_owned(), "左视".to_owned()),
                cad_ir::ExtendedViewKind::Bottom => ("bottom".to_owned(), "仰视".to_owned()),
                cad_ir::ExtendedViewKind::Back => ("back".to_owned(), "后视".to_owned()),
                cad_ir::ExtendedViewKind::Auxiliary { label, .. } => (
                    "auxiliary".to_owned(),
                    if label.trim().is_empty() {
                        "斜视".to_owned()
                    } else {
                        label.trim().to_owned()
                    },
                ),
                cad_ir::ExtendedViewKind::HalfSection { label, .. } => (
                    "half_section".to_owned(),
                    if label.trim().is_empty() {
                        "半剖视".to_owned()
                    } else {
                        format!("半剖 {}", label.trim())
                    },
                ),
                cad_ir::ExtendedViewKind::SteppedSection { label, .. } => (
                    "stepped_section".to_owned(),
                    if label.trim().is_empty() {
                        "阶梯剖视".to_owned()
                    } else {
                        format!("阶梯剖 {}", label.trim())
                    },
                ),
                cad_ir::ExtendedViewKind::LocalSection { label, .. } => (
                    "local_section".to_owned(),
                    if label.trim().is_empty() {
                        "局部剖视".to_owned()
                    } else {
                        format!("局部剖 {}", label.trim())
                    },
                ),
                cad_ir::ExtendedViewKind::RemovedSection { label, .. } => (
                    "removed_section".to_owned(),
                    if label.trim().is_empty() {
                        "移出断面".to_owned()
                    } else {
                        format!("断面 {}", label.trim())
                    },
                ),
            };
            out.push(RenderedSheetViewMeta {
                id: view.view_id.clone(),
                kind,
                label,
            });
        }
        if let Some(fp) = &doc.flat_pattern {
            out.push(RenderedSheetViewMeta {
                id: fp.view_id.clone(),
                kind: "flat_pattern".to_owned(),
                label: if fp.label.trim().is_empty() {
                    "展开图".to_owned()
                } else {
                    fp.label.trim().to_owned()
                },
            });
        }
        out
    }

    fn collect_rendered_dimension_meta(
        doc: &cad_render::drawing_sheet::GbtDrawingDocument,
        bundle: &cad_render::DrawingBundle,
        views: &[RenderedSheetViewMeta],
    ) -> Vec<RenderedSheetDimensionMeta> {
        let default_view = views
            .first()
            .map(|view| view.kind.clone())
            .unwrap_or_else(|| "front".to_owned());
        let view_kind_map: HashMap<&str, &str> = views
            .iter()
            .map(|view| (view.id.as_str(), view.kind.as_str()))
            .collect();
        let mut out = Vec::new();
        let explicit_ids: std::collections::HashSet<&str> = doc
            .explicit_dimensions
            .iter()
            .map(|d| d.id.as_str())
            .collect();
        for (dims, status) in [
            (&bundle.resolved_dimensions, "resolved"),
            (&bundle.dangling_dimensions, "dangling"),
        ] {
            for dim in dims {
                if explicit_ids.contains(dim.id.as_str()) {
                    continue;
                }
                let nominal_mm = dim
                    .text
                    .split_whitespace()
                    .find_map(|tok| tok.trim_start_matches(['⌀', 'R']).parse::<f64>().ok())
                    .unwrap_or(0.0);
                out.push(RenderedSheetDimensionMeta {
                    id: dim.id.clone(),
                    label: dim.label.clone(),
                    nominal_mm,
                    tolerance_text: String::new(),
                    status,
                    topo_ref_id: dim
                        .entity_ids
                        .first()
                        .map(|id| id.0.clone())
                        .unwrap_or_default(),
                    view: default_view.clone(),
                    view_id: None,
                    origin: None,
                    layout_lock: None,
                });
            }
        }
        for exp in &doc.explicit_dimensions {
            let view_kind = exp
                .view_id
                .as_deref()
                .and_then(|id| view_kind_map.get(id).copied())
                .unwrap_or(default_view.as_str())
                .to_owned();
            let tolerance_text = format_tolerance_text(&exp.tolerance);
            let (status, topo_ref_id, origin, layout_lock) = if let Some(binding) = &exp.binding {
                let st = match &binding.state {
                    cad_ir::AssociativeDimState::Resolved => "resolved",
                    cad_ir::AssociativeDimState::Dangling { .. } => "dangling",
                    cad_ir::AssociativeDimState::Ambiguous { .. } => "ambiguous",
                };
                let tref = binding
                    .anchors
                    .first()
                    .and_then(|a| serde_json::to_value(a).ok())
                    .and_then(|v| {
                        v.get("Lineage")
                            .and_then(|l| l.get("ref_id"))
                            .and_then(|r| r.as_str())
                            .or_else(|| v.get("SemanticTag").and_then(|t| t.as_str()))
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                let orig = serde_json::to_value(binding.origin)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned));
                let lock = serde_json::to_value(binding.layout_lock)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned));
                (st, tref, orig, lock)
            } else {
                ("resolved", String::new(), None, None)
            };
            let label = exp.nominal_text.clone().unwrap_or_else(|| {
                let num = if (exp.nominal - exp.nominal.round()).abs() <= 1e-6 {
                    format!("{}", exp.nominal.round() as i64)
                } else {
                    format!("{:.2}", exp.nominal)
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_owned()
                };
                format!(
                    "{}{num}{}",
                    exp.prefix.as_deref().unwrap_or(""),
                    exp.suffix.as_deref().unwrap_or("")
                )
            });
            out.push(RenderedSheetDimensionMeta {
                id: exp.id.clone(),
                label,
                nominal_mm: exp.nominal,
                tolerance_text,
                status,
                topo_ref_id,
                view: view_kind,
                view_id: exp.view_id.clone(),
                origin,
                layout_lock,
            });
        }
        out
    }

    fn format_tolerance_text(tol: &cad_ir::ToleranceSpec) -> String {
        match tol {
            cad_ir::ToleranceSpec::Symmetric { plus_minus_mm } => format!("±{plus_minus_mm}"),
            cad_ir::ToleranceSpec::Limits { upper_mm, lower_mm } => {
                format!("{upper_mm:+}/{lower_mm:+}")
            }
            cad_ir::ToleranceSpec::IsoFit { code, .. } => code.clone(),
            cad_ir::ToleranceSpec::Reference => "REF".to_owned(),
            cad_ir::ToleranceSpec::None => String::new(),
        }
    }

    fn collect_title_block_meta(
        doc: &cad_render::drawing_sheet::GbtDrawingDocument,
    ) -> Option<BTreeMap<String, String>> {
        let mut meta = BTreeMap::new();
        if !doc.sheet.base.paper_size.trim().is_empty() {
            meta.insert("paper_size".to_owned(), doc.sheet.base.paper_size.clone());
        }
        if let Some(tb) = &doc.gbt_title_block {
            for (k, v) in [
                ("organization", tb.organization.as_str()),
                ("part_name", tb.part_name.as_str()),
                ("drawing_number", tb.drawing_number.as_str()),
                ("material", tb.material.as_str()),
                ("stage", tb.stage.as_str()),
                ("scale", tb.scale.as_str()),
                ("designer", tb.designer.as_str()),
                ("checker", tb.checker.as_str()),
                ("approver", tb.approver.as_str()),
            ] {
                if !v.trim().is_empty() {
                    meta.insert(k.to_owned(), v.trim().to_owned());
                }
            }
        }
        if meta.is_empty() { None } else { Some(meta) }
    }

    fn resolve_sheet_scale_label(doc: &cad_render::drawing_sheet::GbtDrawingDocument) -> String {
        if let Some(tb) = &doc.gbt_title_block
            && !tb.scale.trim().is_empty()
        {
            return tb.scale.trim().to_owned();
        }
        if let Some(scale) = doc
            .sheet
            .base
            .views
            .first()
            .map(|view| view.scale)
            .filter(|scale| scale.is_finite() && *scale > 0.0)
        {
            if (scale - 1.0).abs() < 1e-6 {
                return "1:1".to_owned();
            }
            let fmt_ratio = |value: f64| -> String {
                let rounded = (value * 1000.0).round() / 1000.0;
                if (rounded - rounded.round()).abs() < 1e-6 {
                    format!("{:.0}", rounded)
                } else {
                    format!("{rounded}")
                }
            };
            if scale > 1.0 {
                return format!("{}:1", fmt_ratio(scale));
            }
            return format!("1:{}", fmt_ratio(1.0 / scale));
        }
        "1:1".to_owned()
    }

    fn encode_base64_bytes(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as usize;
            let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
            let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
            out.push(TABLE[(b0 >> 2) & 0x3f] as char);
            out.push(TABLE[((b0 & 0x03) << 4) | ((b1 >> 4) & 0x0f)] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((b1 & 0x0f) << 2) | ((b2 >> 6) & 0x03)] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[b2 & 0x3f] as char
            } else {
                '='
            });
        }
        out
    }
}

const DESKTOP_OPEN_PROJECT_EVENT: &str = "desktop://open-project";

mod launch_commands {
    use cad_observe::DisplayEnvironmentProbe;
    use serde::Serialize;
    use tauri::State;

    use crate::launch_args::{PendingOpenProject, PendingOpenProjectState};

    #[derive(Serialize)]
    pub struct DisplayEnvironmentInfo {
        interactive: bool,
        session_label: String,
        warning: Option<String>,
    }

    #[tauri::command]
    pub fn get_display_environment(
        probe: State<'_, DisplayEnvironmentProbe>,
    ) -> DisplayEnvironmentInfo {
        DisplayEnvironmentInfo {
            interactive: probe.interactive,
            session_label: probe.session_label.clone(),
            warning: probe.warning.clone(),
        }
    }

    #[tauri::command]
    pub fn take_pending_open_project(
        state: State<'_, PendingOpenProjectState>,
    ) -> Option<PendingOpenProject> {
        state.take_pending()
    }
}

fn focus_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn publish_native_open(app: &tauri::AppHandle, path: &Path, source: &str) {
    let state = app.state::<PendingOpenProjectState>();
    match launch_args::authorize_native_open_project(&state, path, source) {
        Ok(open) => {
            if let Err(err) = app.emit(DESKTOP_OPEN_PROJECT_EVENT, open) {
                tracing::warn!(error = %err, "Could not emit native project open event");
            }
        }
        Err(err) => tracing::warn!(error = %err, source, "Could not authorize native project open"),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _observe_guard = observe::init();
    let launch = match launch_args::parse_launch_args(std::env::args_os()) {
        Ok(launch) => launch,
        Err(message) => {
            tracing::error!(%message, "Invalid desktop launch arguments");
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let probe = cad_observe::probe_interactive_display();
    match cad_observe::evaluate_display_launch_policy(
        &probe,
        launch.allow_non_interactive,
        std::env::var(cad_observe::ENV_ALLOW_NON_INTERACTIVE_GUI).ok().as_deref(),
    ) {
        DisplayLaunchDecision::Proceed => {}
        DisplayLaunchDecision::Block { code, message } => {
            tracing::error!(code, "{message}");
            eprintln!("[{code}] {message}");
            std::process::exit(2);
        }
        DisplayLaunchDecision::ProceedWithWarning { code, message } => {
            tracing::warn!(code, "{message}");
        }
    }

    tauri::Builder::default()
        .manage(PendingOpenProjectState::default())
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            focus_main_window(app);
            let open_path = launch_args::parse_launch_args(argv).and_then(|launch| {
                launch.open_project
                    .map(|path| launch_args::resolve_forwarded_open_path(path, Path::new(&cwd)))
                    .transpose()
            });
            match open_path {
                Ok(Some(path)) => publish_native_open(app, &path, "single_instance"),
                Ok(None) => {}
                Err(err) => tracing::warn!(error = %err, "Invalid second instance launch arguments"),
            }
        }))
        .plugin(updater::build_updater_plugin())
        .manage(probe)
        .setup(move |app| {
            if let Some(path) = launch.open_project {
                let state = app.state::<PendingOpenProjectState>();
                if let Err(err) = launch_args::authorize_native_open_path(&state, &path) {
                    tracing::warn!(error = %err, "Could not authorize the launch project");
                }
            }
            if let Ok(resource_dir) = app.path().resource_dir() {
                ai_bridge::register_resource_dir(resource_dir.clone());
                let fonts = crate::private_fs::strip_verbatim_prefix(&resource_dir).join("fonts");
                #[cfg(debug_assertions)]
                let font_dir = {
                    let dev_fonts =
                        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../runtime/pdf-fonts");
                    if !fonts.is_dir() && dev_fonts.is_dir() {
                        dev_fonts
                    } else {
                        fonts
                    }
                };
                #[cfg(not(debug_assertions))]
                let font_dir = fonts;
                cad_render::drawing_sheet::register_bundled_font_dir(font_dir);
            }
            // A launcher can explicitly open a project; otherwise use private app storage.
            let root = match std::env::var_os("CAD_STUDIO_WORKSPACE_DIR").filter(|p| !p.is_empty())
            {
                Some(path) => PathBuf::from(path),
                None => app.path().app_data_dir()?.join("workspace"),
            };
            let kernel: Arc<dyn GeometryKernel + Send + Sync> =
                Arc::from(default_brep_kernel() as Box<dyn GeometryKernel + Send + Sync>);
            let workspace = DesktopWorkspace::with_kernel(root, kernel)?;
            let telemetry_state = telemetry::DesktopTelemetryState::default();
            let attach = live_attach::LiveAttachState::with_workspace(workspace.clone())
                .with_mcp_metrics_sink({
                    let t = telemetry_state.clone();
                    Arc::new(move |snapshot| t.record_mcp_snapshot(snapshot))
                });
            app.manage(workspace);
            attach.attach_app(app.handle().clone());
            app.manage(attach);
            app.manage(telemetry_state);
            app.manage(file_drop::PendingFileDrops::default());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::DragDrop(drag_event) = event {
                file_drop::handle_drag_drop_event(window.app_handle(), drag_event);
            }
        })
        .on_webview_event(|webview, event| {
            if let tauri::WebviewEvent::DragDrop(drag_event) = event {
                file_drop::handle_drag_drop_event(webview.app_handle(), drag_event);
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_engine_status,
            launch_commands::get_display_environment,
            launch_commands::take_pending_open_project,
            commands::list_workspace_assets,
            commands::upload_workspace_asset,
            commands::register_workspace_asset_handle,
            commands::verify_kcl_document,
            commands::inspect_workspace_asset,
            commands::analyze_kcl_lsp,
            commands::compile_graph_ir,
            commands::compile_kcl,
            commands::build_cad_artifact,
            commands::build_cad_artifact_binary,
            commands::build_cad_artifact_cms2,
            commands::export_step_ap242,
            commands::cancel_export_step_ap242,
            commands::discard_export_step_ap242,
            commands::export_dxf_drawing,
            commands::cancel_export_dxf_drawing,
            commands::discard_export_dxf_drawing,
            commands::export_drawing_svg,
            commands::cancel_export_drawing_svg,
            commands::discard_export_drawing_svg,
            commands::export_drawing_pdf,
            commands::cancel_export_drawing_pdf,
            commands::discard_export_drawing_pdf,
            commands::export_3mf,
            commands::cancel_export_3mf,
            commands::discard_export_3mf,
            commands::export_exchange_artifact,
            commands::cancel_export_exchange_artifact,
            commands::discard_export_exchange_artifact,
            commands::cancel_active_exports,
            commands::auto_draft_drawing_sheet,
            commands::render_project_drawing_sheet,
            ai_bridge::get_ai_config,
            ai_bridge::get_ai_profiles,
            ai_bridge::save_ai_profiles,
            ai_bridge::test_ai_connection,
            ai_bridge::run_ai_agent,
            ai_bridge::cancel_ai_agent,
            project_commands::init_aicad_project,
            project_commands::inspect_aicad_project,
            project_commands::apply_aicad_patch,
            project_commands::emit_aicad_kcl,
            project_commands::branch_aicad_project,
            project_commands::slice_aicad_context,
            project_commands::vacuum_aicad_project,
            project_commands::pack_and_go_aicad_project,
            project_commands::open_aicad_document,
            project_commands::import_aicad_document,
            project_commands::import_dropped_aicad_document,
            project_commands::save_aicad_document,
            project_commands::undo_aicad_container,
            session_commands::fetch_tree_slice,
            session_commands::search_assembly_tree,
            session_commands::fetch_hlod_chunk,
            session_commands::fetch_interface_digest,
            live_attach::live_attach_start,
            live_attach::live_attach_stop,
            live_attach::live_attach_close_document,
            live_attach::live_attach_active_project,
            live_attach::live_attach_update_selection,
            live_attach::live_attach_get_status,
            live_attach::live_attach_apply_ui_commands,
            live_attach::live_attach_issue_approval,
            live_attach::live_attach_revoke_branch_approvals,
            live_attach::live_attach_clear_approvals,
            mcp_setup::get_mcp_setup_info,
            mcp_setup::write_workspace_mcp_config,
            updater::get_app_updater_info,
            updater::check_app_update,
            updater::install_app_update,
            observe::record_ui_log,
            telemetry::get_privacy_settings,
            telemetry::update_privacy_settings,
            telemetry::reset_install_id,
            telemetry::submit_telemetry_rollup,
            telemetry::preview_telemetry_sample,
            telemetry::export_diagnostic_bundle,
            telemetry::export_usage_summary,
            telemetry::get_local_log_stats,
            telemetry::clear_local_logs,
            commands::window_minimize,
            commands::window_toggle_maximize,
            commands::window_is_maximized,
            commands::window_close,
            commands::window_start_dragging,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, _event| {
            // Finder delivers associated files as native file URLs, including on cold launch.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls, .. } = _event {
                if let Some(path) = urls.iter().find_map(|url| url.to_file_path().ok()) {
                    focus_main_window(_app);
                    publish_native_open(_app, &path, "file_association");
                }
            }
        });
}
