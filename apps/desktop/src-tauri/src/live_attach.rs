//! In-process live-attach host for the desktop app.
//!
//! The Tauri process keeps one [`cad_runtime::DocumentSession`] so the viewport
//! and external agents share the same document. A loopback MCP endpoint on
//! `127.0.0.1` accepts only a 256-bit bearer token and an allow-listed `Origin`.
//! `.aicad-runtime.json` is written when the host starts and removed when it stops.
//! The bearer token is also written to the private token directory so `cad-cli mcp`
//! can authenticate without a pasted secret, and that file is removed with discovery.
//!
//! The session stays on one host thread. `SqliteContainer` owns a SQLite
//! connection that is not `Sync`, so the session is driven exclusively by the
//! host thread while mutations and authenticated MCP tool calls are queued.
//! [`LiveAttachHost`] shares the bearer token.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cad_container::{OplogActor, PromotionOptions, SqliteContainer};
use cad_kernel_occt::GeometryKernel;
use cad_mcp::{HttpSecurityConfig, McpServer, bind_streamable_http, handle_http_request};
use cad_runtime::{
    Actor, BranchDiff, BranchPurpose, BranchStatus, BranchTarget, CameraPose, CancelToken,
    DISCOVERY_PROTOCOL_VERSION, DocumentRuntime, LiveAttachApprovalGrant,
    LiveAttachApprovalRequest, LiveAttachOperation, SemanticCommand, ViewportContext,
    cleanup_runtime_discovery, encode_solid_3mf as runtime_encode_solid_3mf,
    publish_runtime_discovery, read_runtime_discovery, resolve_in_workspace,
};
// Runtime-owned CADPACK queries enter through the desktop runtime host seam.
pub(crate) use cad_runtime::inspect_cadpack_roi_digest;

pub(crate) fn open_headless_session_for_export(
    root: &Path,
    snapshot: &Path,
    workspace: &crate::DesktopWorkspace,
) -> Result<cad_runtime::DocumentSession, String> {
    DocumentRuntime::headless(root)
        .map(|runtime| runtime.with_kernel(Arc::clone(&workspace.kernel)))
        .and_then(|runtime| {
            runtime.open_session_with_shared_cache(snapshot, Arc::clone(&workspace.merkle_cache))
        })
        .map_err(|err| err.to_string())
}
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

/// Studio UI listens for this event and opens Change Preview.
pub const LIVE_ATTACH_PREVIEW_READY_EVENT: &str = "live-attach://preview-ready";

/// Runs on the host thread while the HTTP response is still being finished.
/// Callers must not call back into [`LiveAttachState`] from this hook.
pub type PreviewReadyHook = Arc<dyn Fn(&PendingReview) + Send + Sync>;

const MAX_COMMANDS_JSON_BYTES: usize = 1024 * 1024;
const MAX_SELECTION_ITEMS: usize = 10_000;
const MAX_SELECTION_CHARS: usize = 512;
const MAX_HTTP_QUEUE_CAPACITY: usize = 64;
const MAX_HTTP_QUEUE_BYTES: usize = 4 * HttpSecurityConfig::MAX_BODY_BYTES;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_CANCEL_POLL: Duration = Duration::from_millis(25);
const STOP_WAIT_TIMEOUT: Duration = Duration::from_millis(200);
const PREVIEW_QUEUE_TIMEOUT: Duration = Duration::from_millis(200);
const CONTROL_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

const HTTP_503_STOPPING: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 27\r\nConnection: close\r\n\r\n{\"error\":\"server_stopping\"}";
const HTTP_503_BUSY: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 23\r\nConnection: close\r\n\r\n{\"error\":\"server_busy\"}";

/// Shared live-attach record. The document session itself lives on the host thread.
pub struct LiveAttachHost {
    token: Option<String>,
}

struct ActiveStopHandle {
    generation: u64,
    cancelled: Arc<AtomicBool>,
    session_cancel: Mutex<CancelToken>,
    addr: SocketAddr,
    workspace_root: PathBuf,
    project_path: PathBuf,
    token_file: PathBuf,
    listener: Mutex<Option<JoinHandle<()>>>,
    cleanup: OnceLock<Result<(), String>>,
}

impl ActiveStopHandle {
    fn cleanup_files(&self) -> Result<(), String> {
        self.cleanup
            .get_or_init(|| {
                let discovery_result =
                    cleanup_runtime_discovery(&self.workspace_root).map_err(error_text);
                let token_result = remove_token_file(&self.token_file);
                match (discovery_result, token_result) {
                    (Ok(()), Ok(())) => Ok(()),
                    (Err(err), Ok(())) | (Ok(()), Err(err)) => Err(err),
                    (Err(discovery), Err(token)) => Err(format!("{discovery}; {token}")),
                }
            })
            .clone()
    }
}

struct MailboxState {
    control_queue: VecDeque<ControlJob>,
    http_queue: VecDeque<(u64, HttpRequest)>,
    active_generation: Option<u64>,
    exit: bool,
}

struct HttpRequest {
    stream: TcpStream,
    raw: String,
}

struct WorkerMailbox {
    state: Mutex<MailboxState>,
    condvar: Condvar,
    fast_path: Arc<RwLock<FastPathState>>,
}

#[derive(Default)]
struct SelectedDocumentState {
    document: Option<String>,
    epoch: u64,
    revisions: HashMap<PathBuf, (String, i64)>,
    preview_revisions: HashMap<PathBuf, HashMap<String, PreviewRevisions>>,
}

pub type McpMetricsSink = Arc<dyn Fn(cad_mcp::McpToolCountsSnapshot) + Send + Sync>;

/// Desktop owner of the host thread and [`LiveAttachHost`].
#[derive(Clone)]
pub struct LiveAttachState {
    pub host: Arc<Mutex<LiveAttachHost>>,
    inner: Arc<LiveAttachWorker>,
}

struct LiveAttachWorker {
    host: Arc<Mutex<LiveAttachHost>>,
    mailbox: Arc<WorkerMailbox>,
    active_handle: Arc<Mutex<Option<Arc<ActiveStopHandle>>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    notify: Arc<PreviewNotify>,
    selected_document: Mutex<SelectedDocumentState>,
    mcp_metrics_sink: Arc<Mutex<Option<McpMetricsSink>>>,
}

#[derive(Default)]
struct FastPathState {
    // The worker retains this identity until its session has been dropped.
    active_project: Option<(u64, Arc<Path>)>,
    status: Option<Result<Arc<LiveAttachStatus>, String>>,
    viewport: Arc<ViewportContext>,
    selection_dirty: bool,
}

/// What `live_attach_start` returns to Studio UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveAttachStarted {
    pub ipc_endpoint: String,
    pub revision: u64,
    pub active_branch: String,
    pub protocol_version: u32,
}

/// Current document revision, preview branches, and viewport selection.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiveAttachStatus {
    pub revision: u64,
    pub active_branch: String,
    pub pending_preview_branches: Vec<String>,
    pub selected_topo_refs: Vec<String>,
    pub selected_node_ids: Vec<String>,
    pub camera_pose: Option<CameraPose>,
    /// Set when an external agent calls `cad_branch_control` `request_review`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_review: Option<PendingReview>,
}

/// Review payload pushed to Studio UI Change Preview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingReview {
    pub project_path: String,
    pub branch: String,
    pub revision: u64,
    pub branch_revision: u64,
    pub main_revision: u64,
    pub diff: BranchDiff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_kcl: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_sync: Option<bool>,
}

/// Environment values used to resolve the private bearer-token directory.
///
/// `xdg_runtime_dir` and `home` are read by the Unix resolver. Windows builds
/// still keep them so the same inputs can be constructed on every platform.
#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub(crate) struct TokenDirInputs {
    pub aicad_token_dir: Option<String>,
    pub local_app_data: Option<String>,
    pub user_profile: Option<String>,
    pub xdg_runtime_dir: Option<String>,
    pub home: Option<String>,
}

/// Revision after a human UI command batch commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveAttachUiResult {
    pub revision: u64,
    pub active_branch: String,
}

struct ActiveAttach {
    server: McpServer,
    security: HttpSecurityConfig,
    workspace_root: PathBuf,
    pending_review: Option<PendingReview>,
    mcp_metrics_sink: Arc<Mutex<Option<McpMetricsSink>>>,
}

impl ActiveAttach {
    fn flush_mcp_metrics(&self) {
        let snapshot = self.server.tool_metrics().take_snapshot();
        let has_counts = snapshot.unknown_errors > 0
            || snapshot
                .tools
                .iter()
                .any(|tool| tool.ok > 0 || tool.err > 0);
        if !has_counts {
            return;
        }
        if let Some(sink) = lock_mutex(&self.mcp_metrics_sink).as_ref() {
            sink(snapshot);
        }
    }
}

impl Drop for ActiveAttach {
    fn drop(&mut self) {
        self.flush_mcp_metrics();
    }
}

struct PreviewNotify {
    app: Mutex<Option<AppHandle>>,
    hook: Mutex<Option<PreviewReadyHook>>,
}

enum ToolHookKind {
    RequestReview { branch: Option<String> },
    ApplyCommands,
    SyncKclView,
    CommitPreview { branch: Option<String> },
    DiscardPreview { branch: Option<String> },
    BranchHistoryMutation,
}

