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
//! host thread while UI commands and accepted sockets are sent over a channel.
//! [`LiveAttachHost`] shares the bearer token.

use std::collections::VecDeque;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cad_kernel_occt::GeometryKernel;
use cad_mcp::{HttpSecurityConfig, McpServer, bind_streamable_http};
use cad_runtime::{
    Actor, BranchDiff, BranchPurpose, BranchStatus, BranchTarget, CameraPose, CancelToken,
    DISCOVERY_PROTOCOL_VERSION, DocumentRuntime, LiveAttachApprovalGrant,
    LiveAttachApprovalRequest, LiveAttachOperation, SemanticCommand, cleanup_runtime_discovery,
    encode_solid_3mf as runtime_encode_solid_3mf, publish_runtime_discovery,
    read_runtime_discovery, resolve_in_workspace,
};
// Runtime-owned CADPACK queries enter through the desktop runtime host seam.
pub(crate) use cad_runtime::inspect_cadpack_roi_digest;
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
const STOP_WAIT_TIMEOUT: Duration = Duration::from_millis(200);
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
    cleaned: AtomicBool,
}

impl ActiveStopHandle {
    fn cleanup_files(&self) -> Result<(), String> {
        if self.cleaned.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let discovery_result = cleanup_runtime_discovery(&self.workspace_root).map_err(error_text);
        let token_result = remove_token_file(&self.token_file);
        match (discovery_result, token_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(err), Ok(())) | (Ok(()), Err(err)) => Err(err),
            (Err(discovery), Err(token)) => Err(format!("{discovery}; {token}")),
        }
    }
}

struct MailboxState {
    control_queue: VecDeque<ControlJob>,
    http_queue: VecDeque<(u64, TcpStream)>,
    active_generation: Option<u64>,
    exit: bool,
}

struct WorkerMailbox {
    state: Mutex<MailboxState>,
    condvar: Condvar,
}

#[derive(Default)]
struct SelectedDocumentState {
    document: Option<String>,
    epoch: u64,
}

pub type McpMetricsSink = Arc<dyn Fn(cad_mcp::McpToolCountsSnapshot) + Send + Sync>;

/// Desktop owner of the host thread and [`LiveAttachHost`].
pub struct LiveAttachState {
    pub host: Arc<Mutex<LiveAttachHost>>,
    mailbox: Arc<WorkerMailbox>,
    active_handle: Arc<Mutex<Option<Arc<ActiveStopHandle>>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    notify: Arc<PreviewNotify>,
    selected_document: Mutex<SelectedDocumentState>,
    mcp_metrics_sink: Arc<Mutex<Option<McpMetricsSink>>>,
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
    addr: SocketAddr,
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
        reply: Sender<Result<LiveAttachStarted, String>>,
    },
    UpdateSelection {
        selected_topo_refs: Vec<String>,
        selected_node_ids: Vec<String>,
        reply: Sender<Result<(), String>>,
    },
    Status {
        reply: Sender<Result<LiveAttachStatus, String>>,
    },
    Apply {
        expected_revision: u64,
        commands_json: String,
        reply: Sender<Result<LiveAttachUiResult, String>>,
    },
    PreviewBranchAction {
        project_path: PathBuf,
        action: String,
        branch_name: String,
        reply: Sender<Option<Result<PreviewBranchActionOutcome, String>>>,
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
        disk_path: PathBuf,
        reply: Sender<Result<bool, String>>,
    },
}

enum NextWork {
    Exit,
    TeardownCancelled,
    Control(ControlJob),
    Http(u64, TcpStream),
}

impl LiveAttachState {
    pub fn new() -> Self {
        Self::spawn(None, None)
    }

    pub(crate) fn with_workspace(workspace: crate::DesktopWorkspace) -> Self {
        Self::spawn(Some(workspace), None)
    }

    pub fn with_kernel(kernel: Arc<dyn GeometryKernel + Send + Sync>) -> Self {
        Self::spawn(None, Some(kernel))
    }

