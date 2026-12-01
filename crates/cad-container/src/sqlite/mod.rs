//! Relational single-file `.aicad` SQLite storage engine with ACID incremental patches,
//! lightweight multi-branch exploration, streaming Zstd blobs, and node-level Merkle B-Rep caching.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use cad_ir::validate_graph;
use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::{
    AicadProject, ContainerError, FileIdentity, KclProjectionPolicy,
    detect::{JournalPolicy, SQLITE_APPLICATION_ID, is_reparse_or_symlink},
    directory_store::{DEFAULT_ENTRY_GRAPH, validate_manifest_paths},
    manifest::{self, DEFAULT_KCL_VIEW_PATH, SHARDED_ENTRY_GRAPH_PATH},
};

mod blobs;
mod branches;
mod cache;
mod oplog;
mod patch;
mod project_io;
mod schema;
mod types;

pub use patch::{apply_patch_in_place, apply_patch_in_place_with_expected_seq};
pub use types::{
    BranchInfo, BranchPurpose, BranchStatus, BranchUndoHistory, BundledRefEntry,
    CommittedBranchSnapshot, NodeBrepCacheEntry, OplogActor, OplogEntry, ProjectSnapshot,
    PromotionOptions, RedoEntry,
};

pub(crate) use blobs::{read_raw_blob_by_sha256, stream_blob_by_sha256};
pub(crate) use cache::{
    load_whole_graph_cache_from_conn, load_whole_graph_cache_metadata_from_conn,
};
pub(crate) use project_io::{
    load_branch_graph_from_conn, load_drawings_from_conn, load_engineering_from_conn,
    load_verification_report_from_conn, read_meta_row, redo_stack_table_exists,
};

use project_io::populate_initial_project;
use schema::{
    SCHEMA_DDL, SQLITE_USER_VERSION, configure_journal_pragmas, open_connection_with_journal_policy,
};

/// High-performance single-file SQLite `.aicad` container engine.
pub struct SqliteContainer {
    path: PathBuf,
    conn: Connection,
    // Release the registration after SQLite closes and cleans up its journals.
    _file_guard: OpenDatabase,
}

impl SqliteContainer {
    /// Create or overwrite a SQLite `.aicad` container from `project` with adaptive journal policy.
    pub fn create(path: &Path, project: &AicadProject) -> Result<Self, ContainerError> {
        Self::create_with_policy(path, project, JournalPolicy::Auto)
    }

    /// Create or overwrite a SQLite `.aicad` container from `project` with an explicit `JournalPolicy`.
    pub fn create_with_policy(
        path: &Path,
        project: &AicadProject,
        policy: JournalPolicy,
    ) -> Result<Self, ContainerError> {
        Self::create_with_policy_at(path, project, policy, unix_now_ms())
    }

