//! Optional JSONL file sink (`sink` feature). Only process entry points use it.

mod crash;
mod layer;
mod rotate;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;

pub use crash::{
    CrashSummary, build_crash_summary, install_panic_hook, install_panic_hook_with,
    write_crash_summary,
};
pub use layer::{JsonlLayer, format_rfc3339};
use layer::AsyncWriter;
pub use rotate::{
    DEFAULT_DIR_QUOTA_BYTES, DEFAULT_KEEP, DEFAULT_MAX_BYTES, RotatingFile, sharded_log_file_path,
    sweep_component_quota,
};

use crate::schema_constants::observe_limits;

pub const DEFAULT_CHANNEL_CAPACITY: usize = observe_limits::DEFAULT_LOG_CHANNEL_CAPACITY;

static ACTIVE_SINK: Mutex<Option<Weak<AsyncWriter>>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub struct SinkConfig {
    /// Process name; also the file stem, e.g. `cad-cli` -> `cad-cli-<pid>.jsonl`.
    pub process_name: String,
    /// Filter used when `AICAD_LOG` is unset or invalid.
    pub default_level: String,
    /// Overrides [`default_log_dir`].
    pub log_dir: Option<PathBuf>,
    /// Used to turn `path` fields workspace-relative.
    pub workspace_root: Option<PathBuf>,
    pub max_bytes: u64,
    pub keep: usize,
    pub max_dir_bytes: u64,
    pub channel_capacity: usize,
}

impl SinkConfig {
    pub fn new(process_name: impl Into<String>, default_level: impl Into<String>) -> Self {
        Self {
            process_name: process_name.into(),
            default_level: default_level.into(),
            log_dir: None,
            workspace_root: None,
            max_bytes: DEFAULT_MAX_BYTES,
            keep: DEFAULT_KEEP,
            max_dir_bytes: DEFAULT_DIR_QUOTA_BYTES,
            channel_capacity: DEFAULT_CHANNEL_CAPACITY,
        }
    }
}

/// RAII guard for the background sink writer thread.
/// Keep alive across the process lifetime so queued events drain and flush cleanly on exit.
#[must_use = "keep SinkGuard alive for the lifetime of the process so logs flush on exit"]
pub struct SinkGuard {
    pub trace_id: String,
    pub log_path: PathBuf,
    writer: Arc<AsyncWriter>,
}

pub type SinkHandle = SinkGuard;

impl SinkGuard {
    /// Block until all currently queued log events are written and flushed to disk.
    /// Returns immediately if the writer thread has already exited.
    pub fn flush(&self) {
        self.writer.flush();
    }

    /// Number of log events dropped due to a full or closed bounded channel.
    pub fn dropped_count(&self) -> u64 {
        self.writer.dropped_count()
    }
}

impl Drop for SinkGuard {
    fn drop(&mut self) {
        self.writer.shutdown();
    }
}

#[derive(Debug)]
pub enum SinkError {
    Io(std::io::Error),
    AlreadyInitialized,
}

impl std::fmt::Display for SinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "cannot open runtime log: {e}"),
            Self::AlreadyInitialized => f.write_str("a global tracing subscriber already exists"),
        }
    }
}

impl std::error::Error for SinkError {}

pub use crate::log_dir::default_log_dir;

/// Path of the PID-sharded JSONL file for `process_name` inside `dir`.
pub fn log_file_path(dir: &Path, process_name: &str) -> PathBuf {
    sharded_log_file_path(dir, process_name, std::process::id())
}

/// Flush the active global sink if initialized and still running.
pub fn flush() {
    let writer = ACTIVE_SINK
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(Weak::upgrade));
    if let Some(writer) = writer {
        writer.flush();
    }
}

/// Number of log events dropped by the active global sink (`0` if uninitialized).
pub fn dropped_count() -> u64 {
    ACTIVE_SINK
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(Weak::upgrade))
        .map_or(0, |w| w.dropped_count())
}

fn build_filter(default_level: &str) -> EnvFilter {
    crate::env::log_directive()
        .and_then(|d| EnvFilter::try_new(d).ok())
        .or_else(|| EnvFilter::try_new(default_level).ok())
        .unwrap_or_else(|| EnvFilter::new("info"))
}

/// Install the global subscriber writing JSONL to `<logs>/<process>-<pid>.jsonl`.
/// Failures are returned, never panic; callers should ignore them.
pub fn init(config: SinkConfig) -> Result<SinkGuard, SinkError> {
    let dir = config.log_dir.clone().unwrap_or_else(default_log_dir);
    let safe_process = crash::sanitize_component_name(&config.process_name);
    let log_path = log_file_path(&dir, &safe_process);
    let file = RotatingFile::open_with_quota(
        log_path.clone(),
        config.max_bytes,
        config.keep,
        safe_process.clone(),
        config.max_dir_bytes,
    )
    .map_err(SinkError::Io)?;
    sweep_component_quota(&dir, &safe_process, config.max_dir_bytes, Some(&log_path));
    let trace_id = crate::ids::init_process_trace_id_from_env().to_owned();
    let writer = AsyncWriter::spawn(file, config.channel_capacity);
    let layer = JsonlLayer::new(
        Arc::clone(&writer),
        false,
        safe_process,
        trace_id.clone(),
        config.workspace_root.clone(),
    );
    let subscriber = tracing_subscriber::registry()
        .with(build_filter(&config.default_level))
        .with(layer);
    tracing::subscriber::set_global_default(subscriber)
        .map_err(|_| SinkError::AlreadyInitialized)?;

    if let Ok(mut guard) = ACTIVE_SINK.lock() {
        *guard = Some(Arc::downgrade(&writer));
    }
    crash::set_sink_crash_context(crash::SinkCrashContext {
        log_dir: dir,
        workspace_root: config.workspace_root,
        max_dir_bytes: config.max_dir_bytes,
    });

    Ok(SinkGuard {
        trace_id,
        log_path,
        writer,
    })
}

/// Build the layer pieces for tests or custom composition.
pub fn layer_for_file(
    file: RotatingFile,
    process_name: &str,
    trace_id: &str,
    workspace_root: Option<PathBuf>,
) -> JsonlLayer {
    let writer = AsyncWriter::spawn(file, DEFAULT_CHANNEL_CAPACITY);
    JsonlLayer::new(
        writer,
        true,
        process_name.to_owned(),
        trace_id.to_owned(),
        workspace_root,
    )
}

/// Build the layer with an explicit bounded channel capacity (useful for non-blocking backpressure tests).
pub fn layer_for_file_with_capacity(
    file: RotatingFile,
    process_name: &str,
    trace_id: &str,
    workspace_root: Option<PathBuf>,
    capacity: usize,
) -> JsonlLayer {
    let writer = AsyncWriter::spawn(file, capacity);
    JsonlLayer::new(
        writer,
        false,
        process_name.to_owned(),
        trace_id.to_owned(),
        workspace_root,
    )
}
