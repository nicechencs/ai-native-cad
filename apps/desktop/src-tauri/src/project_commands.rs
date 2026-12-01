//! Sandboxed Tauri commands for hybrid `.aicad` project containers.
//!
//! Workspace project paths are relative to the root authorized by the desktop host.
//! Document open, inspect, and save also accept individual native open paths.
//! Check the host allowlist before making any filesystem calls on external paths.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cad_container::manifest::DEFAULT_KCL_VIEW_PATH;
use cad_container::sqlite::CommittedBranchSnapshot;
use cad_container::{
    AicadProject, CacheStatus, ContainerError, ContainerManifest, KclProjectionPolicy,
    LazyProjectReader, OplogActor, SqliteContainer, StorageKind,
    apply_patch_in_place_with_expected_seq, detect_storage_kind, pack_and_go, vacuum_container,
};

pub use cad_container::{
    BranchInfo, BranchPurpose, BranchStatus, BundledRefEntry, DocumentKind, KernelFingerprint,
    PackAndGoReport, VacuumReport,
};
use cad_ir::{
    CanonicalGraph, ContextSliceOptions, GraphPatch, IrNode, IrType, IrValue, LengthUnit, NodeId,
    NodeKind, NodeState, OUTPUT_PORT, ParamId, ParameterDef, Quantity, extract_context_slice,
};
use cad_kcl_bridge::{diff_graphs, emit_kcl, parse_any_kcl_to_graph};
use cad_kernel_occt::GeometryKernel;
use serde::{Deserialize, Serialize};
use tauri::{Manager, State};

use crate::{DesktopWorkspace, launch_args::PendingOpenProjectState};

const MAX_PROJECT_PATH_LEN: usize = 512;

static PROJECT_WRITE_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

fn canonical_lock_key(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if let Some(parent) = path.parent()
        && let Ok(canon_parent) = fs::canonicalize(parent)
        && let Some(name) = path.file_name()
    {
        return canon_parent.join(name);
    }
    path.to_path_buf()
}