    pub(crate) fn create_with_policy_at(
        path: &Path,
        project: &AicadProject,
        policy: JournalPolicy,
        now_ms: i64,
    ) -> Result<Self, ContainerError> {
        let started = Instant::now();
        let res = Self::create_with_policy_at_inner(path, project, policy, now_ms);
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(_) => cad_observe::tracing::info!(
                component = "cad-container.sqlite",
                operation = "create",
                path = %path.display(),
                duration_ms,
                "created sqlite container"
            ),
            Err(err) => {
                crate::log_container_error("cad-container.sqlite", "create", path, duration_ms, err)
            }
        }
        res
    }

    fn create_with_policy_at_inner(
        path: &Path,
        project: &AicadProject,
        policy: JournalPolicy,
        now_ms: i64,
    ) -> Result<Self, ContainerError> {
        let staging = Self::stage_project(path, project, policy, now_ms)?;
        let (target, file_guard) = {
            let mut open_databases = OpenDatabase::lock_registry()?;
            let (target, identity) = staging.publish(path, &open_databases)?;
            (target, OpenDatabase::register(&mut open_databases, identity))
        };
        let mut container = Self::open_registered(&target, policy, file_guard)?;
        container.path = path.to_owned();
        Ok(container)
    }

    /// Write and verify a complete SQLite container before publishing it at `path`.
    pub fn save_sqlite_checked(
        path: &Path,
        project: &AicadProject,
        policy: JournalPolicy,
    ) -> Result<(), ContainerError> {
        let staging = Self::stage_project(path, project, policy, unix_now_ms())?;
        let open_databases = OpenDatabase::lock_registry()?;
        staging.publish(path, &open_databases)?;
        Ok(())
    }

    fn stage_project(
        path: &Path,
        project: &AicadProject,
        policy: JournalPolicy,
        now_ms: i64,
    ) -> Result<StagedSqlite, ContainerError> {
        manifest::validate_versions(&project.manifest, project.graph.ir_schema_version)?;
        validate_graph(&project.graph)?;
        project.verify_all_blobs()?;

        let mut manifest = project.manifest.clone();
        if manifest
            .entry_graph
            .eq_ignore_ascii_case(SHARDED_ENTRY_GRAPH_PATH)
        {
            manifest.entry_graph = DEFAULT_ENTRY_GRAPH.to_owned();
        }
        match manifest.kcl_projection_policy {
            KclProjectionPolicy::OnDemandDynamic => {
                manifest.kcl_view = None;
            }
            KclProjectionPolicy::MaterializedSynced => {
                if project.kcl_view.is_some() {
                    manifest
                        .kcl_view
                        .get_or_insert_with(|| DEFAULT_KCL_VIEW_PATH.to_owned());
                } else {
                    manifest.kcl_view = None;
                }
            }
        }
        validate_manifest_paths(&manifest, false)?;

        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let staging = StagedSqlite::new(parent)?;
        let mut conn = Connection::open(&staging.0)?;
        conn.execute_batch(&format!(
            "PRAGMA page_size = 4096;
             PRAGMA application_id = {SQLITE_APPLICATION_ID};
             PRAGMA user_version = {SQLITE_USER_VERSION};
             PRAGMA foreign_keys = ON;"
        ))?;
        conn.execute_batch("PRAGMA synchronous = FULL;")?;
        conn.execute_batch(SCHEMA_DDL)?;
        populate_initial_project(&mut conn, &manifest, project, now_ms)?;
        configure_journal_pragmas(&conn, path, policy)?;
        let integrity: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if integrity != "ok" {
            return Err(io::Error::new(io::ErrorKind::InvalidData, integrity).into());
        }
        conn.close().map_err(|(_, err)| err)?;
        fs::OpenOptions::new()
            .write(true)
            .open(&staging.0)?
            .sync_all()?;

        Ok(staging)
    }

    /// Open an existing SQLite `.aicad` container with adaptive local `WAL` / network `DELETE` journal policy.
    pub fn open(path: &Path) -> Result<Self, ContainerError> {
        Self::open_with_policy(path, JournalPolicy::Auto)
    }

    /// Open an existing SQLite `.aicad` container with an explicit `JournalPolicy`.
    pub fn open_with_policy(path: &Path, policy: JournalPolicy) -> Result<Self, ContainerError> {
        let started = Instant::now();
        let res = Self::open_with_policy_inner(path, policy);
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(_) => cad_observe::tracing::info!(
                component = "cad-container.sqlite",
                operation = "open",
                path = %path.display(),
                duration_ms,
                "opened sqlite container"
            ),
            Err(err) => {
                crate::log_container_error("cad-container.sqlite", "open", path, duration_ms, err)
            }
        }
        res
    }

    fn open_with_policy_inner(path: &Path, policy: JournalPolicy) -> Result<Self, ContainerError> {
        let file_guard = {
            let mut open_databases = OpenDatabase::lock_registry()?;
            let meta = fs::symlink_metadata(path)?;
            if is_reparse_or_symlink(&meta) || !meta.is_file() {
                return Err(ContainerError::UnsafePath(path.display().to_string()));
            }
            OpenDatabase::register(&mut open_databases, FileIdentity::from_path(path)?)
        };
        Self::open_registered(path, policy, file_guard)
    }

    fn open_registered(
        path: &Path,
        policy: JournalPolicy,
        file_guard: OpenDatabase,
    ) -> Result<Self, ContainerError> {
        let conn = open_connection_with_journal_policy(path, policy)?;

        let app_id: i32 = conn.query_row("PRAGMA application_id;", [], |row| row.get(0))?;
        if app_id != SQLITE_APPLICATION_ID {
            return Err(ContainerError::UnsupportedFormat(
                path.display().to_string(),
            ));
        }

        let user_version: i32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
        if !(0..=SQLITE_USER_VERSION).contains(&user_version) {
            return Err(ContainerError::UnsupportedVersion {
                component: "sqlite container schema",
                found: u64::try_from(user_version).unwrap_or(u64::MAX),
                supported: SQLITE_USER_VERSION as u32,
            });
        }

        // Validate container_meta format and IR versions on open.
        let (format_version, ir_schema_version): (i64, i64) = conn
            .query_row(
                "SELECT format_version, ir_schema_version FROM container_meta WHERE singleton_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| ContainerError::MissingEntry("container_meta".to_owned()))?;
        manifest::validate_manifest_versions(format_version as u64, ir_schema_version as u64)?;

        Ok(Self {
            path: path.to_path_buf(),
            conn,
            _file_guard: file_guard,
        })
    }

    /// Path to the underlying SQLite file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Query the live SQLite `PRAGMA journal_mode` (`"wal"`, `"delete"`, etc.).
    pub fn effective_journal_mode(&self) -> Result<String, ContainerError> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        Ok(mode.to_ascii_lowercase())
    }
}