enum ControlJob {
    Start {
        workspace_root: PathBuf,
        project_path: PathBuf,
        allow_create: bool,
        admission: Arc<StartAdmission>,
        reply: Sender<Result<(LiveAttachStarted, u64), String>>,
    },
    Apply {
        generation: u64,
        deadline: Instant,
        accepted: SyncSender<()>,
        expected_revision: u64,
        commands_json: String,
        reply: Sender<Result<LiveAttachUiResult, String>>,
    },
    PreviewBranchAction {
        generation: u64,
        action: String,
        branch_name: String,
        expected: PreviewRevisions,
        accepted: SyncSender<()>,
        commit: Arc<PreviewCommit>,
        reply: Sender<LiveAttachDispatchResult>,
    },
    IssueApproval {
        project_path: Option<String>,
        request: LiveAttachApprovalRequest,
        reply: Sender<Result<LiveAttachApprovalGrant, String>>,
    },
    RevokeApprovalsForBranch {
        branch: String,
        reply: Sender<Result<(), String>>,
    },
    ClearApprovals {
        reply: Sender<Result<(), String>>,
    },
    SyncSavedDocument {
        generation: u64,
        deadline: Instant,
        disk_path: PathBuf,
        reply: Sender<Result<bool, String>>,
    },
    RefreshBranchStatus {
        generation: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartPhase {
    Pending,
    Aborted,
    Publishing,
}

struct StartAdmission {
    deadline: Instant,
    phase: Mutex<StartPhase>,
}

impl StartAdmission {
    fn check_pending(&self) -> Result<(), String> {
        self.require_pending(*lock_mutex(&self.phase))
    }

    fn require_pending(&self, phase: StartPhase) -> Result<(), String> {
        if phase != StartPhase::Pending || Instant::now() >= self.deadline {
            return Err(control_wait_error(mpsc::RecvTimeoutError::Timeout));
        }
        Ok(())
    }

    fn admit_publication(&self) -> Result<(), String> {
        let mut phase = lock_mutex(&self.phase);
        self.require_pending(*phase)?;
        *phase = StartPhase::Publishing;
        Ok(())
    }

    fn abort(&self) -> bool {
        let mut phase = lock_mutex(&self.phase);
        if *phase == StartPhase::Publishing {
            return false;
        }
        *phase = StartPhase::Aborted;
        true
    }
}

// The deadline and commit admission share a lock. After the final SQLite
// cancellation check, the caller waits for the definitive result.
struct PreviewCommit {
    deadline: Instant,
    admitted: Mutex<bool>,
}

impl PreviewCommit {
    fn admit(&self, stop: &ActiveStopHandle) -> bool {
        let mut admitted = lock_mutex(&self.admitted);
        if Instant::now() >= self.deadline || stop.cancelled.load(Ordering::SeqCst) {
            return false;
        }
        *admitted = true;
        true
    }
}

enum NextWork {
    Exit,
    TeardownCancelled,
    Control(ControlJob),
    Http(u64, HttpRequest),
}

impl LiveAttachState {
    pub fn new() -> Self {
        Self::spawn(None, None)
    }

    /// Start a Live Attach host using the kernel and cache of the desktop workspace.
    pub fn with_workspace(workspace: crate::DesktopWorkspace) -> Self {
        Self::spawn(Some(workspace), None)
    }

    pub fn with_kernel(kernel: Arc<dyn GeometryKernel + Send + Sync>) -> Self {
        Self::spawn(None, Some(kernel))
    }

    pub fn with_mcp_metrics_sink(self, sink: McpMetricsSink) -> Self {
        *lock_mutex(&self.inner.mcp_metrics_sink) = Some(sink);
        self
    }

    fn spawn(
        workspace: Option<crate::DesktopWorkspace>,
        custom_kernel: Option<Arc<dyn GeometryKernel + Send + Sync>>,
    ) -> Self {
        let host = Arc::new(Mutex::new(LiveAttachHost { token: None }));
        let mailbox = Arc::new(WorkerMailbox {
            state: Mutex::new(MailboxState {
                control_queue: VecDeque::new(),
                http_queue: VecDeque::new(),
                active_generation: None,
                exit: false,
            }),
            condvar: Condvar::new(),
            fast_path: Arc::new(RwLock::new(FastPathState::default())),
        });
        let active_handle = Arc::new(Mutex::new(None));
        let notify = Arc::new(PreviewNotify {
            app: Mutex::new(None),
            hook: Mutex::new(None),
        });
        let mcp_metrics_sink = Arc::new(Mutex::new(None));
        let worker_mailbox = Arc::clone(&mailbox);
        let worker_active_handle = Arc::clone(&active_handle);
        let worker_host = Arc::clone(&host);
        let worker_notify = Arc::clone(&notify);
        let worker_sink = Arc::clone(&mcp_metrics_sink);
        let worker = thread::Builder::new()
            .name("aicad-live-attach".into())
            .spawn(move || {
                worker_loop(
                    worker_mailbox,
                    worker_active_handle,
                    worker_host,
                    worker_notify,
                    workspace,
                    custom_kernel,
                    worker_sink,
                )
            })
            .expect("spawn live attach host thread");
        Self {
            host: Arc::clone(&host),
            inner: Arc::new(LiveAttachWorker {
                host,
                mailbox,
                active_handle,
                worker: Mutex::new(Some(worker)),
                notify,
                selected_document: Mutex::new(SelectedDocumentState::default()),
                mcp_metrics_sink,
            }),
        }
    }

    pub(crate) fn select_document(&self, project_path: String) -> Result<(), String> {
        if let Some(handle) = lock_mutex(&self.inner.active_handle).as_ref() {
            crate::commands::cancel_workspace_exports(&handle.workspace_root);
        }
        let needs_stop = {
            let mut state = lock_mutex(&self.inner.selected_document);
            if same_selected_document(state.document.as_deref(), &project_path) {
                false
            } else {
                state.document = Some(project_path);
                state.epoch = state.epoch.wrapping_add(1);
                true
            }
        };
        if needs_stop {
            self.stop()?;
        }
        Ok(())
    }

    pub(crate) fn replace_document<T>(
        &self,
        replace: impl FnOnce(&dyn Fn() -> Result<(), String>) -> Result<(String, T), String>,
    ) -> Result<T, String> {
        if let Some(handle) = lock_mutex(&self.inner.active_handle).as_ref() {
            crate::commands::cancel_workspace_exports(&handle.workspace_root);
        }
        let stop_and_bump = || -> Result<(), String> {
            {
                let mut state = lock_mutex(&self.inner.selected_document);
                state.epoch = state.epoch.wrapping_add(1);
            }
            self.stop()
        };
        let (project_path, result) = replace(&stop_and_bump)?;
        let mut state = lock_mutex(&self.inner.selected_document);
        state.document = Some(project_path);
        state.epoch = state.epoch.wrapping_add(1);
        Ok(result)
    }

    pub fn sync_document_after_write(
        &self,
        disk_path: &Path,
        project_label: &str,
    ) -> Result<(), String> {
        let start_epoch = lock_mutex(&self.inner.selected_document).epoch;
        let handle = lock_mutex(&self.inner.active_handle).clone();
        match handle
            .as_ref()
            .map(|handle| same_project_path(&handle.project_path, disk_path))
        {
            None => {
                let mut state = lock_mutex(&self.inner.selected_document);
                if state.epoch == start_epoch {
                    let changed = !same_selected_document(state.document.as_deref(), project_label);
                    state.document = Some(project_label.to_owned());
                    if changed {
                        state.epoch = state.epoch.wrapping_add(1);
                    }
                }
                return Ok(());
            }
            Some(false) => {
                let my_epoch = {
                    let mut state = lock_mutex(&self.inner.selected_document);
                    if state.epoch != start_epoch {
                        return Ok(());
                    }
                    state.epoch = state.epoch.wrapping_add(1);
                    state.epoch
                };
                self.inner
                    .stop(handle.as_ref().map(|handle| handle.generation))?;
                let mut state = lock_mutex(&self.inner.selected_document);
                if state.epoch == my_epoch {
                    state.document = Some(project_label.to_owned());
                    state.epoch = state.epoch.wrapping_add(1);
                }
                return Ok(());
            }
            Some(true) => {}
        }
        let generation = handle.expect("matching attachment").generation;
        let refreshed = self.refresh_generation_after_write(disk_path, generation)?;
        let epoch_unchanged = {
            let mut state = lock_mutex(&self.inner.selected_document);
            if state.epoch != start_epoch {
                false
            } else if refreshed {
                let changed = !same_selected_document(state.document.as_deref(), project_label);
                state.document = Some(project_label.to_owned());
                if changed {
                    state.epoch = state.epoch.wrapping_add(1);
                }
                return Ok(());
            } else {
                true
            }
        };
        if !epoch_unchanged {
            return Ok(());
        }
        self.inner.stop(Some(generation))?;
        let mut state = lock_mutex(&self.inner.selected_document);
        if state.epoch == start_epoch {
            let changed = !same_selected_document(state.document.as_deref(), project_label);
            state.document = Some(project_label.to_owned());
            if changed {
                state.epoch = state.epoch.wrapping_add(1);
            }
        }
        Ok(())
    }

    fn attached_generation(&self, path: &Path) -> Option<u64> {
        lock_mutex(&self.inner.active_handle)
            .as_ref()
            .filter(|handle| same_project_path(&handle.project_path, path))
            .map(|handle| handle.generation)
    }

    pub(crate) fn invalidate_document(&self, path: &Path) -> Result<(), String> {
        lock_mutex(&self.inner.selected_document)
            .revisions
            .remove(path);
        if let Some(generation) = self.attached_generation(path) {
            self.inner.stop(Some(generation))?;
        }
        Ok(())
    }

    pub(crate) fn remember_document_revision(&self, path: &Path, branch: &str, seq: i64) {
        lock_mutex(&self.inner.selected_document)
            .revisions
            .insert(path.to_path_buf(), (branch.to_owned(), seq));
    }

    pub(crate) fn document_revision(&self, path: &Path) -> Option<(String, i64)> {
        lock_mutex(&self.inner.selected_document)
            .revisions
            .get(path)
            .cloned()
    }

    pub(crate) fn remember_preview_revision(
        &self,
        path: &Path,
        branch: &str,
        revisions: PreviewRevisions,
    ) {
        let mut state = lock_mutex(&self.inner.selected_document);
        if revisions == PreviewRevisions::default() {
            if let Some(entries) = state.preview_revisions.get_mut(path) {
                entries.remove(branch);
            }
        } else {
            state
                .preview_revisions
                .entry(path.to_path_buf())
                .or_default()
                .insert(branch.to_owned(), revisions);
        }
    }

    pub(crate) fn preview_revision(&self, path: &Path, branch: &str) -> Option<PreviewRevisions> {
        lock_mutex(&self.inner.selected_document)
            .preview_revisions
            .get(path)?
            .get(branch)
            .copied()
    }

    pub fn refresh_if_attached(&self, disk_path: &Path) -> Result<(), String> {
        if let Some(generation) = self.attached_generation(disk_path) {
            self.refresh_generation_after_write(disk_path, generation)?;
        }
        Ok(())
    }

    fn refresh_generation_after_write(
        &self,
        disk_path: &Path,
        generation: u64,
    ) -> Result<bool, String> {
        let deadline = Instant::now() + CONTROL_WAIT_TIMEOUT;
        self.roundtrip(|reply| ControlJob::SyncSavedDocument {
            generation,
            deadline,
            disk_path: disk_path.to_path_buf(),
            reply,
        }).map_err(|err| {
            lock_mutex(&self.inner.selected_document).revisions.remove(disk_path);
            let message = format!("E500_PERSIST_MISMATCH: SQLite write committed, but Live Attach refresh failed: {err}");
            match self.inner.stop(Some(generation)) {
                Ok(()) => message,
                Err(cleanup) => format!("{message} (Live Attach cleanup failed: {cleanup})"),
            }
        })
    }

    pub(crate) fn refresh_branch_status_if_attached(&self, path: &Path) {
        let mailbox = &self.inner.mailbox;
        let handle = lock_mutex(&self.inner.active_handle).clone();
        let Some(handle) = handle.filter(|handle| same_project_path(&handle.project_path, path))
        else {
            return;
        };
        let mut state = lock_mutex(&mailbox.state);
        if !state.exit && state.active_generation == Some(handle.generation) {
            state
                .control_queue
                .push_back(ControlJob::RefreshBranchStatus {
                    generation: handle.generation,
                });
            mailbox.condvar.notify_one();
        }
    }

    /// Deliver `live-attach://preview-ready` to the Studio UI webview.
    pub fn attach_app(&self, app: AppHandle) {
        *lock_mutex(&self.inner.notify.app) = Some(app);
    }

    /// Test hook for the same payload the Tauri event carries.
    ///
    /// The hook runs on the host thread. It must not call back into this state.
    pub fn set_preview_ready_hook(&self, hook: impl Fn(&PendingReview) + Send + Sync + 'static) {
        *lock_mutex(&self.inner.notify.hook) = Some(Arc::new(hook));
    }

    /// Open or create `project_path` inside `workspace_root` and publish the host.
    pub fn start(
        &self,
        workspace_root: &Path,
        project_path: &Path,
    ) -> Result<LiveAttachStarted, String> {
        self.start_inner(workspace_root, project_path, true)
            .map(|(started, _)| started)
    }

    fn start_inner(
        &self,
        workspace_root: &Path,
        project_path: &Path,
        allow_create: bool,
    ) -> Result<(LiveAttachStarted, u64), String> {
        if let Ok(resolved) = resolve_in_workspace(workspace_root, project_path) {
            let needs_stop = lock_mutex(&self.inner.active_handle)
                .as_ref()
                .is_some_and(|handle| !same_project_path(&handle.project_path, &resolved));
            if needs_stop {
                self.stop()?;
            }
        }
        let admission = Arc::new(StartAdmission {
            deadline: Instant::now() + CONTROL_WAIT_TIMEOUT,
            phase: Mutex::new(StartPhase::Pending),
        });
        let (reply, result) = mpsc::channel();
        self.enqueue_control(ControlJob::Start {
            workspace_root: workspace_root.to_path_buf(),
            project_path: project_path.to_path_buf(),
            allow_create,
            admission: Arc::clone(&admission),
            reply,
        })?;
        match result.recv_timeout(admission.deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => result,
            // Once publication is admitted, wait for its outcome and any cleanup.
            Err(mpsc::RecvTimeoutError::Timeout) if !admission.abort() => result
                .recv()
                .map_err(|_| control_wait_error(mpsc::RecvTimeoutError::Disconnected))?,
            Err(err) => Err(control_wait_error(err)),
        }
    }

    /// Stop the listener and delete `.aicad-runtime.json` without blocking on slow evaluations.
    pub fn stop(&self) -> Result<(), String> {
        self.inner.stop(None)
    }

    pub fn bearer_token(&self) -> Result<String, String> {
        lock_mutex(&self.host)
            .token
            .clone()
            .ok_or_else(|| "live attach is not running".to_owned())
    }

    pub fn is_running(&self) -> bool {
        lock_mutex(&self.host).token.is_some()
    }

    pub fn selected_document_path(&self) -> Option<String> {
        lock_mutex(&self.inner.selected_document).document.clone()
    }

    pub fn issue_approval(
        &self,
        request: LiveAttachApprovalRequest,
    ) -> Result<LiveAttachApprovalGrant, String> {
        self.issue_approval_for_project(None, request)
    }

    fn issue_approval_for_project(
        &self,
        project_path: Option<String>,
        request: LiveAttachApprovalRequest,
    ) -> Result<LiveAttachApprovalGrant, String> {
        self.roundtrip(|reply| ControlJob::IssueApproval {
            project_path,
            request,
            reply,
        })
    }

    pub fn revoke_approvals_for_branch(&self, branch: &str) -> Result<(), String> {
        let branch = branch.to_owned();
        self.roundtrip(|reply| ControlJob::RevokeApprovalsForBranch { branch, reply })
    }

    pub fn clear_approvals(&self) -> Result<(), String> {
        self.roundtrip(|reply| ControlJob::ClearApprovals { reply })
    }

    pub fn try_preview_branch_action(
        &self,
        path: &Path,
        action: &str,
        branch_name: &str,
    ) -> LiveAttachDispatchResult {
        self.try_preview_branch_action_checked(
            path,
            action,
            branch_name,
            PreviewRevisions::default(),
        )
    }

    pub fn try_preview_branch_action_checked(
        &self,
        path: &Path,
        action: &str,
        branch_name: &str,
        expected: PreviewRevisions,
    ) -> LiveAttachDispatchResult {
        use LiveAttachDispatchResult::{BusyOrTimedOut, NotAttached};

        let mailbox = &self.inner.mailbox;
        let active_project = mailbox
            .fast_path
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .active_project
            .clone();
        let Some((generation, active_path)) = active_project else {
            return NotAttached;
        };
        if !same_project_path(&active_path, path) {
            return NotAttached;
        }

        let (accepted_tx, accepted_rx) = mpsc::sync_channel(0);
        let (reply_tx, reply_rx) = mpsc::channel();
        let commit = Arc::new(PreviewCommit {
            deadline: Instant::now() + CONTROL_WAIT_TIMEOUT,
            admitted: Mutex::new(false),
        });
        {
            let mut state = lock_mutex(&mailbox.state);
            if state.exit {
                return BusyOrTimedOut("live attach worker has stopped".into());
            }
            if state.active_generation != Some(generation) {
                return BusyOrTimedOut("live attach worker is busy".into());
            }
            state
                .control_queue
                .push_back(ControlJob::PreviewBranchAction {
                    generation,
                    action: action.to_owned(),
                    branch_name: branch_name.to_owned(),
                    expected,
                    accepted: accepted_tx,
                    commit: Arc::clone(&commit),
                    reply: reply_tx,
                });
            mailbox.condvar.notify_one();
        }
        // A queued action can only start after the caller accepts this handoff.
        match accepted_rx.recv_timeout(PREVIEW_QUEUE_TIMEOUT) {
            Ok(()) => match reply_rx.recv_timeout(commit.deadline.saturating_duration_since(Instant::now())) {
                Ok(reply) => reply,
                Err(mpsc::RecvTimeoutError::Timeout) if *lock_mutex(&commit.admitted) => {
                    reply_rx.recv().unwrap_or_else(|_| BusyOrTimedOut(
                        "live attach worker stopped while completing the write. Reopen the project.".into(),
                    ))
                }
                Err(err) => BusyOrTimedOut(control_wait_error(err)),
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {
                BusyOrTimedOut("live attach worker is busy".into())
            }
            Err(err) => BusyOrTimedOut(control_wait_error(err)),
        }
    }

    pub fn update_selection(
        &self,
        selected_topo_refs: Vec<String>,
        selected_node_ids: Vec<String>,
    ) -> Result<(), String> {
        let selected_topo_refs = bounded_ids(selected_topo_refs, "selected_topo_refs")?;
        let selected_node_ids = bounded_ids(selected_node_ids, "selected_node_ids")?;
        let mut fast_path = self
            .inner
            .mailbox
            .fast_path
            .write()
            .unwrap_or_else(|err| err.into_inner());
        if fast_path.status.is_none() {
            return Err("live attach is not running".into());
        }
        let viewport = Arc::new(ViewportContext {
            selected_topo_refs,
            selected_node_ids,
            camera_pose: fast_path.viewport.camera_pose.clone(),
        });
        let previous = std::mem::replace(&mut fast_path.viewport, viewport);
        fast_path.selection_dirty = true;
        drop(fast_path);
        drop(previous);
        Ok(())
    }

    pub fn status(&self) -> Result<LiveAttachStatus, String> {
        let (status, viewport) = {
            let fast_path = self
                .inner
                .mailbox
                .fast_path
                .read()
                .unwrap_or_else(|err| err.into_inner());
            (fast_path.status.clone(), Arc::clone(&fast_path.viewport))
        };
        let status = status.ok_or_else(|| "live attach is not running".to_owned())??;
        Ok(LiveAttachStatus {
            selected_topo_refs: viewport.selected_topo_refs.clone(),
            selected_node_ids: viewport.selected_node_ids.clone(),
            camera_pose: viewport.camera_pose.clone(),
            ..status.as_ref().clone()
        })
    }

    /// Apply human UI commands on the active branch if `expected_revision` matches.
    pub fn apply_ui_commands(
        &self,
        expected_revision: u64,
        commands_json: &str,
    ) -> Result<LiveAttachUiResult, String> {
        if commands_json.len() > MAX_COMMANDS_JSON_BYTES {
            return Err("E400_INVALID_COMMAND: commands_json must be at most 1 MiB".into());
        }
        let handle = lock_mutex(&self.inner.active_handle)
            .clone()
            .ok_or_else(|| "live attach is not running".to_owned())?;
        let mailbox = &self.inner.mailbox;
        let deadline = Instant::now() + CONTROL_WAIT_TIMEOUT;
        let (accepted, started) = mpsc::sync_channel(0);
        let (reply, result) = mpsc::channel();
        {
            let mut state = lock_mutex(&mailbox.state);
            if state.exit || state.active_generation != Some(handle.generation) {
                return Err("live attach worker has stopped".to_owned());
            }
            state.control_queue.push_back(ControlJob::Apply {
                generation: handle.generation,
                deadline,
                accepted,
                expected_revision,
                commands_json: commands_json.to_owned(),
                reply,
            });
            mailbox.condvar.notify_one();
        }
        started
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(control_wait_error)?;
        // The runtime checks its stop token through commit. Wait for the actual
        // result after accepting the handoff so a late timeout cannot hide it.
        result
            .recv()
            .map_err(|_| "live attach worker stopped while applying commands".to_owned())?
    }

    fn roundtrip<T>(
        &self,
        job: impl FnOnce(Sender<Result<T, String>>) -> ControlJob,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.enqueue_control(job(reply_tx))?;
        reply_rx
            .recv_timeout(CONTROL_WAIT_TIMEOUT)
            .map_err(control_wait_error)?
    }

    fn enqueue_control(&self, job: ControlJob) -> Result<(), String> {
        let mut state = lock_mutex(&self.inner.mailbox.state);
        if state.exit {
            return Err("live attach worker has stopped".to_owned());
        }
        state.control_queue.push_back(job);
        self.inner.mailbox.condvar.notify_all();
        Ok(())
    }
}

impl Default for LiveAttachState {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveAttachWorker {
    /// Stop the listener and delete `.aicad-runtime.json` without blocking on slow evaluations.
    fn stop(&self, generation: Option<u64>) -> Result<(), String> {
        let handle = {
            let mut slot = lock_mutex(&self.active_handle);
            if generation.is_some_and(|id| {
                slot.as_ref().is_none_or(|handle| handle.generation != id)
            }) {
                return Ok(());
            }
            let Some(handle) = slot.take() else {
                return Ok(());
            };
            handle.cancelled.store(true, Ordering::SeqCst);
            lock_mutex(&handle.session_cancel).cancel();
            let status = self
                .mailbox
                .fast_path
                .write()
                .unwrap_or_else(|err| err.into_inner())
                .status
                .take();
            lock_mutex(&self.host).token = None;
            drop(slot);
            drop(status);
            handle
        };

        let drained = drain_http_queue_for_gen(&self.mailbox, Some(handle.generation));
        for mut stream in drained {
            write_503_and_close(&mut stream, HTTP_503_STOPPING);
        }

        let _ = TcpStream::connect_timeout(&handle.addr, Duration::from_millis(100));
        let listener_thread = lock_mutex(&handle.listener).take();
        if let Some(listener) = listener_thread {
            let _ = listener.join();
        }

        let cleanup_result = handle.cleanup_files();

        {
            let state = lock_mutex(&self.mailbox.state);
            self.mailbox.condvar.notify_all();
            let (guard, _) = self
                .mailbox
                .condvar
                .wait_timeout_while(state, STOP_WAIT_TIMEOUT, |s| {
                    s.active_generation == Some(handle.generation)
                })
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(guard);
        }
        cleanup_result
    }
}

impl Drop for LiveAttachWorker {
    fn drop(&mut self) {
        let _ = self.stop(None);
        {
            let mut state = lock_mutex(&self.mailbox.state);
            state.exit = true;
            self.mailbox.condvar.notify_all();
        }
        if let Some(worker) = lock_mutex(&self.worker).take() {
            let _ = worker.join();
        }
    }
}

fn control_wait_error(err: mpsc::RecvTimeoutError) -> String {
    match err {
        mpsc::RecvTimeoutError::Timeout => "live attach worker timed out".into(),
        mpsc::RecvTimeoutError::Disconnected => "live attach worker has stopped".into(),
    }
}

fn drain_http_queue_for_gen(mailbox: &WorkerMailbox, target_gen: Option<u64>) -> Vec<TcpStream> {
    let mut state = lock_mutex(&mailbox.state);
    let mut drained = Vec::new();
    let mut remaining = VecDeque::with_capacity(state.http_queue.len());
    while let Some((generation, request)) = state.http_queue.pop_front() {
        if target_gen.is_none_or(|g| g == generation) {
            drained.push(request.stream);
        } else {
            remaining.push_back((generation, request));
        }
    }
    state.http_queue = remaining;
    drained
}

fn write_503_and_close(stream: &mut TcpStream, response: &[u8]) {
    write_http_and_close_inner(stream, response, None);
}

fn write_http_and_linger(stream: &mut TcpStream, response: &[u8], cancelled: &AtomicBool) {
    write_http_and_close_inner(stream, response, Some(cancelled));
}

fn drain_nonblocking_request_bytes(stream: &mut TcpStream) {
    // Drain any buffered request bytes non-blockingly before closing so Winsock
    // does not emit WSAECONNRESET (10054) while the client reads the 503 response.
    if stream.set_nonblocking(true).is_ok() {
        let mut scratch = [0_u8; 2048];
        let mut drained = 0usize;
        while drained < 64 * 1024 {
            match stream.read(&mut scratch) {
                Ok(0) | Err(_) => break,
                Ok(n) => drained += n,
            }
        }
    }
}

fn write_http_and_close_inner(
    stream: &mut TcpStream,
    response: &[u8],
    linger_cancel: Option<&AtomicBool>,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_millis(25)));
    let _ = stream.write_all(response);
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
    if let Some(cancelled) = linger_cancel {
        // RFC 9112 section 9.6 bounded lingering close: wait briefly for a client's
        // split write / FIN after shutdown(Write) so Winsock doesn't reset mid-read.
        if stream.set_read_timeout(Some(Duration::from_millis(10))).is_ok() {
            let deadline = Instant::now() + Duration::from_millis(50);
            let mut scratch = [0_u8; 2048];
            let mut drained = 0usize;
            while drained < 64 * 1024
                && !cancelled.load(Ordering::SeqCst)
                && Instant::now() < deadline
            {
                match stream.read(&mut scratch) {
                    Ok(0) => break,
                    Ok(n) => drained += n,
                    Err(err)
                        if matches!(
                            err.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
            }
            return;
        }
    }
    drain_nonblocking_request_bytes(stream);
}

fn worker_loop(
    mailbox: Arc<WorkerMailbox>,
    active_handle: Arc<Mutex<Option<Arc<ActiveStopHandle>>>>,
    host: Arc<Mutex<LiveAttachHost>>,
    notify: Arc<PreviewNotify>,
    workspace: Option<crate::DesktopWorkspace>,
    custom_kernel: Option<Arc<dyn GeometryKernel + Send + Sync>>,
    mcp_metrics_sink: Arc<Mutex<Option<McpMetricsSink>>>,
) {
    let mut active: Option<ActiveAttach> = None;
    let mut active_stop: Option<Arc<ActiveStopHandle>> = None;
    let mut next_generation: u64 = 0;

    loop {
        if active_stop
            .as_ref()
            .is_some_and(|h| h.cancelled.load(Ordering::SeqCst))
        {
            let _ = teardown_active_attach(&mut active, &mut active_stop, &active_handle, &host, &mailbox);
        }

        let next = {
            let mut state = lock_mutex(&mailbox.state);
            loop {
                if state.exit {
                    break NextWork::Exit;
                }
                if active_stop
                    .as_ref()
                    .is_some_and(|h| h.cancelled.load(Ordering::SeqCst))
                {
                    break NextWork::TeardownCancelled;
                }
                if let Some(job) = state.control_queue.pop_front() {
                    break NextWork::Control(job);
                }
                if let Some((generation, request)) = state.http_queue.pop_front() {
                    let current_gen = active_stop.as_ref().map(|h| h.generation);
                    if Some(generation) == current_gen {
                        break NextWork::Http(generation, request);
                    } else {
                        drop(state);
                        let mut s = request.stream;
                        write_503_and_close(&mut s, HTTP_503_STOPPING);
                        state = lock_mutex(&mailbox.state);
                        continue;
                    }
                }
                state = mailbox
                    .condvar
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };

        if let (Some(attach), Some(stop)) = (&mut active, &active_stop) {
            sync_selection(attach, stop, &mailbox.fast_path);
        }
        match next {
            NextWork::Exit => {
                let _ = teardown_active_attach(
                    &mut active,
                    &mut active_stop,
                    &active_handle,
                    &host,
                    &mailbox,
                );
                break;
            }
            NextWork::TeardownCancelled => {
                let _ = teardown_active_attach(
                    &mut active,
                    &mut active_stop,
                    &active_handle,
                    &host,
                    &mailbox,
                );
                continue;
            }
            NextWork::Control(job) => match job {
                ControlJob::Start {
                    workspace_root,
                    project_path,
                    allow_create,
                    admission,
                    reply,
                } => {
                    let result = if let Err(err) = admission.check_pending() {
                        Err(err)
                    } else if active.is_some() {
                        Err("live attach is already running".into())
                    } else {
                        next_generation = next_generation.wrapping_add(1).max(1);
                        let desktop_workspace = workspace.as_ref().filter(|ws| {
                            ws.root_for(None).is_ok() && same_project_path(&ws.root, &workspace_root)
                        });
                        match open_attach(
                            &workspace_root,
                            &project_path,
                            allow_create,
                            &admission,
                            next_generation,
                            &mailbox,
                            desktop_workspace,
                            custom_kernel.as_ref(),
                            &mcp_metrics_sink,
                        ) {
                            Ok((started, session, stop_handle)) => {
                                let status = snapshot_status(&session);
                                let viewport =
                                    Arc::new(session.server.session().viewport().clone());
                                let mut handle_slot = lock_mutex(&active_handle);
                                lock_mutex(&host).token =
                                    Some(session.security.bearer_token.clone());
                                *handle_slot = Some(Arc::clone(&stop_handle));
                                lock_mutex(&mailbox.state).active_generation =
                                    Some(stop_handle.generation);
                                *mailbox
                                    .fast_path
                                    .write()
                                    .unwrap_or_else(|err| err.into_inner()) = FastPathState {
                                    active_project: Some((
                                        stop_handle.generation,
                                        Arc::from(stop_handle.project_path.as_path()),
                                    )),
                                    status: Some(status),
                                    viewport,
                                    selection_dirty: false,
                                };
                                active = Some(session);
                                active_stop = Some(stop_handle);
                                Ok((started, next_generation))
                            }
                            Err(err) => {
                                clear_fast_path(&mailbox.fast_path);
                                Err(err)
                            }
                        }
                    };
                    let _ = reply.send(result);
                }
                ControlJob::Apply {
                    generation,
                    deadline,
                    accepted,
                    expected_revision,
                    commands_json,
                    reply,
                } => {
                    if accepted.send(()).is_err() {
                        continue;
                    }
                    let result = if Instant::now() >= deadline
                        || active_stop.as_ref().is_none_or(|stop| {
                            stop.generation != generation || stop.cancelled.load(Ordering::SeqCst)
                        }) {
                        Err(
                            "live attach worker stopped or timed out before applying commands"
                                .into(),
                        )
                    } else {
                        apply_ui(&mut active, expected_revision, &commands_json)
                    };
                    publish_status(&active, &active_stop, &mailbox.fast_path);
                    let _ = reply.send(result);
                }
                ControlJob::PreviewBranchAction {
                    generation,
                    action,
                    branch_name,
                    expected,
                    accepted,
                    commit,
                    reply,
                } => {
                    if accepted.send(()).is_err() {
                        continue;
                    }
                    let result = match (&mut active, &active_stop) {
                        (Some(attach), Some(stop))
                            if stop.generation == generation
                                && !stop.cancelled.load(Ordering::SeqCst)
                                && Instant::now() < commit.deadline =>
                        {
                            let result = run_live_preview_branch_action(
                                attach,
                                stop,
                                workspace.as_ref(),
                                &action,
                                &branch_name,
                                expected,
                                &commit,
                            );
                            if result
                                .as_ref()
                                .is_err_and(|err| err.starts_with("E500_PERSIST_MISMATCH:"))
                            {
                                let cleanup = teardown_active_attach(
                                    &mut active,
                                    &mut active_stop,
                                    &active_handle,
                                    &host,
                                    &mailbox,
                                );
                                let result = result.map_err(|err| match cleanup {
                                    Ok(()) => err,
                                    Err(cleanup) => {
                                        format!("{err} (Live Attach cleanup failed: {cleanup})")
                                    }
                                });
                                LiveAttachDispatchResult::Handled(result)
                            } else {
                                publish_active_status(attach, stop, &mailbox.fast_path);
                                LiveAttachDispatchResult::Handled(result)
                            }
                        }
                        _ => LiveAttachDispatchResult::BusyOrTimedOut(
                            "live attach worker stopped or timed out".into(),
                        ),
                    };
                    let _ = reply.send(result);
                }
                ControlJob::IssueApproval {
                    project_path,
                    request,
                    reply,
                } => {
                    let result = issue_attach_approval(&mut active, project_path.as_deref(), request);
                    let _ = reply.send(result);
                }
                ControlJob::RevokeApprovalsForBranch { branch, reply } => {
                    if let Some(attach) = active.as_mut() {
                        attach
                            .server
                            .session_mut()
                            .revoke_live_attach_approvals_for_branch(&branch);
                    }
                    let _ = reply.send(Ok(()));
                }
                ControlJob::ClearApprovals { reply } => {
                    if let Some(attach) = active.as_mut() {
                        attach.server.session_mut().clear_live_attach_approvals();
                    }
                    let _ = reply.send(Ok(()));
                }
                ControlJob::SyncSavedDocument {
                    generation,
                    deadline,
                    disk_path,
                    reply,
                } => {
                    let result = if active_stop.as_ref().is_none_or(|stop| {
                        stop.generation != generation || stop.cancelled.load(Ordering::SeqCst)
                    }) {
                        Ok(false)
                    } else if Instant::now() >= deadline {
                        Err("Live Attach refresh deadline elapsed".into())
                    } else {
                        sync_saved_document(
                            &mut active,
                            &active_stop,
                            workspace.as_ref(),
                            &disk_path,
                        )
                    };
                    if let Err(err) = result {
                        let cleanup = teardown_active_attach(
                            &mut active,
                            &mut active_stop,
                            &active_handle,
                            &host,
                            &mailbox,
                        );
                        let _ = reply.send(Err(match cleanup {
                            Ok(()) => err,
                            Err(cleanup) => {
                                format!("{err} (Live Attach cleanup failed: {cleanup})")
                            }
                        }));
                    } else {
                        publish_status(&active, &active_stop, &mailbox.fast_path);
                        let _ = reply.send(result);
                    }
                }
                ControlJob::RefreshBranchStatus { generation } => {
                    if let (Some(attach), Some(stop)) = (&active, &active_stop)
                        && stop.generation == generation
                    {
                        publish_active_status(attach, stop, &mailbox.fast_path);
                    }
                }
            },
            NextWork::Http(generation, mut request) => {
                if active_stop.as_ref().is_some_and(|h| {
                    h.generation == generation && !h.cancelled.load(Ordering::SeqCst)
                }) && let (Some(attach), Some(stop_handle)) =
                    (active.as_mut(), active_stop.as_ref())
                {
                    if serve_attach_http(attach, request, &notify, stop_handle, &mailbox.fast_path)
                    {
                        crate::commands::cancel_workspace_exports(&attach.workspace_root);
                        if let Err(err) = teardown_active_attach(
                            &mut active,
                            &mut active_stop,
                            &active_handle,
                            &host,
                            &mailbox,
                        ) {
                            cad_observe::tracing::warn!(error = %cad_observe::sanitize_message(&err), "Live Attach cleanup failed");
                        }
                    }
                } else {
                    write_503_and_close(&mut request.stream, HTTP_503_STOPPING);
                }
            }
        }
    }
}

fn issue_attach_approval(
    active: &mut Option<ActiveAttach>,
    project_path: Option<&str>,
    mut request: LiveAttachApprovalRequest,
) -> Result<LiveAttachApprovalGrant, String> {
    let attach = active
        .as_mut()
        .ok_or_else(|| "live attach is not running".to_owned())?;
    if let Some(raw_path) = project_path.map(str::trim).filter(|p| !p.is_empty()) {
        let session = attach.server.session();
        let matches_rel = relative_project_path(session)
            .is_some_and(|rel| same_selected_document(Some(&rel), raw_path));
        let matches_disk = same_project_path(session.path(), Path::new(raw_path));
        if !matches_rel && !matches_disk {
            return Err("live attach is not running for the requested project".to_owned());
        }
    }
    if request.operation == LiveAttachOperation::DiscardPreview && request.main_revision.is_none() {
        let branches = attach
            .server
            .session()
            .list_branches()
            .map_err(error_text)?;
        request.main_revision = branch_revisions(&branches, &request.branch)
            .and_then(|revisions| revisions.main_revision);
    }
    attach
        .server
        .session_mut()
        .issue_live_attach_approval(request)
        .map_err(error_text)
}

fn sync_saved_document(
    active: &mut Option<ActiveAttach>,
    active_stop: &Option<Arc<ActiveStopHandle>>,
    workspace: Option<&crate::DesktopWorkspace>,
    disk_path: &Path,
) -> Result<bool, String> {
    let Some(attach) = active.as_mut() else {
        return Ok(false);
    };
    if !same_project_path(attach.server.session().path(), disk_path) {
        return Ok(false);
    }
    if !matches!(
        cad_container::detect_storage_kind(disk_path),
        Ok(cad_container::StorageKind::SqliteContainer)
    ) {
        return Err("Saved project is no longer a readable SQLite container".into());
    }
    reload_attached_session(attach, active_stop.as_deref(), workspace)?;
    Ok(true)
}

fn reload_attached_session(
    attach: &mut ActiveAttach,
    active_stop: Option<&ActiveStopHandle>,
    workspace: Option<&crate::DesktopWorkspace>,
) -> Result<(), String> {
    let disk_path = attach.server.session().path().to_path_buf();
    let old_rev = attach.server.session().revision();
    let old_branch = attach.server.session().active_branch().to_owned();
    let old_viewport = attach.server.session().viewport().clone();
    let kernel = workspace.map_or_else(
        || Arc::clone(attach.server.session().kernel()),
        |ws| Arc::clone(&ws.kernel),
    );
    let cache = workspace.map_or_else(
        || attach.server.session().shared_merkle_cache(),
        |ws| Arc::clone(&ws.merkle_cache),
    );
    attach.server.session_mut().clear_live_attach_approvals();
    let runtime = DocumentRuntime::live_attached(&attach.workspace_root)
        .map_err(error_text)?
        .with_kernel(kernel);
    let mut new_session = runtime
        .open_session_with_shared_cache(&disk_path, cache)
        .map_err(error_text)?;
    new_session.set_viewport(old_viewport);
    let changed = new_session.revision() != old_rev || new_session.active_branch() != old_branch;
    let new_cancel = new_session.cancel_token();
    attach.flush_mcp_metrics();
    attach
        .server
        .replace_document_session(new_session)
        .map_err(|err| err.to_string())?;
    if let Some(handle) = active_stop {
        let mut cancel = lock_mutex(&handle.session_cancel);
        if handle.cancelled.load(Ordering::SeqCst) {
            new_cancel.cancel();
        }
        *cancel = new_cancel;
    }
    if changed {
        attach.pending_review = None;
    }
    Ok(())
}

pub(crate) fn encode_solid_3mf(
    solid: &cad_kernel_occt::SolidShape,
    model_name: &str,
) -> Result<Vec<u8>, String> {
    runtime_encode_solid_3mf(solid, model_name).map_err(error_text)
}

fn open_attach(
    workspace_root: &Path,
    project_path: &Path,
    allow_create: bool,
    admission: &StartAdmission,
    generation: u64,
    mailbox: &Arc<WorkerMailbox>,
    desktop_workspace: Option<&crate::DesktopWorkspace>,
    custom_kernel: Option<&Arc<dyn GeometryKernel + Send + Sync>>,
    mcp_metrics_sink: &Arc<Mutex<Option<McpMetricsSink>>>,
) -> Result<(LiveAttachStarted, ActiveAttach, Arc<ActiveStopHandle>), String> {
    let mut runtime = DocumentRuntime::live_attached(workspace_root).map_err(error_text)?;
    let cache = if let Some(workspace) = desktop_workspace {
        runtime = runtime.with_kernel(Arc::clone(&workspace.kernel));
        Arc::clone(&workspace.merkle_cache)
    } else {
        if let Some(kernel) = custom_kernel {
            runtime = runtime.with_kernel(Arc::clone(kernel));
        }
        Arc::new(cad_evaluator::MerkleEvalCache::new())
    };
    let project =
        resolve_in_workspace(runtime.workspace_root(), project_path).map_err(error_text)?;
    let exists = project.is_file();
    {
        let mut fast_path = mailbox
            .fast_path
            .write()
            .unwrap_or_else(|err| err.into_inner());
        admission.check_pending()?;
        // Reserve the project while opening it, before its initial snapshot exists.
        fast_path.active_project = Some((generation, Arc::from(project.as_path())));
    }
    let session = if exists {
        runtime
            .open_session_with_shared_cache(&project, cache)
            .map_err(error_text)?
    } else if allow_create {
        if let Some(parent) = project.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("E_IO: {err}"))?;
        }
        let name = project
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .ok_or("E400_INVALID_ARGUMENT: project path needs a file name")?;
        admission.check_pending()?;
        runtime
            .create_session_with_shared_cache(&project, name, cache)
            .map_err(error_text)?
    } else {
        return Err("找不到当前 .aicad 工程。".into());
    };

    admission.check_pending()?;
    let tcp = bind_streamable_http().map_err(|err| format!("E_IO: {err}"))?;
    let addr = tcp.local_addr().map_err(|err| format!("E_IO: {err}"))?;
    let endpoint = format!("http://127.0.0.1:{}/mcp", addr.port());
    let workspace = session.workspace_root().to_path_buf();
    let project_label = session.path().display().to_string();
    let revision = session.revision();
    let active_branch = session.active_branch().to_owned();
    // Discovery is the first externally visible part of publication.
    admission.admit_publication()?;
    let published =
        publish_runtime_discovery(&workspace, &endpoint, &project_label).map_err(error_text)?;
    let mut discovery = DiscoveryGuard {
        workspace: workspace.clone(),
        token_file: None,
        armed: true,
    };
    if published.info.protocol_version != DISCOVERY_PROTOCOL_VERSION {
        return Err("E_DISCOVERY: unexpected discovery protocol version".into());
    }
    let written = read_runtime_discovery(&workspace).map_err(error_text)?;
    if written != published.info {
        return Err("E_DISCOVERY: discovery file does not match the published record".into());
    }
    let token = encode_hex(&published.auth_token);
    let token_file = match write_bearer_token(&published.info.auth_token_sha256, &token) {
        Ok(path) => path,
        Err(err) => return Err(err),
    };
    discovery.token_file = Some(token_file.clone());
    let started = LiveAttachStarted {
        ipc_endpoint: endpoint,
        revision,
        active_branch,
        protocol_version: published.info.protocol_version,
    };
    let session_cancel = session.cancel_token();
    let session_path = session.path().to_path_buf();
    let attach = ActiveAttach {
        server: McpServer::from_session(session),
        security: HttpSecurityConfig {
            allowed_origins: loopback_origins(addr.port()),
            bearer_token: token,
        },
        workspace_root: workspace.clone(),
        pending_review: None,
        mcp_metrics_sink: Arc::clone(mcp_metrics_sink),
    };
    let stop_handle = Arc::new(ActiveStopHandle {
        generation,
        cancelled: Arc::new(AtomicBool::new(false)),
        session_cancel: Mutex::new(session_cancel),
        addr,
        workspace_root: workspace,
        project_path: session_path,
        token_file,
        listener: Mutex::new(None),
        cleanup: OnceLock::new(),
    });
    let accept_handle = Arc::clone(&stop_handle);
    let accept_mailbox = Arc::clone(mailbox);
    let security = attach.security.clone();
    let accept_thread = match thread::Builder::new()
        .name("aicad-live-attach-http".into())
        .spawn(move || accept_loop(tcp, accept_handle, accept_mailbox, security))
    {
        Ok(handle) => handle,
        Err(err) => return Err(format!("E_IO: {err}")),
    };
    *lock_mutex(&stop_handle.listener) = Some(accept_thread);
    discovery.armed = false;
    Ok((started, attach, stop_handle))
}

fn teardown_active_attach(
    active: &mut Option<ActiveAttach>,
    active_stop: &mut Option<Arc<ActiveStopHandle>>,
    active_handle: &Mutex<Option<Arc<ActiveStopHandle>>>,
    host: &Mutex<LiveAttachHost>,
    mailbox: &WorkerMailbox,
) -> Result<(), String> {
    let mut cleanup_result = Ok(());
    if let Some(handle) = active_stop.take() {
        {
            let mut slot = lock_mutex(active_handle);
            if slot
                .as_ref()
                .is_some_and(|existing| existing.generation == handle.generation)
            {
                *slot = None;
            }
        }
        handle.cancelled.store(true, Ordering::SeqCst);
        lock_mutex(&handle.session_cancel).cancel();
        let drained = drain_http_queue_for_gen(mailbox, Some(handle.generation));
        for mut stream in drained {
            write_503_and_close(&mut stream, HTTP_503_STOPPING);
        }
        let _ = TcpStream::connect_timeout(&handle.addr, Duration::from_millis(100));
        let listener_thread = lock_mutex(&handle.listener).take();
        if let Some(listener) = listener_thread {
            let _ = listener.join();
        }
        cleanup_result = handle.cleanup_files();
    }
    if let Some(mut finished) = active.take() {
        finished.server.session_mut().clear_live_attach_approvals();
    }
    clear_fast_path(&mailbox.fast_path);
    lock_mutex(host).token = None;
    {
        let mut state = lock_mutex(&mailbox.state);
        state.active_generation = None;
        mailbox.condvar.notify_all();
    }
    cleanup_result
}

fn clear_fast_path(fast_path: &RwLock<FastPathState>) {
    let previous = std::mem::take(&mut *fast_path.write().unwrap_or_else(|err| err.into_inner()));
    drop(previous);
}

fn sync_selection(
    active: &mut ActiveAttach,
    stop: &ActiveStopHandle,
    fast_path: &RwLock<FastPathState>,
) {
    let viewport = {
        let mut state = fast_path.write().unwrap_or_else(|err| err.into_inner());
        if stop.cancelled.load(Ordering::SeqCst) || !std::mem::take(&mut state.selection_dirty) {
            return;
        }
        Arc::clone(&state.viewport)
    };
    active
        .server
        .session_mut()
        .set_viewport(viewport.as_ref().clone());
}

fn snapshot_status(active: &ActiveAttach) -> Result<Arc<LiveAttachStatus>, String> {
    let session = active.server.session();
    Ok(Arc::new(LiveAttachStatus {
        revision: session.revision(),
        active_branch: session.active_branch().to_owned(),
        pending_preview_branches: pending_previews(session)?,
        selected_topo_refs: Vec::new(),
        selected_node_ids: Vec::new(),
        camera_pose: None,
        pending_review: active.pending_review.clone(),
    }))
}

fn publish_status(
    active: &Option<ActiveAttach>,
    stop: &Option<Arc<ActiveStopHandle>>,
    fast_path: &RwLock<FastPathState>,
) {
    if let (Some(active), Some(stop)) = (active, stop) {
        publish_active_status(active, stop, fast_path);
    }
}

fn publish_active_status(
    active: &ActiveAttach,
    stop: &ActiveStopHandle,
    fast_path: &RwLock<FastPathState>,
) {
    if stop.cancelled.load(Ordering::SeqCst) {
        return;
    }
    let status = snapshot_status(active);
    let mut state = fast_path.write().unwrap_or_else(|err| err.into_inner());
    if !stop.cancelled.load(Ordering::SeqCst) {
        let previous = state.status.replace(status);
        drop(state);
        drop(previous);
    }
}

fn apply_ui(
    active: &mut Option<ActiveAttach>,
    expected_revision: u64,
    commands_json: &str,
) -> Result<LiveAttachUiResult, String> {
    let commands: Vec<SemanticCommand> = serde_json::from_str(commands_json)
        .map_err(|err| format!("E400_INVALID_COMMAND: {err}"))?;
    if commands.is_empty() {
        return Err(
            "E400_INVALID_COMMAND: commands must contain at least one SemanticCommand".into(),
        );
    }
    let active = active
        .as_mut()
        .ok_or_else(|| "live attach is not running".to_owned())?;
    match active.server.session_mut().exec_semantic_cmds(
        Some(expected_revision),
        Actor::HumanUi,
        BranchTarget::Active,
        commands,
    ) {
        Ok(outcome) => {
            crate::commands::cancel_workspace_exports(&active.workspace_root);
            Ok(LiveAttachUiResult {
                revision: outcome.revision,
                active_branch: outcome.branch,
            })
        }
        Err(err) => Err(error_text(err)),
    }
}

fn accept_loop(
    listener: TcpListener,
    stop_handle: Arc<ActiveStopHandle>,
    mailbox: Arc<WorkerMailbox>,
    security: HttpSecurityConfig,
) {
    while !stop_handle.cancelled.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = receive_attach_http(stream, &stop_handle, &mailbox, &security);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

// Keep the authenticated wire request for the shared MCP dispatcher, including
// its optional approval header. Timeouts bound reads and let stop join the listener.
struct HttpRequestReader<'a> {
    stream: &'a mut TcpStream,
    cancelled: &'a AtomicBool,
    deadline: Instant,
    raw: Vec<u8>,
}

impl Read for HttpRequestReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.cancelled.load(Ordering::SeqCst) || Instant::now() >= self.deadline {
                return Err(ErrorKind::TimedOut.into());
            }
            match self.stream.read(buf) {
                Ok(n) => {
                    self.raw.extend_from_slice(&buf[..n]);
                    return Ok(n);
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

fn receive_attach_http(
    mut stream: TcpStream,
    stop: &ActiveStopHandle,
    mailbox: &WorkerMailbox,
    security: &HttpSecurityConfig,
) -> std::io::Result<()> {
    if stop.cancelled.load(Ordering::SeqCst) {
        write_503_and_close(&mut stream, HTTP_503_STOPPING);
        return Ok(());
    }
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HTTP_CANCEL_POLL))?;
    stream.set_write_timeout(Some(HTTP_READ_TIMEOUT))?;
    let mut reader = HttpRequestReader {
        stream: &mut stream,
        cancelled: &stop.cancelled,
        deadline: Instant::now() + HTTP_READ_TIMEOUT,
        raw: Vec::new(),
    };
    let parsed = security.read_authorized_http_body(&mut reader);
    let wire = reader.raw;
    if stop.cancelled.load(Ordering::SeqCst) {
        write_503_and_close(&mut stream, HTTP_503_STOPPING);
        return Ok(());
    }
    let body = match parsed? {
        Ok(body) => body,
        Err(response) => {
            write_http_and_linger(&mut stream, response.as_bytes(), &stop.cancelled);
            return Ok(());
        }
    };
    if let Some(response) = ping_response(&body) {
        write_http_and_close_inner(&mut stream, response.as_bytes(), None);
        return Ok(());
    }

    let raw = request_for_dispatch(wire, &body);
    let mut state = lock_mutex(&mailbox.state);
    if state.exit || stop.cancelled.load(Ordering::SeqCst) {
        drop(state);
        write_503_and_close(&mut stream, HTTP_503_STOPPING);
    } else if state.http_queue.len() >= MAX_HTTP_QUEUE_CAPACITY
        || raw.len()
            + state
                .http_queue
                .iter()
                .map(|(_, req)| req.raw.len())
                .sum::<usize>()
            > MAX_HTTP_QUEUE_BYTES
    {
        drop(state);
        write_http_and_linger(&mut stream, HTTP_503_BUSY, &stop.cancelled);
    } else {
        state
            .http_queue
            .push_back((stop.generation, HttpRequest { stream, raw }));
        mailbox.condvar.notify_one();
    }
    Ok(())
}

fn ping_response(body: &str) -> Option<String> {
    let request: Value = serde_json::from_str(body).ok()?;
    if request.get("jsonrpc")?.as_str()? != "2.0" || request.get("method")?.as_str()? != "ping" {
        return None;
    }
    let Some(id) = request.get("id") else {
        return Some("HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into());
    };
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string();
    Some(http_ok_json(&body))
}

fn http_ok_json(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn request_for_dispatch(wire: Vec<u8>, body: &str) -> String {
    match String::from_utf8(wire) {
        Ok(mut raw) => {
            let body_start =
                http_body_start(&raw).expect("authenticated request has complete headers");
            raw.truncate(body_start + body.len());
            raw
        }
        Err(err) => {
            // The shared reader decodes invalid UTF-8 lossily. Match its framing
            // when that conversion changes the length of the body in bytes.
            let raw = String::from_utf8_lossy(err.as_bytes());
            let body_start =
                http_body_start(&raw).expect("authenticated request has complete headers");
            let mut lines = raw[..body_start].lines();
            let mut rebuilt = format!("{}\r\n", lines.next().unwrap_or_default());
            for line in lines.filter(|line| !line.is_empty()) {
                if !line
                    .split_once(':')
                    .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
                {
                    rebuilt.push_str(line);
                    rebuilt.push_str("\r\n");
                }
            }
            rebuilt.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
            rebuilt
        }
    }
}

struct DiscoveryGuard {
    workspace: PathBuf,
    token_file: Option<PathBuf>,
    armed: bool,
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = cleanup_runtime_discovery(&self.workspace);
            if let Some(path) = self.token_file.take() {
                let _ = remove_token_file(&path);
            }
        }
    }
}

fn parse_tool_payload_if_200(response: &str) -> ToolPayloadParse {
    if !response.starts_with("HTTP/1.1 200") {
        return ToolPayloadParse::Unparsed;
    }
    parse_tool_payload(response)
}

fn response_succeeded(response: &str) -> bool {
    matches!(parse_tool_payload_if_200(response), ToolPayloadParse::Ok(_))
}

fn serve_attach_http(
    active: &mut ActiveAttach,
    mut request: HttpRequest,
    notify: &PreviewNotify,
    stop_handle: &ActiveStopHandle,
    fast_path: &RwLock<FastPathState>,
) -> bool {
    if stop_handle.cancelled.load(Ordering::SeqCst) {
        write_503_and_close(&mut request.stream, HTTP_503_STOPPING);
        return false;
    }
    let envelope =
        http_body(&request.raw).and_then(|body| serde_json::from_str::<Value>(body).ok());
    if let Some(response) = envelope
        .as_ref()
        .and_then(|body| desktop_open_response(body, active.server.session(), notify))
    {
        write_http_and_linger(
            &mut request.stream,
            response.as_bytes(),
            &stop_handle.cancelled,
        );
        return false;
    }
    let tool = envelope.as_ref().and_then(tool_call_of_request);
    let review_revisions = match &tool {
        Some(ToolHookKind::RequestReview { branch }) => {
            let session = active.server.session();
            let branch = branch.as_deref().unwrap_or_else(|| session.active_branch());
            branch_revisions(&session.list_branches().unwrap_or_default(), branch)
        }
        _ => None,
    };
    let mut response = handle_http_request(&mut active.server, &active.security, &request.raw);
    let stale = tool.is_some()
        && tool_response_error_code(&response).as_deref() == Some("E500_PERSIST_MISMATCH");
    if stale {
        fast_path
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .status = None;
    }
    let update_status = tool.is_some() && !stale;
    let server = &mut active.server;
    let mut review_to_emit = None;
    let mut cleared_preview_branch: Option<String> = None;
    let mut mutated_model = false;
    let has_listeners = notify.has_listeners();
    match tool {
        Some(ToolHookKind::RequestReview { .. }) => {
            review_to_emit = review_revisions
                .and_then(|revisions| review_after_request(server, &response, revisions));
            if response_succeeded(&response)
                && let Some(review_response) =
                    bind_review_response(&response, review_to_emit.as_ref())
            {
                response = review_response;
            }
        }
        Some(ToolHookKind::ApplyCommands | ToolHookKind::SyncKclView) => {
            if response_succeeded(&response) {
                mutated_model = true;
            }
            if has_listeners {
                review_to_emit = live_sync_after_mutation(server, &response);
            }
        }
        Some(ToolHookKind::CommitPreview { branch }) => {
            if response_succeeded(&response) {
                mutated_model = true;
                cleared_preview_branch = branch;
            }
        }
        Some(ToolHookKind::DiscardPreview { branch }) => {
            if let ToolPayloadParse::Ok(payload) = parse_tool_payload_if_200(&response) {
                cleared_preview_branch = branch.or_else(|| {
                    payload
                        .get("branch")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });
            }
        }
        Some(ToolHookKind::BranchHistoryMutation) => {
            if response_succeeded(&response) {
                mutated_model = true;
            }
        }
        None => {}
    }
    active.flush_mcp_metrics();
    if mutated_model {
        crate::commands::cancel_workspace_exports(&active.workspace_root);
    }
    if !stop_handle.cancelled.load(Ordering::SeqCst) {
        if let Some(branch) = cleared_preview_branch {
            active
                .server
                .session_mut()
                .revoke_live_attach_approvals_for_branch(&branch);
            if active
                .pending_review
                .as_ref()
                .is_some_and(|review| review.branch == branch)
            {
                active.pending_review = None;
            }
        }
        if let Some(review) = &review_to_emit {
            if let Some(old) = active.pending_review.as_ref()
                && old.branch != review.branch
            {
                active
                    .server
                    .session_mut()
                    .revoke_live_attach_approvals_for_branch(&old.branch);
            }
            active.pending_review = Some(review.clone());
        }
        if update_status {
            publish_active_status(active, stop_handle, fast_path);
        }
    }
    let written = request
        .stream
        .write_all(response.as_bytes())
        .and_then(|()| request.stream.flush());
    if written.is_ok()
        && let Some(review) = review_to_emit
        && !stop_handle.cancelled.load(Ordering::SeqCst)
    {
        notify.emit(&review);
    }
    stale
}

fn tool_response_error_code(response: &str) -> Option<String> {
    let body: Value = serde_json::from_str(http_body(response)?).ok()?;
    let result = body.get("result")?;
    if result.get("isError")?.as_bool()? {
        let error: Value =
            serde_json::from_str(result.pointer("/content/0/text")?.as_str()?).ok()?;
        return Some(error.get("code")?.as_str()?.to_owned());
    }
    None
}

fn bind_review_response(response: &str, review: Option<&PendingReview>) -> Option<String> {
    let mut envelope: Value = serde_json::from_str(http_body(response)?).ok()?;
    let result = envelope.get_mut("result")?;
    let text = result.pointer_mut("/content/0/text")?;
    if let Some(review) = review {
        let mut payload: Value = serde_json::from_str(text.as_str()?).ok()?;
        payload["branch_revision"] = Value::from(review.branch_revision);
        payload["main_revision"] = Value::from(review.main_revision);
        *text = Value::from(payload.to_string());
    } else {
        *text = Value::from(
            serde_json::json!({
                "code": "E409_REVISION_CONFLICT",
                "message": "The branches changed during review. Request a fresh review.",
            })
            .to_string(),
        );
        result["isError"] = Value::Bool(true);
    }
    Some(http_ok_json(&envelope.to_string()))
}

// Only requests already authenticated by receive_attach_http reach this control method.
fn desktop_open_response(
    request: &Value,
    session: &cad_runtime::DocumentSession,
    notify: &PreviewNotify,
) -> Option<String> {
    if request["jsonrpc"] != "2.0" || request["method"] != "desktop/open_project" {
        return None;
    }
    let accepted = (|| {
        let app = lock_mutex(&notify.app).clone()?;
        let requested = Path::new(request["params"]["path"].as_str()?);
        let path = resolve_in_workspace(session.workspace_root(), requested).ok()?;
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("aicad"))
        {
            return None;
        }
        cad_container::detect_storage_kind(&path).ok()?;
        let already_open = same_project_path(&path, session.path());
        let main_app = app.clone();
        app.run_on_main_thread(move || {
            crate::focus_main_window(&main_app);
            if !already_open {
                crate::publish_native_open(&main_app, &path, "live_attach");
            }
        })
        .ok()
    })()
    .is_some();
    let response = serde_json::json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "accepted": accepted } });
    Some(http_ok_json(&response.to_string()))
}