    pub fn with_mcp_metrics_sink(self, sink: McpMetricsSink) -> Self {
        *lock_mutex(&self.mcp_metrics_sink) = Some(sink);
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
            host,
            mailbox,
            active_handle,
            worker: Mutex::new(Some(worker)),
            notify,
            selected_document: Mutex::new(SelectedDocumentState::default()),
            mcp_metrics_sink,
        }
    }

    pub(crate) fn select_document(&self, project_path: String) -> Result<(), String> {
        if let Some(handle) = lock_mutex(&self.active_handle).as_ref() {
            crate::commands::cancel_workspace_exports(&handle.workspace_root);
        }
        let needs_stop = {
            let mut state = lock_mutex(&self.selected_document);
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
        if let Some(handle) = lock_mutex(&self.active_handle).as_ref() {
            crate::commands::cancel_workspace_exports(&handle.workspace_root);
        }
        let stop_and_bump = || -> Result<(), String> {
            {
                let mut state = lock_mutex(&self.selected_document);
                state.epoch = state.epoch.wrapping_add(1);
            }
            self.stop()
        };
        let (project_path, result) = replace(&stop_and_bump)?;
        let mut state = lock_mutex(&self.selected_document);
        state.document = Some(project_path);
        state.epoch = state.epoch.wrapping_add(1);
        Ok(result)
    }

    pub fn sync_document_after_write(
        &self,
        disk_path: &Path,
        project_label: &str,
    ) -> Result<(), String> {
        let start_epoch = lock_mutex(&self.selected_document).epoch;
        let active_same = lock_mutex(&self.active_handle)
            .as_ref()
            .map(|handle| same_project_path(&handle.project_path, disk_path));
        match active_same {
            None => {
                let mut state = lock_mutex(&self.selected_document);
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
                    let mut state = lock_mutex(&self.selected_document);
                    if state.epoch != start_epoch {
                        return Ok(());
                    }
                    state.epoch = state.epoch.wrapping_add(1);
                    state.epoch
                };
                self.stop()?;
                let mut state = lock_mutex(&self.selected_document);
                if state.epoch == my_epoch {
                    state.document = Some(project_label.to_owned());
                    state.epoch = state.epoch.wrapping_add(1);
                }
                return Ok(());
            }
            Some(true) => {}
        }
        let refreshed = self.roundtrip(|reply| ControlJob::SyncSavedDocument {
            disk_path: disk_path.to_path_buf(),
            reply,
        })?;
        let epoch_unchanged = {
            let mut state = lock_mutex(&self.selected_document);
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
        if self.is_running() {
            self.stop()?;
        }
        let mut state = lock_mutex(&self.selected_document);
        if state.epoch == start_epoch {
            let changed = !same_selected_document(state.document.as_deref(), project_label);
            state.document = Some(project_label.to_owned());
            if changed {
                state.epoch = state.epoch.wrapping_add(1);
            }
        }
        Ok(())
    }

    pub fn refresh_if_attached(&self, disk_path: &Path) -> Result<(), String> {
        let active_same = lock_mutex(&self.active_handle)
            .as_ref()
            .is_some_and(|handle| same_project_path(&handle.project_path, disk_path));
        if !active_same {
            return Ok(());
        }
        let _ = self.roundtrip(|reply| ControlJob::SyncSavedDocument {
            disk_path: disk_path.to_path_buf(),
            reply,
        })?;
        Ok(())
    }

    /// Deliver `live-attach://preview-ready` to the Studio UI webview.
    pub fn attach_app(&self, app: AppHandle) {
        *lock_mutex(&self.notify.app) = Some(app);
    }

    /// Test hook for the same payload the Tauri event carries.
    ///
    /// The hook runs on the host thread. It must not call back into this state.
    pub fn set_preview_ready_hook(&self, hook: impl Fn(&PendingReview) + Send + Sync + 'static) {
        *lock_mutex(&self.notify.hook) = Some(Arc::new(hook));
    }

    /// Open or create `project_path` inside `workspace_root` and publish the host.
    pub fn start(
        &self,
        workspace_root: &Path,
        project_path: &Path,
    ) -> Result<LiveAttachStarted, String> {
        self.start_inner(workspace_root, project_path, true)
    }

    fn start_inner(
        &self,
        workspace_root: &Path,
        project_path: &Path,
        allow_create: bool,
    ) -> Result<LiveAttachStarted, String> {
        if let Ok(resolved) = resolve_in_workspace(workspace_root, project_path) {
            let needs_stop = lock_mutex(&self.active_handle)
                .as_ref()
                .is_some_and(|handle| !same_project_path(&handle.project_path, &resolved));
            if needs_stop {
                self.stop()?;
            }
        }
        self.roundtrip(|reply| ControlJob::Start {
            workspace_root: workspace_root.to_path_buf(),
            project_path: project_path.to_path_buf(),
            allow_create,
            reply,
        })
    }

    /// Stop the listener and delete `.aicad-runtime.json` without blocking on slow evaluations.
    pub fn stop(&self) -> Result<(), String> {
        let Some(handle) = lock_mutex(&self.active_handle).take() else {
            return Ok(());
        };
        handle.cancelled.store(true, Ordering::SeqCst);
        lock_mutex(&handle.session_cancel).cancel();
        lock_mutex(&self.host).token = None;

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
        lock_mutex(&self.selected_document).document.clone()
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
    ) -> Option<Result<PreviewBranchActionOutcome, String>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        {
            let mut state = lock_mutex(&self.mailbox.state);
            if state.exit {
                return None;
            }
            state
                .control_queue
                .push_back(ControlJob::PreviewBranchAction {
                    project_path: path.to_path_buf(),
                    action: action.to_owned(),
                    branch_name: branch_name.to_owned(),
                    reply: reply_tx,
                });
            self.mailbox.condvar.notify_all();
        }
        reply_rx
            .recv_timeout(CONTROL_WAIT_TIMEOUT)
            .ok()
            .flatten()
    }

    pub fn update_selection(
        &self,
        selected_topo_refs: Vec<String>,
        selected_node_ids: Vec<String>,
    ) -> Result<(), String> {
        let selected_topo_refs = bounded_ids(selected_topo_refs, "selected_topo_refs")?;
        let selected_node_ids = bounded_ids(selected_node_ids, "selected_node_ids")?;
        self.roundtrip(|reply| ControlJob::UpdateSelection {
            selected_topo_refs,
            selected_node_ids,
            reply,
        })
    }

    pub fn status(&self) -> Result<LiveAttachStatus, String> {
        self.roundtrip(|reply| ControlJob::Status { reply })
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
        self.roundtrip(|reply| ControlJob::Apply {
            expected_revision,
            commands_json: commands_json.to_owned(),
            reply,
        })
    }

    fn roundtrip<T>(
        &self,
        job: impl FnOnce(Sender<Result<T, String>>) -> ControlJob,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        {
            let mut state = lock_mutex(&self.mailbox.state);
            if state.exit {
                return Err("live attach worker has stopped".to_owned());
            }
            state.control_queue.push_back(job(reply_tx));
            self.mailbox.condvar.notify_all();
        }
        reply_rx
            .recv_timeout(CONTROL_WAIT_TIMEOUT)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => "live attach worker timed out".to_owned(),
                mpsc::RecvTimeoutError::Disconnected => "live attach worker has stopped".to_owned(),
            })?
    }
}

