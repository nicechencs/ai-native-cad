//! Desktop host runtime logging: process sink init, UI JSONL sink, and per-command root spans.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use cad_observe::schema_constants::observe_limits;
use cad_observe::sink::{
    DEFAULT_CHANNEL_CAPACITY, DEFAULT_DIR_QUOTA_BYTES, DEFAULT_KEEP, DEFAULT_MAX_BYTES,
    RotatingFile, default_log_dir, format_rfc3339, log_file_path, sweep_component_quota,
};
use cad_observe::{
    codes, ids, new_span_id, resolve_trace_id, sanitize_message, sanitize_path, tracing,
    truncate_message,
};
use serde::Deserialize;
use serde_json::{Map, Value};

const UI_COMPONENT: &str = "studio-ui";

enum UiSinkMsg {
    Line(String),
    Flush(SyncSender<()>),
    Truncate(SyncSender<()>),
    Shutdown,
}

pub(crate) struct UiAsyncWriter {
    tx: SyncSender<UiSinkMsg>,
    log_path: PathBuf,
    dropped: Arc<AtomicU64>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl UiAsyncWriter {
    pub(crate) fn spawn(dir: &Path, capacity: usize) -> std::io::Result<Arc<Self>> {
        let log_path = log_file_path(dir, UI_COMPONENT);
        let file = RotatingFile::open_with_quota(
            log_path.clone(),
            DEFAULT_MAX_BYTES,
            DEFAULT_KEEP,
            UI_COMPONENT,
            DEFAULT_DIR_QUOTA_BYTES,
        )?;
        sweep_component_quota(dir, UI_COMPONENT, DEFAULT_DIR_QUOTA_BYTES, Some(&log_path));

        let cap = capacity.max(1);
        let (tx, rx) = sync_channel::<UiSinkMsg>(cap);
        let dropped = Arc::new(AtomicU64::new(0));
        let worker_path = log_path.clone();

        let handle = std::thread::Builder::new()
            .name("studio-ui-log-sink".to_owned())
            .spawn(move || {
                Self::worker_loop(rx, file, worker_path);
            })?;

        Ok(Arc::new(Self {
            tx,
            log_path,
            dropped,
            handle: Mutex::new(Some(handle)),
        }))
    }

    fn worker_loop(rx: Receiver<UiSinkMsg>, initial_file: RotatingFile, log_path: PathBuf) {
        let mut file_opt = Some(initial_file);
        while let Ok(msg) = rx.recv() {
            match msg {
                UiSinkMsg::Line(line) => {
                    if let Some(file) = file_opt.as_mut() {
                        file.write_line(&line);
                    }
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            UiSinkMsg::Line(extra) => {
                                if let Some(file) = file_opt.as_mut() {
                                    file.write_line(&extra);
                                }
                            }
                            UiSinkMsg::Flush(ack) => {
                                if let Some(file) = file_opt.as_mut() {
                                    file.flush();
                                }
                                let _ = ack.send(());
                            }
                            UiSinkMsg::Truncate(ack) => {
                                Self::truncate_and_reopen(&mut file_opt, &log_path);
                                let _ = ack.send(());
                            }
                            UiSinkMsg::Shutdown => {
                                Self::drain_remaining(&rx, &mut file_opt, &log_path);
                                return;
                            }
                        }
                    }
                    if let Some(file) = file_opt.as_mut() {
                        file.flush();
                    }
                }
                UiSinkMsg::Flush(ack) => {
                    if let Some(file) = file_opt.as_mut() {
                        file.flush();
                    }
                    let _ = ack.send(());
                }
                UiSinkMsg::Truncate(ack) => {
                    Self::truncate_and_reopen(&mut file_opt, &log_path);
                    let _ = ack.send(());
                }
                UiSinkMsg::Shutdown => {
                    Self::drain_remaining(&rx, &mut file_opt, &log_path);
                    return;
                }
            }
        }
        if let Some(file) = file_opt.as_mut() {
            file.flush();
        }
    }

    fn truncate_and_reopen(file_opt: &mut Option<RotatingFile>, log_path: &Path) {
        // Drop the RotatingFile handle first so Windows permits truncating/replacing in place.
        *file_opt = None;
        let _ = File::create(log_path);
        *file_opt = RotatingFile::open_with_quota(
            log_path.to_path_buf(),
            DEFAULT_MAX_BYTES,
            DEFAULT_KEEP,
            UI_COMPONENT,
            DEFAULT_DIR_QUOTA_BYTES,
        )
        .ok();
    }

    fn drain_remaining(
        rx: &Receiver<UiSinkMsg>,
        file_opt: &mut Option<RotatingFile>,
        log_path: &Path,
    ) {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                UiSinkMsg::Line(line) => {
                    if let Some(file) = file_opt.as_mut() {
                        file.write_line(&line);
                    }
                }
                UiSinkMsg::Flush(ack) => {
                    if let Some(file) = file_opt.as_mut() {
                        file.flush();
                    }
                    let _ = ack.send(());
                }
                UiSinkMsg::Truncate(ack) => {
                    Self::truncate_and_reopen(file_opt, log_path);
                    let _ = ack.send(());
                }
                UiSinkMsg::Shutdown => {}
            }
        }
        if let Some(file) = file_opt.as_mut() {
            file.flush();
        }
    }

    pub(crate) fn try_enqueue(&self, line: String) -> bool {
        if self.tx.try_send(UiSinkMsg::Line(line)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            false
        } else {
            true
        }
    }

    pub(crate) fn flush(&self) {
        let (ack_tx, ack_rx) = sync_channel::<()>(1);
        if self.tx.send(UiSinkMsg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }

    pub(crate) fn truncate(&self) {
        let (ack_tx, ack_rx) = sync_channel::<()>(1);
        if self.tx.send(UiSinkMsg::Truncate(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }

    pub(crate) fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub(crate) fn log_path(&self) -> &Path {
        &self.log_path
    }

    pub(crate) fn shutdown(&self) {
        let handle = self.handle.lock().ok().and_then(|mut g| g.take());
        if let Some(handle) = handle {
            let _ = self.tx.send(UiSinkMsg::Shutdown);
            let _ = handle.join();
        }
    }
}

impl Drop for UiAsyncWriter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[must_use = "keep UiLogSinkGuard alive so UI logs flush cleanly on exit"]
pub struct UiLogSinkGuard {
    writer: Arc<UiAsyncWriter>,
}

impl Drop for UiLogSinkGuard {
    fn drop(&mut self) {
        self.writer.shutdown();
    }
}

static ACTIVE_UI_SINK: Mutex<Option<Weak<UiAsyncWriter>>> = Mutex::new(None);

#[must_use = "keep ObserveGuards alive for the lifetime of the desktop process"]
pub struct ObserveGuards {
    _desktop_guard: Option<cad_observe::sink::SinkGuard>,
    _ui_guard: Option<UiLogSinkGuard>,
}

/// Install the `desktop-<pid>.jsonl` sink, `studio-ui-<pid>.jsonl` bounded sink,
/// and panic crash summary hook with the desktop app version.
pub fn init() -> ObserveGuards {
    let config = cad_observe::sink::SinkConfig::new("desktop", "info");
    let desktop_guard = cad_observe::sink::init(config).ok();
    cad_observe::sink::install_panic_hook_with(
        "desktop",
        None,
        None,
        Some(env!("CARGO_PKG_VERSION").to_owned()),
    );

    let ui_guard = UiAsyncWriter::spawn(&default_log_dir(), DEFAULT_CHANNEL_CAPACITY)
        .ok()
        .map(|writer| {
            if let Ok(mut slot) = ACTIVE_UI_SINK.lock() {
                *slot = Some(Arc::downgrade(&writer));
            }
            UiLogSinkGuard { writer }
        });

    ObserveGuards {
        _desktop_guard: desktop_guard,
        _ui_guard: ui_guard,
    }
}

pub(crate) fn active_ui_sink() -> Option<Arc<UiAsyncWriter>> {
    ACTIVE_UI_SINK
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(Weak::upgrade))
}

pub fn flush_ui_log_sink() {
    if let Some(writer) = active_ui_sink() {
        writer.flush();
    }
}

pub fn ui_log_dropped_count() -> u64 {
    active_ui_sink().map_or(0, |w| w.dropped_count())
}

pub fn truncate_active_ui_log_if_matches(path: &Path) -> bool {
    let Some(writer) = active_ui_sink() else {
        return false;
    };
    if writer.log_path() == path {
        writer.truncate();
        true
    } else {
        false
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordUiLogRequest {
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub operation: String,
    #[serde(default)]
    pub message: String,
    #[serde(default, alias = "trace_id")]
    pub trace_id: Option<String>,
    #[serde(default, alias = "span_id")]
    pub span_id: Option<String>,
    #[serde(default, alias = "parent_span_id")]
    pub parent_span_id: Option<String>,
    #[serde(default, alias = "duration_ms")]
    pub duration_ms: Option<f64>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default, alias = "diagnostic_code")]
    pub diagnostic_code: Option<String>,
    #[serde(default, alias = "exit_code")]
    pub exit_code: Option<i64>,
    #[serde(default, alias = "error_type")]
    pub error_type: Option<String>,
    #[serde(default, alias = "node_id")]
    pub node_id: Option<String>,
    #[serde(default, alias = "session_id")]
    pub session_id: Option<String>,
    #[serde(default, alias = "native_status")]
    pub native_status: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default, alias = "workspace_root")]
    pub workspace_root: Option<String>,
    #[serde(default)]
    pub stack: Option<String>,
    #[serde(default, alias = "component_stack")]
    pub component_stack: Option<String>,
}