fn relative_project_path(session: &cad_runtime::DocumentSession) -> Option<String> {
    Some(
        session
            .path()
            .strip_prefix(session.workspace_root())
            .ok()?
            .to_str()?
            .replace('\\', "/"),
    )
}

fn emit_branch_kcl(
    session: &cad_runtime::DocumentSession,
    branch: &str,
    revision: u64,
) -> Option<String> {
    let container = SqliteContainer::open(session.path()).ok()?;
    let (graph, seq) = container.load_branch_graph_with_seq(branch).ok()?;
    if u64::try_from(seq).ok()? != revision {
        return None;
    }
    let kcl = cad_kcl_bridge::emit_kcl(&graph).ok()?;
    (!kcl.trim().is_empty()).then_some(kcl)
}

fn live_sync_plan_summary(branch: &str, diff: &BranchDiff) -> String {
    format!(
        "外部 AI 实时同步预览 {branch}（+{} / ~{} 特征）",
        diff.added_nodes.len(),
        diff.changed_nodes.len()
    )
}

fn review_plan_summary(branch: &str, diff: &BranchDiff) -> String {
    format!(
        "外部 AI 请求审阅 {branch}（+{} / ~{} / -{} 特征）",
        diff.added_nodes.len(),
        diff.changed_nodes.len(),
        diff.removed_nodes.len()
    )
}

