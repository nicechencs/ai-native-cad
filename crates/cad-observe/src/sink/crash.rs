//! Panic crash summary writer (`crash-<component>-<ts>-<pid>.json`) and hook installer.

use std::backtrace::Backtrace;
use std::cell::Cell;
use std::fs;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::layer::{civil_utc_parts, format_rfc3339};
use super::rotate::{DEFAULT_DIR_QUOTA_BYTES, sweep_component_quota};
use crate::sanitize::{
    redact_inline_paths, redact_secrets, redact_urls, sanitize_message, sanitize_path,
    truncate_message,
};

const MAX_BACKTRACE_LINES: usize = 24;
const MAX_BACKTRACE_CHARS: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashSummary {
    pub schema_version: u32,
    pub ts: String,
    pub component: String,
    pub version: String,
    pub pid: u32,
    pub trace_id: String,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: Option<String>,
    pub dropped_log_events: u64,
}

impl CrashSummary {
    pub fn to_json_value(&self) -> Value {
        json!({
            "schema_version": self.schema_version,
            "ts": self.ts,
            "component": self.component,
            "version": self.version,
            "pid": self.pid,
            "trace_id": self.trace_id,
            "message": self.message,
            "location": self.location,
            "backtrace": self.backtrace,
            "dropped_log_events": self.dropped_log_events,
        })
    }

    pub fn to_json_string_pretty(&self) -> String {
        serde_json::to_string_pretty(&self.to_json_value()).unwrap_or_else(|_| "{}".to_owned())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CrashHookConfig {
    pub component: String,
    pub log_dir: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub app_version: Option<String>,
}

static HOOK_INSTALLED: OnceLock<()> = OnceLock::new();
static HOOK_CONFIG: Mutex<Option<CrashHookConfig>> = Mutex::new(None);
static SINK_CRASH_CONTEXT: Mutex<Option<SinkCrashContext>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub(crate) struct SinkCrashContext {
    pub log_dir: PathBuf,
    pub workspace_root: Option<PathBuf>,
    pub max_dir_bytes: u64,
}

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

struct PanicHookGuard;

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }
}

pub(crate) fn set_sink_crash_context(ctx: SinkCrashContext) {
    if let Ok(mut guard) = SINK_CRASH_CONTEXT.lock() {
        *guard = Some(ctx);
    }
}

pub(crate) fn sanitize_component_name(component: &str) -> String {
    let trimmed = component.trim();
    if trimmed.is_empty() {
        return "unknown".to_owned();
    }
    let mut cleaned: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "-");
    }
    let cleaned = cleaned.trim_matches(['.', '-']);
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned.to_owned()
    }
}

fn format_compact_utc(secs: u64, millis: u32) -> String {
    let (year, month, day, hour, min, sec) = civil_utc_parts(secs);
    format!("{year:04}{month:02}{day:02}T{hour:02}{min:02}{sec:02}{millis:03}Z")
}

fn sanitize_backtrace(raw: &str, workspace_root: Option<&Path>) -> Option<String> {
    let ws_str = workspace_root.map(|p| p.to_string_lossy().into_owned());
    let ws_slash = ws_str.as_deref().map(|s| s.replace('\\', "/"));
    let mut lines: Vec<String> = Vec::new();
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut line = trimmed.to_owned();
        if let Some(ws) = ws_str.as_deref()
            && !ws.is_empty()
        {
            line = line.replace(ws, "<workspace>");
        }
        if let Some(ws) = ws_slash.as_deref()
            && !ws.is_empty()
        {
            line = line.replace(ws, "<workspace>");
        }
        let scrubbed = redact_secrets(&redact_inline_paths(&redact_urls(&line)));
        lines.push(scrubbed);
        if lines.len() >= MAX_BACKTRACE_LINES {
            break;
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(truncate_message(&lines.join("\n"), MAX_BACKTRACE_CHARS))
}

fn extract_panic_message(info: &PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_owned()
    }
}

/// Build a sanitized [`CrashSummary`] from explicit inputs.
#[allow(clippy::too_many_arguments)]
pub fn build_crash_summary(
    component: &str,
    version: &str,
    trace_id: &str,
    message: &str,
    location: Option<(&str, u32, u32)>,
    backtrace: Option<&str>,
    workspace_root: Option<&Path>,
    dropped_log_events: u64,
) -> CrashSummary {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ts = format_rfc3339(d.as_secs(), d.subsec_millis());
    let sanitized_location = location.map(|(file, line, col)| {
        format!(
            "{}:{line}:{col}",
            sanitize_path(file, workspace_root)
        )
    });
    let sanitized_bt = backtrace.and_then(|bt| sanitize_backtrace(bt, workspace_root));

    CrashSummary {
        schema_version: 1,
        ts,
        component: sanitize_component_name(component),
        version: truncate_message(&sanitize_message(version), 64),
        pid: std::process::id(),
        trace_id: crate::ids::resolve_trace_id(Some(trace_id)),
        message: sanitize_message(message),
        location: sanitized_location,
        backtrace: sanitized_bt,
        dropped_log_events,
    }
}

