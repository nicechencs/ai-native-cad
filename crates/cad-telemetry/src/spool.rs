//! Bounded, short-lived telemetry spool (`spool/`).
//!
//! Enforces SSOT defaults (4 MiB max, 48h TTL). Never creates `spool/` unless
//! [`SpoolStore::enqueue`] is called (which callers gate on `spool_allowed`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use cad_observe::schema_constants::observe_limits;
use serde::{Deserialize, Serialize};

use crate::atomic::write_file_atomic;
use crate::error::TelemetryError;

/// Configuration for [`SpoolStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpoolConfig {
    pub max_bytes: u64,
    pub ttl_seconds: u64,
}

impl Default for SpoolConfig {
    fn default() -> Self {
        Self {
            max_bytes: observe_limits::SPOOL_MAX_BYTES_DEFAULT,
            ttl_seconds: observe_limits::SPOOL_TTL_SECONDS_DEFAULT,
        }
    }
}

impl SpoolConfig {
    /// Load SSOT defaults with optional env overrides (`AICAD_TELEMETRY_SPOOL_MAX_BYTES` / `AICAD_TELEMETRY_SPOOL_TTL_SECONDS`).
    #[must_use]
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Ok(raw) = std::env::var("AICAD_TELEMETRY_SPOOL_MAX_BYTES")
            && let Ok(val) = raw.trim().parse::<u64>()
        {
            cfg.max_bytes = val;
        }
        if let Ok(raw) = std::env::var("AICAD_TELEMETRY_SPOOL_TTL_SECONDS")
            && let Ok(val) = raw.trim().parse::<u64>()
        {
            cfg.ttl_seconds = val;
        }
        cfg
    }
}

/// Metadata for one spooled OTLP payload file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolEntry {
    pub path: PathBuf,
    pub created_ms: u64,
    pub size_bytes: u64,
}

/// Summary statistics for the spool directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolStats {
    pub file_count: usize,
    pub total_bytes: u64,
}

/// Counts of entries purged during TTL / cap enforcement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolPurgeStats {
    pub expired_removed: usize,
    pub cap_evicted: usize,
    pub remaining_files: usize,
    pub remaining_bytes: u64,
}

/// File-backed bounded spool for queued OTLP JSON payloads.
#[derive(Debug, Clone)]
pub struct SpoolStore {
    dir: PathBuf,
    config: SpoolConfig,
}

impl SpoolStore {
    /// Construct a handle without touching the filesystem.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>, config: SpoolConfig) -> Self {
        Self {
            dir: dir.into(),
            config,
        }
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[must_use]
    pub fn config(&self) -> SpoolConfig {
        self.config
    }

    /// Inspect current spool size without creating `spool_dir`.
    pub fn stats(&self) -> Result<SpoolStats, TelemetryError> {
        let entries = self.list_entries()?;
        let total_bytes = entries.iter().map(|e| e.size_bytes).sum();
        Ok(SpoolStats {
            file_count: entries.len(),
            total_bytes,
        })
    }

    /// List spooled entries sorted oldest-first without creating `spool_dir`.
    pub fn list_entries(&self) -> Result<Vec<SpoolEntry>, TelemetryError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.dir)? {
            let entry = item?;
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() || !ft.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".otlp.json") {
                continue;
            }
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64);
            let created_ms = match (parse_created_ms_from_name(name), mtime_ms) {
                (Some(name_ms), Some(mtime)) => name_ms.min(mtime),
                (Some(name_ms), None) => name_ms,
                (None, Some(mtime)) => mtime,
                (None, None) => 0,
            };
            entries.push(SpoolEntry {
                path,
                created_ms,
                size_bytes: meta.len(),
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    /// Purge expired entries (`age > ttl_seconds`) and evict oldest entries exceeding `max_bytes`.
    pub fn purge_expired_and_enforce_cap(
        &self,
        now_ms: u64,
    ) -> Result<SpoolPurgeStats, TelemetryError> {
        if !self.dir.exists() {
            return Ok(SpoolPurgeStats::default());
        }
        let ttl_ms = self.config.ttl_seconds.saturating_mul(1_000);
        let entries = self.list_entries()?;
        let mut kept = Vec::with_capacity(entries.len());
        let mut expired_removed = 0_usize;

        for entry in entries {
            let age_ms = now_ms.saturating_sub(entry.created_ms);
            if age_ms > ttl_ms || (self.config.ttl_seconds == 0 && now_ms >= entry.created_ms) {
                let _ = fs::remove_file(&entry.path);
                expired_removed += 1;
            } else {
                kept.push(entry);
            }
        }

        let mut total_bytes: u64 = kept.iter().map(|e| e.size_bytes).sum();
        let mut cap_evicted = 0_usize;
        let mut idx = 0_usize;
        while total_bytes > self.config.max_bytes && idx < kept.len() {
            let _ = fs::remove_file(&kept[idx].path);
            total_bytes = total_bytes.saturating_sub(kept[idx].size_bytes);
            cap_evicted += 1;
            idx += 1;
        }
        let remaining_files = kept.len().saturating_sub(idx);

        Ok(SpoolPurgeStats {
            expired_removed,
            cap_evicted,
            remaining_files,
            remaining_bytes: total_bytes,
        })
    }

    /// Enqueue a serialized OTLP payload atomically, enforcing TTL and `max_bytes` cap.
    pub fn enqueue(&self, payload: &[u8], now_ms: u64) -> Result<PathBuf, TelemetryError> {
        let payload_len = payload.len() as u64;
        if payload_len > self.config.max_bytes {
            return Err(TelemetryError::PayloadTooLarge {
                size: payload.len(),
                max_bytes: self.config.max_bytes,
            });
        }

        let _ = self.purge_expired_and_enforce_cap(now_ms)?;
        let entries = self.list_entries()?;
        let mut total_bytes: u64 = entries.iter().map(|e| e.size_bytes).sum();
        for entry in &entries {
            if total_bytes.saturating_add(payload_len) <= self.config.max_bytes {
                break;
            }
            let _ = fs::remove_file(&entry.path);
            total_bytes = total_bytes.saturating_sub(entry.size_bytes);
        }

        static NEXT_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed) % 1_000_000;
        let pid = std::process::id();
        let file_name = format!("{now_ms:016}-{seq:06}-{pid}.otlp.json");
        let target = self.dir.join(file_name);
        write_file_atomic(&target, payload)?;
        Ok(target)
    }

    /// Remove a single successfully delivered spool entry.
    pub fn remove(&self, entry: &SpoolEntry) -> Result<(), TelemetryError> {
        match fs::remove_file(&entry.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(TelemetryError::Io(err)),
        }
    }

    /// Purge all spooled `.otlp.json` entries without creating `spool_dir`.
    pub fn clear_all(&self) -> Result<usize, TelemetryError> {
        if !self.dir.exists() {
            return Ok(0);
        }
        let entries = self.list_entries()?;
        let mut removed = 0_usize;
        for entry in &entries {
            self.remove(entry)?;
            removed += 1;
        }
        Ok(removed)
    }
}

fn parse_created_ms_from_name(name: &str) -> Option<u64> {
    let prefix = name.split('-').next()?;
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    prefix.parse::<u64>().ok()
}