impl Default for LiveAttachState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LiveAttachState {
    fn drop(&mut self) {
        let _ = self.stop();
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

fn drain_http_queue_for_gen(mailbox: &WorkerMailbox, target_gen: Option<u64>) -> Vec<TcpStream> {
    let mut state = lock_mutex(&mailbox.state);
    let mut drained = Vec::new();
    let mut remaining = VecDeque::with_capacity(state.http_queue.len());
    while let Some((generation, stream)) = state.http_queue.pop_front() {
        if target_gen.is_none_or(|g| g == generation) {
            drained.push(stream);
        } else {
            remaining.push_back((generation, stream));
        }
    }
    state.http_queue = remaining;
    drained
}

fn write_503_and_close(stream: &mut TcpStream, response: &[u8]) {
    let _ = stream.set_write_timeout(Some(Duration::from_millis(25)));
    let _ = stream.write_all(response);
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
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
                if let Some((generation, stream)) = state.http_queue.pop_front() {
                    let current_gen = active_stop.as_ref().map(|h| h.generation);
                    if Some(generation) == current_gen {
                        break NextWork::Http(generation, stream);
                    } else {
                        drop(state);
                        let mut s = stream;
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

        let before = active.as_ref().map(session_cache_version);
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
                    reply,
                } => {
                    let result = if active.is_some() {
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
                            next_generation,
                            &mailbox,
                            desktop_workspace,
                            custom_kernel.as_ref(),
                            &mcp_metrics_sink,
                        ) {
                            Ok((started, session, stop_handle)) => {
                                lock_mutex(&host).token =
                                    Some(session.security.bearer_token.clone());
                                *lock_mutex(&active_handle) = Some(Arc::clone(&stop_handle));
                                {
                                    let mut state = lock_mutex(&mailbox.state);
                                    state.active_generation = Some(stop_handle.generation);
                                    mailbox.condvar.notify_all();
                                }
                                active = Some(session);
                                active_stop = Some(stop_handle);
                                Ok(started)
                            }
                            Err(err) => Err(err),
                        }
                    };
                    let _ = reply.send(result);
                }
                ControlJob::UpdateSelection {
                    selected_topo_refs,
                    selected_node_ids,
                    reply,
                } => {
                    let result =
                        update_selection(&mut active, selected_topo_refs, selected_node_ids);
                    let _ = reply.send(result);
                }
                ControlJob::Status { reply } => {
                    let _ = reply.send(read_status(&active));
                }
                ControlJob::Apply {
                    expected_revision,
                    commands_json,
                    reply,
                } => {
                    let result = apply_ui(&mut active, expected_revision, &commands_json);
                    let _ = reply.send(result);
                }
                ControlJob::PreviewBranchAction {
                    project_path,
                    action,
                    branch_name,
                    reply,
                } => {
                    let result = run_live_preview_branch_action(
                        &mut active,
                        &project_path,
                        &action,
                        &branch_name,
                    );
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
                ControlJob::SyncSavedDocument { disk_path, reply } => {
                    let result = sync_saved_document(
                        &mut active,
                        &mut active_stop,
                        &active_handle,
                        &host,
                        &mailbox,
                        workspace.as_ref(),
                        &disk_path,
                    );
                    let _ = reply.send(result);
                }
            },
            NextWork::Http(generation, mut stream) => {
                if active_stop
                    .as_ref()
                    .is_some_and(|h| {
                        h.generation == generation && !h.cancelled.load(Ordering::SeqCst)
                    })
                    && let (Some(attach), Some(stop_handle)) =
                        (active.as_mut(), active_stop.as_ref())
                    && stream.local_addr().ok() == Some(attach.addr)
                {
                    let _ = serve_attach_http(attach, stream, &notify, stop_handle);
                } else {
                    write_503_and_close(&mut stream, HTTP_503_STOPPING);
                }
            }
        }

        if let (Some(workspace), Some(attach), Some(stop_handle)) =
            (&workspace, &active, &active_stop)
            && !stop_handle.cancelled.load(Ordering::SeqCst)
            && same_project_path(&workspace.root, &attach.workspace_root)
            && before.as_ref() != Some(&session_cache_version(attach))
        {
            publish_session_cache(workspace, attach.server.session());
        }
    }
}