fn review_after_request(
    server: &McpServer,
    response: &str,
    revisions: PreviewRevisions,
) -> Option<PendingReview> {
    let ToolPayloadParse::Ok(payload) = parse_tool_payload_if_200(response) else {
        return None;
    };
    if payload.get("action").and_then(Value::as_str) != Some("request_review") {
        return None;
    }
    let branch = payload.get("branch")?.as_str()?.to_owned();
    let diff = serde_json::from_value::<BranchDiff>(payload.get("diff")?.clone()).ok()?;
    let session = server.session();
    let branch_revision = revisions.branch_revision?;
    let main_revision = revisions.main_revision?;
    let candidate_kcl = emit_branch_kcl(session, &branch, branch_revision);
    if branch_revisions(&session.list_branches().ok()?, &branch) != Some(revisions) {
        return None;
    }
    Some(PendingReview {
        project_path: relative_project_path(session)?,
        plan_summary: Some(review_plan_summary(&branch, &diff)),
        branch,
        revision: session.revision(),
        branch_revision,
        main_revision,
        diff,
        candidate_kcl,
        live_sync: Some(false),
    })
}

fn live_sync_after_mutation(server: &mut McpServer, response: &str) -> Option<PendingReview> {
    if !response.starts_with("HTTP/1.1 200") {
        return None;
    }
    let payload = match parse_tool_payload(response) {
        ToolPayloadParse::Ok(payload) => payload,
        ToolPayloadParse::Failed | ToolPayloadParse::Unparsed => return None,
    };
    let branch = payload
        .get("branch")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "main")?
        .to_owned();
    let project_path = relative_project_path(server.session())?;
    let revision = payload
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| server.session().revision());
    let revisions = branch_revisions(&server.session().list_branches().ok()?, &branch)?;
    let branch_revision = revisions.branch_revision?;
    let main_revision = revisions.main_revision?;
    if revision != branch_revision {
        return None;
    }
    let diff = server.session_mut().diff_branch(&branch).ok()?;
    let candidate_kcl = emit_branch_kcl(server.session(), &branch, branch_revision);
    if branch_revisions(&server.session().list_branches().ok()?, &branch) != Some(revisions) {
        return None;
    }
    let plan_summary = Some(live_sync_plan_summary(&branch, &diff));
    Some(PendingReview {
        project_path,
        branch,
        revision,
        branch_revision,
        main_revision,
        diff,
        candidate_kcl,
        plan_summary,
        live_sync: Some(true),
    })
}