fn normalize_level(raw: Option<&str>) -> &'static str {
    match raw
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("error") => "error",
        Some("warn" | "warning") => "warn",
        Some("info") => "info",
        Some("debug") => "debug",
        Some("trace") => "trace",
        _ => "info",
    }
}

fn now_rfc3339() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_rfc3339(d.as_secs(), d.subsec_millis())
}

/// Build a schema-valid JSONL object matching `schemas/runtime-event.schema.json`.
pub(crate) fn build_ui_log_json_line(
    req: &RecordUiLogRequest,
    workspace_root: Option<&Path>,
) -> Result<String, String> {
    if req.operation.trim().is_empty() && req.message.trim().is_empty() {
        return Err("record_ui_log requires a non-empty operation or message".to_owned());
    }

    let operation = {
        let clean = sanitize_message(&req.operation);
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            "ui.event".to_owned()
        } else {
            trimmed.to_owned()
        }
    };

    let mut raw_msg = req.message.trim().to_owned();
    if let Some(stack) = req
        .stack
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !raw_msg.is_empty() {
            raw_msg.push_str(" | stack: ");
        }
        raw_msg.push_str(stack);
    } else if let Some(cstack) = req
        .component_stack
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !raw_msg.is_empty() {
            raw_msg.push_str(" | componentStack: ");
        }
        raw_msg.push_str(cstack);
    }
    let message = sanitize_message(&raw_msg);

    let trace_id = resolve_trace_id(req.trace_id.as_deref());
    let span_id = req
        .span_id
        .as_deref()
        .map(str::trim)
        .filter(|id| ids::is_valid_id(id))
        .map(str::to_owned)
        .unwrap_or_else(new_span_id);
    let parent_span_id = req
        .parent_span_id
        .as_deref()
        .map(str::trim)
        .filter(|id| ids::is_valid_id(id))
        .map(str::to_owned);

    let mut out = Map::new();
    out.insert("ts".into(), Value::String(now_rfc3339()));
    out.insert(
        "level".into(),
        Value::String(normalize_level(req.level.as_deref()).to_owned()),
    );
    out.insert("trace_id".into(), Value::String(trace_id));
    out.insert("span_id".into(), Value::String(span_id));
    out.insert("component".into(), Value::String(UI_COMPONENT.to_owned()));
    out.insert("operation".into(), Value::String(operation));
    out.insert("message".into(), Value::String(message));

    if let Some(parent) = parent_span_id {
        out.insert("parent_span_id".into(), Value::String(parent));
    }
    if let Some(duration) = req.duration_ms
        && duration.is_finite()
        && duration >= 0.0
        && let Some(n) = serde_json::Number::from_f64((duration * 1000.0).round() / 1000.0)
    {
        out.insert("duration_ms".into(), Value::Number(n));
    }
    if let Some(exit_code) = req.exit_code {
        out.insert("exit_code".into(), Value::from(exit_code));
    }

    let mut diagnostic_code = req
        .diagnostic_code
        .as_deref()
        .map(sanitize_message)
        .map(|s| {
            truncate_message(s.trim(), observe_limits::MAX_DIAGNOSTIC_CODE_CHARS)
        })
        .filter(|s| !s.is_empty());
    let error_type = req
        .error_type
        .as_deref()
        .map(sanitize_message)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if let Some(raw_code) = req.code.as_deref() {
        let code = sanitize_message(raw_code);
        let trimmed = code.trim();
        if codes::ALL.contains(&trimmed) {
            out.insert("code".into(), Value::String(trimmed.to_owned()));
        } else if !trimmed.is_empty() && diagnostic_code.is_none() {
            diagnostic_code = Some(truncate_message(
                trimmed,
                observe_limits::MAX_DIAGNOSTIC_CODE_CHARS,
            ));
        }
    }
    if let Some(dc) = diagnostic_code {
        out.insert("diagnostic_code".into(), Value::String(dc));
    }
    if let Some(et) = error_type {
        out.insert("error_type".into(), Value::String(et));
    }
    for (key, raw_opt) in [
        ("node_id", req.node_id.as_deref()),
        ("session_id", req.session_id.as_deref()),
        ("native_status", req.native_status.as_deref()),
    ] {
        if let Some(val) = raw_opt
            .map(sanitize_message)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            out.insert(key.into(), Value::String(val));
        }
    }
    if let Some(raw_path) = req
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(
            "path".into(),
            Value::String(sanitize_path(raw_path, workspace_root)),
        );
    }

    serde_json::to_string(&Value::Object(out))
        .map_err(|err| sanitize_message(&format!("failed to encode UI log event: {err}")))
}