fn issue_attach_approval(
    active: &mut Option<ActiveAttach>,
    project_path: Option<&str>,
    request: LiveAttachApprovalRequest,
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
    attach
        .server
        .session_mut()
        .issue_live_attach_approval(request)
        .map_err(error_text)
}

fn sync_saved_document(
    active: &mut Option<ActiveAttach>,
    active_stop: &mut Option<Arc<ActiveStopHandle>>,
    active_handle: &Mutex<Option<Arc<ActiveStopHandle>>>,
    host: &Mutex<LiveAttachHost>,
    mailbox: &WorkerMailbox,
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
        teardown_active_attach(active, active_stop, active_handle, host, mailbox)?;
        return Ok(false);
    }
    let old_rev = attach.server.session().revision();
    let old_branch = attach.server.session().active_branch().to_owned();
    let old_viewport = attach.server.session().viewport().clone();
    let desktop_ws = workspace.filter(|ws| same_project_path(&ws.root, &attach.workspace_root));
    let kernel = desktop_ws
        .map(|ws| Arc::clone(&ws.kernel))
        .unwrap_or_else(|| Arc::clone(attach.server.session().kernel()));
    let cache = desktop_ws
        .map(|ws| lock_mutex(&ws.merkle_cache).clone())
        .unwrap_or_else(|| attach.server.session().merkle_cache().clone());
    attach.server.session_mut().clear_live_attach_approvals();
    let runtime = DocumentRuntime::live_attached(&attach.workspace_root)
        .map_err(error_text)?
        .with_kernel(kernel);
    let mut new_session = runtime
        .open_session_with_cache(disk_path, cache)
        .map_err(error_text)?;
    new_session.set_viewport(old_viewport);
    if let Some(handle) = active_stop.as_ref() {
        let new_cancel = new_session.cancel_token();
        if handle.cancelled.load(Ordering::SeqCst) {
            new_cancel.cancel();
        }
        *lock_mutex(&handle.session_cancel) = new_cancel;
    }
    if new_session.revision() != old_rev || new_session.active_branch() != old_branch {
        attach.pending_review = None;
    }
    attach.flush_mcp_metrics();
    attach.server = McpServer::from_session(new_session);
    if let Some(ws) = desktop_ws {
        publish_session_cache(ws, attach.server.session());
    }
    Ok(true)
}

fn session_cache_version(active: &ActiveAttach) -> (u64, String) {
    let session = active.server.session();
    (session.revision(), session.active_branch().to_owned())
}