/// Flush pending logs, write `crash-<component>-<ts>-<pid>.json` (Windows-safe filename),
/// and enforce directory quota for `summary.component`.
pub fn write_crash_summary(
    log_dir: &Path,
    summary: &CrashSummary,
    max_dir_bytes: u64,
) -> std::io::Result<PathBuf> {
    super::flush();
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let compact_ts = format_compact_utc(d.as_secs(), d.subsec_millis());
    let safe_component = sanitize_component_name(&summary.component);
    let file_name = format!("crash-{safe_component}-{compact_ts}-{}.json", summary.pid);
    let path = log_dir.join(file_name);
    fs::create_dir_all(log_dir)?;
    fs::write(&path, summary.to_json_string_pretty())?;
    sweep_component_quota(log_dir, &safe_component, max_dir_bytes, Some(&path));
    Ok(path)
}

fn handle_panic(info: &PanicHookInfo<'_>) {
    let cfg = HOOK_CONFIG.lock().ok().and_then(|g| g.clone());
    let sink_ctx = SINK_CRASH_CONTEXT.lock().ok().and_then(|g| g.clone());
    let component = cfg
        .as_ref()
        .map(|c| c.component.clone())
        .unwrap_or_else(|| "cad".to_owned());
    let log_dir = cfg
        .as_ref()
        .and_then(|c| c.log_dir.clone())
        .or_else(|| sink_ctx.as_ref().map(|s| s.log_dir.clone()))
        .unwrap_or_else(crate::log_dir::default_log_dir);
    let workspace_root = cfg
        .as_ref()
        .and_then(|c| c.workspace_root.clone())
        .or_else(|| sink_ctx.as_ref().and_then(|s| s.workspace_root.clone()));
    let max_dir_bytes = sink_ctx
        .as_ref()
        .map(|s| s.max_dir_bytes)
        .unwrap_or(DEFAULT_DIR_QUOTA_BYTES);
    let version = cfg
        .as_ref()
        .and_then(|c| c.app_version.clone())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let trace_id = crate::ids::current_trace_id()
        .map(str::to_owned)
        .unwrap_or_else(|| crate::ids::resolve_trace_id(crate::env::trace_id().as_deref()));

    let raw_msg = extract_panic_message(info);
    let loc = info
        .location()
        .map(|l| (l.file(), l.line(), l.column()));
    let bt = Backtrace::force_capture().to_string();
    let dropped = super::dropped_count();

    let summary = build_crash_summary(
        &component,
        &version,
        &trace_id,
        &raw_msg,
        loc,
        Some(&bt),
        workspace_root.as_deref(),
        dropped,
    );
    let _ = write_crash_summary(&log_dir, &summary, max_dir_bytes);
}

/// Install a process-wide panic hook that writes a sanitized crash summary JSON
/// and flushes buffered logs while chaining any previously installed panic hook.
/// Safe to call multiple times (`OnceLock`-guarded).
pub fn install_panic_hook(component: impl Into<String>) {
    install_panic_hook_with(component, None, None, None);
}

fn dispatch_panic_hook(info: &PanicHookInfo<'_>, prev: &(dyn Fn(&PanicHookInfo<'_>) + Sync + Send)) {
    let already_in_hook = IN_PANIC_HOOK.with(|flag| {
        if flag.get() {
            true
        } else {
            flag.set(true);
            false
        }
    });
    if !already_in_hook {
        let _guard = PanicHookGuard;
        handle_panic(info);
    }
    prev(info);
}

/// Install the panic hook with explicit `log_dir`, `workspace_root`, and `app_version`.
/// Safe to call multiple times (`OnceLock`-guarded).
pub fn install_panic_hook_with(
    component: impl Into<String>,
    log_dir: Option<PathBuf>,
    workspace_root: Option<PathBuf>,
    app_version: Option<String>,
) {
    if let Ok(mut guard) = HOOK_CONFIG.lock() {
        *guard = Some(CrashHookConfig {
            component: component.into(),
            log_dir,
            workspace_root,
            app_version,
        });
    }
    HOOK_INSTALLED.get_or_init(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            dispatch_panic_hook(info, prev.as_ref());
        }));
    });
}
