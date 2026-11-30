//! Persistent NDJSON transport for in-process kernel operations.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::SystemTime;

use cad_cadpack::{VirtualAssemblyIndex, build_roi_interface_digest};
use cad_container::{CacheStatus, ContainerError, KernelFingerprint};
use cad_evaluator::{
    FsAssetResolver, GraphEvaluator, MerkleEvalCache, evaluate_source_with_kernel,
};
use cad_ir::NodeState;
use cad_kernel_occt::GeometryKernel;
use clap::Args;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::project::{BranchAction, CliBranchPurpose, CommandOutput, ProjectFormat};
use crate::runtime_host::{
    DaemonSessionError, daemon_api_apply, daemon_batch_verify_branches, daemon_branch_session_op,
    daemon_call_mcp_tool, daemon_compile_cms2, daemon_query_explain, daemon_query_summary,
    daemon_verify_project,
};
use crate::{build_cli_json, cadpack_cmd, file_parent};

const CADPACK_CACHE_ENTRIES: usize = 8;
type RpcResult<T> = Result<T, RpcError>;

#[derive(Args)]
pub(super) struct DaemonArgs {
    /// Resolve relative paths from this directory and reject workspace escapes
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
}

#[derive(Serialize)]
struct RpcError {
    code: i32,
    message: String,
}

impl RpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        Self::new(-32000, format!("{error:#}"))
    }
}