// Return newly evaluated geometry to the UI without replacing entries from its
// concurrent compiles. Runtime sessions and UI evaluators share the solid Arcs.
fn publish_session_cache(
    workspace: &crate::DesktopWorkspace,
    session: &cad_runtime::DocumentSession,
) {
    let mut graph = session.graph().clone();
    if !graph.external_refs.is_empty()
        || graph
            .nodes
            .values()
            .any(|node| node.kind == cad_ir::NodeKind::ImportAsset)
        || graph.evaluate_formulas().is_err()
    {
        return;
    }
    let Ok(hashes) = cad_ir::compute_node_merkle_hashes(&graph) else {
        return;
    };
    let kernel = session.kernel_fingerprint();
    let cache = lock_mutex(&workspace.merkle_cache);
    for (node, hash) in hashes {
        if !cache.contains(&hash, &kernel)
            && session.merkle_cache().contains(&hash, &kernel)
            && let Some((solid, topo)) = session.merkle_cache().get_arc(
                &hash,
                &kernel,
                &node,
                graph.nodes[&node.0].kind == cad_ir::NodeKind::TagFaces,
            )
        {
            cache.insert_arc(hash, &kernel, &node, solid, topo);
        }
    }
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
    generation: u64,
    mailbox: &Arc<WorkerMailbox>,
    desktop_workspace: Option<&crate::DesktopWorkspace>,
    custom_kernel: Option<&Arc<dyn GeometryKernel + Send + Sync>>,
    mcp_metrics_sink: &Arc<Mutex<Option<McpMetricsSink>>>,
) -> Result<(LiveAttachStarted, ActiveAttach, Arc<ActiveStopHandle>), String> {
    let mut runtime = DocumentRuntime::live_attached(workspace_root).map_err(error_text)?;
    let cache = if let Some(workspace) = desktop_workspace {
        runtime = runtime.with_kernel(Arc::clone(&workspace.kernel));
        // DocumentSession owns its cache. Clone the index while sharing its solid snapshots.
        lock_mutex(&workspace.merkle_cache).clone()
    } else {
        if let Some(kernel) = custom_kernel {
            runtime = runtime.with_kernel(Arc::clone(kernel));
        }
        cad_evaluator::MerkleEvalCache::new()
    };
    let project =
        resolve_in_workspace(runtime.workspace_root(), project_path).map_err(error_text)?;
    let session = if project.is_file() {
        runtime
            .open_session_with_cache(&project, cache)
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
        runtime
            .create_session_with_cache(&project, name, cache)
            .map_err(error_text)?
    } else {
        return Err("找不到当前 .aicad 工程。".into());
    };

    let tcp = bind_streamable_http().map_err(|err| format!("E_IO: {err}"))?;
    let addr = tcp.local_addr().map_err(|err| format!("E_IO: {err}"))?;
    let endpoint = format!("http://127.0.0.1:{}/mcp", addr.port());
    let workspace = session.workspace_root().to_path_buf();
    let project_label = session.path().display().to_string();
    let revision = session.revision();
    let active_branch = session.active_branch().to_owned();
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
        addr,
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
        cleaned: AtomicBool::new(false),
    });
    let accept_handle = Arc::clone(&stop_handle);
    let accept_mailbox = Arc::clone(mailbox);
    let accept_thread = match thread::Builder::new()
        .name("aicad-live-attach-http".into())
        .spawn(move || accept_loop(tcp, generation, accept_handle, accept_mailbox))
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
    lock_mutex(host).token = None;
    {
        let mut state = lock_mutex(&mailbox.state);
        state.active_generation = None;
        mailbox.condvar.notify_all();
    }
    cleanup_result
}

fn update_selection(
    active: &mut Option<ActiveAttach>,
    selected_topo_refs: Vec<String>,
    selected_node_ids: Vec<String>,
) -> Result<(), String> {
    let active = active
        .as_mut()
        .ok_or_else(|| "live attach is not running".to_owned())?;
    let mut viewport = active.server.session().viewport().clone();
    viewport.selected_topo_refs = selected_topo_refs;
    viewport.selected_node_ids = selected_node_ids;
    active.server.session_mut().set_viewport(viewport);
    Ok(())
}

