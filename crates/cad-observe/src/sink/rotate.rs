//! Size-rotating append-only log file and component directory quota cleanup.
//! Never panics; degrades gracefully to dropping lines.

use std::cmp::Reverse;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::schema_constants::observe_limits;

pub const DEFAULT_MAX_BYTES: u64 = observe_limits::DEFAULT_LOG_MAX_BYTES;
pub const DEFAULT_KEEP: usize = observe_limits::DEFAULT_LOG_KEEP_FILES;
pub const DEFAULT_DIR_QUOTA_BYTES: u64 = observe_limits::DEFAULT_LOG_DIR_QUOTA_BYTES;

/// Sharded JSONL log path `<dir>/<sanitized_process_name>-<pid>.jsonl`.
pub fn sharded_log_file_path(dir: &Path, process_name: &str, pid: u32) -> PathBuf {
    let safe_name = super::crash::sanitize_component_name(process_name);
    dir.join(format!("{safe_name}-{pid}.jsonl"))
}

pub struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
    quota_component: Option<String>,
    max_dir_bytes: u64,
}

fn archive_path(path: &Path, index: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

fn open_append(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

fn is_compact_utc_timestamp(ts: &str) -> bool {
    let bytes = ts.as_bytes();
    bytes.len() == 19
        && bytes[8] == b'T'
        && bytes[18] == b'Z'
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[9..18].iter().all(u8::is_ascii_digit)
}

/// Returns `Some(archive_rank)` if `file_name` is a log, archive, or crash artifact
/// owned by `component` (boundary-safe: `"cad"` never matches `"cad-cli"`).
/// `archive_rank` is `0` for active logs / crash summaries and `N >= 1` for `.jsonl.N`.
fn classify_component_artifact(file_name: &str, component: &str) -> Option<usize> {
    if component.is_empty() {
        return None;
    }
    if let Some(rest) = file_name.strip_prefix(component) {
        if rest == ".jsonl" {
            return Some(0);
        }
        if let Some(idx_str) = rest.strip_prefix(".jsonl.") {
            if !idx_str.is_empty() && idx_str.bytes().all(|b| b.is_ascii_digit()) {
                return idx_str.parse::<usize>().ok();
            }
            return None;
        }
        if let Some(after_dash) = rest.strip_prefix('-') {
            if let Some(pid_str) = after_dash.strip_suffix(".jsonl") {
                if !pid_str.is_empty() && pid_str.bytes().all(|b| b.is_ascii_digit()) {
                    return Some(0);
                }
                return None;
            }
            if let Some((pid_str, idx_str)) = after_dash.split_once(".jsonl.") {
                if !pid_str.is_empty()
                    && pid_str.bytes().all(|b| b.is_ascii_digit())
                    && !idx_str.is_empty()
                    && idx_str.bytes().all(|b| b.is_ascii_digit())
                {
                    return idx_str.parse::<usize>().ok();
                }
                return None;
            }
        }
    }
    if let Some(after_crash) = file_name.strip_prefix("crash-")
        && let Some(after_comp) = after_crash.strip_prefix(component)
        && let Some(rest) = after_comp.strip_prefix('-')
        && let Some(stem) = rest.strip_suffix(".json")
        && let Some((ts, pid)) = stem.rsplit_once('-')
        && is_compact_utc_timestamp(ts)
        && !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(0);
    }
    None
}

struct QuotaCandidate {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    archive_rank: usize,
    name: String,
}

/// Enforce directory-wide byte quota across all logs, rotated archives, and crash summaries
/// belonging to `component`. Protects `protected` (typically the active log file) from deletion
/// and ignores Windows file-in-use removal errors from sibling processes. Returns total bytes removed.
pub fn sweep_component_quota(
    dir: &Path,
    component: &str,
    max_total_bytes: u64,
    protected: Option<&Path>,
) -> u64 {
    if component.is_empty() || !dir.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let protected_name = protected.and_then(|p| p.file_name());
    let mut total: u64 = 0;
    let mut candidates: Vec<QuotaCandidate> = Vec::new();

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let file_name_os = entry.file_name();
        let Some(name) = file_name_os.to_str() else {
            continue;
        };
        let Some(archive_rank) = classify_component_artifact(name, component) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let size = meta.len();
        total = total.saturating_add(size);

        if protected_name.is_some_and(|pname| pname == file_name_os.as_os_str()) {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        candidates.push(QuotaCandidate {
            path: entry.path(),
            size,
            modified,
            archive_rank,
            name: name.to_owned(),
        });
    }

    if total <= max_total_bytes {
        return 0;
    }

    // Oldest first; on identical mtime, purge higher archive indices before active/crash files.
    candidates.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| Reverse(a.archive_rank).cmp(&Reverse(b.archive_rank)))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut removed_bytes: u64 = 0;
    for cand in candidates {
        if total <= max_total_bytes {
            break;
        }
        if fs::remove_file(&cand.path).is_ok() {
            total = total.saturating_sub(cand.size);
            removed_bytes = removed_bytes.saturating_add(cand.size);
        }
    }
    removed_bytes
}