#[derive(Deserialize)]
struct Request {
    jsonrpc: String,
    id: Value,
    method: String,
    #[serde(default)]
    params: Option<Value>,
    /// Optional caller trace id; propagated to runtime logs of this request.
    #[serde(default)]
    trace_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckParams {
    source: String,
    filename: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompileParams {
    source: Option<String>,
    graph: Option<cad_ir::CanonicalGraph>,
    #[serde(default)]
    cms2_version: Option<u32>,
    #[serde(default)]
    preview_only: bool,
    workspace_root: Option<String>,
    asset_root: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectParams {
    project_path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DfmParams {
    project_path: String,
    min_wall_mm: f64,
    min_draft_deg: f64,
    pull_dir: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeParams {
    cadpack_path: String,
    offset: Option<usize>,
    limit: Option<usize>,
    query: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DigestParams {
    cadpack_path: String,
    roi_min_mm: [f64; 3],
    roi_max_mm: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiApplyParams {
    project_path: String,
    commands: Value,
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    actor: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuerySliceParams {
    project_path: String,
    #[serde(default)]
    granularity: Option<String>,
    #[serde(default)]
    focus_nodes: Option<Vec<String>>,
    #[serde(default)]
    upstream_depth: Option<usize>,
    #[serde(default)]
    downstream_depth: Option<usize>,
    #[serde(default)]
    ensure_valid_closure: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryExplainParams {
    project_path: String,
    target: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyProjectParams {
    project_path: String,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    branch: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BranchOpParams {
    project_path: String,
    action: String,
    #[serde(default, alias = "branch")]
    branch_name: Option<String>,
    #[serde(default, alias = "from")]
    from_branch: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    to_seq: Option<i64>,
    #[serde(default)]
    expected_seq: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchVerifyBranchesParams {
    project_path: String,
    branches: Vec<String>,
    #[serde(default)]
    profile: Option<String>,
}

struct Workspace {
    absolute: PathBuf,
    canonical: PathBuf,
    asset_resolver: FsAssetResolver,
}

impl Workspace {
    fn new(root: &Path) -> anyhow::Result<Self> {
        let absolute = std::path::absolute(root)?;
        let canonical = fs::canonicalize(&absolute)?;
        let asset_resolver = FsAssetResolver::new(canonical.clone())?;
        Ok(Self {
            absolute,
            canonical,
            asset_resolver,
        })
    }

    fn resolve(&self, raw_path: &str, allow_missing: bool) -> RpcResult<PathBuf> {
        let outside = || RpcError::invalid_params("path leaves the workspace root");
        if raw_path.chars().any(char::is_control)
            || raw_path.split(['/', '\\']).any(|part| part == "..")
        {
            return Err(RpcError::invalid_params(
                "invalid or parent path components are forbidden",
            ));
        }

        let path = Path::new(raw_path);
        let relative = if path.is_absolute() {
            path.strip_prefix(&self.canonical)
                .or_else(|_| path.strip_prefix(&self.absolute))
                .map_err(|_| outside())?
        } else {
            path
        };
        if relative.components().any(|component| match component {
            Component::CurDir => false,
            Component::Normal(part) => is_forbidden_windows_component(&part.to_string_lossy()),
            _ => true,
        }) {
            return Err(RpcError::invalid_params("invalid workspace path component"));
        }

        let mut resolved = self.canonical.clone();
        let mut components = relative.components();
        while let Some(component) = components.next() {
            let Component::Normal(part) = component else {
                continue;
            };
            let candidate = resolved.join(part);
            match fs::canonicalize(&candidate) {
                Ok(canonical) if canonical.starts_with(&self.canonical) => resolved = canonical,
                Ok(_) => return Err(outside()),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    match fs::symlink_metadata(&candidate) {
                        Ok(_) => return Err(outside()),
                        Err(error) if error.kind() != ErrorKind::NotFound => {
                            return Err(RpcError::internal(error));
                        }
                        Err(_) if allow_missing => {
                            let rest = components.as_path();
                            return Ok(if rest.as_os_str().is_empty() {
                                candidate
                            } else {
                                candidate.join(rest)
                            });
                        }
                        Err(_) => return Err(RpcError::internal(error)),
                    }
                }
                Err(error) => return Err(RpcError::internal(error)),
            }
        }
        Ok(resolved)
    }
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    modified: SystemTime,
    size: u64,
}

impl FileStamp {
    fn read(path: &Path) -> RpcResult<Self> {
        let metadata = fs::metadata(path).map_err(RpcError::internal)?;
        if !metadata.is_file() {
            return Err(RpcError::invalid_params("expected a regular CADPack file"));
        }
        Ok(Self {
            modified: metadata.modified().map_err(RpcError::internal)?,
            size: metadata.len(),
        })
    }
}

struct CachedCadpack {
    path: PathBuf,
    stamp: FileStamp,
    index: VirtualAssemblyIndex,
}

struct DaemonState {
    kernel: Arc<dyn GeometryKernel + Send + Sync>,
    workspace: Option<Workspace>,
    requests_handled: u64,
    cadpacks: VecDeque<CachedCadpack>,
    merkle_cache: Arc<MerkleEvalCache>,
}

impl DaemonState {
    fn new(
        args: DaemonArgs,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
    ) -> anyhow::Result<Self> {
        let workspace = args
            .workspace_root
            .as_deref()
            .map(Workspace::new)
            .transpose()?;
        Ok(Self {
            kernel,
            workspace,
            requests_handled: 0,
            cadpacks: VecDeque::new(),
            merkle_cache: Arc::new(MerkleEvalCache::with_limits(
                cad_evaluator::merkle_cache::DEFAULT_MAX_CACHE_ENTRIES,
                Some(128 * 1024 * 1024),
            )),
        })
    }

    fn path(&self, raw_path: &str, allow_missing: bool) -> RpcResult<PathBuf> {
        if raw_path.is_empty() || raw_path.contains('\0') {
            return Err(RpcError::invalid_params("expected a nonempty file path"));
        }
        match &self.workspace {
            Some(workspace) => workspace.resolve(raw_path, allow_missing),
            None => Ok(PathBuf::from(raw_path)),
        }
    }

    fn project_error(&self, error: anyhow::Error) -> RpcError {
        if self.workspace.is_some()
            && matches!(
                error.downcast_ref::<ContainerError>(),
                Some(ContainerError::UnsafePath(_))
            )
        {
            return RpcError::invalid_params(format!("{error:#}"));
        }
        RpcError::internal(error)
    }

    fn handle_line(&mut self, line: &[u8]) -> (Value, bool) {
        let request = match serde_json::from_slice::<Value>(line) {
            Ok(value) if value.is_object() => serde_json::from_value::<Request>(value).ok(),
            Ok(_) => None,
            Err(_) => {
                tracing::warn!(
                    component = "cad-cli.daemon",
                    operation = "rpc_parse",
                    code = cad_observe::codes::R011_IPC_FAILED,
                    error_type = "JsonRpcParseError",
                    "failed to parse JSON-RPC request line"
                );
                return (
                    error_response(Value::Null, RpcError::new(-32700, "Parse error")),
                    false,
                );
            }
        };
        // This transport pairs every input line with a response. Calls must provide an ID.
        let request = match request {
            Some(request)
                if request.jsonrpc == "2.0"
                    && (request.id.is_string()
                        || request.id.is_number()
                        || request.id.is_null()) =>
            {
                request
            }
            _ => {
                tracing::warn!(
                    component = "cad-cli.daemon",
                    operation = "rpc_validate",
                    code = cad_observe::codes::R011_IPC_FAILED,
                    error_type = "JsonRpcInvalidRequest",
                    "invalid JSON-RPC 2.0 request envelope"
                );
                return (
                    error_response(Value::Null, RpcError::new(-32600, "Invalid Request")),
                    false,
                );
            }
        };

        self.requests_handled = self.requests_handled.saturating_add(1);
        let trace_id = cad_observe::resolve_trace_id(request.trace_id.as_deref());
        let span = tracing::info_span!(
            parent: None,
            "rpc",
            trace_id = %trace_id,
            component = "cad-cli.daemon",
            operation = %request.method
        );
        let _entered = span.enter();
        tracing::info!("request start");
        let started = std::time::Instant::now();
        let outcome = self.dispatch(&request.method, request.params);
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        match outcome {
            Ok(result) => {
                tracing::info!(duration_ms, "request ok");
                (
                    json!({ "jsonrpc": "2.0", "id": request.id, "result": result }),
                    request.method == "shutdown",
                )
            }
            Err(error) => {
                tracing::error!(
                    duration_ms,
                    code = cad_observe::codes::R011_IPC_FAILED,
                    error_type = "RpcError",
                    native_status = error.code,
                    "request failed: {}",
                    error.message
                );
                (error_response(request.id, error), false)
            }
        }
    }

    fn dispatch(&mut self, method: &str, params: Option<Value>) -> RpcResult<Value> {
        match method {
            "ping" => {
                decode_params::<EmptyParams>(params)?;
                Ok(json!({
                    "status": "ok",
                    "protocol": "aicad-daemon-v1",
                    "requests_handled": self.requests_handled,
                }))
            }
            "check_kcl" => self.check_kcl(decode_params(params)?),
            "compile_cms2" => self.compile_cms2(decode_params(params)?, false),
            "compile_graph_cms2" => self.compile_cms2(decode_params(params)?, true),
            "eval_project" => self.eval_project(decode_params(params)?),
            "dfm_check" => self.dfm_check(decode_params(params)?),
            "cadpack_tree" => self.cadpack_tree(decode_params(params)?),
            "cadpack_digest" => self.cadpack_digest(decode_params(params)?),
            "session_status" => self.session_status(decode_params(params)?),
            "api_apply" => self.api_apply(decode_params(params)?),
            "query_summary" | "query_slice" => self.query_slice(decode_params(params)?),
            "query_explain" => self.query_explain(decode_params(params)?),
            "verify_project" => self.verify_project(decode_params(params)?),
            "branch_op" => self.branch_op(decode_params(params)?),
            "batch_verify_branches" => self.batch_verify_branches(decode_params(params)?),
            "shutdown" => {
                decode_params::<EmptyParams>(params)?;
                Ok(json!({ "status": "bye" }))
            }
            _ => Err(RpcError::new(-32601, "Method not found")),
        }
    }

    fn check_kcl(&self, params: CheckParams) -> RpcResult<Value> {
        let filename = params.filename.as_deref().unwrap_or("inline.kcl");
        let filename_path = self.path(filename, true)?;
        let local_resolver;
        let resolver = match &self.workspace {
            Some(workspace) => &workspace.asset_resolver,
            None => {
                local_resolver = FsAssetResolver::new(file_parent(&filename_path).to_owned())
                    .map_err(RpcError::internal)?;
                &local_resolver
            }
        };
        let eval = evaluate_source_with_kernel(&params.source, resolver, self.kernel.as_ref());
        if self.workspace.is_some()
            && let Some(diagnostic) = eval
                .diagnostics
                .iter()
                .find(|d| d.code == "E502_UNSAFE_ASSET_PATH")
        {
            return Err(RpcError::invalid_params(diagnostic.message.clone()));
        }
        let output = build_cli_json(filename, &eval, None);
        Ok(json!({
            "valid": eval.status_ok,
            "diagnostics": output.diagnostics,
            "metrics": output.metrics,
        }))
    }

    fn compile_cms2(&mut self, params: CompileParams, from_graph: bool) -> RpcResult<Value> {
        if !matches!(params.cms2_version, None | Some(1 | 2)) {
            return Err(RpcError::invalid_params("cms2_version must be 1 or 2"));
        }
        let (source, graph) = match (params.source, params.graph, from_graph) {
            (Some(source), None, false) if !source.trim().is_empty() => (source, None),
            (None, Some(graph), true) => {
                let source = cad_kcl_bridge::emit_kcl(&graph).map_err(|err| {
                    RpcError::invalid_params(format!("cannot emit KCL from graph: {err}"))
                })?;
                (source, Some(graph))
            }
            _ => {
                return Err(RpcError::invalid_params(if from_graph {
                    "compile_graph_cms2 requires graph"
                } else {
                    "compile_cms2 requires nonempty source"
                }));
            }
        };
        let workspace = match params.workspace_root.as_deref() {
            Some(root) => self.path(root, false)?,
            None => match &self.workspace {
                Some(workspace) => workspace.canonical.clone(),
                None => std::env::current_dir().map_err(RpcError::internal)?,
            },
        };
        let workspace = Workspace::new(&workspace).map_err(RpcError::internal)?;
        let asset_resolver = match params.asset_root.as_deref() {
            Some(root) => {
                let root = workspace.resolve(root, false)?;
                FsAssetResolver::new(root).map_err(RpcError::internal)?
            }
            None => workspace.asset_resolver,
        };
        daemon_compile_cms2(
            &source,
            graph.as_ref(),
            params.preview_only,
            params.cms2_version,
            &workspace.canonical,
            &asset_resolver,
            self.kernel.as_ref(),
            Arc::make_mut(&mut self.merkle_cache),
        )
        .map_err(|error| {
            if error.code == "E502_UNSAFE_ASSET_PATH" {
                RpcError::invalid_params(error.message)
            } else {
                RpcError::internal(error.message)
            }
        })
    }

    fn eval_project(&mut self, params: ProjectParams) -> RpcResult<Value> {
        let path = self.path(&params.project_path, false)?;
        let project = ProjectFormat::detect(&path)
            .and_then(|format| format.load(&path))
            .map_err(|error| self.project_error(error))?;
        let graph = &project.graph;
        let cache = std::mem::take(Arc::make_mut(&mut self.merkle_cache));
        let mut evaluator = GraphEvaluator::with_merkle_cache(self.kernel.as_ref(), cache);
        let ws_root = self.workspace.as_ref().map(|ws| ws.canonical.as_path());
        let eval_res = evaluator.evaluate_project_at_path(&path, ws_root);
        *Arc::make_mut(&mut self.merkle_cache) = std::mem::take(evaluator.merkle_cache_mut());
        let report = eval_res.map_err(|error| self.project_error(anyhow::Error::new(error)))?;
        if let Some((id, reason)) =
            report
                .node_reports
                .iter()
                .find_map(|(id, node)| match &node.status {
                    NodeState::FailedWithRollback { reason, .. } => Some((id, reason)),
                    _ => None,
                })
        {
            return Err(RpcError::internal(format!(
                "node `{id}` failed evaluation: {reason}"
            )));
        }

        let kernel = KernelFingerprint::new(self.kernel.backend_name(), env!("CARGO_PKG_VERSION"));
        let cache_status = match project.check_cache_status(&kernel) {
            CacheStatus::FreshExactMatch => "fresh_exact_match",
            CacheStatus::KernelVersionDrift { .. } => "kernel_version_drift",
            CacheStatus::GraphModified => "graph_modified",
            CacheStatus::Missing => "missing",
        };
        let instanced_pattern_count = report.output_instanced_patterns.len();
        let total_instances: u64 = report
            .output_instanced_patterns
            .values()
            .map(|p| p.total_instances)
            .sum();
        Ok(json!({
            "project_name": project.manifest.project_name,
            "node_count": graph.nodes.len(),
            "mesh_count": report.output_solids.len()
                + report.output_implicit_meshes.len()
                + report.output_subd_meshes.len()
                + instanced_pattern_count,
            "instanced_pattern_count": instanced_pattern_count,
            "total_instances": total_instances,
            "cache_status": cache_status,
            "cache_hits": report.cache_hits,
            "cache_misses": report.cache_misses,
        }))
    }

    fn dfm_check(&self, params: DfmParams) -> RpcResult<Value> {
        if params.min_wall_mm < 0.0 {
            return Err(RpcError::invalid_params("min_wall_mm must be nonnegative"));
        }
        let path = self.path(&params.project_path, false)?;
        let output = cadpack_cmd::dfm_check(
            &path,
            params.min_wall_mm,
            params.min_draft_deg,
            params.pull_dir,
            self.kernel.as_ref(),
        )
        .map_err(|error| self.project_error(error))?;
        report_json(output)
    }

    fn session_status(&mut self, params: ProjectParams) -> RpcResult<Value> {
        let (ws_root, abs_path) = self.resolve_session_paths(&params.project_path)?;
        daemon_call_mcp_tool(
            &ws_root,
            &abs_path,
            Arc::clone(&self.kernel),
            Arc::make_mut(&mut self.merkle_cache),
            "cad_session_context",
            json!({}),
        )
        .map_err(rpc_daemon_session_error)
    }

    fn api_apply(&mut self, params: ApiApplyParams) -> RpcResult<Value> {
        let (ws_root, abs_path) = self.resolve_session_paths(&params.project_path)?;
        daemon_api_apply(
            &ws_root,
            &abs_path,
            Arc::clone(&self.kernel),
            Arc::make_mut(&mut self.merkle_cache),
            params.commands,
            params.expected_revision,
            params.branch.as_deref(),
            params.actor,
        )
        .map_err(rpc_daemon_session_error)
    }

    fn query_slice(&mut self, params: QuerySliceParams) -> RpcResult<Value> {
        let granularity = params.granularity.as_deref();
        let has_focus = params
            .focus_nodes
            .as_ref()
            .is_some_and(|nodes| !nodes.is_empty());
        if has_focus || granularity == Some("slice") {
            let focus = params.focus_nodes.unwrap_or_default();
            if focus.is_empty() {
                return Err(RpcError::invalid_params(
                    "slice requires non-empty focus_nodes",
                ));
            }
            let path = self.path(&params.project_path, false)?;
            let output = crate::project::slice_context_project(
                &path,
                &focus,
                params.upstream_depth.unwrap_or(1),
                params.downstream_depth.unwrap_or(1),
                params.ensure_valid_closure.unwrap_or(true),
                None,
                None,
            )
            .map_err(|err| self.project_error(err))?;
            return report_json(output);
        }
        if let Some(other) = granularity
            && other != "summary"
        {
            return Err(RpcError::invalid_params(
                "granularity must be summary or slice",
            ));
        }
        let (ws_root, abs_path) = self.resolve_session_paths(&params.project_path)?;
        daemon_query_summary(
            &ws_root,
            &abs_path,
            Arc::clone(&self.kernel),
            Arc::make_mut(&mut self.merkle_cache),
        )
        .map_err(rpc_daemon_session_error)
    }

    fn query_explain(&mut self, params: QueryExplainParams) -> RpcResult<Value> {
        let (ws_root, abs_path) = self.resolve_session_paths(&params.project_path)?;
        daemon_query_explain(
            &ws_root,
            &abs_path,
            Arc::clone(&self.kernel),
            Arc::make_mut(&mut self.merkle_cache),
            &params.target,
        )
        .map_err(rpc_daemon_session_error)
    }

    fn verify_project(&mut self, params: VerifyProjectParams) -> RpcResult<Value> {
        let (ws_root, abs_path) = self.resolve_session_paths(&params.project_path)?;
        daemon_verify_project(
            &ws_root,
            &abs_path,
            Arc::clone(&self.kernel),
            Arc::make_mut(&mut self.merkle_cache),
            params.profile.as_deref(),
            params.branch.as_deref(),
        )
        .map_err(rpc_daemon_session_error)
    }

    fn branch_op(&mut self, params: BranchOpParams) -> RpcResult<Value> {
        let action = params.action.trim();
        let require_branch = |name: Option<String>| -> RpcResult<String> {
            name.map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| RpcError::invalid_params("branch_name is required"))
        };
        match action {
            "list" | "create" | "checkout" | "rollback" => {
                let path = self.path(&params.project_path, false)?;
                let cli_action = match action {
                    "list" => BranchAction::List,
                    "create" => {
                        let branch_name = require_branch(params.branch_name)?;
                        let purpose = match params.purpose.as_deref() {
                            None => None,
                            Some("user") => Some(CliBranchPurpose::User),
                            Some("ai_candidate" | "ai-candidate") => {
                                Some(CliBranchPurpose::AiCandidate)
                            }
                            Some(other) => {
                                return Err(RpcError::invalid_params(format!(
                                    "unsupported branch purpose `{other}`; expected user or ai_candidate"
                                )));
                            }
                        };
                        BranchAction::Create {
                            branch_name,
                            from: params.from_branch,
                            purpose,
                        }
                    }
                    "checkout" => BranchAction::Checkout {
                        branch_name: require_branch(params.branch_name)?,
                    },
                    "rollback" => BranchAction::Rollback {
                        to_seq: params
                            .to_seq
                            .ok_or_else(|| RpcError::invalid_params("to_seq is required"))?,
                        branch: params.branch_name,
                        expected_seq: params.expected_seq,
                    },
                    _ => unreachable!(),
                };
                let output = crate::project::branch_project(&path, cli_action)
                    .map_err(|err| self.project_error(err))?;
                report_json(output)
            }
            "diff" | "commit_preview" | "discard_preview" => {
                let branch_name = require_branch(params.branch_name)?;
                let (ws_root, abs_path) = self.resolve_session_paths(&params.project_path)?;
                daemon_branch_session_op(
                    &ws_root,
                    &abs_path,
                    Arc::clone(&self.kernel),
                    Arc::make_mut(&mut self.merkle_cache),
                    action,
                    &branch_name,
                )
                .map_err(rpc_daemon_session_error)
            }
            other => Err(RpcError::invalid_params(format!(
                "unsupported branch action `{other}`; expected list, create, checkout, rollback, diff, commit_preview, or discard_preview"
            ))),
        }
    }

    fn batch_verify_branches(&mut self, params: BatchVerifyBranchesParams) -> RpcResult<Value> {
        let (ws_root, abs_path) = self.resolve_session_paths(&params.project_path)?;
        daemon_batch_verify_branches(
            &ws_root,
            &abs_path,
            Arc::clone(&self.kernel),
            Arc::make_mut(&mut self.merkle_cache),
            &params.branches,
            params.profile.as_deref(),
        )
        .map_err(rpc_daemon_session_error)
    }

    fn resolve_session_paths(&self, raw_path: &str) -> RpcResult<(PathBuf, PathBuf)> {
        let resolved = self.path(raw_path, true)?;
        let abs_path = if resolved.is_absolute() {
            resolved
        } else {
            std::path::absolute(&resolved).map_err(RpcError::internal)?
        };
        let ws_root = match &self.workspace {
            Some(ws) => ws.canonical.clone(),
            None => file_parent(&abs_path).to_owned(),
        };
        Ok((ws_root, abs_path))
    }

    fn cadpack_tree(&mut self, params: TreeParams) -> RpcResult<Value> {
        let index = self.cadpack_index(&params.cadpack_path)?;
        let offset = params.offset.unwrap_or(0);
        let limit = params.limit.unwrap_or(50);
        if let Some(query) = params.query {
            let instance_ids = index.search_by_name(&query, offset.saturating_add(limit));
            let page = &instance_ids[offset.min(instance_ids.len())..];
            return Ok(json!({ "query": query, "offset": offset, "instance_ids": page }));
        }
        serde_json::to_value(index.page_slice(offset, limit)).map_err(RpcError::internal)
    }

    fn cadpack_digest(&mut self, params: DigestParams) -> RpcResult<Value> {
        let min = params.roi_min_mm;
        let max = params.roi_max_mm;
        if min.into_iter().zip(max).any(|(min, max)| min > max) {
            return Err(RpcError::invalid_params(
                "ROI minimum must not exceed its maximum",
            ));
        }
        let index = self.cadpack_index(&params.cadpack_path)?;
        serde_json::to_value(build_roi_interface_digest(index, min, max))
            .map_err(RpcError::internal)
    }

    fn cadpack_index(&mut self, raw_path: &str) -> RpcResult<&VirtualAssemblyIndex> {
        let path = self.path(raw_path, false)?;
        let path = if self.workspace.is_none() {
            fs::canonicalize(path).map_err(RpcError::internal)?
        } else {
            path
        };
        let stamp = FileStamp::read(&path)?;
        let cached = self
            .cadpacks
            .iter()
            .position(|entry| entry.path == path)
            .and_then(|position| self.cadpacks.remove(position));
        let entry = match cached {
            Some(entry) if entry.stamp == stamp => entry,
            _ => {
                // Reuse the CLI decoder and its validation for both supported tree chunk layouts.
                let mut page = report_json(
                    cadpack_cmd::tree(&path, 0, usize::MAX, None).map_err(RpcError::internal)?,
                )?;
                let nodes = page
                    .get_mut("nodes")
                    .map(Value::take)
                    .ok_or_else(|| RpcError::internal("CADPack tree report has no nodes"))?;
                let nodes = serde_json::from_value(nodes).map_err(RpcError::internal)?;
                if FileStamp::read(&path)? != stamp {
                    return Err(RpcError::internal(
                        "CADPack changed while its tree was loading",
                    ));
                }
                CachedCadpack {
                    path,
                    stamp,
                    index: VirtualAssemblyIndex::new(nodes),
                }
            }
        };
        self.cadpacks.push_front(entry);
        self.cadpacks.truncate(CADPACK_CACHE_ENTRIES);
        Ok(&self.cadpacks[0].index)
    }
}

fn rpc_daemon_session_error(err: DaemonSessionError) -> RpcError {
    if err.invalid_params {
        RpcError::invalid_params(err.message)
    } else {
        RpcError::new(-32000, err.message)
    }
}

fn is_forbidden_windows_component(text: &str) -> bool {
    if text.is_empty() || text.chars().any(char::is_control) || text.contains(':') {
        return true;
    }
    let trimmed = text.trim_end_matches(|ch: char| ch == '.' || ch == ' ');
    if trimmed.is_empty() {
        return true;
    }
    let stem = trimmed.split('.').next().unwrap_or("");
    matches!(
        stem.to_ascii_lowercase().as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

fn decode_params<T: DeserializeOwned>(params: Option<Value>) -> RpcResult<T> {
    let params = params.unwrap_or_else(|| json!({}));
    if !params.is_object() {
        return Err(RpcError::invalid_params("expected named parameters"));
    }
    serde_json::from_value(params).map_err(|error| RpcError::invalid_params(error.to_string()))
}

fn report_json(output: CommandOutput) -> RpcResult<Value> {
    match output {
        CommandOutput::Report { json, .. } => Ok(json),
        CommandOutput::Kcl(_) => Err(RpcError::internal("expected a JSON report")),
    }
}

fn error_response(id: Value, error: RpcError) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

fn serve(
    state: &mut DaemonState,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? != 0 {
        let (response, shutdown) = state.handle_line(&line);
        serde_json::to_writer(&mut output, &response)?;
        output.write_all(b"\n")?;
        output.flush()?;
        if shutdown {
            break;
        }
        line.clear();
    }
    Ok(())
}

pub(super) fn run(args: DaemonArgs, kernel: Arc<dyn GeometryKernel + Send + Sync>) -> ExitCode {
    let result = DaemonState::new(args, kernel).and_then(|mut state| {
        serve(&mut state, io::stdin().lock(), io::stdout().lock())?;
        Ok(())
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("daemon: {error:#}");
            ExitCode::FAILURE
        }
    }
}