fn project_write_mutex(path: &Path) -> Arc<Mutex<()>> {
    let key = canonical_lock_key(path);
    let map = PROJECT_WRITE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn format_project_cas_err(prefix: &str, err: ContainerError) -> String {
    match err {
        ContainerError::RevisionConflict { expected, actual }
        | ContainerError::BranchRevisionConflict {
            expected, actual, ..
        } => format!(
            "E409_REVISION_CONFLICT: {prefix}: expected seq {expected}, actual seq {actual}"
        ),
        ContainerError::ActiveBranchConflict { expected, actual } => {
            format!(
                "E409_REVISION_CONFLICT: {prefix}: expected branch `{expected}`, actual branch `{actual}`"
            )
        }
        other => format!("{prefix}: {other}"),
    }
}
const MAX_PATCH_BYTES: usize = 1024 * 1024;
const MAX_PROJECT_NAME_LEN: usize = 200;
const MAX_BRANCH_NAME_LEN: usize = 128;
const MAX_FOCUS_NODES: usize = 256;
const MAX_NODE_ID_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AicadProjectCreated {
    pub status: &'static str,
    pub project_name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AicadProjectSummary {
    pub status: &'static str,
    pub project_name: String,
    pub format_version: u32,
    pub ir_schema_version: u32,
    pub active_branch: String,
    pub node_count: usize,
    pub parameter_count: usize,
    pub blob_count: usize,
    pub external_ref_count: usize,
    pub pmi_count: usize,
    pub bom_count: usize,
    pub drawing_count: usize,
    pub node_brep_cache_count: usize,
    pub bundled_ref_count: usize,
    pub cache_status: &'static str,
    pub storage: &'static str,
    pub blobs_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AicadPatchApplied {
    pub status: &'static str,
    pub patch_id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oplog_seq: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AicadBranchResponse {
    pub status: &'static str,
    pub action: String,
    pub active_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branches: Option<Vec<BranchInfo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AicadContextSliceResponse {
    pub status: &'static str,
    pub focus_nodes: Vec<String>,
    pub kept_node_count: usize,
    pub total_node_count: usize,
    pub graph: CanonicalGraph,
    pub kcl: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AicadPackAndGoResponse {
    pub status: &'static str,
    pub output_path: String,
    pub bundled_count: usize,
    pub locked_hashes: BTreeMap<String, String>,
    pub bundled_refs: Vec<BundledRefEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InitAicadProjectRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub project_path: String,
    pub project_name: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InspectAicadProjectRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub project_path: String,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApplyAicadPatchRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub project_path: String,
    pub patch: GraphPatch,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default, alias = "expectedSeq")]
    pub expected_seq: Option<i64>,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EmitAicadKclRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub project_path: String,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BranchAicadProjectRequest {
    #[serde(default, alias = "traceId")]
    pub trace_id: Option<String>,
    #[serde(alias = "projectPath")]
    pub project_path: String,
    pub action: String,
    #[serde(default, alias = "branchName", alias = "branch")]
    pub branch_name: Option<String>,
    #[serde(default, alias = "fromBranch")]
    pub from_branch: Option<String>,
    #[serde(default)]
    pub purpose: Option<String>,
    #[serde(default, alias = "toSeq")]
    pub to_seq: Option<i64>,
    #[serde(
        default,
        alias = "branchRevision",
        alias = "expected_branch_revision",
        alias = "expectedBranchRevision",
        alias = "expected_seq",
        alias = "expectedSeq"
    )]
    pub branch_revision: Option<u64>,
    #[serde(
        default,
        alias = "mainRevision",
        alias = "expected_main_revision",
        alias = "expectedMainRevision"
    )]
    pub main_revision: Option<u64>,
    #[serde(default, alias = "workspaceRoot")]
    pub workspace_root: Option<String>,
}

const fn default_slice_depth() -> usize {
    1
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct SliceAicadContextRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub project_path: String,
    pub focus_nodes: Vec<String>,
    #[serde(default = "default_slice_depth")]
    pub upstream_depth: usize,
    #[serde(default = "default_slice_depth")]
    pub downstream_depth: usize,
    #[serde(default = "default_true")]
    pub ensure_valid_closure: bool,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VacuumAicadProjectRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub project_path: String,
    #[serde(default)]
    pub keep_recent_oplog: Option<usize>,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PackAndGoAicadProjectRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub project_path: String,
    pub output_path: String,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[tauri::command]
pub async fn init_aicad_project(
    request: InitAicadProjectRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<AicadProjectCreated, String> {
    let workspace = workspace.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("init_aicad_project", request.trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            init_aicad_project_with_format(
                root,
                &request.project_path,
                &request.project_name,
                request.format.as_deref(),
                &current_kernel(&workspace),
            )
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn inspect_aicad_project<R: tauri::Runtime>(
    request: InspectAicadProjectRequest,
    app: tauri::AppHandle<R>,
) -> Result<AicadProjectSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("inspect_aicad_project", request.trace_id.as_deref(), |_| {
            let workspace = app.state::<DesktopWorkspace>();
            let native = app.state::<PendingOpenProjectState>();
            let root = workspace.authorized_root(request.workspace_root.as_deref())?;
            let path = DocumentPath::resolve(root, &request.project_path, Some(&native))?;
            inspect_aicad_project_at(&path.disk, &current_kernel(&workspace))
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn apply_aicad_patch(
    request: ApplyAicadPatchRequest,
    workspace: State<'_, DesktopWorkspace>,
    attach: State<'_, crate::live_attach::LiveAttachState>,
) -> Result<AicadPatchApplied, String> {
    let workspace = workspace.inner().clone();
    let attach = attach.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("apply_aicad_patch", request.trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            let applied = apply_aicad_patch_with_expected_seq(
                root,
                &request.project_path,
                &request.patch,
                request.branch.as_deref(),
                request.expected_seq,
            )?;
            crate::commands::cancel_workspace_exports(root);
            if applied.oplog_seq.is_some() {
                let disk_path = resolve_project_path(root, &request.project_path)?;
                attach.refresh_if_attached(&disk_path)?;
            }
            Ok(applied)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn emit_aicad_kcl(
    request: EmitAicadKclRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<String, String> {
    let workspace = workspace.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("emit_aicad_kcl", request.trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            emit_aicad_kcl_in(root, &request.project_path)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn branch_aicad_project(
    request: BranchAicadProjectRequest,
    workspace: State<'_, DesktopWorkspace>,
    attach: State<'_, crate::live_attach::LiveAttachState>,
) -> Result<AicadBranchResponse, String> {
    let workspace = workspace.inner().clone();
    let attach = attach.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("branch_aicad_project", request.trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            branch_aicad_project_with_attach(root, &request, Some(&attach), Some(&workspace))
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn slice_aicad_context(
    request: SliceAicadContextRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<AicadContextSliceResponse, String> {
    let workspace = workspace.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("slice_aicad_context", request.trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            slice_aicad_context_in(root, &request)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn vacuum_aicad_project(
    request: VacuumAicadProjectRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<VacuumReport, String> {
    let workspace = workspace.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("vacuum_aicad_project", request.trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            vacuum_aicad_project_in(root, &request.project_path, request.keep_recent_oplog)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn pack_and_go_aicad_project(
    request: PackAndGoAicadProjectRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<AicadPackAndGoResponse, String> {
    let workspace = workspace.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced(
            "pack_and_go_aicad_project",
            request.trace_id.as_deref(),
            |_| {
                let root = workspace.root_for(request.workspace_root.as_deref())?;
                pack_and_go_aicad_project_in(root, &request.project_path, &request.output_path)
            },
        )
    })
    .await
    .map_err(|err| err.to_string())?
}

pub fn init_aicad_project_in(
    workspace_root: &Path,
    project_path: &str,
    project_name: &str,
    kernel: &KernelFingerprint,
) -> Result<AicadProjectCreated, String> {
    init_aicad_project_with_format(workspace_root, project_path, project_name, None, kernel)
}

pub fn init_aicad_project_with_format(
    workspace_root: &Path,
    project_path: &str,
    project_name: &str,
    format: Option<&str>,
    kernel: &KernelFingerprint,
) -> Result<AicadProjectCreated, String> {
    let storage = ProjectStorage::parse_format(format)?;
    let path = resolve_project_path(workspace_root, project_path)?;
    let project_name = validated_project_name(project_name)?;
    let relative = display_project_path(project_path)?;
    storage.ensure_init_target_available(&path)?;

    let graph = starter_graph()?;
    let mut manifest = ContainerManifest::new(project_name.clone(), kernel.clone());
    manifest.document_kind = cad_container::DocumentKind::infer_from_graph(&graph);
    let mut project = AicadProject::new(manifest, graph);
    project.kcl_view = Some(emit_kcl(&project.graph).map_err(|err| err.to_string())?);
    storage
        .save(&project, &path)
        .map_err(|err| format!("cannot create project: {err}"))?;
    Ok(AicadProjectCreated {
        status: "ok",
        project_name,
        path: relative,
    })
}

pub fn inspect_aicad_project_in(
    workspace_root: &Path,
    project_path: &str,
    kernel: &KernelFingerprint,
) -> Result<AicadProjectSummary, String> {
    inspect_aicad_project_at(&resolve_project_path(workspace_root, project_path)?, kernel)
}

fn inspect_aicad_project_at(
    path: &Path,
    kernel: &KernelFingerprint,
) -> Result<AicadProjectSummary, String> {
    let reader =
        LazyProjectReader::open(path).map_err(|err| format!("cannot load project: {err}"))?;
    for blob in reader.graph().blobs.values() {
        reader
            .stream_blob(&blob.handle.0, &mut io::sink())
            .map_err(|err| format!("cannot verify project blobs: {err}"))?;
    }
    let summary = reader.inspect_summary(kernel);
    Ok(AicadProjectSummary {
        status: "ok",
        project_name: summary.project_name,
        format_version: summary.format_version,
        ir_schema_version: summary.ir_schema_version,
        active_branch: summary.active_branch,
        node_count: summary.node_count,
        parameter_count: summary.parameter_count,
        blob_count: summary.blob_count,
        external_ref_count: summary.external_ref_count,
        pmi_count: summary.pmi_count,
        bom_count: summary.bom_count,
        drawing_count: summary.drawing_count,
        node_brep_cache_count: summary.node_brep_cache_count,
        bundled_ref_count: summary.bundled_ref_count,
        cache_status: cache_status_name(&summary.cache_status),
        storage: storage_kind_name(summary.storage_kind),
        blobs_verified: true,
    })
}

pub fn apply_aicad_patch_in(
    workspace_root: &Path,
    project_path: &str,
    patch_json: &str,
) -> Result<AicadPatchApplied, String> {
    apply_aicad_patch_on_branch_in(workspace_root, project_path, patch_json, None)
}

pub fn apply_aicad_patch_on_branch_in(
    workspace_root: &Path,
    project_path: &str,
    patch_json: &str,
    branch: Option<&str>,
) -> Result<AicadPatchApplied, String> {
    if patch_json.len() > MAX_PATCH_BYTES {
        return Err("Patch must be at most 1 MiB".into());
    }
    let patch: GraphPatch =
        serde_json::from_str(patch_json).map_err(|err| format!("cannot parse patch: {err}"))?;
    apply_aicad_patch_with(workspace_root, project_path, &patch, branch)
}

pub fn emit_aicad_kcl_in(workspace_root: &Path, project_path: &str) -> Result<String, String> {
    let path = resolve_project_path(workspace_root, project_path)?;
    with_project_graph(&path, |graph| {
        emit_kcl(graph).map_err(|err| format!("cannot emit KCL: {err}"))
    })
}

pub fn branch_aicad_project_in(
    workspace_root: &Path,
    request: &BranchAicadProjectRequest,
) -> Result<AicadBranchResponse, String> {
    branch_aicad_project_with_attach(workspace_root, request, None, None)
}

fn branch_aicad_project_with_attach(
    workspace_root: &Path,
    request: &BranchAicadProjectRequest,
    attach: Option<&crate::live_attach::LiveAttachState>,
    workspace: Option<&DesktopWorkspace>,
) -> Result<AicadBranchResponse, String> {
    let path = resolve_project_path(workspace_root, &request.project_path)?;
    let storage = ProjectStorage::detect(&path)?;
    if storage != ProjectStorage::Sqlite {
        return Err("Branch operations require a SQLite .aicad container".into());
    }
    let action = request.action.trim();
    if matches!(action, "diff" | "commit_preview" | "discard_preview") {
        let raw_name = request
            .branch_name
            .as_deref()
            .ok_or_else(|| format!("{action} requires `branch_name`"))?;
        let branch_name = validated_branch_name(raw_name)?;
        use crate::live_attach::{
            LiveAttachDispatchResult, PreviewRevisions, preview_branch_action,
        };
        let expected = PreviewRevisions {
            branch_revision: request.branch_revision,
            main_revision: request.main_revision,
        }
        .with_fallback(
            attach
                .and_then(|host| host.preview_revision(&path, &branch_name))
                .unwrap_or_default(),
        );
        let dispatch = attach.map_or(LiveAttachDispatchResult::NotAttached, |host| {
            host.try_preview_branch_action_checked(&path, action, &branch_name, expected)
        });
        let outcome = match dispatch {
            LiveAttachDispatchResult::Handled(result) => result?,
            LiveAttachDispatchResult::NotAttached => {
                preview_branch_action(&path, workspace_root, action, &branch_name, expected, workspace)?
            }
            LiveAttachDispatchResult::BusyOrTimedOut(message) => return Err(message),
        };
        if action == "commit_preview" {
            crate::commands::cancel_workspace_exports(workspace_root);
        }
        if let Some(host) = attach {
            host.remember_preview_revision(&path, &branch_name, outcome.revisions);
        }
        return Ok(AicadBranchResponse {
            status: "ok",
            action: action.to_owned(),
            active_branch: outcome.active_branch,
            branch: None,
            branches: None,
            head_seq: None,
            node_count: None,
            diff: outcome.diff,
            revision: Some(outcome.revision),
            branch_revision: outcome.revisions.branch_revision,
            main_revision: outcome.revisions.main_revision,
        });
    }

    let mut container =
        SqliteContainer::open(&path).map_err(|err| format!("cannot open SQLite project: {err}"))?;

    match action {
        "list" => {
            let active_branch = container
                .active_branch()
                .map_err(|err| format!("cannot read active branch: {err}"))?;
            let branches = container
                .list_branches()
                .map_err(|err| format!("cannot list branches: {err}"))?;
            Ok(AicadBranchResponse {
                status: "ok",
                action: "list".to_owned(),
                active_branch,
                branch: None,
                branches: Some(branches),
                head_seq: None,
                node_count: None,
                diff: None,
                revision: None,
                branch_revision: None,
                main_revision: None,
            })
        }
        "create" => {
            let raw_name = request
                .branch_name
                .as_deref()
                .ok_or_else(|| "create requires `branch_name`".to_string())?;
            let branch_name = validated_branch_name(raw_name)?;
            let from_branch = request
                .from_branch
                .as_deref()
                .map(validated_branch_name)
                .transpose()?;
            let info = match request.purpose.as_deref() {
                None => container.create_branch(&branch_name, from_branch.as_deref()),
                Some(raw_purpose) => {
                    let purpose = parse_branch_purpose(raw_purpose)?;
                    container.create_branch_with_purpose(
                        &branch_name,
                        from_branch.as_deref(),
                        purpose,
                    )
                }
            }
            .map_err(|err| format!("cannot create branch `{branch_name}`: {err}"))?;
            let active_branch = container
                .active_branch()
                .map_err(|err| format!("cannot read active branch: {err}"))?;
            drop(container);
            if let Some(attach) = attach {
                attach.refresh_branch_status_if_attached(&path);
            }
            let head_seq = info.head_seq;
            Ok(AicadBranchResponse {
                status: "ok",
                action: "create".to_owned(),
                active_branch,
                branch: Some(info),
                branches: None,
                head_seq: Some(head_seq),
                node_count: None,
                diff: None,
                revision: None,
                branch_revision: None,
                main_revision: None,
            })
        }
        "checkout" => {
            let raw_name = request
                .branch_name
                .as_deref()
                .ok_or_else(|| "checkout requires `branch_name`".to_string())?;
            let branch_name = validated_branch_name(raw_name)?;
            let graph = container
                .checkout_branch(&branch_name)
                .map_err(|err| format!("cannot checkout branch `{branch_name}`: {err}"))?;
            drop(container);
            crate::commands::cancel_workspace_exports(workspace_root);
            if let Some(attach) = attach {
                attach.refresh_if_attached(&path)?;
            }
            Ok(AicadBranchResponse {
                status: "ok",
                action: "checkout".to_owned(),
                active_branch: branch_name,
                branch: None,
                branches: None,
                head_seq: None,
                node_count: Some(graph.nodes.len()),
                diff: None,
                revision: None,
                branch_revision: None,
                main_revision: None,
            })
        }
        "rollback" => {
            let target_seq = request
                .to_seq
                .ok_or_else(|| "rollback requires `to_seq`".to_string())?;
            if target_seq < 0 {
                return Err("`to_seq` must be a non-negative sequence number".into());
            }
            let target_branch = match request.branch_name.as_deref() {
                Some(raw) => validated_branch_name(raw)?,
                None => container
                    .active_branch()
                    .map_err(|err| format!("cannot read active branch: {err}"))?,
            };
            let graph = container
                .rollback_branch_to_seq(&target_branch, target_seq)
                .map_err(|err| {
                    format!("cannot rollback branch `{target_branch}` to seq {target_seq}: {err}")
                })?;
            let active_branch = container
                .active_branch()
                .map_err(|err| format!("cannot read active branch: {err}"))?;
            drop(container);
            crate::commands::cancel_workspace_exports(workspace_root);
            if let Some(attach) = attach {
                attach.refresh_if_attached(&path)?;
            }
            Ok(AicadBranchResponse {
                status: "ok",
                action: "rollback".to_owned(),
                active_branch,
                branch: None,
                branches: None,
                head_seq: Some(target_seq),
                node_count: Some(graph.nodes.len()),
                diff: None,
                revision: None,
                branch_revision: None,
                main_revision: None,
            })
        }
        other => Err(format!(
            "Unsupported branch action `{other}`; expected list, create, checkout, rollback, diff, commit_preview, or discard_preview"
        )),
    }
}

pub fn slice_aicad_context_in(
    workspace_root: &Path,
    request: &SliceAicadContextRequest,
) -> Result<AicadContextSliceResponse, String> {
    let path = resolve_project_path(workspace_root, &request.project_path)?;
    if request.focus_nodes.is_empty() || request.focus_nodes.len() > MAX_FOCUS_NODES {
        return Err(format!(
            "`focus_nodes` must contain between 1 and {MAX_FOCUS_NODES} node IDs"
        ));
    }
    let mut focus_ids = Vec::with_capacity(request.focus_nodes.len());
    let mut focus_names = Vec::with_capacity(request.focus_nodes.len());
    for raw_id in &request.focus_nodes {
        let trimmed = raw_id.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_NODE_ID_LEN
            || trimmed.chars().any(|ch| ch.is_control())
        {
            return Err("Invalid node identifier in `focus_nodes`".into());
        }
        focus_names.push(trimmed.to_owned());
        focus_ids.push(NodeId::from(trimmed));
    }

    let options = ContextSliceOptions {
        focus_nodes: focus_ids,
        upstream_depth: request.upstream_depth,
        downstream_depth: request.downstream_depth,
        ensure_valid_closure: request.ensure_valid_closure,
    };
    let (sliced, total_node_count) = with_project_graph(&path, |graph| {
        let sliced = extract_context_slice(graph, &options)
            .map_err(|err| format!("cannot slice context: {err}"))?;
        Ok((sliced, graph.nodes.len()))
    })?;
    let kcl = if options.ensure_valid_closure {
        emit_kcl(&sliced).map_err(|err| format!("cannot emit sliced KCL: {err}"))?
    } else {
        emit_kcl(&sliced).unwrap_or_default()
    };
    let kept_node_count = sliced.nodes.len();

    Ok(AicadContextSliceResponse {
        status: "ok",
        focus_nodes: focus_names,
        kept_node_count,
        total_node_count,
        graph: sliced,
        kcl,
    })
}

pub fn vacuum_aicad_project_in(
    workspace_root: &Path,
    project_path: &str,
    keep_recent_oplog: Option<usize>,
) -> Result<VacuumReport, String> {
    let path = resolve_project_path(workspace_root, project_path)?;
    vacuum_container(&path, keep_recent_oplog)
        .map_err(|err| format!("cannot vacuum project: {err}"))
}

pub fn pack_and_go_aicad_project_in(
    workspace_root: &Path,
    project_path: &str,
    output_path: &str,
) -> Result<AicadPackAndGoResponse, String> {
    let root = real_workspace_dir(workspace_root)?;
    let src_path = resolve_project_path(&root, project_path)?;
    let out_path = resolve_project_path(&root, output_path)?;
    if src_path == out_path {
        return Err("Pack-and-Go `output_path` must differ from `project_path`".into());
    }
    ensure_init_file_available(&out_path)?;
    let relative_out = display_project_path(output_path)?;
    let report = pack_and_go(&src_path, &root, &out_path)
        .map_err(|err| format!("cannot pack-and-go project: {err}"))?;
    Ok(AicadPackAndGoResponse {
        status: "ok",
        output_path: relative_out,
        bundled_count: report.bundled_count,
        locked_hashes: report.locked_hashes,
        bundled_refs: report.bundled_refs,
    })
}

fn apply_aicad_patch_with(
    workspace_root: &Path,
    project_path: &str,
    patch: &GraphPatch,
    branch: Option<&str>,
) -> Result<AicadPatchApplied, String> {
    apply_aicad_patch_with_expected_seq(workspace_root, project_path, patch, branch, None)
}

fn apply_aicad_patch_with_expected_seq(
    workspace_root: &Path,
    project_path: &str,
    patch: &GraphPatch,
    branch: Option<&str>,
    expected_seq: Option<i64>,
) -> Result<AicadPatchApplied, String> {
    if let Some(exp) = expected_seq
        && exp < 0
    {
        return Err(format!(
            "E409_REVISION_CONFLICT: expected seq {exp} cannot be negative"
        ));
    }
    let path = resolve_project_path(workspace_root, project_path)?;
    let write_mutex = project_write_mutex(&path);
    let _write_guard = write_mutex.lock().unwrap_or_else(|e| e.into_inner());
    let relative = display_project_path(project_path)?;
    let branch_name = branch.map(validated_branch_name).transpose()?;
    let storage = ProjectStorage::detect(&path)?;

    if storage == ProjectStorage::Sqlite {
        let cas_expected = expected_seq.map(|v| u64::try_from(v).unwrap_or(0));
        let entry = apply_patch_in_place_with_expected_seq(
            &path,
            patch,
            branch_name.as_deref(),
            OplogActor::HumanGui,
            cas_expected,
        )
        .map_err(|err| {
            format_project_cas_err(&format!("cannot apply patch `{}`", patch.patch_id), err)
        })?;
        return Ok(AicadPatchApplied {
            status: "ok",
            patch_id: patch.patch_id.clone(),
            path: relative,
            branch_name: Some(entry.branch_name),
            oplog_seq: Some(entry.seq),
        });
    }

    if branch_name.as_deref().is_some_and(|name| name != "main") {
        return Err("Named branches require a SQLite .aicad container".into());
    }

    let mut project = storage.load(&path)?;
    project
        .graph
        .apply_patch(patch)
        .map_err(|err| format!("cannot apply patch `{}`: {err}", patch.patch_id))?;
    match project.manifest.kcl_projection_policy {
        KclProjectionPolicy::MaterializedSynced => {
            project.manifest.kcl_view = Some(DEFAULT_KCL_VIEW_PATH.to_owned());
            project.kcl_view = Some(
                emit_kcl(&project.graph)
                    .map_err(|err| format!("cannot refresh KCL view: {err}"))?,
            );
        }
        KclProjectionPolicy::OnDemandDynamic => {
            project.manifest.kcl_view = None;
            project.kcl_view = None;
        }
    }
    storage
        .save(&project, &path)
        .map_err(|err| format!("cannot save project: {err}"))?;
    Ok(AicadPatchApplied {
        status: "ok",
        patch_id: patch.patch_id.clone(),
        path: relative,
        branch_name: None,
        oplog_seq: None,
    })
}

pub(crate) struct ExportStage(PathBuf);

impl ExportStage {
    pub(crate) fn new(root: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(
                ".aicad-desktop-export-{}-{sequence}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(format!("Cannot stage export: {err}")),
            }
        }
    }

    pub(crate) fn output(&self, name: &str) -> PathBuf {
        self.0.join("output").join(name)
    }

    pub(crate) fn save_source_snapshot(
        &self,
        workspace: &DesktopWorkspace,
        source: &str,
    ) -> Result<PathBuf, String> {
        let graph = parse_any_kcl_to_graph(source).map_err(|err| err.to_string())?;
        let mut manifest = ContainerManifest::new(&graph.graph_id, current_kernel(workspace));
        manifest.kcl_projection_policy = KclProjectionPolicy::OnDemandDynamic;
        let project = AicadProject::new(manifest, graph);
        let snapshot = self.0.join("source.aicad");
        project
            .save_sqlite(&snapshot)
            .map_err(|err| err.to_string())?;
        Ok(snapshot)
    }
}

impl Drop for ExportStage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn current_kernel(workspace: &DesktopWorkspace) -> KernelFingerprint {
    KernelFingerprint::new(
        GeometryKernel::backend_name(workspace.kernel.as_ref()),
        env!("CARGO_PKG_VERSION"),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectStorage {
    Directory,
    ShardedDirectory,
    Sqlite,
}

impl ProjectStorage {
    fn parse_format(format: Option<&str>) -> Result<Self, String> {
        match format.map(str::trim) {
            None | Some("directory") => Ok(Self::Directory),
            Some("sharded_directory" | "sharded-dir") => Ok(Self::ShardedDirectory),
            Some("sqlite") => Ok(Self::Sqlite),
            Some(other) => Err(format!(
                "Unsupported project format `{other}`; expected directory, sharded_directory, or sqlite"
            )),
        }
    }

    fn detect(path: &Path) -> Result<Self, String> {
        let metadata = fs::symlink_metadata(path)
            .map_err(|_| format!("cannot access project `{}`", display_leaf(path)))?;
        if is_reparse_point(&metadata) {
            return Err(outside_workspace());
        }
        match detect_storage_kind(path) {
            Ok(StorageKind::UnpackedSingleGraphDir) => Ok(Self::Directory),
            Ok(StorageKind::UnpackedShardedDir) => Ok(Self::ShardedDirectory),
            Ok(StorageKind::SqliteContainer) => Ok(Self::Sqlite),
            Err(err) => Err(format!(
                "cannot detect project container format at `{}`: {err}",
                display_leaf(path)
            )),
        }
    }

    fn ensure_init_target_available(self, path: &Path) -> Result<(), String> {
        match self {
            Self::Directory | Self::ShardedDirectory => ensure_init_directory_available(path),
            Self::Sqlite => ensure_init_file_available(path),
        }
    }

    fn load(self, path: &Path) -> Result<AicadProject, String> {
        match self {
            Self::Directory => AicadProject::load_directory(path),
            Self::ShardedDirectory => AicadProject::load_sharded_directory(path),
            Self::Sqlite => AicadProject::load_sqlite(path),
        }
        .map_err(|err| format!("cannot load project: {err}"))
    }

    fn save(self, project: &AicadProject, path: &Path) -> Result<(), String> {
        match self {
            Self::Directory => project.save_directory(path),
            Self::ShardedDirectory => project.save_sharded_directory(path),
            Self::Sqlite => project.save_sqlite(path),
        }
        .map_err(|err| err.to_string())
    }
}

fn load_sqlite_project_lazy(path: &Path) -> Result<AicadProject, String> {
    SqliteContainer::open(path)
        .and_then(|container| container.load_project_lazy())
        .map_err(|err| format!("cannot load project: {err}"))
}

fn with_project_graph<T>(
    path: &Path,
    read: impl FnOnce(&CanonicalGraph) -> Result<T, String>,
) -> Result<T, String> {
    match ProjectStorage::detect(path)? {
        ProjectStorage::Sqlite => read(&load_sqlite_project_lazy(path)?.graph),
        ProjectStorage::Directory | ProjectStorage::ShardedDirectory => {
            let reader = LazyProjectReader::open(path)
                .map_err(|err| format!("cannot load project: {err}"))?;
            read(reader.graph())
        }
    }
}

const fn storage_kind_name(kind: StorageKind) -> &'static str {
    match kind {
        StorageKind::UnpackedSingleGraphDir => "directory",
        StorageKind::UnpackedShardedDir => "sharded_directory",
        StorageKind::SqliteContainer => "sqlite",
    }
}

fn cache_status_name(status: &CacheStatus) -> &'static str {
    match status {
        CacheStatus::FreshExactMatch => "fresh_exact_match",
        CacheStatus::KernelVersionDrift { .. } => "kernel_version_drift",
        CacheStatus::GraphModified => "graph_modified",
        CacheStatus::Missing => "missing",
    }
}

fn starter_graph() -> Result<CanonicalGraph, String> {
    let mut graph = CanonicalGraph::new("main");
    let mut inputs_for_box = BTreeMap::new();
    for (name, value) in [("width", 20.0), ("height", 10.0), ("depth", 15.0)] {
        let value = Quantity::length(value, LengthUnit::Mm).map_err(|err| err.to_string())?;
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

fn validated_project_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > MAX_PROJECT_NAME_LEN
        || name.chars().any(|ch| ch.is_control())
        || name.contains(['/', '\\', ':'])
    {
        return Err("Project name must be a short label without path separators".into());
    }
    Ok(name.to_owned())
}

fn validated_branch_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > MAX_BRANCH_NAME_LEN
        || name.starts_with('-')
        || name.contains("..")
        || name.contains('\\')
        || name.chars().any(|ch| ch.is_control())
    {
        return Err("Invalid branch name".into());
    }
    Ok(name.to_owned())
}

fn parse_branch_purpose(raw: &str) -> Result<BranchPurpose, String> {
    match raw.trim() {
        "main" => Ok(BranchPurpose::Main),
        "user" => Ok(BranchPurpose::User),
        "ai_candidate" => Ok(BranchPurpose::AiCandidate),
        other => Err(format!(
            "Unsupported branch purpose `{other}`; expected user or ai_candidate"
        )),
    }
}

fn ensure_init_directory_available(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if is_reparse_point(&metadata) {
                return Err(outside_workspace());
            }
            if !metadata.is_dir() {
                return Err("Project path already exists and is not a directory".into());
            }
            let mut entries = fs::read_dir(path)
                .map_err(|err| format!("cannot read project directory: {err}"))?;
            if entries.next().is_some() {
                return Err("Project directory is not empty".into());
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot access project path: {error}")),
    }
}

fn ensure_init_file_available(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if is_reparse_point(&metadata) {
                return Err(outside_workspace());
            }
            Err("Project target path already exists".into())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("cannot create parent directory: {err}"))?;
            }
            Ok(())
        }
        Err(error) => Err(format!("cannot access project path: {error}")),
    }
}

fn display_project_path(project_path: &str) -> Result<String, String> {
    Ok(normalized_relative(project_path)?.join("/"))
}

fn display_leaf(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project")
        .to_owned()
}

/// Join `project_path` onto an authorized workspace root.
///
/// `..`, absolute paths, Windows drive prefixes, null bytes, and symlink or
/// junction escapes are rejected before any canonicalization of the untrusted path.
pub fn resolve_project_path(workspace_root: &Path, project_path: &str) -> Result<PathBuf, String> {
    let relative = normalized_relative(project_path)?;
    let root = real_workspace_dir(workspace_root)?;
    let mut resolved = root.clone();
    for (index, component) in relative.iter().enumerate() {
        resolved.push(component);
        let is_last = index + 1 == relative.len();
        match fs::symlink_metadata(&resolved) {
            Ok(metadata) => {
                if is_reparse_point(&metadata) {
                    return Err(outside_workspace());
                }
                if metadata.is_dir() {
                    continue;
                }
                if metadata.is_file() && is_last {
                    continue;
                }
                return Err(outside_workspace());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                for rest in &relative[index + 1..] {
                    resolved.push(rest);
                }
                break;
            }
            Err(_) => {
                return Err(
                    "Could not access the project path inside the desktop workspace".into(),
                );
            }
        }
    }
    if resolved == root || !resolved.starts_with(&root) {
        return Err(outside_workspace());
    }
    Ok(resolved)
}

struct DocumentPath {
    disk: PathBuf,
    label: String,
    existing_only: bool,
}

impl DocumentPath {
    fn resolve(
        workspace_root: &Path,
        project_path: &str,
        native: Option<&PendingOpenProjectState>,
    ) -> Result<Self, String> {
        if let Some(native) = native
            && let Some(disk) = native.resolve_authorized_path(Path::new(project_path))?
        {
            let label = disk
                .to_str()
                .ok_or("Project path must be valid Unicode")?
                .to_owned();
            return Ok(Self {
                disk,
                label,
                existing_only: true,
            });
        }
        Ok(Self {
            disk: resolve_project_path(workspace_root, project_path)?,
            label: display_project_path(project_path)?,
            existing_only: false,
        })
    }
}

fn normalized_relative(project_path: &str) -> Result<Vec<String>, String> {
    if project_path.is_empty()
        || project_path.len() > MAX_PROJECT_PATH_LEN
        || project_path.chars().any(|ch| ch.is_control())
        || project_path.contains([':', '\\'])
        || project_path.starts_with(['/', '\\'])
    {
        return Err(outside_workspace());
    }
    let path = Path::new(project_path);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::Prefix(_) | Component::RootDir | Component::ParentDir
            )
        })
    {
        return Err(outside_workspace());
    }
    let mut parts = Vec::new();
    for component in project_path.split('/') {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.len() > 255
            || component.ends_with([' ', '.'])
            || component
                .chars()
                .any(|ch| matches!(ch, '<' | '>' | '"' | '|' | '?' | '*'))
            || is_windows_device(component)
        {
            return Err(outside_workspace());
        }
        parts.push(component.to_owned());
    }
    if parts.is_empty() {
        return Err(outside_workspace());
    }
    Ok(parts)
}

fn is_windows_device(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| matches!(number, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
}

fn real_workspace_dir(workspace_root: &Path) -> Result<PathBuf, String> {
    let metadata = fs::symlink_metadata(workspace_root)
        .map_err(|_| "The desktop workspace is no longer available".to_string())?;
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return Err("The desktop workspace is no longer available".into());
    }
    let canonical = fs::canonicalize(workspace_root)
        .map_err(|_| "The desktop workspace is no longer available".to_string())?;
    let canonical_metadata = fs::symlink_metadata(&canonical)
        .map_err(|_| "The desktop workspace is no longer available".to_string())?;
    if !canonical_metadata.is_dir() || is_reparse_point(&canonical_metadata) {
        return Err("The desktop workspace is no longer available".into());
    }
    Ok(canonical)
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn outside_workspace() -> String {
    "Project path is outside the desktop workspace".into()
}


#[derive(Debug, Clone, Deserialize)]
pub struct OpenAicadDocumentRequest {
    #[serde(default, alias = "traceId")]
    pub trace_id: Option<String>,
    #[serde(alias = "projectPath")]
    pub project_path: String,
    #[serde(alias = "workspaceRoot")]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenAicadDocumentResult {
    pub status: &'static str,
    pub project_path: String,
    pub project_name: String,
    pub document_kind: DocumentKind,
    pub source: String,
    pub graph: CanonicalGraph,
    #[serde(default)]
    pub history: AicadContainerHistory,
    pub document_id: String,
    pub saved_revision: u64,
    pub source_hash: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportAicadDocumentRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub file_name: String,
    pub contents_base64: String,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportDroppedAicadDocumentRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub drop_id: String,
    #[serde(default)]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveAicadDocumentRequest {
    #[serde(default, alias = "traceId")]
    pub trace_id: Option<String>,
    #[serde(default, alias = "requestId")]
    pub request_id: Option<String>,
    #[serde(default, alias = "documentId")]
    pub document_id: Option<String>,
    #[serde(default, alias = "clientRevision")]
    pub client_revision: Option<u64>,
    #[serde(alias = "projectPath")]
    pub project_path: String,
    #[serde(alias = "projectName")]
    pub project_name: String,
    pub source: String,
    #[serde(default)]
    pub graph: Option<CanonicalGraph>,
    #[serde(default, alias = "documentKind")]
    pub document_kind: Option<DocumentKind>,
    #[serde(default, alias = "expectedSeq")]
    pub expected_seq: Option<i64>,
    #[serde(alias = "workspaceRoot")]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveAicadDocumentIpcRequest {
    #[serde(flatten)]
    pub document: SaveAicadDocumentRequest,
    #[serde(default, alias = "expectedBranch", alias = "branch")]
    pub expected_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveAicadDocumentResult {
    pub status: &'static str,
    pub project_path: String,
    pub project_name: String,
    pub document_kind: DocumentKind,
    pub source: String,
    pub graph: CanonicalGraph,
    #[serde(default)]
    pub history: AicadContainerHistory,
    pub document_id: String,
    pub saved_revision: u64,
    pub source_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_revision: Option<u64>,
}

/// Whether the open SQLite container can roll modeling history back.
/// Frontend Undo must use this, not only in-memory session undo (which undoes "Open").
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AicadContainerHistory {
    pub can_rollback: bool,
    pub oplog_len: u32,
    pub head_seq: Option<i64>,
    pub previous_seq: Option<i64>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UndoAicadContainerRequest {
    #[serde(default, alias = "expectedBranch", alias = "branch")]
    pub expected_branch: Option<String>,
    #[serde(default, alias = "traceId")]
    pub trace_id: Option<String>,
    #[serde(alias = "projectPath")]
    pub project_path: String,
    #[serde(default, alias = "expectedSeq")]
    pub expected_seq: Option<i64>,
    #[serde(alias = "workspaceRoot")]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UndoAicadContainerResult {
    pub status: &'static str,
    pub project_path: String,
    pub project_name: String,
    pub document_kind: DocumentKind,
    pub source: String,
    pub graph: CanonicalGraph,
    pub history: AicadContainerHistory,
    pub document_id: String,
    pub saved_revision: u64,
    pub source_hash: String,
}

fn revision_from_history(history: &AicadContainerHistory) -> u64 {
    history
        .head_seq
        .and_then(|seq| u64::try_from(seq).ok())
        .unwrap_or(0)
}

#[tauri::command]
pub async fn open_aicad_document<R: tauri::Runtime>(
    request: OpenAicadDocumentRequest,
    app: tauri::AppHandle<R>,
) -> Result<OpenAicadDocumentResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("open_aicad_document", request.trace_id.as_deref(), |_| {
            let workspace = app.state::<DesktopWorkspace>();
            let attach = app.state::<crate::live_attach::LiveAttachState>();
            let native = app.state::<PendingOpenProjectState>();
            let root = workspace.authorized_root(request.workspace_root.as_deref())?;
            let path = DocumentPath::resolve(root, &request.project_path, Some(&native))?;
            let opened = open_aicad_document_at(&path)?;
            crate::commands::cancel_workspace_exports(root);
            attach.select_document(opened.project_path.clone())?;
            remember_document_revision(&attach, &path.disk, &opened.history);
            Ok(opened)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn import_aicad_document(
    request: ImportAicadDocumentRequest,
    workspace: State<'_, DesktopWorkspace>,
    attach: State<'_, crate::live_attach::LiveAttachState>,
) -> Result<OpenAicadDocumentResult, String> {
    let workspace = workspace.inner().clone();
    let attach = attach.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced("import_aicad_document", request.trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            crate::commands::cancel_workspace_exports(root);
            let opened = attach.replace_document(|stop| {
                let opened = import_aicad_document_before_replace(
                    root,
                    &request.file_name,
                    &request.contents_base64,
                    stop,
                )?;
                Ok((opened.project_path.clone(), opened))
            })?;
            remember_opened_revision(&attach, root, &opened)?;
            Ok(opened)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn import_dropped_aicad_document(
    request: ImportDroppedAicadDocumentRequest,
    app: tauri::AppHandle,
) -> Result<OpenAicadDocumentResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::observe::traced(
            "import_dropped_aicad_document",
            request.trace_id.as_deref(),
            |_| {
                let workspace = app.state::<DesktopWorkspace>();
                let attach = app.state::<crate::live_attach::LiveAttachState>();
                let drops = app.state::<crate::file_drop::PendingFileDrops>();
                let root = workspace.root_for(request.workspace_root.as_deref())?;
                let ticket = drops.take_drop(&request.drop_id)?;
                crate::commands::cancel_workspace_exports(root);
                let opened =
                    import_dropped_aicad_with_attach(root, &ticket.source_path, attach.inner())?;
                remember_opened_revision(&attach, root, &opened)?;
                Ok(opened)
            },
        )
    })
    .await
    .map_err(|err| format!("拖入工程导入任务异常终止: {err}"))?
}

#[tauri::command]
pub async fn save_aicad_document<R: tauri::Runtime>(
    request: SaveAicadDocumentIpcRequest,
    app: tauri::AppHandle<R>,
) -> Result<SaveAicadDocumentResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let trace_id = request.document.trace_id.clone();
        crate::observe::traced("save_aicad_document", trace_id.as_deref(), |_| {
            let workspace = app.state::<DesktopWorkspace>();
            let attach = app.state::<crate::live_attach::LiveAttachState>();
            let native = app.state::<PendingOpenProjectState>();
            let root = workspace.authorized_root(request.document.workspace_root.as_deref())?;
            let path = DocumentPath::resolve(root, &request.document.project_path, Some(&native))?;
            save_ipc_document_at(root, path, request, &current_kernel(&workspace), &attach)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

pub(crate) fn remember_opened_revision(
    attach: &crate::live_attach::LiveAttachState,
    root: &Path,
    opened: &OpenAicadDocumentResult,
) -> Result<(), String> {
    let path = resolve_project_path(root, &opened.project_path)?;
    remember_document_revision(attach, &path, &opened.history);
    Ok(())
}

fn remember_document_revision(
    attach: &crate::live_attach::LiveAttachState,
    path: &Path,
    history: &AicadContainerHistory,
) {
    if let (Some(branch), Some(seq)) = (&history.branch, history.head_seq) {
        attach.remember_document_revision(path, branch, seq);
    }
}

pub fn save_aicad_document_ipc_in(
    root: &Path,
    request: SaveAicadDocumentIpcRequest,
    kernel: &KernelFingerprint,
    attach: &crate::live_attach::LiveAttachState,
) -> Result<SaveAicadDocumentResult, String> {
    let path = DocumentPath::resolve(root, &request.document.project_path, None)?;
    save_ipc_document_at(root, path, request, kernel, attach)
}

fn save_ipc_document_at(
    root: &Path,
    path: DocumentPath,
    request: SaveAicadDocumentIpcRequest,
    kernel: &KernelFingerprint,
    attach: &crate::live_attach::LiveAttachState,
) -> Result<SaveAicadDocumentResult, String> {
    save_and_refresh(
        root,
        path,
        request.document,
        kernel,
        Some(attach),
        request.expected_branch.as_deref(),
        true,
    )
}

pub fn save_aicad_document_with_attach(
    workspace_root: &Path,
    request: SaveAicadDocumentRequest,
    kernel: &KernelFingerprint,
    attach: Option<&crate::live_attach::LiveAttachState>,
) -> Result<SaveAicadDocumentResult, String> {
    let path = DocumentPath::resolve(workspace_root, &request.project_path, None)?;
    save_and_refresh(workspace_root, path, request, kernel, attach, None, false)
}

fn save_and_refresh(
    workspace_root: &Path,
    path: DocumentPath,
    request: SaveAicadDocumentRequest,
    kernel: &KernelFingerprint,
    attach: Option<&crate::live_attach::LiveAttachState>,
    expected_branch: Option<&str>,
    require_revision: bool,
) -> Result<SaveAicadDocumentResult, String> {
    let baseline = attach
        .filter(|_| require_revision)
        .and_then(|host| host.document_revision(&path.disk));
    let expected = if require_revision {
        DocumentWriteExpectation::for_ipc(expected_branch, request.expected_seq, baseline.as_ref())?
    } else {
        DocumentWriteExpectation {
            seq: request.expected_seq,
            ..DocumentWriteExpectation::default()
        }
    };
    let request_id = request.request_id.or(request.trace_id);
    let client_revision = request.client_revision;
    let _requested_document_id = request.document_id;
    let mut saved = save_aicad_document_checked(
        &path,
        &request.project_name,
        &request.source,
        request.graph,
        request.document_kind,
        expected,
        kernel,
    )
    .map_err(|err| invalidate_after_write_error(attach, &path.disk, err))?;
    saved.request_id = request_id;
    saved.client_revision = client_revision;
    crate::commands::cancel_workspace_exports(workspace_root);
    if let Some(attach) = attach {
        attach.sync_document_after_write(&path.disk, &saved.project_path)?;
        remember_document_revision(attach, &path.disk, &saved.history);
    }
    Ok(saved)
}

#[tauri::command]
pub async fn undo_aicad_container(
    request: UndoAicadContainerRequest,
    workspace: State<'_, DesktopWorkspace>,
    attach: State<'_, crate::live_attach::LiveAttachState>,
) -> Result<UndoAicadContainerResult, String> {
    let workspace = workspace.inner().clone();
    let attach = attach.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let trace_id = request.trace_id.clone();
        crate::observe::traced("undo_aicad_container", trace_id.as_deref(), |_| {
            let root = workspace.root_for(request.workspace_root.as_deref())?;
            undo_aicad_container_ipc_in(root, request, &attach)
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

pub fn undo_aicad_container_with_attach(
    workspace_root: &Path,
    project_path: &str,
    attach: Option<&crate::live_attach::LiveAttachState>,
) -> Result<UndoAicadContainerResult, String> {
    undo_and_refresh(
        workspace_root,
        project_path,
        DocumentWriteExpectation::default(),
        attach,
    )
}

pub fn undo_aicad_container_ipc_in(
    workspace_root: &Path,
    request: UndoAicadContainerRequest,
    attach: &crate::live_attach::LiveAttachState,
) -> Result<UndoAicadContainerResult, String> {
    let path = resolve_project_path(workspace_root, &request.project_path)?;
    let baseline = attach.document_revision(&path);
    let expected = DocumentWriteExpectation::for_ipc(
        request.expected_branch.as_deref(),
        request.expected_seq,
        baseline.as_ref(),
    )?;
    undo_and_refresh(
        workspace_root,
        &request.project_path,
        expected,
        Some(attach),
    )
}

fn undo_and_refresh(
    workspace_root: &Path,
    project_path: &str,
    expected: DocumentWriteExpectation<'_>,
    attach: Option<&crate::live_attach::LiveAttachState>,
) -> Result<UndoAicadContainerResult, String> {
    let path = resolve_project_path(workspace_root, project_path)?;
    let undone = undo_aicad_container_checked(workspace_root, project_path, expected)
        .map_err(|err| invalidate_after_write_error(attach, &path, err))?;
    crate::commands::cancel_workspace_exports(workspace_root);
    if let Some(attach) = attach {
        attach.refresh_if_attached(&path)?;
        remember_document_revision(attach, &path, &undone.history);
    }
    Ok(undone)
}

const PERSIST_MISMATCH: &str = "E500_PERSIST_MISMATCH:";

fn invalidate_after_write_error(
    attach: Option<&crate::live_attach::LiveAttachState>,
    path: &Path,
    err: String,
) -> String {
    if err.starts_with(PERSIST_MISMATCH)
        && let Some(host) = attach
        && let Err(cleanup) = host.invalidate_document(path)
    {
        return format!("{err} (Live Attach cleanup failed: {cleanup})");
    }
    err
}

pub fn open_aicad_document_in(
    workspace_root: &Path,
    project_path: &str,
) -> Result<OpenAicadDocumentResult, String> {
    open_aicad_document_at(&DocumentPath::resolve(workspace_root, project_path, None)?)
}

fn open_aicad_document_at(project: &DocumentPath) -> Result<OpenAicadDocumentResult, String> {
    let storage = ProjectStorage::detect(&project.disk)?;
    let display_path = project.label.clone();
    if storage == ProjectStorage::Sqlite {
        let snapshot = SqliteContainer::open(&project.disk)
            .and_then(|container| container.load_document_snapshot())
            .map_err(|err| format!("无法读取工程快照: {err}"))?;
        return opened_sqlite_document(display_path, snapshot);
    }
    let project = storage.load(&project.disk)?;
    opened_document_result(
        display_path,
        project.manifest,
        project.graph,
        project.kcl_view,
        AicadContainerHistory::default(),
    )
}

fn opened_sqlite_document(
    display_path: String,
    snapshot: CommittedBranchSnapshot,
) -> Result<OpenAicadDocumentResult, String> {
    let history = snapshot_history(&snapshot);
    opened_document_result(
        display_path,
        snapshot.manifest,
        snapshot.graph,
        snapshot.kcl_view,
        history,
    )
}

fn opened_document_result(
    display_path: String,
    manifest: ContainerManifest,
    graph: CanonicalGraph,
    kcl_view: Option<String>,
    history: AicadContainerHistory,
) -> Result<OpenAicadDocumentResult, String> {
    // CanonicalGraph is the source of truth; only use the stored KCL for empty graphs.
    let source = if graph.nodes.is_empty() {
        kcl_view
            .filter(|source| !source.trim().is_empty())
            .ok_or_else(|| "无法从该 .aicad 工程还原 KCL 源码".to_string())?
    } else {
        emit_kcl(&graph).map_err(|err| format!("无法从工程图还原 KCL 源码: {err}"))?
    };
    let saved_revision = revision_from_history(&history);
    let source_hash = cad_container::compute_sha256_hex(source.as_bytes());
    Ok(OpenAicadDocumentResult {
        status: "ok",
        project_path: display_path.clone(),
        project_name: manifest.project_name,
        document_kind: manifest.document_kind,
        source,
        graph,
        history,
        document_id: display_path,
        saved_revision,
        source_hash,
    })
}

const MAX_AICAD_IMPORT_BYTES: usize = 32 * 1024 * 1024;
const MAX_AICAD_DROP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DROPPED_DIR_DEPTH: usize = 8;
const MAX_DROPPED_DIR_FILES: usize = 4096;

pub(crate) fn validate_aicad_leaf_name(file_name: &str) -> Result<String, String> {
    let trimmed = file_name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 255
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains(':')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
        || trimmed
            .chars()
            .any(|ch| matches!(ch, '<' | '>' | '"' | '|' | '?' | '*'))
        || trimmed.ends_with([' ', '.'])
        || is_windows_device(trimmed)
    {
        return Err("无效的 .aicad 文件名".to_string());
    }
    let leaf = Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| *name == trimmed)
        .ok_or_else(|| "无效的 .aicad 文件名".to_string())?;
    if !leaf.to_ascii_lowercase().ends_with(".aicad") || leaf.eq_ignore_ascii_case(".aicad") {
        return Err("请选择 .aicad 工程文件".to_string());
    }
    Ok(leaf.to_owned())
}

fn cleanup_sqlite_sidecars(path: &Path) {
    let raw = path.as_os_str().to_os_string();
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = raw.clone();
        sidecar.push(suffix);
        let _ = fs::remove_file(PathBuf::from(sidecar));
    }
}

fn remove_staging_target(path: &Path) {
    cleanup_sqlite_sidecars(path);
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !is_reparse_point(&meta) => {
            let _ = fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = fs::remove_file(path);
        }
        Err(_) => {}
    }
}

fn remove_existing_import_target(path: &Path) -> Result<(), String> {
    cleanup_sqlite_sidecars(path);
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !is_reparse_point(&meta) {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
            .map_err(|err| format!("无法替换已有工程文件: {err}"))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("无法替换已有工程文件: {err}")),
    }
}

fn allocate_import_staging_paths(workspace_root: &Path) -> Result<(String, PathBuf), String> {
    static STAGING_NONCE: AtomicU64 = AtomicU64::new(1);
    let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging_rel = format!("imports/.import-staging-{}-{seq}-{nonce}.aicad", std::process::id());
    let staging_path = resolve_project_path(workspace_root, &staging_rel)?;
    Ok((staging_rel, staging_path))
}

fn finalize_staged_import(
    workspace_root: &Path,
    staging_rel: &str,
    staging_path: &Path,
    target_rel: &str,
    target_path: &Path,
    before_replace: impl FnOnce() -> Result<(), String>,
) -> Result<OpenAicadDocumentResult, String> {
    let validation = open_aicad_document_in(workspace_root, staging_rel);
    if let Err(err) = validation.and_then(|_| before_replace()) {
        remove_staging_target(staging_path);
        return Err(err);
    }
    if let Err(err) = remove_existing_import_target(target_path) {
        remove_staging_target(staging_path);
        return Err(err);
    }
    // Opening the staged SQLite file can leave -wal/-shm sidecars beside staging_path.
    cleanup_sqlite_sidecars(staging_path);
    fs::rename(staging_path, target_path).map_err(|err| {
        remove_staging_target(staging_path);
        format!("无法保存导入工程文件: {err}")
    })?;
    open_aicad_document_in(workspace_root, target_rel)
}

pub fn import_aicad_document_in(
    workspace_root: &Path,
    file_name: &str,
    contents_base64: &str,
) -> Result<OpenAicadDocumentResult, String> {
    import_aicad_document_before_replace(workspace_root, file_name, contents_base64, || Ok(()))
}

fn import_aicad_document_before_replace(
    workspace_root: &Path,
    file_name: &str,
    contents_base64: &str,
    before_replace: impl FnOnce() -> Result<(), String>,
) -> Result<OpenAicadDocumentResult, String> {
    let leaf = validate_aicad_leaf_name(file_name)?;
    let bytes = decode_base64(contents_base64, MAX_AICAD_IMPORT_BYTES)?;
    let relative = format!("imports/{leaf}");
    let path = resolve_project_path(workspace_root, &relative)?;
    let _write_mutex = project_write_mutex(&path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("无法创建工程目录: {err}"))?;
    }
    // Stage to a temporary sibling file and validate before replacing the target
    // path so a corrupt import never overwrites or leaves a broken .aicad behind.
    let (staging_rel, staging_path) = allocate_import_staging_paths(workspace_root)?;
    fs::write(&staging_path, &bytes).map_err(|err| format!("无法写入工程文件: {err}"))?;
    finalize_staged_import(
        workspace_root,
        &staging_rel,
        &staging_path,
        &relative,
        &path,
        before_replace,
    )
}

pub fn import_dropped_aicad_path_in(
    workspace_root: &Path,
    source_path: &Path,
) -> Result<OpenAicadDocumentResult, String> {
    let cleaned = crate::file_drop::strip_verbatim_prefix(source_path);
    let leaf = crate::file_drop::extract_leaf_name(&cleaned)
        .ok_or_else(|| "无效的 .aicad 文件名".to_string())?;
    let leaf = validate_aicad_leaf_name(&leaf)?;
    if let Some(opened) = try_open_dropped_inside_workspace(workspace_root, &cleaned)? {
        return Ok(opened);
    }
    import_dropped_aicad_external_before_replace(workspace_root, &cleaned, &leaf, || Ok(()))
}

fn import_dropped_aicad_with_attach(
    workspace_root: &Path,
    source_path: &Path,
    attach: &crate::live_attach::LiveAttachState,
) -> Result<OpenAicadDocumentResult, String> {
    let cleaned = crate::file_drop::strip_verbatim_prefix(source_path);
    let leaf = crate::file_drop::extract_leaf_name(&cleaned)
        .ok_or_else(|| "无效的 .aicad 文件名".to_string())?;
    let leaf = validate_aicad_leaf_name(&leaf)?;
    if let Some(opened) = try_open_dropped_inside_workspace(workspace_root, &cleaned)? {
        attach.select_document(opened.project_path.clone())?;
        return Ok(opened);
    }
    attach.replace_document(|stop| {
        let opened =
            import_dropped_aicad_external_before_replace(workspace_root, &cleaned, &leaf, stop)?;
        Ok((opened.project_path.clone(), opened))
    })
}

fn try_open_dropped_inside_workspace(
    workspace_root: &Path,
    cleaned_source: &Path,
) -> Result<Option<OpenAicadDocumentResult>, String> {
    if cad_container::is_network_or_unc_path(cleaned_source) {
        return Ok(None);
    }
    let real_root = real_workspace_dir(workspace_root)?;
    let Ok(canon_source) = fs::canonicalize(cleaned_source) else {
        return Ok(None);
    };
    let Ok(rel_path) = canon_source.strip_prefix(&real_root) else {
        return Ok(None);
    };
    if rel_path.as_os_str().is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::new();
    for component in rel_path.components() {
        match component {
            Component::Normal(seg) => {
                let Some(text) = seg.to_str() else {
                    return Ok(None);
                };
                parts.push(text);
            }
            _ => return Ok(None),
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    let rel = parts.join("/");
    if resolve_project_path(workspace_root, &rel).is_err() {
        return Ok(None);
    }
    open_aicad_document_in(workspace_root, &rel).map(Some)
}

fn import_dropped_aicad_external_before_replace(
    workspace_root: &Path,
    cleaned_source: &Path,
    leaf: &str,
    before_replace: impl FnOnce() -> Result<(), String>,
) -> Result<OpenAicadDocumentResult, String> {
    let meta = fs::metadata(cleaned_source)
        .map_err(|_| format!("无法读取拖入的 .aicad 文件 `{leaf}`"))?;
    let relative = format!("imports/{leaf}");
    let target_path = resolve_project_path(workspace_root, &relative)?;
    let _write_mutex = project_write_mutex(&target_path);
    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("无法创建工程目录: {err}"))?;
    }

    let (staging_rel, staging_path) = allocate_import_staging_paths(workspace_root)?;
    if meta.is_file() {
        if meta.len() > MAX_AICAD_DROP_BYTES {
            return Err("拖入的 .aicad 文件不能超过 128 MiB".to_string());
        }
        let mut total_bytes = 0u64;
        if let Err(err) = copy_file_bounded(cleaned_source, &staging_path, &mut total_bytes) {
            remove_staging_target(&staging_path);
            return Err(err);
        }
    } else if meta.is_dir() {
        if !cleaned_source.join("manifest.json").is_file() {
            return Err(format!("`{leaf}` 不是有效的 .aicad 工程目录"));
        }
        let mut file_count = 0usize;
        let mut total_bytes = 0u64;
        if let Err(err) = copy_dir_bounded(
            cleaned_source,
            &staging_path,
            0,
            &mut file_count,
            &mut total_bytes,
        ) {
            remove_staging_target(&staging_path);
            return Err(err);
        }
    } else {
        return Err(format!("无法读取拖入的 .aicad 文件 `{leaf}`"));
    }

    finalize_staged_import(
        workspace_root,
        &staging_rel,
        &staging_path,
        &relative,
        &target_path,
        before_replace,
    )
}

fn copy_file_bounded(src: &Path, dst: &Path, total_bytes: &mut u64) -> Result<(), String> {
    let remaining = MAX_AICAD_DROP_BYTES.saturating_sub(*total_bytes);
    let input = fs::File::open(src).map_err(|_| "无法读取拖入的 .aicad 文件".to_string())?;
    let mut limited = input.take(remaining.saturating_add(1));
    let mut output =
        fs::File::create(dst).map_err(|err| format!("无法写入工程暂存文件: {err}"))?;
    let copied = io::copy(&mut limited, &mut output)
        .map_err(|err| format!("无法复制工程文件: {err}"))?;
    if copied > remaining {
        return Err("拖入的 .aicad 文件不能超过 128 MiB".to_string());
    }
    *total_bytes = total_bytes.saturating_add(copied);
    Ok(())
}

fn copy_dir_bounded(
    src: &Path,
    dst: &Path,
    depth: usize,
    file_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), String> {
    if depth > MAX_DROPPED_DIR_DEPTH {
        return Err("拖入的 .aicad 工程目录层级过深".to_string());
    }
    fs::create_dir_all(dst).map_err(|err| format!("无法创建工程暂存目录: {err}"))?;
    let entries =
        fs::read_dir(src).map_err(|_| "无法读取拖入的 .aicad 工程目录".to_string())?;
    for entry in entries {
        let entry = entry.map_err(|_| "无法读取拖入的 .aicad 工程目录".to_string())?;
        let name = entry.file_name();
        let entry_path = entry.path();
        let meta = fs::symlink_metadata(&entry_path)
            .map_err(|_| "无法读取拖入的 .aicad 工程目录内容".to_string())?;
        if is_reparse_point(&meta) {
            return Err("拖入的 .aicad 工程目录包含不支持的符号链接".to_string());
        }
        let target_path = dst.join(&name);
        if meta.is_dir() {
            copy_dir_bounded(&entry_path, &target_path, depth + 1, file_count, total_bytes)?;
        } else if meta.is_file() {
            *file_count += 1;
            if *file_count > MAX_DROPPED_DIR_FILES {
                return Err("拖入的 .aicad 工程目录包含过多文件".to_string());
            }
            copy_file_bounded(&entry_path, &target_path, total_bytes)?;
        } else {
            return Err("拖入的 .aicad 工程目录包含不支持的文件类型".to_string());
        }
    }
    Ok(())
}

pub fn save_aicad_document_in(
    workspace_root: &Path,
    project_path: &str,
    project_name: &str,
    source: &str,
    kernel: &KernelFingerprint,
) -> Result<SaveAicadDocumentResult, String> {
    save_aicad_document_with_graph_in(
        workspace_root,
        project_path,
        project_name,
        source,
        None,
        None,
        kernel,
    )
}

pub fn save_aicad_document_with_kind_in(
    workspace_root: &Path,
    project_path: &str,
    project_name: &str,
    source: &str,
    document_kind: Option<DocumentKind>,
    kernel: &KernelFingerprint,
) -> Result<SaveAicadDocumentResult, String> {
    save_aicad_document_with_graph_in(
        workspace_root,
        project_path,
        project_name,
        source,
        None,
        document_kind,
        kernel,
    )
}

pub fn save_aicad_document_with_graph_in(
    workspace_root: &Path,
    project_path: &str,
    project_name: &str,
    source: &str,
    graph: Option<CanonicalGraph>,
    document_kind: Option<DocumentKind>,
    kernel: &KernelFingerprint,
) -> Result<SaveAicadDocumentResult, String> {
    save_aicad_document_with_graph_cas_in(
        workspace_root,
        project_path,
        project_name,
        source,
        graph,
        document_kind,
        None,
        kernel,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn save_aicad_document_with_graph_cas_in(
    workspace_root: &Path,
    project_path: &str,
    project_name: &str,
    source: &str,
    graph: Option<CanonicalGraph>,
    document_kind: Option<DocumentKind>,
    expected_seq: Option<i64>,
    kernel: &KernelFingerprint,
) -> Result<SaveAicadDocumentResult, String> {
    let path = DocumentPath::resolve(workspace_root, project_path, None)?;
    save_aicad_document_checked(
        &path,
        project_name,
        source,
        graph,
        document_kind,
        DocumentWriteExpectation {
            seq: expected_seq,
            ..DocumentWriteExpectation::default()
        },
        kernel,
    )
}

fn save_aicad_document_checked(
    project: &DocumentPath,
    project_name: &str,
    source: &str,
    graph: Option<CanonicalGraph>,
    document_kind: Option<DocumentKind>,
    expected: DocumentWriteExpectation<'_>,
    kernel: &KernelFingerprint,
) -> Result<SaveAicadDocumentResult, String> {
    if let Some(exp) = expected.seq
        && exp < 0
    {
        return Err(format!(
            "E409_REVISION_CONFLICT: expected seq {exp} cannot be negative"
        ));
    }
    let project_name = validated_project_name(project_name)?;
    let path = &project.disk;
    if !project.existing_only && let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("无法创建工程目录: {err}"))?;
    }
    let is_source_save = graph.is_none();
    let graph = match graph {
        Some(g) => {
            cad_ir::validate_graph(&g).map_err(|err| format!("工程图校验失败: {err}"))?;
            g
        }
        None => parse_any_kcl_to_graph(source)
            .map_err(|err| format!("无法将当前 KCL 编译为工程图: {err}"))?,
    };
    let write_mutex = project_write_mutex(path);
    let _write_guard = write_mutex.lock().unwrap_or_else(|e| e.into_inner());
    if project.existing_only || path.exists() {
        return save_existing_aicad_document(
            path,
            &project.label,
            source,
            &graph,
            is_source_save,
            document_kind,
            expected,
        );
    }
    if let Some(exp) = expected.seq
        && exp != 0
    {
        return Err(format!(
            "E409_REVISION_CONFLICT: expected seq {exp} for non-existent project"
        ));
    }
    if expected.branch.is_some_and(|branch| branch != "main") {
        return Err("E409_REVISION_CONFLICT: a new project starts on branch main".into());
    }
    write_new_sqlite_aicad(
        path,
        project.label.clone(),
        project_name,
        source,
        document_kind,
        kernel,
        graph,
    )
}

fn emit_saved_source(graph: &CanonicalGraph, fallback_source: &str) -> String {
    if graph.nodes.is_empty() {
        fallback_source.to_owned()
    } else {
        emit_kcl(graph).unwrap_or_else(|_| fallback_source.to_owned())
    }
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

/// Overwriting an existing SQLite `.aicad` must not rebuild the
/// container from a fresh `ContainerManifest`. That dropped `oplog`, branches,
/// and modeling history, so Undo after save/reopen could only undo "Open".
fn save_existing_aicad_document(
    path: &Path,
    display_path: &str,
    source: &str,
    graph: &cad_ir::CanonicalGraph,
    is_source_save: bool,
    explicit_kind: Option<DocumentKind>,
    expected: DocumentWriteExpectation<'_>,
) -> Result<SaveAicadDocumentResult, String> {
    let storage = ProjectStorage::detect(path)?;
    match storage {
        ProjectStorage::Sqlite => {
            let mut container = SqliteContainer::open(path)
                .map_err(|err| format!("无法读取已有 .aicad 工程: {err}"))?;
            let active = container
                .active_branch()
                .map_err(|err| format!("无法读取已有 .aicad 工程分支: {err}"))?;
            let (existing_graph, head_seq) = container
                .load_branch_graph_with_seq(&active)
                .map_err(|err| format!("无法读取已有 .aicad 工程快照: {err}"))?;
            expected.check(&container, &active, head_seq)?;
            let mut next_graph = graph.clone();
            if is_source_save {
                preserve_document_blobs(&existing_graph, &mut next_graph);
            }
            let patch_id = format!(
                "save-kcl-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_millis())
                    .unwrap_or(0)
            );
            let mut patch = diff_graphs(&existing_graph, &next_graph, &patch_id);
            patch.description = "save .aicad from current KCL".to_owned();
            // Recheck the branch and sequence used to build the diff inside the write transaction.
            let committed = container
                .apply_patch_snapshot(
                    &patch,
                    Some(&active),
                    Some(container_head_revision(head_seq)?),
                    explicit_kind,
                    None,
                )
                .map_err(|err| format_project_cas_err("无法保存 .aicad 工程", err))?;
            Ok(saved_sqlite_document(display_path.to_owned(), committed, source))
        }
        ProjectStorage::Directory | ProjectStorage::ShardedDirectory => {
            if expected.branch.is_some() || expected.seq.is_some() {
                return Err(
                    "E409_REVISION_CONFLICT: directory projects have no branch revision".into(),
                );
            }
            let mut project = storage
                .load(path)
                .map_err(|err| format!("无法读取已有工程: {err}"))?;
            let next_kind = explicit_kind.unwrap_or(project.manifest.document_kind);
            let mut next_graph = graph.clone();
            if is_source_save {
                preserve_document_blobs(&project.graph, &mut next_graph);
            }
            let emitted_source = emit_saved_source(&next_graph, source);
            project.graph = next_graph;
            project.manifest.document_kind = next_kind;
            project.kcl_view = Some(emitted_source.clone());
            storage
                .save(&project, path)
                .map_err(|err| format!("无法保存工程: {err}"))?;
            let history = AicadContainerHistory::default();
            let saved_revision = revision_from_history(&history);
            let source_hash = cad_container::compute_sha256_hex(emitted_source.as_bytes());
            Ok(SaveAicadDocumentResult {
                status: "ok",
                project_path: display_path.to_owned(),
                project_name: project.manifest.project_name,
                document_kind: next_kind,
                source: emitted_source,
                graph: project.graph,
                history,
                document_id: display_path.to_owned(),
                saved_revision,
                source_hash,
                request_id: None,
                client_revision: None,
            })
        }
    }
}

fn write_new_sqlite_aicad(
    path: &Path,
    display_path: String,
    project_name: String,
    source: &str,
    explicit_kind: Option<DocumentKind>,
    kernel: &KernelFingerprint,
    graph: cad_ir::CanonicalGraph,
) -> Result<SaveAicadDocumentResult, String> {
    let emitted_source = emit_saved_source(&graph, source);
    let mut manifest = ContainerManifest::new(project_name, kernel.clone());
    manifest.document_kind =
        explicit_kind.unwrap_or_else(|| DocumentKind::infer_from_graph(&graph));
    let mut project = AicadProject::new(manifest, graph);
    project.kcl_view = Some(emitted_source);
    let committed = SqliteContainer::create_document_snapshot(path, &project, None).map_err(
        |err| match err {
            ContainerError::Io(ref io) if io.kind() == io::ErrorKind::AlreadyExists => {
                "E409_REVISION_CONFLICT: project already exists".to_owned()
            }
            other => format!("无法保存 .aicad 工程: {other}"),
        },
    )?;
    Ok(saved_sqlite_document(display_path, committed, source))
}

fn saved_sqlite_document(
    display_path: String,
    committed: CommittedBranchSnapshot,
    fallback_source: &str,
) -> SaveAicadDocumentResult {
    let history = snapshot_history(&committed);
    let source = emit_saved_source(&committed.graph, fallback_source);
    let saved_revision = revision_from_history(&history);
    let source_hash = cad_container::compute_sha256_hex(source.as_bytes());
    SaveAicadDocumentResult {
        status: "ok",
        project_path: display_path.clone(),
        project_name: committed.manifest.project_name,
        document_kind: committed.manifest.document_kind,
        source,
        graph: committed.graph,
        history,
        document_id: display_path,
        saved_revision,
        source_hash,
        request_id: None,
        client_revision: None,
    }
}

fn snapshot_history(snapshot: &CommittedBranchSnapshot) -> AicadContainerHistory {
    AicadContainerHistory {
        can_rollback: snapshot.history.can_undo,
        oplog_len: u32::try_from(snapshot.oplog_len).unwrap_or(u32::MAX),
        head_seq: Some(snapshot.history.head_seq),
        previous_seq: snapshot.history.target_seq,
        branch: Some(snapshot.branch.clone()),
    }
}

fn container_head_revision(head_seq: i64) -> Result<u64, String> {
    u64::try_from(head_seq).map_err(|_| "Invalid container head sequence".to_owned())
}

#[derive(Clone, Copy, Default)]
struct DocumentWriteExpectation<'a> {
    branch: Option<&'a str>,
    seq: Option<i64>,
    require_revision: bool,
    sequence_only: bool,
}

impl<'a> DocumentWriteExpectation<'a> {
    fn for_ipc(
        branch: Option<&'a str>,
        seq: Option<i64>,
        baseline: Option<&'a (String, i64)>,
    ) -> Result<Self, String> {
        let sequence_only = branch.is_none() && seq.is_some();
        if sequence_only
            && let Some((_, baseline_seq)) = baseline
            && seq != Some(*baseline_seq)
        {
            return Err("E409_REVISION_CONFLICT: sequence-only request differs from the last opened revision. Reopen the document.".into());
        }
        Ok(Self {
            branch: branch.or(baseline.map(|(branch, _)| branch.as_str())),
            seq: seq.or(baseline
                .filter(|(name, _)| branch.is_none_or(|branch| branch == name))
                .map(|(_, seq)| *seq)),
            require_revision: true,
            sequence_only,
        })
    }

    fn check(self, container: &SqliteContainer, branch: &str, head_seq: i64) -> Result<(), String> {
        if self.require_revision && (self.branch.is_none() || self.seq.is_none()) {
            return Err("E409_REVISION_CONFLICT: expected_branch and expected_seq are required. Reopen the document.".into());
        }
        if let Some(expected) = self.branch.filter(|expected| *expected != branch) {
            return Err(format!(
                "E409_REVISION_CONFLICT: expected branch `{expected}`, actual branch `{branch}`"
            ));
        }
        if let Some(expected) = self.seq.filter(|expected| *expected != head_seq) {
            return Err(format!(
                "E409_REVISION_CONFLICT: expected seq {expected}, actual seq {head_seq}"
            ));
        }
        if self.sequence_only {
            let branches = container
                .list_branches()
                .map_err(|err| format!("无法读取工程分支: {err}"))?;
            // Forks can share a sequence even after one branch advances beyond it.
            if branches.iter().any(|info| {
                (info.branch_name != branch && info.head_seq == head_seq)
                    || info.base_seq == Some(head_seq)
            }) {
                return Err("E409_REVISION_CONFLICT: sequence-only revision is shared by multiple branches. Send expected_branch as well.".into());
            }
        }
        Ok(())
    }
}

/// Roll the active branch back by one commit and return its restored source.
pub fn undo_aicad_container_in(
    workspace_root: &Path,
    project_path: &str,
) -> Result<UndoAicadContainerResult, String> {
    undo_aicad_container_checked(
        workspace_root,
        project_path,
        DocumentWriteExpectation::default(),
    )
}

pub fn undo_aicad_container_with_expected_seq_in(
    workspace_root: &Path,
    project_path: &str,
    expected_branch: &str,
    expected_seq: i64,
) -> Result<UndoAicadContainerResult, String> {
    undo_aicad_container_checked(
        workspace_root,
        project_path,
        DocumentWriteExpectation {
            branch: Some(expected_branch),
            seq: Some(expected_seq),
            ..DocumentWriteExpectation::default()
        },
    )
}

fn undo_aicad_container_checked(
    workspace_root: &Path,
    project_path: &str,
    expected: DocumentWriteExpectation<'_>,
) -> Result<UndoAicadContainerResult, String> {
    let path = resolve_project_path(workspace_root, project_path)?;
    let write_mutex = project_write_mutex(&path);
    let _write_guard = write_mutex.lock().unwrap_or_else(|e| e.into_inner());
    if ProjectStorage::detect(&path)? != ProjectStorage::Sqlite {
        return Err("没有可撤销的容器建模历史".into());
    }
    let mut container =
        SqliteContainer::open(&path).map_err(|err| format!("无法打开工程以撤销历史: {err}"))?;
    let branch = container
        .active_branch()
        .map_err(|err| format!("无法读取工程分支: {err}"))?;
    let undo = container
        .branch_undo_history(&branch)
        .map_err(|err| format!("无法读取建模历史: {err}"))?;
    expected.check(&container, &branch, undo.head_seq)?;
    let display_path = display_project_path(project_path)?;
    let committed = container
        .undo_latest_snapshot(
            Some(&branch),
            Some(container_head_revision(undo.head_seq)?),
            None,
        )
        .map_err(|err| match err {
            ContainerError::NothingToUndo(_) => "没有可撤销的容器建模历史".to_owned(),
            other => format_project_cas_err("无法撤销建模历史", other),
        })?;
    let opened = opened_sqlite_document(display_path, committed)
        .map_err(|err| format!("{PERSIST_MISMATCH} 撤销已写入 SQLite，但刷新工程失败: {err}"))?;
    Ok(UndoAicadContainerResult {
        status: "ok",
        project_path: opened.project_path,
        project_name: opened.project_name,
        document_kind: opened.document_kind,
        source: opened.source,
        graph: opened.graph,
        history: opened.history,
        document_id: opened.document_id,
        saved_revision: opened.saved_revision,
        source_hash: opened.source_hash,
    })
}


fn decode_base64(input: &str, max_decoded_bytes: usize) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Result<u8, String> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("无效的 Base64 内容".to_string()),
        }
    }
    let filtered: Vec<u8> = input
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if filtered.len() % 4 != 0 {
        return Err("无效的 Base64 内容".to_string());
    }
    let max_encoded = max_decoded_bytes.div_ceil(3).saturating_mul(4);
    if filtered.len() > max_encoded {
        return Err("aicad 文件不能超过 32 MiB".to_string());
    }
    let mut out = Vec::with_capacity(filtered.len() / 4 * 3);
    let chunk_count = filtered.len() / 4;
    for (idx, chunk) in filtered.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == chunk_count;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if (pad2 && !pad3) || ((pad2 || pad3) && !is_last) {
            return Err("无效的 Base64 内容".to_string());
        }
        let pad = usize::from(pad2) + usize::from(pad3);
        let a = value(chunk[0])?;
        let b = value(chunk[1])?;
        let c = if pad2 { 0 } else { value(chunk[2])? };
        let d = if pad3 { 0 } else { value(chunk[3])? };
        let n = u32::from(a) << 18 | u32::from(b) << 12 | u32::from(c) << 6 | u32::from(d);
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    if out.len() > max_decoded_bytes {
        return Err("aicad 文件不能超过 32 MiB".to_string());
    }
    Ok(out)
}