enum ToolPayloadParse {
    Ok(Value),
    Failed,
    Unparsed,
}

fn parse_tool_payload(response: &str) -> ToolPayloadParse {
    let Some(body) = http_body(response)
        .map(str::trim)
        .filter(|body| !body.is_empty())
    else {
        return ToolPayloadParse::Unparsed;
    };
    let Ok(envelope) = serde_json::from_str::<Value>(body) else {
        return ToolPayloadParse::Unparsed;
    };
    if envelope.get("error").is_some() {
        return ToolPayloadParse::Failed;
    }
    let Some(result) = envelope.get("result") else {
        return ToolPayloadParse::Unparsed;
    };
    if result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return ToolPayloadParse::Failed;
    }
    let Some(text) = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
    else {
        return ToolPayloadParse::Unparsed;
    };
    match serde_json::from_str::<Value>(text) {
        Ok(payload) => ToolPayloadParse::Ok(payload),
        Err(_) => ToolPayloadParse::Unparsed,
    }
}

fn tool_call_of_request(value: &Value) -> Option<ToolHookKind> {
    if value.get("method").and_then(Value::as_str) != Some("tools/call") {
        return None;
    }
    let params = value.get("params")?;
    let name = params.get("name").and_then(Value::as_str)?;
    let arguments = params.get("arguments");
    match name {
        "cad_branch_control" => {
            let action = arguments?.get("action")?.as_str()?;
            let branch = arguments
                .and_then(|args| args.get("branch"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            match action {
                "request_review" => Some(ToolHookKind::RequestReview { branch }),
                "commit_preview" => Some(ToolHookKind::CommitPreview { branch }),
                "discard_preview" => Some(ToolHookKind::DiscardPreview { branch }),
                "undo" | "redo" => Some(ToolHookKind::BranchHistoryMutation),
                _ => None,
            }
        }
        "cad_apply_commands" => Some(ToolHookKind::ApplyCommands),
        "cad_sync_kcl_view" => {
            let action = arguments?.get("action")?.as_str()?;
            if action == "sync" {
                Some(ToolHookKind::SyncKclView)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn http_body_start(raw: &str) -> Option<usize> {
    raw.find("\r\n\r\n")
        .map(|index| index + 4)
        .into_iter()
        .chain(raw.find("\n\n").map(|index| index + 2))
        .min()
}

fn http_body(raw: &str) -> Option<&str> {
    http_body_start(raw).map(|start| &raw[start..])
}

impl PreviewNotify {
    fn has_listeners(&self) -> bool {
        lock_mutex(&self.app).is_some() || lock_mutex(&self.hook).is_some()
    }

    fn emit(&self, review: &PendingReview) {
        if let Some(hook) = lock_mutex(&self.hook).clone() {
            hook(review);
        }
        if let Some(app) = lock_mutex(&self.app).clone() {
            if let Err(err) = app.emit(LIVE_ATTACH_PREVIEW_READY_EVENT, review) {
                eprintln!("live-attach preview event was not delivered: {err}");
            }
        }
    }
}

/// Directory that holds `<sha256 prefix>.token` files.
pub(crate) fn resolve_token_dir(inputs: &TokenDirInputs) -> Result<PathBuf, String> {
    if let Some(dir) = nonempty(inputs.aicad_token_dir.as_deref()) {
        return Ok(PathBuf::from(dir));
    }
    platform_token_dir(inputs)
}

pub(crate) fn current_token_dir() -> Result<PathBuf, String> {
    resolve_token_dir(&TokenDirInputs {
        aicad_token_dir: std::env::var("AICAD_TOKEN_DIR").ok(),
        local_app_data: std::env::var("LOCALAPPDATA").ok(),
        user_profile: std::env::var("USERPROFILE").ok(),
        xdg_runtime_dir: std::env::var("XDG_RUNTIME_DIR").ok(),
        home: std::env::var("HOME").ok(),
    })
}

pub(crate) fn token_file_path(dir: &Path, auth_token_sha256: &str) -> Result<PathBuf, String> {
    let prefix: String = auth_token_sha256.chars().take(16).collect();
    if prefix.chars().count() != 16 || !prefix.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err("E_DISCOVERY: auth_token_sha256 prefix must be 16 hex characters".to_owned());
    }
    Ok(dir.join(format!("{prefix}.token")))
}

fn write_bearer_token(auth_token_sha256: &str, token_hex: &str) -> Result<PathBuf, String> {
    if token_hex.len() != 64 || !token_hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err("E_IO: bearer token must be 64 hex characters".into());
    }
    let dir = current_token_dir()?;
    create_token_dir(&dir)?;
    let path = token_file_path(&dir, auth_token_sha256)?;
    if let Err(err) = write_token_file(&path, token_hex) {
        let _ = fs::remove_file(&path);
        return Err(err);
    }
    Ok(path)
}

fn remove_token_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("E_IO: {err}")),
    }
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

#[cfg(windows)]
fn platform_token_dir(inputs: &TokenDirInputs) -> Result<PathBuf, String> {
    if let Some(local) = nonempty(inputs.local_app_data.as_deref()) {
        return Ok(PathBuf::from(local).join("aicad").join("tokens"));
    }
    if let Some(profile) = nonempty(inputs.user_profile.as_deref()) {
        return Ok(PathBuf::from(profile).join(".aicad").join("tokens"));
    }
    Err("E_IO: token directory is unset. Set AICAD_TOKEN_DIR or LOCALAPPDATA.".into())
}

#[cfg(not(windows))]
fn platform_token_dir(inputs: &TokenDirInputs) -> Result<PathBuf, String> {
    if let Some(runtime) = nonempty(inputs.xdg_runtime_dir.as_deref()) {
        return Ok(PathBuf::from(runtime).join("aicad").join("tokens"));
    }
    if let Some(home) = nonempty(inputs.home.as_deref()) {
        return Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("aicad")
            .join("tokens"));
    }
    Err("E_IO: token directory is unset. Set AICAD_TOKEN_DIR, XDG_RUNTIME_DIR, or HOME.".into())
}

/// Return `true` when `dir` falls under a shared/public Windows directory that
/// should never hold a per-user bearer token (e.g. `C:\Users\Public`,
/// `C:\ProgramData`, `C:\Users\Default`, `C:\Windows`, or caller-supplied roots).
pub fn is_shared_public_token_dir(dir: &Path, extra_shared_roots: &[&str]) -> bool {
    let normalized = normalize_windows_like_path(dir);
    let mut roots: Vec<String> = vec![
        r"c:\users\public".to_owned(),
        r"c:\users\default".to_owned(),
        r"c:\programdata".to_owned(),
        r"c:\windows".to_owned(),
    ];
    for key in ["PUBLIC", "PROGRAMDATA", "ALLUSERSPROFILE", "WINDIR", "SYSTEMROOT"] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                roots.push(normalize_windows_like_path(Path::new(trimmed)));
            }
        }
    }
    for root in extra_shared_roots {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            roots.push(normalize_windows_like_path(Path::new(trimmed)));
        }
    }
    roots.iter().any(|root| windows_path_within(&normalized, root))
}