pub(crate) fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn commit_with_cancel(
    tx: Transaction<'_>,
    cancel_check: Option<&dyn Fn() -> bool>,
) -> Result<(), ContainerError> {
    if cancel_check.is_some_and(|check| check()) {
        tx.rollback()?;
        return Err(ContainerError::Cancelled);
    }
    tx.commit()?;
    Ok(())
}

struct StagedSqlite(PathBuf);

impl StagedSqlite {
    fn new(parent: &Path) -> io::Result<Self> {
        let mut nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        loop {
            let path = parent.join(format!(".tmp-{}-{nanos}", std::process::id()));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(Self(path)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => nanos += 1,
                Err(err) => return Err(err),
            }
        }
    }

    fn check_new_target(path: &Path) -> Result<(), ContainerError> {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            if optional_symlink_meta(&sidecar_path(path, suffix))?.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "SQLite output or its journal sidecar already exists",
                )
                .into());
            }
        }
        Ok(())
    }

    fn publish_new(self, path: &Path) -> Result<(), ContainerError> {
        Self::check_new_target(path)?;
        // Expose the complete file in one operation, without replacing a target
        // created by another process after the existence check.
        publish_without_replacing(&self.0, path)?;
        Ok(())
    }

    fn publish(
        self,
        path: &Path,
        open_databases: &HashMap<FileIdentity, usize>,
    ) -> Result<(PathBuf, FileIdentity), ContainerError> {
        let existing = optional_symlink_meta(path)?;
        let target = match existing {
            Some(ref meta) if is_reparse_or_symlink(meta) || !meta.is_file() => {
                return Err(ContainerError::UnsafePath(path.display().to_string()));
            }
            // Resolve spelling aliases before checking SQLite's path-keyed sidecars.
            Some(_) => fs::canonicalize(path)?,
            None => path.to_owned(),
        };
        // A rename can succeed through an alternate hardlink while SQLite has the
        // original name open. Compare identities under the same lock used by open.
        if existing.is_some() && open_databases.contains_key(&FileIdentity::from_path(&target)?) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "cannot replace an open SQLite container").into());
        }
        for suffix in ["-wal", "-shm", "-journal"] {
            if optional_symlink_meta(&sidecar_path(&target, suffix))?.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "cannot replace a SQLite container with journal sidecars",
                )
                .into());
            }
        }
        let identity = FileIdentity::from_path(&self.0)?;
        fs::rename(&self.0, &target)?;
        Ok((target, identity))
    }
}

#[cfg(not(windows))]
fn publish_without_replacing(source: &Path, target: &Path) -> io::Result<()> {
    fs::hard_link(source, target)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn publish_without_replacing(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(source: *const u16, target: *const u16, flags: u32) -> i32;
    }

    let name = target.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing SQLite output filename",
        )
    })?;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let source = fs::canonicalize(source)?;
    let target = fs::canonicalize(parent)?.join(name);
    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        let mut w: Vec<_> = path.as_os_str().encode_wide().collect();
        if w.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "NUL in SQLite output path",
            ));
        }
        w.push(0);
        Ok(w)
    };
    let source = wide(&source)?;
    let target = wide(&target)?;
    // SAFETY: Both arguments are live, NUL-terminated UTF-16 paths. Flags=0
    // disallows replacing an existing file or silently copying between volumes.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Drop for StagedSqlite {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(sidecar_path(&self.0, suffix));
        }
    }
}

static OPEN_DATABASES: LazyLock<Mutex<HashMap<FileIdentity, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct OpenDatabase(FileIdentity);

impl OpenDatabase {
    fn lock_registry() -> io::Result<MutexGuard<'static, HashMap<FileIdentity, usize>>> {
        OPEN_DATABASES.lock().map_err(|_| io::Error::other("open database registry is poisoned"))
    }

    fn register(open_databases: &mut HashMap<FileIdentity, usize>, identity: FileIdentity) -> Self {
        *open_databases.entry(identity).or_default() += 1;
        Self(identity)
    }
}

impl Drop for OpenDatabase {
    fn drop(&mut self) {
        if let Ok(mut open_databases) = OPEN_DATABASES.lock()
            && let std::collections::hash_map::Entry::Occupied(mut entry) = open_databases.entry(self.0)
        {
            *entry.get_mut() -= 1;
            if *entry.get() == 0 {
                entry.remove();
            }
        }
    }
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

fn optional_symlink_meta(path: &Path) -> Result<Option<fs::Metadata>, ContainerError> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn remove_wal_sidecars(path: &Path) {
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = fs::remove_file(PathBuf::from(wal));

    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = fs::remove_file(PathBuf::from(shm));
}