/// Record a sanitized UI error/crash/WebGPU-fallback event to `studio-ui-<pid>.jsonl`.
#[tauri::command]
pub fn record_ui_log(
    request: RecordUiLogRequest,
    workspace: tauri::State<'_, crate::DesktopWorkspace>,
) -> Result<(), String> {
    let workspace_root = workspace
        .authorized_root(request.workspace_root.as_deref())
        .ok()
        .map(Path::to_path_buf);
    let line = build_ui_log_json_line(&request, workspace_root.as_deref())?;
    if let Some(writer) = active_ui_sink() {
        let _ = writer.try_enqueue(line);
        return Ok(());
    }
    // Fallback if `ACTIVE_UI_SINK` is absent: best-effort append without failing UI handlers.
    let dir = default_log_dir();
    let log_path = log_file_path(&dir, UI_COMPONENT);
    if let Ok(mut file) = RotatingFile::open_with_quota(
        log_path,
        DEFAULT_MAX_BYTES,
        DEFAULT_KEEP,
        UI_COMPONENT,
        DEFAULT_DIR_QUOTA_BYTES,
    ) {
        file.write_line(&line);
        file.flush();
    }
    Ok(())
}

fn error_code(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("write") || lower.contains("create") || lower.contains("directory") {
        codes::R016_IO_ERROR
    } else {
        codes::R011_IPC_FAILED
    }
}

/// Run an IPC command inside a root span carrying `trace_id` (generated when
/// absent or invalid), logging the action boundary and any failure.
pub fn traced<T>(
    operation: &'static str,
    trace_id: Option<&str>,
    run: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, String> {
    let trace_id = cad_observe::resolve_trace_id(trace_id);
    let span = tracing::info_span!(
        "ipc",
        trace_id = %trace_id,
        component = "desktop",
        operation = operation
    );
    let _entered = span.enter();
    tracing::info!("command start");
    let started = Instant::now();
    let result = run(&trace_id);
    let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    match &result {
        Ok(_) => tracing::info!(duration_ms, "command ok"),
        // A cancelled STEP, DXF, or drawing-SVG publication is not an IPC
        // failure. The web export path records the same CLIENT_ABORTED diagnostic.
        Err(message) if message.trim() == super::EXPORT_CLIENT_ABORTED => {
            tracing::info!(
                duration_ms,
                diagnostic_code = super::EXPORT_CLIENT_ABORTED,
                "command aborted"
            );
        }
        Err(message) => tracing::error!(
            duration_ms,
            code = error_code(message),
            error_type = "CommandError",
            "command failed: {message}"
        ),
    }
    result
}