pub(crate) fn normalize_windows_like_path(path: &Path) -> String {
    let stripped = crate::private_fs::strip_verbatim_prefix(path)
        .to_string_lossy()
        .into_owned();
    let unified = stripped.replace('/', "\\").to_ascii_lowercase();
    let (prefix, rest) = if let Some(after_unc) = unified.strip_prefix(r"\\") {
        let mut parts = after_unc.splitn(3, '\\');
        let host = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        let tail = parts.next().unwrap_or("");
        (format!(r"\\{host}\{share}"), tail)
    } else if unified.len() >= 2 && unified.as_bytes()[1] == b':' {
        (unified[..2].to_owned(), unified[2..].trim_start_matches('\\'))
    } else {
        (String::new(), unified.as_str())
    };
    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    if prefix.is_empty() {
        stack.join("\\")
    } else if stack.is_empty() {
        format!("{prefix}\\")
    } else {
        format!("{prefix}\\{}", stack.join("\\"))
    }
}

fn windows_path_within(candidate: &str, root: &str) -> bool {
    if candidate == root {
        return true;
    }
    let Some(rest) = candidate.strip_prefix(root) else {
        return false;
    };
    rest.starts_with('\\')
}

fn create_token_dir(dir: &Path) -> Result<(), String> {
    if is_shared_public_token_dir(dir, &[]) {
        return Err(format!(
            "E_IO: refusing to store bearer token in shared public directory `{}`",
            dir.display()
        ));
    }
    crate::private_fs::create_private_dir(dir, "token directory")
}

