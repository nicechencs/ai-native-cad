//! Host-side native drag-and-drop event handling and single-use `.aicad` drop tickets.
//!
//! Absolute host paths never cross the IPC boundary into the webview: drag events emit only
//! sanitized leaf file names plus an opaque, short-lived `drop_id` ticket that the backend
//! redeems directly from disk.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{DragDropEvent, Emitter, Manager};

pub const FILE_DRAG_STATE_EVENT: &str = "aicad://file-drag-state";
pub const FILE_DROP_EVENT: &str = "aicad://file-drop";

const MAX_PENDING_DROPS: usize = 8;
const PENDING_DROP_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DroppedFileInfo {
    pub name: String,
    pub supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileDragStatePayload {
    pub phase: &'static str,
    pub files: Vec<DroppedFileInfo>,
    pub aicad_count: usize,
    pub total_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileDropPayload {
    pub drop_id: Option<String>,
    pub files: Vec<DroppedFileInfo>,
    pub aicad_count: usize,
    pub total_count: usize,
    pub primary_aicad_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DroppedFileTicket {
    pub source_path: PathBuf,
    pub leaf_name: String,
}

#[derive(Debug, Clone)]
struct StoredTicket {
    ticket: DroppedFileTicket,
    created_at: Instant,
}

#[derive(Default)]
struct PendingFileDropsInner {
    tickets: HashMap<String, StoredTicket>,
    order: VecDeque<String>,
}

pub struct PendingFileDrops {
    inner: Mutex<PendingFileDropsInner>,
    next_seq: AtomicU64,
}

impl Default for PendingFileDrops {
    fn default() -> Self {
        Self {
            inner: Mutex::new(PendingFileDropsInner::default()),
            next_seq: AtomicU64::new(1),
        }
    }
}

impl PendingFileDrops {
    pub fn register_drop(&self, paths: &[PathBuf]) -> FileDropPayload {
        self.register_drop_at(paths, Instant::now())
    }

    pub(crate) fn take_drop(&self, drop_id: &str) -> Result<DroppedFileTicket, String> {
        self.take_drop_at(drop_id, Instant::now())
    }

    pub(crate) fn register_drop_at(&self, paths: &[PathBuf], now: Instant) -> FileDropPayload {
        let mut files = Vec::with_capacity(paths.len());
        let mut aicad_count = 0usize;
        let mut primary_ticket: Option<DroppedFileTicket> = None;

        for path in paths {
            let cleaned = strip_verbatim_prefix(path);
            let leaf_opt = extract_leaf_name(&cleaned);
            let supported = leaf_opt
                .as_deref()
                .is_some_and(|leaf| crate::project_commands::validate_aicad_leaf_name(leaf).is_ok());
            if supported {
                aicad_count += 1;
                if primary_ticket.is_none()
                    && let Some(leaf_name) = leaf_opt.clone()
                {
                    primary_ticket = Some(DroppedFileTicket {
                        source_path: cleaned,
                        leaf_name,
                    });
                }
            }
            files.push(DroppedFileInfo {
                name: leaf_opt.unwrap_or_else(|| "未命名文件".to_owned()),
                supported,
            });
        }

        let total_count = files.len();
        let Some(ticket) = primary_ticket else {
            return FileDropPayload {
                drop_id: None,
                files,
                aicad_count,
                total_count,
                primary_aicad_name: None,
            };
        };

        let primary_aicad_name = Some(ticket.leaf_name.clone());
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let drop_id = format!("drop-{seq}-{nanos}");

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_expired(&mut guard, now);
        while guard.order.len() >= MAX_PENDING_DROPS {
            if let Some(oldest) = guard.order.pop_front() {
                guard.tickets.remove(&oldest);
            }
        }
        guard.order.push_back(drop_id.clone());
        guard.tickets.insert(
            drop_id.clone(),
            StoredTicket {
                ticket,
                created_at: now,
            },
        );

        FileDropPayload {
            drop_id: Some(drop_id),
            files,
            aicad_count,
            total_count,
            primary_aicad_name,
        }
    }

    pub(crate) fn take_drop_at(
        &self,
        drop_id: &str,
        now: Instant,
    ) -> Result<DroppedFileTicket, String> {
        let trimmed = drop_id.trim();
        if trimmed.is_empty() {
            return Err("拖入文件请求已过期或无效，请重新拖入 .aicad 文件".to_owned());
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_expired(&mut guard, now);
        guard.order.retain(|id| id != trimmed);
        guard
            .tickets
            .remove(trimmed)
            .map(|stored| stored.ticket)
            .ok_or_else(|| "拖入文件请求已过期或无效，请重新拖入 .aicad 文件".to_owned())
    }
}

fn prune_expired(inner: &mut PendingFileDropsInner, now: Instant) {
    inner.tickets.retain(|_, stored| {
        now.saturating_duration_since(stored.created_at) <= PENDING_DROP_TTL
    });
    inner.order.retain(|id| inner.tickets.contains_key(id));
}

pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    if let Some(raw) = path.to_str() {
        if raw.len() >= 8 && raw[..8].eq_ignore_ascii_case(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{}", &raw[8..]));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

pub(crate) fn extract_leaf_name(path: &Path) -> Option<String> {
    let cleaned = strip_verbatim_prefix(path);
    let leaf = cleaned
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)?;
    if leaf.is_empty() || leaf.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    Some(leaf)
}

pub fn summarize_drag_enter(paths: &[PathBuf]) -> FileDragStatePayload {
    let mut files = Vec::with_capacity(paths.len());
    let mut aicad_count = 0usize;

    for path in paths {
        let leaf_opt = extract_leaf_name(path);
        let supported = leaf_opt
            .as_deref()
            .is_some_and(|leaf| crate::project_commands::validate_aicad_leaf_name(leaf).is_ok());
        if supported {
            aicad_count += 1;
        }
        files.push(DroppedFileInfo {
            name: leaf_opt.unwrap_or_else(|| "未命名文件".to_owned()),
            supported,
        });
    }

    let total_count = files.len();
    FileDragStatePayload {
        phase: "enter",
        files,
        aicad_count,
        total_count,
    }
}

pub fn handle_drag_drop_event<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    event: &DragDropEvent,
) {
    match event {
        DragDropEvent::Enter { paths, .. } => {
            let payload = summarize_drag_enter(paths);
            let _ = app.emit(FILE_DRAG_STATE_EVENT, payload);
        }
        DragDropEvent::Over { .. } => {}
        DragDropEvent::Leave => {
            let _ = app.emit(
                FILE_DRAG_STATE_EVENT,
                FileDragStatePayload {
                    phase: "leave",
                    files: Vec::new(),
                    aicad_count: 0,
                    total_count: 0,
                },
            );
        }
        DragDropEvent::Drop { paths, .. } => {
            let payload = app.state::<PendingFileDrops>().register_drop(paths);
            let _ = app.emit(FILE_DROP_EVENT, payload);
        }
        _ => {}
    }
}