impl RotatingFile {
    pub fn open(path: PathBuf, max_bytes: u64, keep: usize) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = open_append(&path)?;
        let size = file.metadata().map_or(0, |m| m.len());
        Ok(Self {
            path,
            max_bytes: max_bytes.max(1),
            keep,
            file: Some(file),
            size,
            quota_component: None,
            max_dir_bytes: DEFAULT_DIR_QUOTA_BYTES,
        })
    }

    pub fn open_with_quota(
        path: PathBuf,
        max_bytes: u64,
        keep: usize,
        component: impl Into<String>,
        max_dir_bytes: u64,
    ) -> std::io::Result<Self> {
        let mut rf = Self::open(path, max_bytes, keep)?;
        rf.quota_component = Some(component.into());
        rf.max_dir_bytes = max_dir_bytes;
        Ok(rf)
    }

    /// Current tracked active file size in bytes.
    pub fn current_size(&self) -> u64 {
        self.size
    }

    /// Flush buffered OS writes for the active log handle. Errors are swallowed.
    pub fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }

    /// Append one line (a trailing newline is added). Errors are swallowed.
    pub fn write_line(&mut self, line: &str) {
        let len = line.len() as u64 + 1;
        if self.size > 0 && self.size + len > self.max_bytes {
            self.rotate();
        }
        if self.file.is_none() {
            self.file = open_append(&self.path).ok();
            self.size = self
                .file
                .as_ref()
                .and_then(|f| f.metadata().ok())
                .map_or(0, |m| m.len());
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut buf = String::with_capacity(line.len() + 1);
        buf.push_str(line);
        buf.push('\n');
        if file.write_all(buf.as_bytes()).is_ok() {
            self.size += len;
        } else {
            self.file = None;
        }
    }

    fn rotate(&mut self) {
        // Windows cannot rename an open file: close the handle first.
        self.file = None;
        if self.keep == 0 {
            let _ = fs::remove_file(&self.path);
        } else {
            let _ = fs::remove_file(archive_path(&self.path, self.keep));
            for index in (1..self.keep).rev() {
                let from = archive_path(&self.path, index);
                if from.exists() {
                    let _ = fs::rename(&from, archive_path(&self.path, index + 1));
                }
            }
            if fs::rename(&self.path, archive_path(&self.path, 1)).is_err() {
                // Rename blocked (e.g. another handle on Windows): truncate in place.
                let _ = File::create(&self.path);
            }
        }
        self.file = open_append(&self.path).ok();
        self.size = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.len());
        if let (Some(component), Some(parent)) =
            (self.quota_component.as_deref(), self.path.parent())
        {
            sweep_component_quota(parent, component, self.max_dir_bytes, Some(&self.path));
        }
    }
}