fn read_status(active: &Option<ActiveAttach>) -> Result<LiveAttachStatus, String> {
    let active = active
        .as_ref()
        .ok_or_else(|| "live attach is not running".to_owned())?;
    let session = active.server.session();
    let viewport = session.viewport().clone();
    Ok(LiveAttachStatus {
        revision: session.revision(),
        active_branch: session.active_branch().to_owned(),
        pending_preview_branches: pending_previews(session)?,
        selected_topo_refs: viewport.selected_topo_refs,
        selected_node_ids: viewport.selected_node_ids,
        camera_pose: viewport.camera_pose,
        pending_review: active.pending_review.clone(),
    })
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
    generation: u64,
    stop_handle: Arc<ActiveStopHandle>,
    mailbox: Arc<WorkerMailbox>,
) {
    loop {
        if stop_handle.cancelled.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if stop_handle.cancelled.load(Ordering::SeqCst) {
                    write_503_and_close(&mut stream, HTTP_503_STOPPING);
                    break;
                }
                let mut rejected: Option<TcpStream> = None;
                {
                    let mut state = lock_mutex(&mailbox.state);
                    if state.exit || stop_handle.cancelled.load(Ordering::SeqCst) {
                        rejected = Some(stream);
                    } else if state.http_queue.len() >= MAX_HTTP_QUEUE_CAPACITY {
                        rejected = Some(stream);
                    } else {
                        state.http_queue.push_back((generation, stream));
                        mailbox.condvar.notify_one();
                    }
                }
                if let Some(mut stream) = rejected {
                    let payload = if stop_handle.cancelled.load(Ordering::SeqCst) {
                        HTTP_503_STOPPING
                    } else {
                        HTTP_503_BUSY
                    };
                    write_503_and_close(&mut stream, payload);
                    if stop_handle.cancelled.load(Ordering::SeqCst) {
                        break;
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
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
    mut stream: TcpStream,
    notify: &PreviewNotify,
    stop_handle: &ActiveStopHandle,
) -> std::io::Result<()> {
    if stop_handle.cancelled.load(Ordering::SeqCst) {
        write_503_and_close(&mut stream, HTTP_503_STOPPING);
        return Ok(());
    }
    stream.set_nodelay(true)?;
    let mut review_to_emit = None;
    let mut cleared_preview_branch: Option<String> = None;
    let mut mutated_model = false;
    let has_listeners = notify.has_listeners();
    let http_res = active.security.serve_one_http_connection_with_hook(
        &mut stream,
        &mut active.server,
        |server, body, response| match tool_call_of_body(body) {
            Some(ToolHookKind::RequestReview { branch }) => {
                review_to_emit = review_after_request(server, branch.as_deref(), response);
            }
            Some(ToolHookKind::ApplyCommands | ToolHookKind::SyncKclView) => {
                if response_succeeded(response) {
                    mutated_model = true;
                }
                if has_listeners {
                    review_to_emit = live_sync_after_mutation(server, response);
                }
            }
            Some(ToolHookKind::CommitPreview { branch }) => {
                if response_succeeded(response) {
                    mutated_model = true;
                    cleared_preview_branch = branch;
                }
            }
            Some(ToolHookKind::DiscardPreview { branch }) => {
                if let ToolPayloadParse::Ok(payload) = parse_tool_payload_if_200(response) {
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
                if response_succeeded(response) {
                    mutated_model = true;
                }
            }
            None => {}
        },
    );
    active.flush_mcp_metrics();
    http_res?;
    if mutated_model {
        crate::commands::cancel_workspace_exports(&active.workspace_root);
    }
    if stop_handle.cancelled.load(Ordering::SeqCst) {
        return Ok(());
    }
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
    if let Some(review) = review_to_emit {
        if let Some(old) = active.pending_review.as_ref()
            && old.branch != review.branch
        {
            active
                .server
                .session_mut()
                .revoke_live_attach_approvals_for_branch(&old.branch);
        }
        active.pending_review = Some(review.clone());
        notify.emit(&review);
    }
    Ok(())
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

fn emit_branch_kcl(session: &cad_runtime::DocumentSession, branch: &str) -> Option<String> {
    let graph = if branch == session.active_branch() {
        session.graph().clone()
    } else {
        let container = cad_container::SqliteContainer::open(session.path()).ok()?;
        container.load_branch_graph(branch).ok()?
    };
    let kcl = cad_kcl_bridge::emit_kcl(&graph).ok()?;
    if kcl.trim().is_empty() {
        None
    } else {
        Some(kcl)
    }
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
    server: &mut McpServer,
    requested_branch: Option<&str>,
    response: &str,
) -> Option<PendingReview> {
    if !response.starts_with("HTTP/1.1 200") {
        return None;
    }
    let session = server.session();
    let project_path = relative_project_path(session)?;
    let revision = session.revision();
    match review_from_response(response, revision, &project_path) {
        ReviewParse::Ready(mut review) => {
            review.candidate_kcl = emit_branch_kcl(server.session(), &review.branch);
            review.plan_summary = Some(review_plan_summary(&review.branch, &review.diff));
            review.live_sync = Some(false);
            Some(review)
        }
        ReviewParse::Failed => None,
        ReviewParse::Unparsed => {
            let branch = requested_branch
                .map(str::to_owned)
                .unwrap_or_else(|| server.session().active_branch().to_owned());
            let diff = server.session_mut().diff_branch(&branch).ok()?;
            let revision = server.session().revision();
            let candidate_kcl = emit_branch_kcl(server.session(), &branch);
            let plan_summary = Some(review_plan_summary(&branch, &diff));
            Some(PendingReview {
                project_path,
                branch,
                revision,
                diff,
                candidate_kcl,
                plan_summary,
                live_sync: Some(false),
            })
        }
    }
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
    let diff = server.session_mut().diff_branch(&branch).ok()?;
    let candidate_kcl = emit_branch_kcl(server.session(), &branch);
    let plan_summary = Some(live_sync_plan_summary(&branch, &diff));
    Some(PendingReview {
        project_path,
        branch,
        revision,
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

enum ReviewParse {
    Ready(PendingReview),
    Failed,
    Unparsed,
}

fn review_from_response(response: &str, revision: u64, project_path: &str) -> ReviewParse {
    let payload = match parse_tool_payload(response) {
        ToolPayloadParse::Ok(payload) => payload,
        ToolPayloadParse::Failed => return ReviewParse::Failed,
        ToolPayloadParse::Unparsed => return ReviewParse::Unparsed,
    };
    if payload.get("action").and_then(Value::as_str) != Some("request_review") {
        return ReviewParse::Failed;
    }
    let Some(branch) = payload
        .get("branch")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|branch| !branch.is_empty())
    else {
        return ReviewParse::Unparsed;
    };
    let Some(diff) = payload
        .get("diff")
        .cloned()
        .and_then(|value| serde_json::from_value::<BranchDiff>(value).ok())
    else {
        return ReviewParse::Unparsed;
    };
    ReviewParse::Ready(PendingReview {
        project_path: project_path.to_owned(),
        branch,
        revision,
        diff,
        candidate_kcl: None,
        plan_summary: None,
        live_sync: None,
    })
}

fn tool_call_of_body(body: &str) -> Option<ToolHookKind> {
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(body).ok()?;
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

fn http_body(raw: &str) -> Option<&str> {
    raw.find("\r\n\r\n")
        .map(|index| &raw[index + 4..])
        .or_else(|| raw.find("\n\n").map(|index| &raw[index + 2..]))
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
pub fn live_attach_start(
    workspace_root: Option<String>,
    project_path: String,
    workspace: State<'_, crate::DesktopWorkspace>,
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachStarted, String> {
    let root = workspace.authorized_root(workspace_root.as_deref())?;
    let start_epoch = {
        let state = lock_mutex(&host.selected_document);
        if !same_selected_document(state.document.as_deref(), &project_path) {
            return Err("请先打开或保存要连接的 .aicad 工程。".into());
        }
        state.epoch
    };
    let path = crate::project_commands::resolve_project_path(root, &project_path)?;
    let started = host.start_inner(root, &path, false)?;
    let invalidated = {
        let state = lock_mutex(&host.selected_document);
        state.epoch != start_epoch
            || !same_selected_document(state.document.as_deref(), &project_path)
    };
    if invalidated {
        let _ = host.stop();
        return Err("文档已切换或关闭，已取消启动实时连接。".into());
    }
    Ok(started)
}

#[tauri::command]
pub fn live_attach_stop(
    project_path: Option<String>,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    let should_stop = match project_path.as_deref() {
        None => true,
        Some(path) => {
            let state = lock_mutex(&host.selected_document);
            same_selected_document(state.document.as_deref(), path)
        }
    };
    if should_stop {
        host.stop()?;
    }
    Ok(())
}

#[tauri::command]
pub fn live_attach_close_document(
    project_path: String,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    let should_stop = {
        let mut state = lock_mutex(&host.selected_document);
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
}

#[tauri::command]
pub fn live_attach_active_project(host: State<'_, LiveAttachState>) -> Option<String> {
    let document = lock_mutex(&host.selected_document).document.clone();
    lock_mutex(&host.host).token.as_ref()?;
    document
}

#[tauri::command]
pub fn live_attach_update_selection(
    selected_topo_refs: Vec<String>,
    selected_node_ids: Vec<String>,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    host.update_selection(selected_topo_refs, selected_node_ids)
}

#[tauri::command]
pub fn live_attach_get_status(
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachStatus, String> {
    host.status()
}

#[tauri::command]
pub fn live_attach_issue_approval(
    request: IssueLiveAttachApprovalRequest,
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachApprovalGrant, String> {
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
}

#[tauri::command]
pub fn live_attach_revoke_branch_approvals(
    branch: String,
    host: State<'_, LiveAttachState>,
) -> Result<(), String> {
    host.revoke_approvals_for_branch(&branch)
}

#[tauri::command]
pub fn live_attach_clear_approvals(host: State<'_, LiveAttachState>) -> Result<(), String> {
    host.clear_approvals()
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreviewBranchActionOutcome {
    pub active_branch: String,
    pub diff: Option<serde_json::Value>,
    pub revision: u64,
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

fn session_preview_branch_action(
    session: &mut cad_runtime::DocumentSession,
    action: &str,
    branch_name: &str,
) -> Result<PreviewBranchActionOutcome, String> {
    match action {
        "diff" => {
            let diff = session
                .diff_branch(branch_name)
                .map_err(|err| format!("cannot diff branch `{branch_name}`: {err}"))?;
            let diff_value = serde_json::to_value(&diff)
                .map_err(|err| format!("cannot serialize branch diff: {err}"))?;
            Ok(PreviewBranchActionOutcome {
                active_branch: session.active_branch().to_owned(),
                diff: Some(diff_value),
                revision: session.revision(),
            })
        }
        "commit_preview" => {
            let outcome = session
                .commit_preview(branch_name)
                .map_err(|err| format!("cannot commit preview `{branch_name}`: {err}"))?;
            if session.active_branch() != "main" {
                let mut container = cad_container::SqliteContainer::open(session.path())
                    .map_err(|err| format!("cannot open SQLite project: {err}"))?;
                container
                    .checkout_branch("main")
                    .map_err(|err| format!("cannot checkout main after commit_preview: {err}"))?;
            }
            Ok(PreviewBranchActionOutcome {
                active_branch: "main".to_owned(),
                diff: None,
                revision: outcome.revision,
            })
        }
        "discard_preview" => {
            session
                .discard_preview(branch_name)
                .map_err(|err| format!("cannot discard preview `{branch_name}`: {err}"))?;
            Ok(PreviewBranchActionOutcome {
                active_branch: session.active_branch().to_owned(),
                diff: None,
                revision: session.revision(),
            })
        }
        other => Err(format!("Unsupported preview branch action `{other}`")),
    }
}

fn run_live_preview_branch_action(
    active: &mut Option<ActiveAttach>,
    project_path: &Path,
    action: &str,
    branch_name: &str,
) -> Option<Result<PreviewBranchActionOutcome, String>> {
    let active = active.as_mut()?;
    if !same_project_path(active.server.session().path(), project_path) {
        return None;
    }
    let result = session_preview_branch_action(active.server.session_mut(), action, branch_name);
    if result.is_ok() && matches!(action, "commit_preview" | "discard_preview") {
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
    }
    Some(result)
}

pub(crate) fn preview_branch_action(
    path: &Path,
    workspace_root: &Path,
    action: &str,
    branch_name: &str,
) -> Result<PreviewBranchActionOutcome, String> {
    let mut session = cad_runtime::DocumentSession::open(path, workspace_root)
        .map_err(|err| format!("cannot open runtime session: {err}"))?;
    session_preview_branch_action(&mut session, action, branch_name)
}

#[tauri::command]
pub fn live_attach_apply_ui_commands(
    expected_revision: u64,
    commands_json: String,
    host: State<'_, LiveAttachState>,
) -> Result<LiveAttachUiResult, String> {
    host.apply_ui_commands(expected_revision, &commands_json)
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

pub(crate) fn verify_kcl_source_with_kernel(
    root: &Path,
    source: &str,
    kernel: &Arc<dyn cad_kernel_occt::GeometryKernel + Send + Sync>,
) -> Result<Value, String> {
    let sanitize = |err: cad_runtime::RuntimeError| cad_observe::sanitize_message(&err.to_string());
    let runtime = DocumentRuntime::headless(root)
        .map_err(sanitize)?
        .with_kernel(kernel.clone());
    let scratch = VerificationScratch::create(root)?;
    let mut session = runtime
        .create_session(scratch.0.join("session.aicad"), "Verification")
        .map_err(sanitize)?;
    session
        .sync_kcl_view(Some(0), Actor::KclView, source)
        .map_err(sanitize)?;
    let report = session.verify(cad_runtime::VerificationProfile::Release);
    Ok(serde_json::json!({ "report": report, "graph": session.graph() }))
}
