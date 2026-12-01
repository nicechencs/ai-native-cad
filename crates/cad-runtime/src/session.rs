//! One open `.aicad` document and the host that creates it.
//!
//! Every mutating call writes through `SqliteContainer` before it replaces the
//! in-memory graph. Undo moves the SQLite oplog cursor backwards and pushes the
//! undone entry onto SQLite `redo_stack`, so redo history persists across
//! processes and is cleared atomically when a new forward mutation commits.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use cad_api::{
    CanonicalGraph, ChangeSummary, NodeId, NodeRecoveryHint, SemanticCommand, apply_commands,
};
use cad_cadpack::{
    AssemblyTreeNode, RoiInterfaceDigest, VirtualAssemblyIndex, build_roi_interface_digest,
};
use cad_container::{
    AicadProject, BranchInfo, BranchPurpose, ContainerError, ContainerManifest,
    KclProjectionPolicy, KernelFingerprint, OplogActor, ProjectSnapshot, SqliteContainer,
};
use cad_evaluator::{
    CoordFrame3D, EvaluatedCurve3D, MerkleEvalCache, PreloadedExternalRefs, ProjectEvalInput,
    SheetMetalBodyState,
};
use cad_ir::{KernelIdentity, VerificationReport};
use cad_kernel_occt::{
    BBox3, GeometryKernel, IBRepKernel, SolidShape, StepExportPolicy, default_brep_kernel,
};
use cad_topo::TopoSnapshot;

use crate::error::{RuntimeError, log_runtime_error};
use crate::render_export::{RenderRequest, RenderedView};
use crate::sandbox::{canonicalize_workspace, resolve_in_workspace};
use crate::scheduler::{ComputeScheduler, JobError, Priority};
use crate::session_eval::{EvalFacts, EvalProduct, evaluate_graph_with_cache};
use crate::session_history::{head_of, latest_summary, node_delta, seq_to_rev};
use crate::session_verify::{VerifyView, verify_view};
use crate::types::{
    Actor, BranchTarget, BranchVerificationOutcome, CancelToken, CommitIfPassOutcome, ExecOutcome,
    ExportArtifactReport, LiveAttachApprovalGrant, LiveAttachApprovalRequest, LiveAttachOperation,
    RuntimeMode, SessionContext, SolidDigest, VerificationProfile, ViewportContext, ensure_running,
};

pub use crate::session_export::encode_solid_3mf;
pub use crate::session_verify::fast_verification_passes;

static COMMIT_IF_PASS_STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

fn default_kernel_and_identity() -> (Arc<dyn GeometryKernel + Send + Sync>, KernelIdentity) {
    let brep = default_brep_kernel();
    let kernel: Arc<dyn IBRepKernel> = Arc::from(brep);
    let kernel: Arc<dyn GeometryKernel + Send + Sync> = kernel;
    let identity = identity_from_geometry_kernel(kernel.as_ref());
    (kernel, identity)
}

fn identity_from_geometry_kernel(kernel: &dyn GeometryKernel) -> KernelIdentity {
    let metadata = kernel.kernel_metadata();
    KernelIdentity::new(
        kernel.backend_name(),
        metadata.version,
        kernel.supports_authoritative_delivery(),
    )
}

fn fingerprint_from_identity(identity: &KernelIdentity) -> KernelFingerprint {
    KernelFingerprint::new(&identity.provider, &identity.version)
}

struct WriteTarget {
    branch: String,
    /// Live-attached external agents fork `agent/<client>/<session_id>` from `main`
    /// on the first write. The branch is created only after the revision check.
    fork_from_main: bool,
}

#[derive(Clone, Debug)]
struct StoredLiveAttachGrant {
    operation: LiveAttachOperation,
    branch: String,
    revision: u64,
    main_revision: Option<u64>,
}

/// Sanitize an untrusted client or session identifier into a safe single branch component.
pub fn sanitize_branch_component(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|&ch| !is_disallowed_branch_char(ch))
        .collect();
    let cleaned: String = filtered.trim().chars().take(240).collect();
    let mut out = String::new();
    for ch in cleaned.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "mcp".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn agent_preview_branch(client: &str, session_id: &str) -> String {
    format!(
        "agent/{}/{}",
        sanitize_branch_component(client),
        sanitize_branch_component(session_id)
    )
}