fn write_token_file(path: &Path, token_hex: &str) -> Result<(), String> {
    crate::private_fs::write_private_file(path, token_hex.as_bytes(), "token file")?;
    if !crate::private_fs::path_is_private(path) {
        let _ = fs::remove_file(path);
        return Err(format!(
            "E_IO: failed to restrict bearer token file `{}` to the current user",
            path.display()
        ));
    }
    Ok(())
}

fn pending_previews(session: &cad_runtime::DocumentSession) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for branch in session.list_branches().map_err(error_text)? {
        let preview_name =
            branch.branch_name.starts_with("agent/") || branch.branch_name.starts_with("preview/");
        if branch.branch_name != "main"
            && branch.status == BranchStatus::Active
            && (branch.purpose == BranchPurpose::AiCandidate || preview_name)
        {
            names.push(branch.branch_name);
        }
    }
    names.sort();
    Ok(names)
}

fn bounded_ids(ids: Vec<String>, label: &str) -> Result<Vec<String>, String> {
    if ids.len() > MAX_SELECTION_ITEMS {
        return Err(format!(
            "E400_INVALID_ARGUMENT: {label} exceeds {MAX_SELECTION_ITEMS} entries"
        ));
    }
    if ids
        .iter()
        .any(|id| id.len() > MAX_SELECTION_CHARS || id.chars().any(char::is_control))
    {
        return Err(format!(
            "E400_INVALID_ARGUMENT: {label} entries must be short text without control characters"
        ));
    }
    Ok(ids)
}