fn is_disallowed_branch_char(ch: char) -> bool {
    if ch.is_control() {
        return true;
    }
    let code = ch as u32;
    matches!(
        code,
        0x2028..=0x2029
            | 0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE007F
    )
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let left = a.as_bytes();
    let right = b.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&x, &y) in left.iter().zip(right.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Host handle. Desktop and headless processes share the session type below.
pub struct DocumentRuntime {
    workspace_root: PathBuf,
    mode: RuntimeMode,
    ipc_endpoint: String,
    kernel: Arc<dyn GeometryKernel + Send + Sync>,
    kernel_identity: KernelIdentity,
}

impl DocumentRuntime {
    /// CLI, CI, or a git worktree. No discovery file is written.
    pub fn headless(workspace_root: impl AsRef<Path>) -> Result<Self, RuntimeError> {
        Self::new(workspace_root.as_ref(), RuntimeMode::Headless)
    }

    /// Desktop host. The endpoint name is recorded; the pipe or socket is bound later.
    pub fn live_attached(workspace_root: impl AsRef<Path>) -> Result<Self, RuntimeError> {
        Self::new(workspace_root.as_ref(), RuntimeMode::LiveAttached)
    }

    fn new(workspace_root: &Path, mode: RuntimeMode) -> Result<Self, RuntimeError> {
        let started = Instant::now();
        let workspace_root = match canonicalize_workspace(workspace_root) {
            Ok(root) => root,
            Err(err) => {
                log_runtime_error(
                    "cad-runtime",
                    "runtime_init",
                    Some(workspace_root),
                    started.elapsed().as_millis() as u64,
                    &err,
                );
                return Err(err);
            }
        };
        let ipc_endpoint = crate::discovery::default_ipc_endpoint(&workspace_root);
        let (kernel, kernel_identity) = default_kernel_and_identity();
        cad_observe::tracing::info!(
            component = "cad-runtime",
            operation = "runtime_init",
            path = %workspace_root.display(),
            duration_ms = started.elapsed().as_millis() as u64,
            "initialized document runtime (mode={mode:?})"
        );
        Ok(Self {
            workspace_root,
            mode,
            ipc_endpoint,
            kernel,
            kernel_identity,
        })
    }

    /// Inject a caller-supplied geometry kernel for dependency injection or testing.
    pub fn with_kernel(mut self, kernel: Arc<dyn GeometryKernel + Send + Sync>) -> Self {
        self.kernel_identity = identity_from_geometry_kernel(kernel.as_ref());
        self.kernel = kernel;
        self
    }

    pub fn mode(&self) -> RuntimeMode {
        self.mode
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn ipc_endpoint(&self) -> &str {
        &self.ipc_endpoint
    }

    pub fn kernel(&self) -> &Arc<dyn GeometryKernel + Send + Sync> {
        &self.kernel
    }

    pub fn kernel_identity(&self) -> KernelIdentity {
        self.kernel_identity.clone()
    }

    pub fn kernel_fingerprint(&self) -> KernelFingerprint {
        fingerprint_from_identity(&self.kernel_identity)
    }

    pub fn create_session(
        &self,
        path: impl AsRef<Path>,
        project_name: impl Into<String>,
    ) -> Result<DocumentSession, RuntimeError> {
        self.create_session_with_cache(path, project_name, MerkleEvalCache::new())
    }

    pub fn create_session_with_cache(
        &self,
        path: impl AsRef<Path>,
        project_name: impl Into<String>,
        merkle_cache: MerkleEvalCache,
    ) -> Result<DocumentSession, RuntimeError> {
        self.create_session_with_shared_cache(path, project_name, Arc::new(merkle_cache))
    }

    /// Create a document using a cache shared by multiple sessions and evaluators.
    pub fn create_session_with_shared_cache(
        &self,
        path: impl AsRef<Path>,
        project_name: impl Into<String>,
        merkle_cache: Arc<MerkleEvalCache>,
    ) -> Result<DocumentSession, RuntimeError> {
        let mut session = DocumentSession::create_with_kernel_identity_and_cache(
            path,
            &self.workspace_root,
            project_name,
            Arc::clone(&self.kernel),
            self.kernel_identity.clone(),
            merkle_cache,
        )?;
        session.mode = self.mode;
        session.ipc_endpoint = self.ipc_endpoint.clone();
        Ok(session)
    }

    pub fn open_session(&self, path: impl AsRef<Path>) -> Result<DocumentSession, RuntimeError> {
        self.open_session_with_cache(path, MerkleEvalCache::new())
    }

    pub fn open_session_with_cache(
        &self,
        path: impl AsRef<Path>,
        merkle_cache: MerkleEvalCache,
    ) -> Result<DocumentSession, RuntimeError> {
        self.open_session_with_shared_cache(path, Arc::new(merkle_cache))
    }

    /// Open a document using a cache shared by multiple sessions and evaluators.
    pub fn open_session_with_shared_cache(
        &self,
        path: impl AsRef<Path>,
        merkle_cache: Arc<MerkleEvalCache>,
    ) -> Result<DocumentSession, RuntimeError> {
        let mut session = DocumentSession::open_with_kernel_identity_and_cache(
            path,
            &self.workspace_root,
            Arc::clone(&self.kernel),
            self.kernel_identity.clone(),
            merkle_cache,
        )?;
        session.mode = self.mode;
        session.ipc_endpoint = self.ipc_endpoint.clone();
        Ok(session)
    }
}

/// Stateful document. The SQLite file is the source of truth after each commit.
pub struct DocumentSession {
    pub(crate) container: SqliteContainer,
    pub(crate) path: PathBuf,
    pub(crate) workspace_root: PathBuf,
    pub(crate) project_name: String,
    pub(crate) active_branch: String,
    pub(crate) revision: u64,
    pub(crate) graph: CanonicalGraph,
    pub(crate) kernel: Arc<dyn GeometryKernel + Send + Sync>,
    pub(crate) kernel_identity: KernelIdentity,
    pub(crate) merkle_cache: Arc<MerkleEvalCache>,
    pub(crate) last_solids: SolidDigest,
    pub(crate) output_solids: BTreeMap<NodeId, SolidShape>,
    pub(crate) local_component_solids: BTreeMap<NodeId, SolidShape>,
    datum_points_cache: BTreeMap<NodeId, [f64; 3]>,
    datum_frames_cache: BTreeMap<NodeId, CoordFrame3D>,
    datum_planes_cache: BTreeMap<NodeId, CoordFrame3D>,
    curves_3d_cache: BTreeMap<NodeId, EvaluatedCurve3D>,
    pub(crate) sheet_metal_states: BTreeMap<NodeId, SheetMetalBodyState>,
    pub(crate) topo_cache: TopoSnapshot,
    pub(crate) eval_facts: EvalFacts,
    pub(crate) actor: Actor,
    pub(crate) viewport: ViewportContext,
    pub(crate) cancel: CancelToken,
    pub(crate) mode: RuntimeMode,
    pub(crate) ipc_endpoint: String,
    live_attach_approvals: BTreeMap<String, StoredLiveAttachGrant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AuthorizedLiveAttach {
    pub revision: u64,
    pub main_revision: Option<u64>,
}

impl DocumentSession {
    /// Create a new `.aicad` file. An existing file at `path` is replaced by the container.
    pub fn create(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        project_name: impl Into<String>,
    ) -> Result<Self, RuntimeError> {
        let (kernel, kernel_identity) = default_kernel_and_identity();
        Self::create_with_kernel_and_identity(
            path,
            workspace_root,
            project_name,
            kernel,
            kernel_identity,
        )
    }

    /// Create a new `.aicad` file using an injected geometry kernel.
    pub fn create_with_kernel(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        project_name: impl Into<String>,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
    ) -> Result<Self, RuntimeError> {
        let kernel_identity = identity_from_geometry_kernel(kernel.as_ref());
        Self::create_with_kernel_and_identity(
            path,
            workspace_root,
            project_name,
            kernel,
            kernel_identity,
        )
    }

    fn create_with_kernel_and_identity(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        project_name: impl Into<String>,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        kernel_identity: KernelIdentity,
    ) -> Result<Self, RuntimeError> {
        Self::create_with_kernel_identity_and_cache(
            path,
            workspace_root,
            project_name,
            kernel,
            kernel_identity,
            Arc::new(MerkleEvalCache::new()),
        )
    }

    fn create_with_kernel_identity_and_cache(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        project_name: impl Into<String>,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        kernel_identity: KernelIdentity,
        merkle_cache: Arc<MerkleEvalCache>,
    ) -> Result<Self, RuntimeError> {
        let started = Instant::now();
        let path_ref = path.as_ref();
        let res = Self::create_with_kernel_identity_and_cache_inner(
            path_ref,
            workspace_root.as_ref(),
            project_name.into(),
            kernel,
            kernel_identity,
            merkle_cache,
        );
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(session) => cad_observe::tracing::info!(
                component = "cad-runtime",
                operation = "create_session",
                path = %session.path.display(),
                duration_ms,
                "created document session"
            ),
            Err(err) => log_runtime_error(
                "cad-runtime",
                "create_session",
                Some(path_ref),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn create_with_kernel_identity_and_cache_inner(
        path: &Path,
        workspace_root: &Path,
        project_name: String,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        kernel_identity: KernelIdentity,
        merkle_cache: Arc<MerkleEvalCache>,
    ) -> Result<Self, RuntimeError> {
        if project_name.trim().is_empty() {
            return Err(RuntimeError::Invalid("project name is empty".into()));
        }
        let workspace_root = canonicalize_workspace(workspace_root)?;
        let path = resolve_in_workspace(&workspace_root, path)?;
        let graph = CanonicalGraph::new(&project_name);
        let mut manifest = ContainerManifest::new(
            &project_name,
            fingerprint_from_identity(&kernel_identity),
        );
        manifest.kcl_projection_policy = KclProjectionPolicy::OnDemandDynamic;
        manifest.kcl_view = None;
        let project = AicadProject::new(manifest, graph);
        let container = SqliteContainer::create(&path, &project)?;
        Self::from_container(
            container,
            path,
            workspace_root,
            RuntimeMode::Headless,
            kernel,
            kernel_identity,
            merkle_cache,
        )
    }

    /// Open an existing `.aicad` file inside `workspace_root`.
    pub fn open(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
    ) -> Result<Self, RuntimeError> {
        let (kernel, kernel_identity) = default_kernel_and_identity();
        Self::open_with_kernel_and_identity(path, workspace_root, kernel, kernel_identity)
    }

    /// Open an existing `.aicad` file inside `workspace_root` using an injected geometry kernel.
    pub fn open_with_kernel(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
    ) -> Result<Self, RuntimeError> {
        let kernel_identity = identity_from_geometry_kernel(kernel.as_ref());
        Self::open_with_kernel_and_identity(path, workspace_root, kernel, kernel_identity)
    }

    /// Open an existing `.aicad` file inside `workspace_root` with a pre-warmed [`MerkleEvalCache`].
    pub fn open_with_merkle_cache(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        merkle_cache: MerkleEvalCache,
    ) -> Result<Self, RuntimeError> {
        let kernel_identity = identity_from_geometry_kernel(kernel.as_ref());
        Self::open_with_kernel_identity_and_cache(
            path,
            workspace_root,
            kernel,
            kernel_identity,
            Arc::new(merkle_cache),
        )
    }

    fn open_with_kernel_and_identity(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        kernel_identity: KernelIdentity,
    ) -> Result<Self, RuntimeError> {
        Self::open_with_kernel_identity_and_cache(
            path,
            workspace_root,
            kernel,
            kernel_identity,
            Arc::new(MerkleEvalCache::new()),
        )
    }

    fn open_with_kernel_identity_and_cache(
        path: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        kernel_identity: KernelIdentity,
        merkle_cache: Arc<MerkleEvalCache>,
    ) -> Result<Self, RuntimeError> {
        let started = Instant::now();
        let path_ref = path.as_ref();
        let res = Self::open_with_kernel_identity_and_cache_inner(
            path_ref,
            workspace_root.as_ref(),
            kernel,
            kernel_identity,
            merkle_cache,
        );
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(session) => cad_observe::tracing::info!(
                component = "cad-runtime",
                operation = "open_session",
                path = %session.path.display(),
                duration_ms,
                "opened document session"
            ),
            Err(err) => log_runtime_error(
                "cad-runtime",
                "open_session",
                Some(path_ref),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn open_with_kernel_identity_and_cache_inner(
        path: &Path,
        workspace_root: &Path,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        kernel_identity: KernelIdentity,
        merkle_cache: Arc<MerkleEvalCache>,
    ) -> Result<Self, RuntimeError> {
        let workspace_root = canonicalize_workspace(workspace_root)?;
        let path = resolve_in_workspace(&workspace_root, path)?;
        let container = SqliteContainer::open(&path)?;
        Self::from_container(
            container,
            path,
            workspace_root,
            RuntimeMode::Headless,
            kernel,
            kernel_identity,
            merkle_cache,
        )
    }

    fn from_container(
        mut container: SqliteContainer,
        path: PathBuf,
        workspace_root: PathBuf,
        mode: RuntimeMode,
        kernel: Arc<dyn GeometryKernel + Send + Sync>,
        kernel_identity: KernelIdentity,
        merkle_cache: Arc<MerkleEvalCache>,
    ) -> Result<Self, RuntimeError> {
        let ProjectSnapshot {
            active_branch,
            head_seq,
            graph,
            blobs,
            ..
        } = container.load_project_snapshot(None)?;
        let revision = seq_to_rev(head_seq);
        let project_name = container.load_project_lazy()?.manifest.project_name;
        let fingerprint = fingerprint_from_identity(&kernel_identity);
        let ext_refs = PreloadedExternalRefs::preload_from_sqlite(&container, &graph)?;
        let product = evaluate_graph_with_cache(
            kernel.as_ref(),
            &fingerprint,
            &merkle_cache,
            &ProjectEvalInput {
                graph: &graph,
                blobs: &blobs,
                parent_container: Some(&path),
                workspace_root: Some(&workspace_root),
                external_refs: Some(&ext_refs),
            },
            &[],
        )?;
        let ipc_endpoint = crate::discovery::default_ipc_endpoint(&workspace_root);
        Ok(Self {
            container,
            path,
            workspace_root,
            project_name,
            active_branch,
            revision,
            graph,
            kernel,
            kernel_identity,
            merkle_cache,
            last_solids: product.digest,
            output_solids: product.solids,
            local_component_solids: product.local_component_solids,
            datum_points_cache: product.datum_points,
            datum_frames_cache: product.datum_frames,
            datum_planes_cache: product.datum_planes,
            curves_3d_cache: product.curves_3d,
            sheet_metal_states: product.sheet_metal_states,
            topo_cache: product.snapshot,
            eval_facts: product.facts,
            actor: Actor::HumanUi,
            viewport: ViewportContext::default(),
            cancel: CancelToken::new(),
            mode,
            ipc_endpoint,
            live_attach_approvals: BTreeMap::new(),
        })
    }

    /// Confirm the open branch still matches the SQLite head.
    ///
    /// Edits are already committed. This does not rewrite the file, because a
    /// full project rewrite would drop the oplog.
    pub fn save(&self) -> Result<(), RuntimeError> {
        let started = Instant::now();
        let res = (|| -> Result<(), RuntimeError> {
            let (disk, seq) = self
                .container
                .load_branch_graph_with_seq(&self.active_branch)?;
            let head = seq_to_rev(seq);
            if head != self.revision {
                return Err(self.conflict(self.revision, head, &self.active_branch)?);
            }
            if disk != self.graph {
                return Err(RuntimeError::PersistMismatch);
            }
            Ok(())
        })();
        if let Err(err) = &res {
            log_runtime_error(
                "cad-runtime",
                "save",
                Some(&self.path),
                started.elapsed().as_millis() as u64,
                err,
            );
        }
        res
    }

    /// Write the live KCL view to a path inside the workspace.
    pub fn export_kcl(&self, dest: impl AsRef<Path>) -> Result<(), RuntimeError> {
        let started = Instant::now();
        let dest_ref = dest.as_ref();
        let res = (|| -> Result<(), RuntimeError> {
            let path = resolve_in_workspace(&self.workspace_root, dest_ref)?;
            crate::write_file_atomic(&path, self.emit_kcl_view()?.as_bytes())?;
            Ok(())
        })();
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(()) => cad_observe::tracing::info!(
                component = "cad-runtime",
                operation = "export_kcl",
                path = %dest_ref.display(),
                duration_ms,
                "exported KCL view"
            ),
            Err(err) => log_runtime_error(
                "cad-runtime",
                "export_kcl",
                Some(dest_ref),
                duration_ms,
                err,
            ),
        }
        res
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn project_name(&self) -> &str {
        &self.project_name
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn active_branch(&self) -> &str {
        &self.active_branch
    }

    pub fn graph(&self) -> &CanonicalGraph {
        &self.graph
    }

    pub fn solids(&self) -> &SolidDigest {
        &self.last_solids
    }

    /// Evaluated terminal solids and their producing node IDs.
    pub fn terminal_solids(&self) -> Vec<(&NodeId, &SolidShape)> {
        crate::session_export::select_solids(&self.graph, &self.output_solids, None, None)
            .unwrap_or_default()
    }

    /// Returns an evaluated solid for a specific node ID, if present.
    pub fn output_solid(&self, node_id: &NodeId) -> Option<&SolidShape> {
        self.output_solids.get(node_id)
    }

    pub fn kernel(&self) -> &Arc<dyn GeometryKernel + Send + Sync> {
        &self.kernel
    }

    pub fn kernel_identity(&self) -> KernelIdentity {
        self.kernel_identity.clone()
    }

    pub fn kernel_fingerprint(&self) -> KernelFingerprint {
        fingerprint_from_identity(&self.kernel_identity)
    }

    /// Name reported by the session geometry kernel (`occt` or `rust-brep-mvp`).
    pub fn kernel_backend_name(&self) -> &str {
        self.kernel.backend_name()
    }

    /// True when the session kernel supports authoritative B-Rep delivery.
    pub fn is_authoritative_occt(&self) -> bool {
        self.kernel_identity.authoritative
    }

    /// Topology candidates for the solids of the checked-out graph.
    pub fn topo_snapshot(&self) -> &TopoSnapshot {
        &self.topo_cache
    }

    /// Evaluated datum points of the checked-out graph in world coordinates (mm).
    pub fn datum_points(&self) -> &BTreeMap<NodeId, [f64; 3]> {
        &self.datum_points_cache
    }

    /// Evaluated datum frames of the checked-out graph in world coordinates.
    pub fn datum_frames(&self) -> &BTreeMap<NodeId, CoordFrame3D> {
        &self.datum_frames_cache
    }

    /// Evaluated datum planes of the checked-out graph in world coordinates.
    pub fn datum_planes(&self) -> &BTreeMap<NodeId, CoordFrame3D> {
        &self.datum_planes_cache
    }

    /// Evaluated 3D curves of the checked-out graph in world coordinates.
    pub fn curves_3d(&self) -> &BTreeMap<NodeId, EvaluatedCurve3D> {
        &self.curves_3d_cache
    }

    /// Render the checked-out revision's finished solids as PNGs in memory.
    ///
    /// Returns views in request order and never writes to the workspace or changes the revision.
    pub fn render_views(
        &self,
        views: &[&str],
        width: u32,
        height: u32,
        include_semantic: bool,
    ) -> Result<Vec<RenderedView>, RuntimeError> {
        let request = RenderRequest::new(views, width, height)?;
        let selected =
            crate::session_export::select_solids(&self.graph, &self.output_solids, None, None)?;
        let bbox = BBox3 {
            min: self.last_solids.bbox_min,
            max: self.last_solids.bbox_max,
        };
        request.render_solids(
            selected
                .into_iter()
                .map(|(id, solid)| (Some(id.0.as_str()), solid)),
            &bbox,
            include_semantic,
        )
    }

    /// Machine-readable recovery hints produced during the latest evaluation.
    pub fn recovery_hints(&self) -> &[NodeRecoveryHint] {
        &self.eval_facts.recovery_hints
    }

    /// Write a STEP, 3MF, DXF, or SVG file inside the workspace.
    ///
    /// `part_label` is a user-facing part name. It resolves to the finished
    /// solid, including when the name belongs to an upstream feature that a
    /// later feature consumed. `node_id` selects that node even when it is an
    /// intermediate feature.
    pub fn export_artifact(
        &self,
        format: &str,
        target_path: &Path,
        part_label: Option<&str>,
    ) -> Result<ExportArtifactReport, RuntimeError> {
        self.export_artifact_selection(format, target_path, part_label, None)
    }

    /// Same as [`Self::export_artifact`], plus an explicit node selection.
    pub fn export_artifact_selection(
        &self,
        format: &str,
        target_path: &Path,
        part_label: Option<&str>,
        node_id: Option<&str>,
    ) -> Result<ExportArtifactReport, RuntimeError> {
        crate::session_export::export_artifact(self, format, target_path, part_label, node_id)
    }

    /// Same as [`Self::export_artifact_selection`], with an explicit STEP export policy.
    pub fn export_artifact_with_step_policy(
        &self,
        format: &str,
        target_path: &Path,
        part_label: Option<&str>,
        node_id: Option<&str>,
        policy: StepExportPolicy,
    ) -> Result<ExportArtifactReport, RuntimeError> {
        crate::session_export::export_artifact_with_step_policy(
            self,
            format,
            target_path,
            part_label,
            node_id,
            policy,
        )
    }

    /// Run the fast or release verification profile. This does not mutate the document.
    pub fn verify(&self, profile: VerificationProfile) -> VerificationReport {
        let started = Instant::now();
        let report = verify_view(
            &VerifyView {
                graph: &self.graph,
                output_solids: &self.output_solids,
                solid_digest: &self.last_solids,
                eval_facts: &self.eval_facts,
                datum_points: &self.datum_points_cache,
                datum_frames: &self.datum_frames_cache,
                datum_planes: &self.datum_planes_cache,
                kernel: self.kernel.as_ref(),
                kernel_identity: &self.kernel_identity,
            },
            profile,
        );
        cad_observe::tracing::info!(
            component = "cad-runtime",
            operation = "verify",
            duration_ms = started.elapsed().as_millis() as u64,
            "verified active branch (profile={profile:?}, overall={:?})",
            report.overall_status
        );
        report
    }

    /// Run the 3D matrix-free H8 voxel FEA structural gate against the session's
    /// current evaluated terminal solids using an explicit structural contract.
    ///
    /// Returns the `L3_FEA` `VerificationCheck`, a lightweight summary payload,
    /// and the grid-ordered per-voxel Von Mises stress field (`MPa`).
    pub fn evaluate_structural_fea(
        &self,
        contract: &crate::StructuralFeaContract,
    ) -> crate::L3FeaEvaluation {
        let terminal =
            crate::session_export::select_solids(&self.graph, &self.output_solids, None, None)
                .unwrap_or_default();
        let (triangles, _, _) = crate::l3_dfm::build_triangle_scene(&terminal);
        crate::l3_fea::evaluate_l3_fea_triangles(&triangles, contract)
    }

    /// Run verification on a named branch without mutating `main`, `active_branch`, or redo history.
    pub fn verify_branch(
        &mut self,
        branch_name: &str,
        profile: VerificationProfile,
    ) -> Result<VerificationReport, RuntimeError> {
        let (report, _) = self.verify_branch_with_solids(branch_name, profile)?;
        Ok(report)
    }

    /// Run verification on a named branch and return `(VerificationReport, SolidDigest)` without mutating checkout state.
    pub fn verify_branch_with_solids(
        &mut self,
        branch_name: &str,
        profile: VerificationProfile,
    ) -> Result<(VerificationReport, SolidDigest), RuntimeError> {
        self.require_branch(branch_name)?;
        if branch_name == self.active_branch
            && head_of(&self.container, branch_name)? == self.revision
        {
            return Ok((self.verify(profile), self.last_solids.clone()));
        }
        let graph = self.load_graph_for(branch_name)?;
        let product = self.evaluate_graph_cancellable(&graph, None)?;
        let report = verify_view(
            &VerifyView {
                graph: &graph,
                output_solids: &product.solids,
                solid_digest: &product.digest,
                eval_facts: &product.facts,
                datum_points: &product.datum_points,
                datum_frames: &product.datum_frames,
                datum_planes: &product.datum_planes,
                kernel: self.kernel.as_ref(),
                kernel_identity: &self.kernel_identity,
            },
            profile,
        );
        Ok((report, product.digest))
    }

    /// Evaluates and returns owned terminal solids for a named branch without changing checkout state.
    pub fn evaluate_branch_terminal_solids(
        &mut self,
        branch_name: &str,
    ) -> Result<Vec<(NodeId, SolidShape)>, RuntimeError> {
        self.require_branch(branch_name)?;
        if branch_name == self.active_branch
            && head_of(&self.container, branch_name)? == self.revision
        {
            return Ok(self
                .terminal_solids()
                .into_iter()
                .map(|(id, solid)| (id.clone(), solid.clone()))
                .collect());
        }
        let graph = self.load_graph_for(branch_name)?;
        let product = self.evaluate_graph_cancellable(&graph, None)?;
        let selected = crate::session_export::select_solids(&graph, &product.solids, None, None)?;
        Ok(selected
            .into_iter()
            .map(|(id, solid)| (id.clone(), solid.clone()))
            .collect())
    }

    /// Evaluate and verify candidates on the shared background workers,
    /// returning outcomes in request order without changing the checkout.
    pub fn verify_branches_concurrent(
        &mut self,
        branches: &[String],
        profile: VerificationProfile,
    ) -> Result<Vec<BranchVerificationOutcome>, RuntimeError> {
        let started = Instant::now();
        let res = self.verify_branches_concurrent_inner(branches, profile);
        let duration_ms = started.elapsed().as_millis() as u64;
        if let Err(err) = &res {
            log_runtime_error(
                "cad-runtime",
                "verify_branches_concurrent",
                Some(&self.path),
                duration_ms,
                err,
            );
        }
        res
    }

    fn verify_branches_concurrent_inner(
        &mut self,
        branches: &[String],
        profile: VerificationProfile,
    ) -> Result<Vec<BranchVerificationOutcome>, RuntimeError> {
        if branches.is_empty() {
            return Err(RuntimeError::Invalid("branches must not be empty".into()));
        }
        ensure_running(&self.cancel, None)?;
        let mut prepared = Vec::with_capacity(branches.len());
        let mut live = None;
        for branch_name in branches {
            let branch = branch_name.trim();
            if branch.is_empty() {
                return Err(RuntimeError::Invalid(
                    "branch name must not be empty".into(),
                ));
            }
            self.require_branch(branch)?;
            let input = if branch == self.active_branch
                && head_of(&self.container, branch)? == self.revision
            {
                live.get_or_insert_with(|| {
                    Arc::new((
                        self.graph.clone(),
                        self.output_solids.clone(),
                        self.eval_facts.clone(),
                        self.last_solids.clone(),
                        self.datum_points_cache.clone(),
                        self.datum_frames_cache.clone(),
                        self.datum_planes_cache.clone(),
                    ))
                });
                None
            } else {
                let graph = self.load_graph_for(branch)?;
                let blobs = self.container.load_graph_blobs(&graph)?;
                let external_refs =
                    PreloadedExternalRefs::preload_from_sqlite(&self.container, &graph)?;
                Some((graph, blobs, external_refs))
            };
            prepared.push((branch.to_owned(), input));
        }

        let fingerprint = self.kernel_fingerprint();
        let jobs = prepared
            .into_iter()
            .map(|(branch, input)| {
                let kernel = Arc::clone(&self.kernel);
                let fingerprint = fingerprint.clone();
                let kernel_identity = self.kernel_identity.clone();
                let path = self.path.clone();
                let workspace = self.workspace_root.clone();
                let cache = self.shared_merkle_cache();
                let cancel = self.cancel_token();
                let live = live.clone();
                move || -> Result<_, RuntimeError> {
                    let (report, solids) = if let Some((graph, blobs, external_refs)) = input {
                        let product = evaluate_graph_with_cache(
                            kernel.as_ref(),
                            &fingerprint,
                            &cache,
                            &ProjectEvalInput {
                                graph: &graph,
                                blobs: &blobs,
                                parent_container: Some(&path),
                                workspace_root: Some(&workspace),
                                external_refs: Some(&external_refs),
                            },
                            &[cancel.atomic_flag_ref()],
                        )?;
                        let report = verify_view(
                            &VerifyView {
                                graph: &graph,
                                output_solids: &product.solids,
                                solid_digest: &product.digest,
                                eval_facts: &product.facts,
                                datum_points: &product.datum_points,
                                datum_frames: &product.datum_frames,
                                datum_planes: &product.datum_planes,
                                kernel: kernel.as_ref(),
                                kernel_identity: &kernel_identity,
                            },
                            profile,
                        );
                        (report, product.digest)
                    } else {
                        let (
                            graph,
                            output_solids,
                            facts,
                            digest,
                            datum_points,
                            datum_frames,
                            datum_planes,
                        ) = live.as_deref().expect("live snapshot");
                        let report = verify_view(
                            &VerifyView {
                                graph,
                                output_solids,
                                solid_digest: digest,
                                eval_facts: facts,
                                datum_points,
                                datum_frames,
                                datum_planes,
                                kernel: kernel.as_ref(),
                                kernel_identity: &kernel_identity,
                            },
                            profile,
                        );
                        (report, digest.clone())
                    };
                    Ok(BranchVerificationOutcome {
                        branch,
                        report,
                        solids,
                    })
                }
            })
            .collect();
        let outputs = ComputeScheduler::global().execute_batch(
            Priority::Background,
            Some(&self.cancel),
            jobs,
        );
        outputs
            .into_iter()
            .map(|output| {
                output.map_err(|error| match error {
                    JobError::Cancelled => RuntimeError::Cancelled,
                    JobError::Panicked => {
                        RuntimeError::Eval("branch verification worker panicked".into())
                    }
                    JobError::NestedBatch => {
                        RuntimeError::Eval("nested branch verification batch".into())
                    }
                })?
            })
            .collect()
    }

    /// Borrow the in-memory node-level Merkle geometry cache.
    pub fn merkle_cache(&self) -> &MerkleEvalCache {
        &self.merkle_cache
    }

    /// Return the shared cache handle used by this session.
    pub fn shared_merkle_cache(&self) -> Arc<MerkleEvalCache> {
        Arc::clone(&self.merkle_cache)
    }

    /// Consume this session and return its warmed cache, cloning it if still shared.
    pub fn into_merkle_cache(self) -> MerkleEvalCache {
        Arc::unwrap_or_clone(self.merkle_cache)
    }

    /// Compute the same bounded ROI digest as cadpack inspection, using the checked-out
    /// revision's evaluated assembly components and standalone finished solids.
    /// IDs are local to this evaluated snapshot; `part_number` is the component or node ID.
    /// Boxes are in world millimeters, and `frozen_lightweight` is always false.
    pub fn inspect_live_roi_digest(
        &self,
        min_mm: [f64; 3],
        max_mm: [f64; 3],
    ) -> Result<RoiInterfaceDigest, RuntimeError> {
        let roi = BBox3 {
            min: min_mm,
            max: max_mm,
        };
        if !roi.is_valid() {
            return Err(RuntimeError::Invalid(
                "ROI coordinates must be finite and the minimum must not exceed the maximum".into(),
            ));
        }
        let mut nodes = Vec::new();
        let mut add_component = |id: &str, name: &str, bbox: BBox3| {
            if bbox.is_valid() {
                let instance_id = nodes.len() as u32;
                nodes.push(AssemblyTreeNode {
                    instance_id,
                    parent_id: None,
                    prototype_id: instance_id,
                    name: if name.is_empty() {
                        id.into()
                    } else {
                        name.into()
                    },
                    part_number: id.into(),
                    bbox_min_mm: bbox.min,
                    bbox_max_mm: bbox.max,
                    frozen_lightweight: false,
                });
            }
        };
        if !self.output_solids.is_empty() {
            for (id, solid) in
                crate::session_export::select_solids(&self.graph, &self.output_solids, None, None)?
            {
                if solid.components.is_empty() {
                    let name = self
                        .graph
                        .nodes
                        .get(id.0.as_str())
                        .map(|node| node.name.as_str())
                        .filter(|name| !name.is_empty())
                        .unwrap_or(&solid.part_name);
                    add_component(&id.0, name, solid.csg.bbox());
                } else {
                    for component in &solid.components {
                        add_component(
                            &component.component_id,
                            &component.part_name,
                            component.bbox_mm,
                        );
                    }
                }
            }
        }
        let index = VirtualAssemblyIndex::new(nodes);
        Ok(build_roi_interface_digest(&index, min_mm, max_mm))
    }

    /// Compute a bounded spatial ROI digest for a `.cadpack` inside this session's workspace.
    pub fn inspect_cadpack_roi_digest(
        &self,
        cadpack_path: &Path,
        min_mm: [f64; 3],
        max_mm: [f64; 3],
    ) -> Result<cad_cadpack::RoiInterfaceDigest, RuntimeError> {
        crate::inspect_cadpack_roi_digest(&self.workspace_root, cadpack_path, min_mm, max_mm)
    }

    pub fn mode(&self) -> RuntimeMode {
        self.mode
    }

    pub fn ipc_endpoint(&self) -> &str {
        &self.ipc_endpoint
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }

    pub fn set_actor(&mut self, actor: Actor) {
        self.actor = actor;
    }

    pub fn viewport(&self) -> &ViewportContext {
        &self.viewport
    }

    pub fn set_viewport(&mut self, viewport: ViewportContext) {
        self.viewport = viewport;
    }

    pub fn context(&self) -> SessionContext {
        SessionContext {
            revision: self.revision,
            active_branch: self.active_branch.clone(),
            project_name: self.project_name.clone(),
            actor: self.actor.clone(),
            mode: self.mode,
            viewport: self.viewport.clone(),
        }
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    pub fn request_cancel(&self) {
        self.cancel.cancel();
    }

    pub fn reset_cancel(&self) {
        self.cancel.reset();
    }

    /// Evaluate the open graph again. The Merkle cache is preserved across runs.
    pub fn re_evaluate(&mut self) -> Result<SolidDigest, RuntimeError> {
        let graph = self.graph.clone();
        let product = self.evaluate_graph_cancellable(&graph, None)?;
        Ok(self.adopt(product))
    }

    /// Issue a single-use, host-bound approval grant tied to `(operation, branch, revision)`
    /// (and `main` revision for `CommitPreview` or explicit `main_revision`).
    pub fn issue_live_attach_approval(
        &mut self,
        req: LiveAttachApprovalRequest,
    ) -> Result<LiveAttachApprovalGrant, RuntimeError> {
        let branch = req.branch.trim();
        if branch.is_empty() {
            return Err(RuntimeError::Invalid("approval branch is empty".into()));
        }
        let actual_rev = head_of(&self.container, branch)?;
        if actual_rev != req.revision {
            return Err(self.conflict(req.revision, actual_rev, branch)?);
        }
        let bound_main = if req.operation == LiveAttachOperation::CommitPreview
            || req.main_revision.is_some()
        {
            let main_head = head_of(&self.container, "main")?;
            if let Some(expected_main) = req.main_revision
                && expected_main != main_head
            {
                return Err(self.conflict(expected_main, main_head, "main")?);
            }
            Some(main_head)
        } else {
            None
        };
        let mut raw = [0u8; 32];
        crate::discovery::fill_random(&mut raw)?;
        let token = crate::discovery::hex_encode(&raw);
        let digest = crate::discovery::sha256_hex(token.as_bytes());
        self.live_attach_approvals.insert(
            digest,
            StoredLiveAttachGrant {
                operation: req.operation,
                branch: branch.to_owned(),
                revision: req.revision,
                main_revision: bound_main,
            },
        );
        Ok(LiveAttachApprovalGrant {
            token,
            operation: req.operation,
            branch: branch.to_owned(),
            revision: req.revision,
            main_revision: bound_main,
        })
    }

    /// Revoke any pending live-attach approval grants targeting `branch`.
    pub fn revoke_live_attach_approvals_for_branch(&mut self, branch: &str) {
        self.live_attach_approvals
            .retain(|_, grant| grant.branch != branch);
    }

    /// Clear all pending live-attach approval grants.
    pub fn clear_live_attach_approvals(&mut self) {
        self.live_attach_approvals.clear();
    }

    pub(crate) fn authorize_live_attach_mutation(
        &mut self,
        op: LiveAttachOperation,
        branch: &str,
        expected_revision: Option<u64>,
        approval_token: Option<&str>,
    ) -> Result<AuthorizedLiveAttach, RuntimeError> {
        let Some(raw_token) = approval_token.map(str::trim).filter(|t| !t.is_empty()) else {
            return Err(RuntimeError::Unauthorized(format!(
                "live_attached {op:?} on `{branch}` requires host approval"
            )));
        };
        let presented_digest = crate::discovery::sha256_hex(raw_token.as_bytes());
        let mut matched_key: Option<String> = None;
        for key in self.live_attach_approvals.keys() {
            if constant_time_str_eq(key, &presented_digest) {
                matched_key = Some(key.clone());
            }
        }
        let Some(key) = matched_key else {
            return Err(RuntimeError::Unauthorized(
                "invalid or already-consumed approval token".into(),
            ));
        };
        let grant = self
            .live_attach_approvals
            .remove(&key)
            .expect("matched approval key");
        if grant.operation != op || grant.branch != branch {
            return Err(RuntimeError::Unauthorized(format!(
                "approval token bound to ({:?}, `{}`) cannot authorize ({:?}, `{branch}`)",
                grant.operation, grant.branch, op
            )));
        }
        if expected_revision.is_some_and(|exp| exp != grant.revision) {
            return Err(RuntimeError::Unauthorized(format!(
                "approval token revision {} does not match expected revision {:?}",
                grant.revision, expected_revision
            )));
        }
        let live_rev = head_of(&self.container, branch)?;
        if live_rev != grant.revision {
            return Err(RuntimeError::Unauthorized(format!(
                "approval token for `{branch}` revision {} is stale (current {live_rev})",
                grant.revision
            )));
        }
        if let Some(bound_main) = grant.main_revision {
            let main_rev = head_of(&self.container, "main")?;
            if main_rev != bound_main {
                return Err(RuntimeError::Unauthorized(format!(
                    "approval token main revision {bound_main} is stale (current {main_rev})"
                )));
            }
        }
        Ok(AuthorizedLiveAttach {
            revision: grant.revision,
            main_revision: grant.main_revision,
        })
    }

    pub fn exec_semantic_cmds(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        target: BranchTarget,
        commands: Vec<SemanticCommand>,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.exec_semantic_cmds_cancellable(expected_revision, actor, target, commands, None)
    }

    pub fn exec_semantic_cmds_cancellable(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        target: BranchTarget,
        commands: Vec<SemanticCommand>,
        extra: Option<&CancelToken>,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.exec_semantic_cmds_inner(expected_revision, actor, target, commands, extra, None)
    }

    /// Execute semantic commands with an optional host-issued single-use approval token.
    pub fn exec_semantic_cmds_with_approval(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        target: BranchTarget,
        commands: Vec<SemanticCommand>,
        approval_token: Option<&str>,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.exec_semantic_cmds_inner(
            expected_revision,
            actor,
            target,
            commands,
            None,
            approval_token,
        )
    }

    fn exec_semantic_cmds_inner(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        target: BranchTarget,
        commands: Vec<SemanticCommand>,
        extra: Option<&CancelToken>,
        approval_token: Option<&str>,
    ) -> Result<ExecOutcome, RuntimeError> {
        let started = Instant::now();
        let res = self.exec_semantic_cmds_impl(
            expected_revision,
            actor,
            target,
            commands,
            extra,
            approval_token,
        );
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(outcome) => cad_observe::tracing::info!(
                component = "cad-runtime",
                operation = "exec_semantic_cmds",
                duration_ms,
                "executed semantic commands on branch (rev={})",
                outcome.revision
            ),
            Err(err) => log_runtime_error(
                "cad-runtime",
                "exec_semantic_cmds",
                Some(&self.path),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn exec_semantic_cmds_impl(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        target: BranchTarget,
        commands: Vec<SemanticCommand>,
        extra: Option<&CancelToken>,
        approval_token: Option<&str>,
    ) -> Result<ExecOutcome, RuntimeError> {
        ensure_running(&self.cancel, extra)?;
        self.authorize_exec_target(&actor, &target, expected_revision, approval_token)?;
        let write = self.prepare_target(&actor, &target)?;
        let check_branch = if write.fork_from_main {
            "main"
        } else {
            write.branch.as_str()
        };
        self.check_revision(expected_revision, check_branch)?;
        let (seen, base_graph) = self.load_snapshot_for(check_branch)?;
        if let Some(exp) = expected_revision
            && seen != exp
        {
            return Err(self.conflict(exp, seen, check_branch)?);
        }

        if commands.is_empty() {
            return self.noop_outcome(&write.branch, &base_graph, seen);
        }

        let applied = apply_commands(&base_graph, &commands)?;
        if applied.patch.ops.is_empty() {
            return self.noop_outcome(&write.branch, &base_graph, seen);
        }
        ensure_running(&self.cancel, extra)?;
        // Fail closed before the SQLite commit when the graph itself cannot be evaluated.
        let preflight = self.evaluate_graph_cancellable(&applied.graph, extra)?;
        ensure_running(&self.cancel, extra)?;

        let cancel_check = || self.cancel.is_cancelled_with(extra);
        let entry = if write.fork_from_main {
            self.container.fork_branch_and_apply_patch(
                &write.branch,
                Some("main"),
                BranchPurpose::AiCandidate,
                Some(seen),
                &applied.patch,
                to_oplog(&actor),
                Some(&cancel_check),
            )
        } else {
            self.container.apply_patch_with_cancel(
                &applied.patch,
                Some(&write.branch),
                to_oplog(&actor),
                Some(seen),
                Some(&cancel_check),
            )
        }
        .map_err(|err| self.map_container_err(check_branch, err))?;
        if write.branch == self.active_branch {
            self.actor = actor;
        }
        let revision = seq_to_rev(entry.seq);
        // The patch committed against `seen`, the same revision used to build `applied.graph`.
        let (solids, recovery_hints) =
            self.adopt_committed(&write.branch, applied.graph, revision, preflight)?;
        Ok(ExecOutcome {
            revision,
            branch: write.branch,
            summary: applied.summary,
            created_nodes: applied.created_nodes,
            modified_nodes: applied.modified_nodes,
            deleted_nodes: applied.deleted_nodes,
            solids,
            recovery_hints,
        })
    }

    fn authorize_exec_target(
        &mut self,
        actor: &Actor,
        target: &BranchTarget,
        expected_revision: Option<u64>,
        approval_token: Option<&str>,
    ) -> Result<(), RuntimeError> {
        if self.mode != RuntimeMode::LiveAttached {
            return Ok(());
        }
        let is_external = matches!(actor, Actor::ExternalAgent { .. });
        if !is_external && approval_token.is_none() {
            return Ok(());
        }
        let own_preview = match actor {
            Actor::ExternalAgent { client, session_id } => {
                if client.trim().is_empty() || session_id.trim().is_empty() {
                    return Err(RuntimeError::Invalid(
                        "external agent client and session_id are required".into(),
                    ));
                }
                Some(agent_preview_branch(client, session_id))
            }
            _ => None,
        };
        let intended_branch = match target {
            BranchTarget::Main => "main".to_owned(),
            BranchTarget::Named(name) => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(RuntimeError::Invalid("branch name is empty".into()));
                }
                trimmed.to_owned()
            }
            BranchTarget::Active => own_preview
                .clone()
                .unwrap_or_else(|| self.active_branch.clone()),
        };
        if intended_branch == "main" {
            self.authorize_live_attach_mutation(
                LiveAttachOperation::ApplyMain,
                "main",
                expected_revision,
                approval_token,
            )?;
            Ok(())
        } else if Some(&intended_branch) != own_preview.as_ref() || approval_token.is_some() {
            self.authorize_live_attach_mutation(
                LiveAttachOperation::ApplyBranch,
                &intended_branch,
                expected_revision,
                approval_token,
            )?;
            Ok(())
        } else {
            Ok(())
        }
    }

    /// Stage a semantic command batch on an isolated preview branch, run Fast L0-L2
    /// verification, and fast-forward `main` only when all Fast layers pass.
    ///
    /// When execution or verification fails, the staging branch is discarded without
    /// modifying `main` or its redo stack.
    pub fn exec_semantic_cmds_commit_if_pass(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        commands: Vec<SemanticCommand>,
    ) -> Result<CommitIfPassOutcome, RuntimeError> {
        self.exec_semantic_cmds_commit_if_pass_cancellable(expected_revision, actor, commands, None)
    }

    /// Cancellable variant of [`Self::exec_semantic_cmds_commit_if_pass`].
    pub fn exec_semantic_cmds_commit_if_pass_cancellable(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        commands: Vec<SemanticCommand>,
        extra: Option<&CancelToken>,
    ) -> Result<CommitIfPassOutcome, RuntimeError> {
        let started = Instant::now();
        let res = self.exec_semantic_cmds_commit_if_pass_cancellable_inner(
            expected_revision,
            actor,
            commands,
            extra,
        );
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(outcome) => cad_observe::tracing::info!(
                component = "cad-runtime",
                operation = "commit_if_pass",
                duration_ms,
                "commit_if_pass completed (committed={}, rev={})",
                outcome.committed,
                outcome.outcome.revision
            ),
            Err(err) => log_runtime_error(
                "cad-runtime",
                "commit_if_pass",
                Some(&self.path),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn exec_semantic_cmds_commit_if_pass_cancellable_inner(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        commands: Vec<SemanticCommand>,
        extra: Option<&CancelToken>,
    ) -> Result<CommitIfPassOutcome, RuntimeError> {
        ensure_running(&self.cancel, extra)?;
        if self.mode != RuntimeMode::Headless {
            return Err(RuntimeError::Invalid(
                "commit_if_pass is only available on a headless session".into(),
            ));
        }
        self.check_revision(expected_revision, "main")?;
        let main_rev = head_of(&self.container, "main")?;
        if let Some(exp) = expected_revision
            && main_rev != exp
        {
            return Err(self.conflict(exp, main_rev, "main")?);
        }
        let staging = self.allocate_staging_branch()?;
        self.branch_preview_at(&staging, Some(main_rev))?;
        let staged = match self.exec_semantic_cmds_cancellable(
            Some(main_rev),
            actor.clone(),
            BranchTarget::Named(staging.clone()),
            commands,
            extra,
        ) {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = self.discard_preview(&staging);
                return Err(err);
            }
        };
        let report = match self.verify_branch(&staging, VerificationProfile::Fast) {
            Ok(report) => report,
            Err(err) => {
                let _ = self.discard_preview(&staging);
                return Err(err);
            }
        };
        if fast_verification_passes(&report) {
            let committed = match self.commit_preview_inner(
                &staging,
                Some(actor),
                extra,
                Some(staged.revision),
                Some(main_rev),
                false,
            ) {
                Ok(outcome) => outcome,
                Err(err) => {
                    let _ = self.discard_preview(&staging);
                    return Err(err);
                }
            };
            let recovery_hints = if committed.recovery_hints.is_empty() {
                staged.recovery_hints
            } else {
                committed.recovery_hints
            };
            return Ok(CommitIfPassOutcome {
                committed: true,
                outcome: ExecOutcome {
                    revision: committed.revision,
                    branch: committed.branch,
                    summary: staged.summary,
                    created_nodes: staged.created_nodes,
                    modified_nodes: staged.modified_nodes,
                    deleted_nodes: staged.deleted_nodes,
                    solids: committed.solids,
                    recovery_hints,
                },
                report,
            });
        }
        self.discard_preview(&staging)?;
        Ok(CommitIfPassOutcome {
            committed: false,
            outcome: ExecOutcome {
                revision: main_rev,
                branch: "main".to_owned(),
                summary: staged.summary,
                created_nodes: Vec::new(),
                modified_nodes: Vec::new(),
                deleted_nodes: Vec::new(),
                solids: self.last_solids.clone(),
                recovery_hints: staged.recovery_hints,
            },
            report,
        })
    }

    fn allocate_staging_branch(&self) -> Result<String, RuntimeError> {
        let existing = self.list_branches()?;
        loop {
            let seq = COMMIT_IF_PASS_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = format!("preview/commit-if-pass-{}-{seq}", std::process::id());
            if existing.iter().all(|info| info.branch_name != candidate) {
                return Ok(candidate);
            }
        }
    }

    pub fn emit_kcl_view(&self) -> Result<String, RuntimeError> {
        self.emit_kcl_for_graph(&self.graph)
    }

    /// Emit KCL for a graph or a context slice without changing the session.
    pub fn emit_kcl_for_graph(&self, graph: &CanonicalGraph) -> Result<String, RuntimeError> {
        Ok(cad_kcl_bridge::emit_kcl(graph)?)
    }

    pub fn sync_kcl_view(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        kcl_source: &str,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.sync_kcl_view_cancellable(expected_revision, actor, kcl_source, None)
    }

    pub fn sync_kcl_view_cancellable(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        kcl_source: &str,
        extra: Option<&CancelToken>,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.sync_kcl_view_inner(expected_revision, actor, kcl_source, extra, None)
    }

    /// Sync edited `.kcl` view with an optional host-issued single-use approval token.
    pub fn sync_kcl_view_with_approval(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        kcl_source: &str,
        approval_token: Option<&str>,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.sync_kcl_view_inner(expected_revision, actor, kcl_source, None, approval_token)
    }

    fn sync_kcl_view_inner(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        kcl_source: &str,
        extra: Option<&CancelToken>,
        approval_token: Option<&str>,
    ) -> Result<ExecOutcome, RuntimeError> {
        let started = Instant::now();
        let res = self.sync_kcl_view_impl(expected_revision, actor, kcl_source, extra, approval_token);
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(outcome) => cad_observe::tracing::info!(
                component = "cad-runtime",
                operation = "sync_kcl_view",
                duration_ms,
                "synced KCL view (rev={})",
                outcome.revision
            ),
            Err(err) => log_runtime_error(
                "cad-runtime",
                "sync_kcl_view",
                Some(&self.path),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn sync_kcl_view_impl(
        &mut self,
        expected_revision: Option<u64>,
        actor: Actor,
        kcl_source: &str,
        extra: Option<&CancelToken>,
        approval_token: Option<&str>,
    ) -> Result<ExecOutcome, RuntimeError> {
        ensure_running(&self.cancel, extra)?;
        let branch = self.active_branch.clone();
        if self.mode == RuntimeMode::LiveAttached
            && (matches!(actor, Actor::ExternalAgent { .. }) || approval_token.is_some())
        {
            self.authorize_live_attach_mutation(
                LiveAttachOperation::SyncKclView,
                &branch,
                expected_revision,
                approval_token,
            )?;
        }
        // A stale revision fails before the text is parsed, so bad KCL cannot sneak in.
        self.check_revision(expected_revision, &branch)?;
        let (seen, before) = self.load_snapshot_for(&branch)?;
        if let Some(exp) = expected_revision
            && seen != exp
        {
            return Err(self.conflict(exp, seen, &branch)?);
        }
        let mut parsed = cad_kcl_bridge::parse_any_kcl_to_graph(kcl_source)?;
        if let Some(contract_node) = before.nodes.get("__design_contract") {
            parsed
                .nodes
                .entry("__design_contract".to_owned())
                .or_insert_with(|| contract_node.clone());
        }
        let mut patch = cad_kcl_bridge::diff_graphs(&before, &parsed, "kcl-sync");
        if patch.ops.is_empty() {
            if seen != self.revision {
                self.install_active(before, seen)?;
            }
            self.actor = actor;
            return Ok(self.current_outcome(
                branch,
                self.revision,
                ChangeSummary {
                    title: "No semantic changes".to_owned(),
                    lines: Vec::new(),
                    changes: Vec::new(),
                },
                Vec::new(),
                Vec::new(),
                Vec::new(),
                self.last_solids.clone(),
                self.eval_facts.recovery_hints.clone(),
            ));
        }
        patch.description = "sync kcl view".to_owned();
        ensure_running(&self.cancel, extra)?;
        let mut staged = before.clone();
        staged
            .apply_patch(&patch)
            .map_err(|err| RuntimeError::Eval(err.to_string()))?;
        let preflight = self.evaluate_graph_cancellable(&staged, extra)?;
        ensure_running(&self.cancel, extra)?;
        let cancel_check = || self.cancel.is_cancelled_with(extra);
        let entry = self
            .container
            .apply_patch_with_cancel(
                &patch,
                Some(&branch),
                to_oplog(&actor),
                Some(seen),
                Some(&cancel_check),
            )
            .map_err(|err| self.map_container_err(&branch, err))?;
        self.actor = actor;
        let (created_nodes, modified_nodes, deleted_nodes) = node_delta(&before, &staged);
        let revision = seq_to_rev(entry.seq);
        let (solids, recovery_hints) = self.adopt_committed(&branch, staged, revision, preflight)?;
        Ok(self.current_outcome(
            branch,
            revision,
            ChangeSummary {
                title: "sync kcl view".to_owned(),
                lines: vec!["Applied the KCL view to the open branch.".to_owned()],
                changes: Vec::new(),
            },
            created_nodes,
            modified_nodes,
            deleted_nodes,
            solids,
            recovery_hints,
        ))
    }

    fn prepare_target(&self, actor: &Actor, target: &BranchTarget) -> Result<WriteTarget, RuntimeError> {
        match target {
            BranchTarget::Main => {
                self.require_branch("main")?;
                Ok(WriteTarget {
                    branch: "main".to_owned(),
                    fork_from_main: false,
                })
            }
            BranchTarget::Named(name) => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(RuntimeError::Invalid("branch name is empty".into()));
                }
                self.require_branch(trimmed)?;
                Ok(WriteTarget {
                    branch: trimmed.to_owned(),
                    fork_from_main: false,
                })
            }
            BranchTarget::Active => {
                if self.mode == RuntimeMode::LiveAttached
                    && let Actor::ExternalAgent { client, session_id } = actor
                {
                    if client.trim().is_empty() || session_id.trim().is_empty() {
                        return Err(RuntimeError::Invalid(
                            "external agent client and session_id are required".into(),
                        ));
                    }
                    let branch = agent_preview_branch(client, session_id);
                    let fork_from_main = !self.branch_exists(&branch)?;
                    return Ok(WriteTarget {
                        branch,
                        fork_from_main,
                    });
                }
                Ok(WriteTarget {
                    branch: self.active_branch.clone(),
                    fork_from_main: false,
                })
            }
        }
    }

    fn check_revision(&self, expected: Option<u64>, branch: &str) -> Result<(), RuntimeError> {
        let Some(expected) = expected else {
            return Ok(());
        };
        let actual = head_of(&self.container, branch)?;
        if expected != actual {
            return Err(self.conflict(expected, actual, branch)?);
        }
        Ok(())
    }

    pub(crate) fn conflict(
        &self,
        expected: u64,
        actual: u64,
        branch: &str,
    ) -> Result<RuntimeError, RuntimeError> {
        Ok(RuntimeError::RevisionConflict {
            expected,
            actual,
            latest_summary: latest_summary(&self.container, branch, actual)?,
        })
    }

    pub(crate) fn map_container_err(&self, branch: &str, err: ContainerError) -> RuntimeError {
        match err {
            ContainerError::RevisionConflict { expected, actual } => {
                match self.conflict(expected, actual, branch) {
                    Ok(conflict) => conflict,
                    Err(inner) => inner,
                }
            }
            other => other.into(),
        }
    }

    pub(crate) fn load_snapshot_for(
        &self,
        branch: &str,
    ) -> Result<(u64, CanonicalGraph), RuntimeError> {
        let (graph, seq) = self.container.load_branch_graph_with_seq(branch)?;
        Ok((seq_to_rev(seq), graph))
    }

    pub(crate) fn load_graph_for(&self, branch: &str) -> Result<CanonicalGraph, RuntimeError> {
        self.load_snapshot_for(branch).map(|(_, graph)| graph)
    }

    pub(crate) fn require_branch(&self, branch: &str) -> Result<(), RuntimeError> {
        if self.branch_exists(branch)? {
            Ok(())
        } else {
            Err(RuntimeError::UnknownBranch(branch.to_owned()))
        }
    }

    fn branch_exists(&self, branch: &str) -> Result<bool, RuntimeError> {
        Ok(self.branch_info(branch)?.is_some())
    }

    pub(crate) fn branch_info(&self, branch: &str) -> Result<Option<BranchInfo>, RuntimeError> {
        let branches = self.container.list_branches()?;
        Ok(branches.into_iter().find(|info| info.branch_name == branch))
    }

    fn noop_outcome(
        &mut self,
        branch: &str,
        graph: &CanonicalGraph,
        revision: u64,
    ) -> Result<ExecOutcome, RuntimeError> {
        let (solids, recovery_hints) = if branch == self.active_branch {
            if revision != self.revision {
                let solids = self.install_active(graph.clone(), revision)?;
                (solids, self.eval_facts.recovery_hints.clone())
            } else {
                (
                    self.last_solids.clone(),
                    self.eval_facts.recovery_hints.clone(),
                )
            }
        } else {
            let evaluated = self.evaluate_graph(graph)?;
            let digest = evaluated.digest;
            let hints = evaluated.facts.recovery_hints;
            self.refresh_live_solids()?;
            (digest, hints)
        };
        Ok(self.current_outcome(
            branch.to_owned(),
            revision,
            ChangeSummary {
                title: "No semantic changes".to_owned(),
                lines: Vec::new(),
                changes: Vec::new(),
            },
            Vec::new(),
            Vec::new(),
            Vec::new(),
            solids,
            recovery_hints,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn current_outcome(
        &self,
        branch: String,
        revision: u64,
        summary: ChangeSummary,
        created_nodes: Vec<NodeId>,
        modified_nodes: Vec<NodeId>,
        deleted_nodes: Vec<NodeId>,
        solids: SolidDigest,
        recovery_hints: Vec<NodeRecoveryHint>,
    ) -> ExecOutcome {
        ExecOutcome {
            revision,
            branch,
            summary,
            created_nodes,
            modified_nodes,
            deleted_nodes,
            solids,
            recovery_hints,
        }
    }

    /// Publish the evaluated graph for the revision accepted by the SQLite CAS.
    pub(crate) fn adopt_committed(
        &mut self,
        branch: &str,
        graph: CanonicalGraph,
        revision: u64,
        product: EvalProduct,
    ) -> Result<(SolidDigest, Vec<NodeRecoveryHint>), RuntimeError> {
        self.remember_branch_with_evaluated(branch, graph, revision, Ok(product))
    }

    fn remember_branch_with_evaluated(
        &mut self,
        branch: &str,
        graph: CanonicalGraph,
        revision: u64,
        evaluated: Result<EvalProduct, RuntimeError>,
    ) -> Result<(SolidDigest, Vec<NodeRecoveryHint>), RuntimeError> {
        if branch == self.active_branch {
            let solids = self.install_active_evaluation(graph, revision, evaluated)?;
            Ok((solids, self.eval_facts.recovery_hints.clone()))
        } else {
            let evaluated = evaluated?;
            let digest = evaluated.digest;
            let recovery_hints = evaluated.facts.recovery_hints;
            self.refresh_live_solids()?;
            if self.topo_cache.candidates.is_empty()
                && !evaluated.snapshot.candidates.is_empty()
            {
                self.topo_cache = evaluated.snapshot;
            }
            Ok((digest, recovery_hints))
        }
    }

    pub(crate) fn install_active(
        &mut self,
        graph: CanonicalGraph,
        revision: u64,
    ) -> Result<SolidDigest, RuntimeError> {
        let evaluated = self.evaluate_graph(&graph);
        self.install_active_evaluation(graph, revision, evaluated)
    }

    fn install_active_evaluation(
        &mut self,
        graph: CanonicalGraph,
        revision: u64,
        evaluated: Result<EvalProduct, RuntimeError>,
    ) -> Result<SolidDigest, RuntimeError> {
        self.graph = graph;
        self.revision = revision;
        match evaluated {
            Ok(product) => Ok(self.adopt(product)),
            Err(err) => {
                self.datum_points_cache.clear();
                self.datum_frames_cache.clear();
                self.datum_planes_cache.clear();
                self.curves_3d_cache.clear();
                self.sheet_metal_states.clear();
                Err(err)
            }
        }
    }

    pub(crate) fn refresh_checkout(&mut self) -> Result<(), RuntimeError> {
        let snapshot = self.container.load_project_snapshot(None)?;
        let product = self.evaluate_with_blobs(&snapshot.graph, &snapshot.blobs, &[])?;
        self.active_branch = snapshot.active_branch;
        self.graph = snapshot.graph;
        self.revision = seq_to_rev(snapshot.head_seq);
        self.adopt(product);
        Ok(())
    }

    pub(crate) fn refresh_live_solids(&mut self) -> Result<(), RuntimeError> {
        let graph = self.graph.clone();
        let product = self.evaluate_graph(&graph)?;
        self.adopt(product);
        Ok(())
    }

    pub(crate) fn evaluate_graph(
        &mut self,
        graph: &CanonicalGraph,
    ) -> Result<EvalProduct, RuntimeError> {
        // History and post-commit refreshes must finish installing the stored graph.
        self.evaluate_graph_with_flags(graph, &[])
    }

    fn evaluate_graph_cancellable(
        &self,
        graph: &CanonicalGraph,
        extra: Option<&CancelToken>,
    ) -> Result<EvalProduct, RuntimeError> {
        ensure_running(&self.cancel, extra)?;
        let session = self.cancel.atomic_flag_ref();
        match extra {
            Some(token) => {
                self.evaluate_graph_with_flags(graph, &[session, token.atomic_flag_ref()])
            }
            None => self.evaluate_graph_with_flags(graph, &[session]),
        }
    }

    fn evaluate_graph_with_flags(
        &self,
        graph: &CanonicalGraph,
        cancel: &[&std::sync::atomic::AtomicBool],
    ) -> Result<EvalProduct, RuntimeError> {
        let blobs = self.container.load_graph_blobs(graph)?;
        self.evaluate_with_blobs(graph, &blobs, cancel)
    }

    fn evaluate_with_blobs(
        &self,
        graph: &CanonicalGraph,
        blobs: &BTreeMap<String, Vec<u8>>,
        cancel: &[&std::sync::atomic::AtomicBool],
    ) -> Result<EvalProduct, RuntimeError> {
        let fingerprint = self.kernel_fingerprint();
        let ext_refs = PreloadedExternalRefs::preload_from_sqlite(&self.container, graph)?;
        evaluate_graph_with_cache(
            self.kernel.as_ref(),
            &fingerprint,
            &self.merkle_cache,
            &ProjectEvalInput {
                graph,
                blobs,
                parent_container: Some(&self.path),
                workspace_root: Some(&self.workspace_root),
                external_refs: Some(&ext_refs),
            },
            cancel,
        )
    }

    fn adopt(&mut self, product: EvalProduct) -> SolidDigest {
        self.output_solids = product.solids;
        self.local_component_solids = product.local_component_solids;
        self.datum_points_cache = product.datum_points;
        self.datum_frames_cache = product.datum_frames;
        self.datum_planes_cache = product.datum_planes;
        self.curves_3d_cache = product.curves_3d;
        self.sheet_metal_states = product.sheet_metal_states;
        self.topo_cache = product.snapshot;
        self.eval_facts = product.facts;
        self.last_solids = product.digest.clone();
        product.digest
    }
}

pub(crate) fn to_oplog(actor: &Actor) -> OplogActor {
    match actor {
        Actor::HumanUi => OplogActor::HumanGui,
        Actor::BuiltinAgent | Actor::ExternalAgent { .. } => OplogActor::AiAgent,
        Actor::PythonSdk => OplogActor::PythonSdk,
        Actor::KclView => OplogActor::KclSync,
    }
}