fn loopback_origins(port: u16) -> Vec<String> {
    vec![
        "http://127.0.0.1".to_owned(),
        format!("http://127.0.0.1:{port}"),
        "http://localhost".to_owned(),
        format!("http://localhost:{port}"),
    ]
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn error_text(err: cad_runtime::RuntimeError) -> String {
    let code = err.code();
    let text = err.to_string();
    if text.contains(code) {
        text
    } else {
        format!("{code}: {text}")
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssueLiveAttachApprovalRequest {
    #[serde(default)]
    pub project_path: Option<String>,
    pub operation: LiveAttachOperation,
    pub branch: String,
    pub revision: u64,
    #[serde(default)]
    pub main_revision: Option<u64>,
}

fn same_selected_document(selected: Option<&str>, candidate: &str) -> bool {
    let Some(selected) = selected else {
        return false;
    };
    if selected == candidate {
        return true;
    }
    #[cfg(windows)]
    {
        normalize_windows_like_path(Path::new(selected))
            == normalize_windows_like_path(Path::new(candidate))
    }
    #[cfg(not(windows))]
    {
        selected.replace('\\', "/") == candidate.replace('\\', "/")
    }
}

#[tauri::command]
pub async fn live_attach_start(
    workspace_root: Option<String>,
    project_path: String,
    workspace: State<'_, crate::DesktopWorkspace>,
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachStarted, String> {
    let workspace = workspace.inner().clone();
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = workspace.authorized_root(workspace_root.as_deref())?;
        let start_epoch = {
            let state = lock_mutex(&host.inner.selected_document);
            if !same_selected_document(state.document.as_deref(), &project_path) {
                return Err("请先打开或保存要连接的 .aicad 工程。".into());
            }
            state.epoch
        };
        let path = crate::project_commands::resolve_project_path(root, &project_path)?;
        let (started, generation) = host.start_inner(root, &path, false)?;
        let invalidated = {
            let state = lock_mutex(&host.inner.selected_document);
            state.epoch != start_epoch
                || !same_selected_document(state.document.as_deref(), &project_path)
        };
        if invalidated {
            let _ = host.inner.stop(Some(generation));
            return Err("文档已切换或关闭，已取消启动实时连接。".into());
        }
        Ok(started)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn live_attach_stop(
    project_path: Option<String>,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let should_stop = {
            let mut state = lock_mutex(&host.inner.selected_document);
            let matches = project_path
                .as_deref()
                .is_none_or(|path| same_selected_document(state.document.as_deref(), path));
            if matches {
                state.epoch = state.epoch.wrapping_add(1);
            }
            matches
        };
        if should_stop {
            host.stop()?;
        }
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn live_attach_close_document(
    project_path: String,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let should_stop = {
            let mut state = lock_mutex(&host.inner.selected_document);
            if same_selected_document(state.document.as_deref(), &project_path) {
                state.document = None;
                state.epoch = state.epoch.wrapping_add(1);
                true
            } else {
                false
            }
        };
        if should_stop {
            host.stop()?;
        }
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn live_attach_active_project(
    host: State<'_, LiveAttachState>,
) -> Result<Option<String>, String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = host
            .inner
            .mailbox
            .fast_path
            .read()
            .unwrap_or_else(|err| err.into_inner());
        state.status.as_ref()?;
        lock_mutex(&host.inner.selected_document).document.clone()
    })
    .await
    .map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn live_attach_update_selection(
    selected_topo_refs: Vec<String>,
    selected_node_ids: Vec<String>,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        host.update_selection(selected_topo_refs, selected_node_ids)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn live_attach_get_status(
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachStatus, String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.status())
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn live_attach_issue_approval(
    request: IssueLiveAttachApprovalRequest,
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachApprovalGrant, String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let project_path = request.project_path.clone();
        host.issue_approval_for_project(
            project_path,
            LiveAttachApprovalRequest {
                operation: request.operation,
                branch: request.branch,
                revision: request.revision,
                main_revision: request.main_revision,
            },
        )
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn live_attach_revoke_branch_approvals(
    branch: String,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.revoke_approvals_for_branch(&branch))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn live_attach_clear_approvals(host: State<'_, LiveAttachState>) -> Result<(), String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.clear_approvals())
        .await
        .map_err(|err| err.to_string())?
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreviewBranchActionOutcome {
    pub active_branch: String,
    pub diff: Option<serde_json::Value>,
    pub revision: u64,
    pub revisions: PreviewRevisions,
}

#[derive(Debug, PartialEq)]
pub enum LiveAttachDispatchResult {
    Handled(Result<PreviewBranchActionOutcome, String>),
    NotAttached,
    BusyOrTimedOut(String),
}

fn same_project_path(left: &Path, right: &Path) -> bool {
    let left_stripped = crate::private_fs::strip_verbatim_prefix(left);
    let right_stripped = crate::private_fs::strip_verbatim_prefix(right);
    if left_stripped == right_stripped {
        return true;
    }
    if let (Ok(a), Ok(b)) = (
        fs::canonicalize(&left_stripped),
        fs::canonicalize(&right_stripped),
    ) {
        let a_stripped = crate::private_fs::strip_verbatim_prefix(&a);
        let b_stripped = crate::private_fs::strip_verbatim_prefix(&b);
        if a_stripped == b_stripped {
            return true;
        }
        #[cfg(windows)]
        if normalize_windows_like_path(&a_stripped) == normalize_windows_like_path(&b_stripped) {
            return true;
        }
    }
    #[cfg(windows)]
    {
        normalize_windows_like_path(&left_stripped) == normalize_windows_like_path(&right_stripped)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PreviewRevisions {
    pub branch_revision: Option<u64>,
    pub main_revision: Option<u64>,
}

impl PreviewRevisions {
    fn new(branch_revision: u64, main_revision: u64) -> Self {
        Self {
            branch_revision: Some(branch_revision),
            main_revision: Some(main_revision),
        }
    }

    pub(crate) fn with_fallback(self, fallback: Self) -> Self {
        Self {
            branch_revision: self.branch_revision.or(fallback.branch_revision),
            main_revision: self.main_revision.or(fallback.main_revision),
        }
    }
}

fn seq_revision(seq: i64) -> u64 {
    u64::try_from(seq).unwrap_or(0)
}

fn branch_revisions(
    branches: &[cad_container::BranchInfo],
    branch: &str,
) -> Option<PreviewRevisions> {
    let revision = |name| {
        branches
            .iter()
            .find(|info| info.branch_name == name)
            .and_then(|info| u64::try_from(info.head_seq).ok())
    };
    Some(PreviewRevisions::new(revision(branch)?, revision("main")?))
}

fn session_preview_branch_action(
    session: &mut cad_runtime::DocumentSession,
    action: &str,
    branch_name: &str,
    expected: PreviewRevisions,
    cancel_check: &dyn Fn() -> bool,
) -> Result<PreviewBranchActionOutcome, String> {
    if action != "diff" && branch_name == "main" {
        return Err("E403_PROTECTED_BRANCH: cannot modify the protected main branch".into());
    }
    let mut container = SqliteContainer::open(session.path()).map_err(|err| err.to_string())?;
    let branches = container.list_branches().map_err(|err| err.to_string())?;
    let revisions = branch_revisions(&branches, branch_name)
        .ok_or_else(|| format!("Unknown preview branch: {branch_name}"))?;
    if action == "diff" {
        let diff = session
            .diff_branch(branch_name)
            .map_err(|err| err.to_string())?;
        if branch_revisions(
            &container.list_branches().map_err(|err| err.to_string())?,
            branch_name,
        ) != Some(revisions)
        {
            return Err("E409_REVISION_CONFLICT: branches changed during preview diff".into());
        }
        return Ok(PreviewBranchActionOutcome {
            active_branch: session.active_branch().to_owned(),
            diff: Some(serde_json::to_value(&diff).map_err(|err| err.to_string())?),
            revision: session.revision(),
            revisions,
        });
    }
    if expected.with_fallback(revisions) != revisions {
        return Err(format!(
            "E409_REVISION_CONFLICT: stale preview review (expected {expected:?}, actual {revisions:?})"
        ));
    }
    let preview = branches
        .iter()
        .find(|branch| branch.branch_name == branch_name)
        .expect("preview revision was found");
    let main_seq = branches
        .iter()
        .find(|branch| branch.branch_name == "main")
        .expect("main revision was found")
        .head_seq;
    let committing = action == "commit_preview";
    if committing && main_seq != preview.base_seq.unwrap_or(0) {
        return Err(format!(
            "E409_PREVIEW_DIVERGED: main revision {main_seq} moved past preview base {}",
            preview.base_seq.unwrap_or(0)
        ));
    }
    let patch_id = format!("preview-merge-{}", branch_name.replace('/', "-"));
    let (patch, actor) = if committing {
        let (main, seen_main) = container
            .load_branch_graph_with_seq("main")
            .map_err(|err| err.to_string())?;
        let (candidate, seen_branch) = container
            .load_branch_graph_with_seq(branch_name)
            .map_err(|err| err.to_string())?;
        if seen_main != main_seq || seen_branch != preview.head_seq {
            return Err("E409_REVISION_CONFLICT: branches changed before preview commit".into());
        }
        // Evaluate with the same runtime kernel before publishing the candidate.
        session
            .diff_branch(branch_name)
            .map_err(|err| err.to_string())?;
        let mut patch = cad_kcl_bridge::diff_graphs(&main, &candidate, &patch_id);
        patch.description = format!("commit preview {branch_name}");
        let actor = container
            .oplog_entries(Some(branch_name))
            .map_err(|err| err.to_string())?
            .last()
            .map(|entry| entry.actor)
            .unwrap_or(OplogActor::HumanGui);
        (patch, actor)
    } else if action == "discard_preview" {
        // A promotion with an empty patch checks both heads without editing main.
        (
            cad_ir::GraphPatch {
                patch_id,
                description: format!("discard preview {branch_name}"),
                ops: Vec::new(),
            },
            OplogActor::HumanGui,
        )
    } else {
        return Err(format!("Unsupported preview branch action {action}"));
    };
    let entry = container
        .promote_branch_patch_with_options(
            branch_name,
            "main",
            &patch,
            actor,
            main_seq,
            preview.head_seq,
            PromotionOptions {
                checkout_main: committing,
                cancel_check: Some(cancel_check),
            },
        )
        .map_err(|err| match err {
            cad_container::ContainerError::BranchRevisionConflict { .. } => {
                format!("E409_REVISION_CONFLICT: {err}")
            }
            cad_container::ContainerError::Cancelled => {
                "E_CANCELLED: preview action cancelled before commit".into()
            }
            _ => err.to_string(),
        })?;
    let (active_branch, revision) = if committing {
        (
            "main".to_owned(),
            seq_revision(entry.map_or(main_seq, |entry| entry.seq)),
        )
    } else {
        let branch = container
            .active_branch()
            .map_err(|err| committed_refresh_error(&err.to_string()))?;
        let head = container
            .branch_undo_history(&branch)
            .map_err(|err| committed_refresh_error(&err.to_string()))?;
        (branch, seq_revision(head.head_seq))
    };
    Ok(PreviewBranchActionOutcome {
        active_branch,
        diff: None,
        revision,
        revisions: PreviewRevisions::default(),
    })
}

fn run_live_preview_branch_action(
    active: &mut ActiveAttach,
    stop: &ActiveStopHandle,
    workspace: Option<&crate::DesktopWorkspace>,
    action: &str,
    branch_name: &str,
    expected: PreviewRevisions,
    commit: &PreviewCommit,
) -> Result<PreviewBranchActionOutcome, String> {
    let fallback = active
        .pending_review
        .as_ref()
        .filter(|review| review.branch == branch_name)
        .map(|review| PreviewRevisions::new(review.branch_revision, review.main_revision))
        .unwrap_or_default();
    let result = session_preview_branch_action(
        active.server.session_mut(),
        action,
        branch_name,
        expected.with_fallback(fallback),
        &|| !commit.admit(stop),
    )?;
    if action == "diff" {
        return Ok(result);
    }
    if action == "commit_preview" {
        crate::commands::cancel_workspace_exports(&active.workspace_root);
    }
    active
        .server
        .session_mut()
        .revoke_live_attach_approvals_for_branch(branch_name);
    if active
        .pending_review
        .as_ref()
        .is_some_and(|review| review.branch == branch_name)
    {
        active.pending_review = None;
    }
    if !stop.cancelled.load(Ordering::SeqCst)
        && (action == "commit_preview"
            || active.server.session().active_branch() != result.active_branch
            || active.server.session().revision() != result.revision)
    {
        reload_attached_session(active, Some(stop), workspace)
            .map_err(|err| committed_refresh_error(&err))?;
        let refreshed = active.server.session();
        if refreshed.active_branch() != result.active_branch
            || refreshed.revision() != result.revision
        {
            return Err(committed_refresh_error(
                "project changed again before refresh completed",
            ));
        }
    }
    Ok(result)
}

fn committed_refresh_error(err: &str) -> String {
    let err = cad_observe::sanitize_message(err);
    format!("E500_PERSIST_MISMATCH: SQLite write committed, but Live Attach refresh failed: {err}")
}

pub(crate) fn preview_branch_action(
    path: &Path,
    workspace_root: &Path,
    action: &str,
    branch_name: &str,
    expected: PreviewRevisions,
    workspace: Option<&crate::DesktopWorkspace>,
) -> Result<PreviewBranchActionOutcome, String> {
    let mut session = if let Some(workspace) = workspace {
        DocumentRuntime::headless(workspace_root).and_then(|runtime| {
            runtime
                .with_kernel(Arc::clone(&workspace.kernel))
                .open_session_with_shared_cache(path, Arc::clone(&workspace.merkle_cache))
        })
    } else {
        cad_runtime::DocumentSession::open(path, workspace_root)
    }
    .map_err(|err| format!("cannot open runtime session: {err}"))?;
    session_preview_branch_action(&mut session, action, branch_name, expected, &|| false)
}

#[tauri::command]
pub async fn live_attach_apply_ui_commands(
    expected_revision: u64,
    commands_json: String,
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachUiResult, String> {
    let host = host.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        host.apply_ui_commands(expected_revision, &commands_json)
    })
    .await
    .map_err(|err| err.to_string())?
}

// Drop the runtime's SQLite connection before removing its scratch directory.
struct VerificationScratch(PathBuf);

impl VerificationScratch {
    fn create(root: &Path) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(".aicad-verify-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err("Could not create a verification scratch directory".into()),
            }
        }
    }
}

impl Drop for VerificationScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn verify_kcl_source(
    root: &Path,
    source: &str,
    workspace: &crate::DesktopWorkspace,
) -> Result<Value, String> {
    let sanitize = |err: cad_runtime::RuntimeError| cad_observe::sanitize_message(&err.to_string());
    let runtime = DocumentRuntime::headless(root)
        .map_err(sanitize)?
        .with_kernel(Arc::clone(&workspace.kernel));
    let scratch = VerificationScratch::create(root)?;
    let mut session = runtime
        .create_session_with_shared_cache(
            scratch.0.join("session.aicad"),
            "Verification",
            Arc::clone(&workspace.merkle_cache),
        )
        .map_err(sanitize)?;
    session
        .sync_kcl_view(Some(0), Actor::KclView, source)
        .map_err(sanitize)?;
    let report = session.verify(cad_runtime::VerificationProfile::Release);
    Ok(serde_json::json!({ "report": report, "graph": session.graph() }))
}
