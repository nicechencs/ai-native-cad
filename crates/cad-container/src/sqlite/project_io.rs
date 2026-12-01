use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs, io,
    io::Write as _,
    path::Path,
};

use cad_ir::{
    AngleUnit, BlobHandle, BlobManifestEntry, CanonicalGraph, ExternalRefDef, ExternalRefId,
    IrNode, IrType, IrValue, LengthUnit, NodeId, NodeKind, NodeState, ParamId, ParameterDef,
    PayloadPolicy, UnitSystem, VerificationReport, compute_node_merkle_hashes, validate_graph,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    AicadProject, AppearanceOverride, BomItem, ContainerError, ContainerManifest, DocumentKind,
    DrawingSheet, EngineeringMetadata, KclProjectionPolicy, KernelFingerprint, PmiAnnotation,
    blobs::{checked_blob_path, compute_sha256_hex},
    detect::JournalPolicy,
};

use super::{
    CommittedBranchSnapshot, OplogEntry, ProjectSnapshot, SqliteContainer, StagedSqlite,
    blobs::{
        blob_kind_str, compress_payload, parse_blob_kind, read_raw_blob_by_sha256,
        stream_blob_by_sha256, upsert_content_addressed_blob_at,
    },
    branches::ensure_branch_exists,
    cache::load_whole_graph_cache_from_conn,
    schema::VERIFICATION_REPORTS_DDL,
    unix_now_ms,
};

impl AicadProject {
    /// Save this project as a single-file SQLite `.aicad` container using adaptive journal policy.
    pub fn save_sqlite(&self, path: &Path) -> Result<(), ContainerError> {
        self.save_sqlite_with_policy(path, JournalPolicy::Auto)
    }

    /// Save this project as a single-file SQLite `.aicad` container with an explicit `JournalPolicy`.
    pub fn save_sqlite_with_policy(
        &self,
        path: &Path,
        policy: JournalPolicy,
    ) -> Result<(), ContainerError> {
        SqliteContainer::save_sqlite_checked(path, self, policy)
    }

    /// Serialize this project as deterministic standalone single-file SQLite container bytes.
    pub fn to_sqlite_bytes(&self) -> Result<Vec<u8>, ContainerError> {
        let staging = SqliteContainer::stage_project(
            &std::env::temp_dir().join("serialize.sqlite"),
            self,
            JournalPolicy::SafeRollback,
            0,
        )?;
        Ok(fs::read(&staging.0)?)
    }

    /// Load an `AicadProject` from its active branch in a SQLite `.aicad` container.
    pub fn load_sqlite(path: &Path) -> Result<Self, ContainerError> {
        let container = SqliteContainer::open(path)?;
        container.load_project()
    }
}

impl SqliteContainer {
    pub(crate) fn load_project_metadata(
        conn: &Connection,
        meta: &MetaRow,
    ) -> Result<AicadProject, ContainerError> {
        let materialized = meta.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced;
        let manifest = meta.manifest();
        let branch = &meta.active_branch;
        let mut project =
            AicadProject::new(manifest, super::load_branch_graph_from_conn(conn, branch)?);
        if materialized {
            project.kcl_view = meta.kcl_view_text.clone();
        }
        project.engineering = super::load_engineering_from_conn(conn, branch)?;
        project.drawings = super::load_drawings_from_conn(conn, branch)?;
        project.verification_report = super::load_verification_report_from_conn(conn, branch)?;
        Ok(project)
    }

    /// Reconstruct the full `AicadProject` for the currently active branch (streaming & verifying all blobs).
    pub fn load_project(&self) -> Result<AicadProject, ContainerError> {
        let tx = self.conn.unchecked_transaction()?;
        let meta = read_meta_row(&tx)?;
        let mut project = Self::load_project_metadata(&tx, &meta)?;
        project.blobs = load_graph_blobs_from_conn(&tx, &project.graph)?;
        project.last_known_good = load_whole_graph_cache_from_conn(&tx, &meta.active_branch)?;
        if let Some(cadpack_sha) = meta.cadpack_sha256 {
            project.cadpack_bytes = Some(read_raw_blob_by_sha256(&tx, &cadpack_sha)?);
        }
        tx.commit()?;
        Ok(project)
    }

    /// Read a named branch (or the active branch) and its verified blobs in one deferred transaction.
    pub fn load_project_snapshot(
        &mut self,
        branch_opt: Option<&str>,
    ) -> Result<ProjectSnapshot, ContainerError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        let active_branch = super::branches::active_branch_from_conn(&tx)?;
        let branch = branch_opt.unwrap_or(&active_branch).to_owned();
        let (graph, head_seq) = load_branch_graph_with_seq_from_conn(&tx, &branch)?;
        let blobs = load_graph_blobs_from_conn(&tx, &graph)?;
        tx.commit()?;
        Ok(ProjectSnapshot {
            active_branch,
            branch,
            head_seq,
            graph,
            blobs,
        })
    }

    /// Create an initial document and capture its receipt before publishing the project file.
    pub fn create_document_snapshot(
        path: &Path,
        project: &AicadProject,
        out_snapshot: Option<&Path>,
    ) -> Result<CommittedBranchSnapshot, ContainerError> {
        if let Some(out) = out_snapshot
            && crate::same_target_path(path, out)?
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "snapshot must differ from the project file",
            )
            .into());
        }
        let project_file = Self::stage_project(path, project, JournalPolicy::Auto, unix_now_ms())?;
        let (receipt, export) = {
            // No other connection can write the private staging file. In particular,
            // never reopen the public path after it has been published.
            let staged = Self::open(&project_file.0)?;
            let tx = staged.conn.unchecked_transaction()?;
            let receipt = staged.read_document_snapshot(None)?;
            let export = stage_clean_snapshot(&tx, out_snapshot)?;
            tx.commit()?;
            (receipt, export)
        };
        project_file.publish_new(path)?;
        publish_clean_snapshot(export, out_snapshot)?;
        Ok(receipt)
    }

    /// Read the active graph, manifest and undo history from one SQLite snapshot.
    pub fn load_document_snapshot(&self) -> Result<CommittedBranchSnapshot, ContainerError> {
        self.load_document_snapshot_inner(false)
    }

    /// Read a document snapshot and verify its graph blobs before releasing the read transaction.
    pub fn load_verified_document_snapshot(
        &self,
    ) -> Result<CommittedBranchSnapshot, ContainerError> {
        self.load_document_snapshot_inner(true)
    }

    fn load_document_snapshot_inner(
        &self,
        verify_blobs: bool,
    ) -> Result<CommittedBranchSnapshot, ContainerError> {
        let tx = self.conn.unchecked_transaction()?;
        let snapshot = self.read_document_snapshot(None)?;
        if verify_blobs {
            load_graph_blobs_from_conn(&tx, &snapshot.graph)?;
        }
        tx.commit()?;
        Ok(snapshot)
    }

    // Call only inside a transaction on self.conn so history and graph see the same head.
    pub(super) fn read_document_snapshot(
        &self,
        entry: Option<OplogEntry>,
    ) -> Result<CommittedBranchSnapshot, ContainerError> {
        let meta = read_meta_row(&self.conn)?;
        let branch = &meta.active_branch;
        let graph = load_branch_graph_from_conn(&self.conn, branch)?;
        crate::lazy::validate_blob_manifest_paths(&graph)?;
        let history = self.branch_undo_history(branch)?;
        let oplog_len = self.conn.query_row(
            "SELECT COUNT(*) FROM oplog WHERE branch_name = ?1",
            [branch],
            |row| row.get(0),
        )?;
        let manifest = meta.manifest();
        let kcl_view = (manifest.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced)
            .then_some(meta.kcl_view_text)
            .flatten();
        Ok(CommittedBranchSnapshot {
            entry,
            graph,
            history,
            oplog_len,
            manifest,
            kcl_view,
            branch: meta.active_branch,
        })
    }

    /// Load the active project metadata and graph without materializing any binary payloads.
    pub fn load_project_lazy(&self) -> Result<AicadProject, ContainerError> {
        let tx = self.conn.unchecked_transaction()?;
        let meta = read_meta_row(&tx)?;
        let project = Self::load_project_metadata(&tx, &meta)?;
        crate::lazy::validate_blob_manifest_paths(&project.graph)?;
        tx.commit()?;
        Ok(project)
    }

    /// Stream and verify a single graph blob by its relative path on the active branch.
    pub fn load_blob_on_demand(&self, relative_path: &str) -> Result<Vec<u8>, ContainerError> {
        let path = checked_blob_path(relative_path)?;
        let tx = self.conn.unchecked_transaction()?;
        let (sha256, byte_len) = {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT sha256, byte_len FROM graph_blobs
                 WHERE branch_name = (SELECT active_branch FROM container_meta WHERE singleton_id = 1)
                   AND relative_path = ?1",
            )?;
            let mut rows = stmt.query([&path])?;
            let row = rows
                .next()?
                .ok_or_else(|| ContainerError::MissingBlob(path.clone()))?;
            let entry = (row.get::<_, String>(0)?, row.get::<_, i64>(1)?);
            if rows.next()?.is_some() {
                return Err(ContainerError::BlobHashMismatch { path });
            }
            entry
        };
        let mut bytes = Vec::new();
        stream_blob_by_sha256(&tx, &sha256, byte_len as u64, &path, &mut bytes)?;
        tx.commit()?;
        Ok(bytes)
    }

    /// Load and verify the blobs referenced by a graph using this container's connection.
    pub fn load_graph_blobs(
        &self,
        graph: &CanonicalGraph,
    ) -> Result<BTreeMap<String, Vec<u8>>, ContainerError> {
        load_graph_blobs_from_conn(&self.conn, graph)
    }

    /// Load the `CanonicalGraph` of the active branch.
    pub fn load_active_graph(&self) -> Result<CanonicalGraph, ContainerError> {
        let branch = self.active_branch()?;
        load_branch_graph_from_conn(&self.conn, &branch)
    }

    /// Load the `CanonicalGraph` of any named branch.
    pub fn load_branch_graph(&self, branch_name: &str) -> Result<CanonicalGraph, ContainerError> {
        ensure_branch_exists(&self.conn, branch_name)?;
        load_branch_graph_from_conn(&self.conn, branch_name)
    }

    /// Atomically load both the `CanonicalGraph` and `head_seq` of `branch_name`
    /// inside a single snapshot read transaction.
    pub fn load_branch_graph_with_seq(
        &self,
        branch_name: &str,
    ) -> Result<(CanonicalGraph, i64), ContainerError> {
        let tx = self.conn.unchecked_transaction()?;
        let snapshot = load_branch_graph_with_seq_from_conn(&tx, branch_name)?;
        tx.commit()?;
        Ok(snapshot)
    }

    /// Persist or replace the latest tri-state [`VerificationReport`] on `branch_opt`
    /// (defaulting to the active branch) inside an ACID transaction.
    pub fn save_verification_report(
        &mut self,
        report: &VerificationReport,
        branch_opt: Option<&str>,
    ) -> Result<(), ContainerError> {
        self.conn.execute_batch(VERIFICATION_REPORTS_DDL)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let branch_name = match branch_opt {
            Some(name) => {
                ensure_branch_exists(&tx, name)?;
                name.to_owned()
            }
            None => tx.query_row(
                "SELECT active_branch FROM container_meta WHERE singleton_id = 1",
                [],
                |row| row.get::<_, String>(0),
            )?,
        };
        let now_ms = unix_now_ms();
        upsert_verification_report_row(&tx, &branch_name, report, now_ms)?;
        tx.execute(
            "UPDATE container_meta SET updated_at_ms = ?1 WHERE singleton_id = 1",
            params![now_ms],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Load the latest persisted [`VerificationReport`] for `branch_opt`
    /// (defaulting to the active branch), or `None` if no report has been stored.
    pub fn load_verification_report(
        &self,
        branch_opt: Option<&str>,
    ) -> Result<Option<VerificationReport>, ContainerError> {
        let branch_name = match branch_opt {
            Some(name) => {
                ensure_branch_exists(&self.conn, name)?;
                name.to_owned()
            }
            None => self.active_branch()?,
        };
        load_verification_report_from_conn(&self.conn, &branch_name)
    }

    /// Update the persisted semantic [`DocumentKind`] (`part` or `assembly`) in place.
    pub fn set_document_kind(&mut self, kind: DocumentKind) -> Result<(), ContainerError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        set_document_kind_in_tx(&tx, kind)?;
        tx.commit()?;
        Ok(())
    }

    /// Delete any persisted [`VerificationReport`] on `branch_opt` (defaulting to active branch).
    pub fn clear_verification_report(
        &mut self,
        branch_opt: Option<&str>,
    ) -> Result<(), ContainerError> {
        if !verification_reports_table_exists(&self.conn)? {
            return Ok(());
        }
        let branch_name = match branch_opt {
            Some(name) => {
                ensure_branch_exists(&self.conn, name)?;
                name.to_owned()
            }
            None => self.active_branch()?,
        };
        self.conn.execute(
            "DELETE FROM verification_reports WHERE branch_name = ?1",
            params![branch_name],
        )?;
        Ok(())
    }
}

pub(super) fn stage_clean_snapshot(
    conn: &Connection,
    out: Option<&Path>,
) -> Result<Option<StagedSqlite>, ContainerError> {
    let Some(out) = out else { return Ok(None) };
    StagedSqlite::check_new_target(out)?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = StagedSqlite::new(parent)?;
    {
        let mut file = fs::OpenOptions::new().write(true).open(&staging.0)?;
        write_sqlite_image(conn, &mut file)?;
        file.sync_all()?;
    }
    let copy = Connection::open_with_flags(&staging.0, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = copy.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SQLite snapshot failed quick_check",
        )
        .into());
    }
    Ok(Some(staging))
}

pub(super) fn publish_clean_snapshot(
    staging: Option<StagedSqlite>,
    out: Option<&Path>,
) -> Result<(), ContainerError> {
    if let (Some(staging), Some(out)) = (staging, out) {
        staging.publish_new(out).map_err(|err| {
            io::Error::other(format!(
                "project committed, but could not publish SQLite snapshot: {err}"
            ))
        })?;
    }
    Ok(())
}

// VACUUM INTO cannot run in a write transaction and the backup API returns BUSY
// when its source connection is writing. Serialization reads the connection's
// pager, including its uncommitted pages, instead of the possibly stale main file.
#[allow(unsafe_code)]
fn write_sqlite_image(conn: &Connection, file: &mut fs::File) -> io::Result<()> {
    use rusqlite::ffi;
    use std::ptr::NonNull;

    struct Image(NonNull<u8>);
    impl Drop for Image {
        fn drop(&mut self) {
            // SAFETY: sqlite3_serialize with flags=0 transfers a sqlite3_malloc allocation.
            unsafe { ffi::sqlite3_free(self.0.as_ptr().cast()) };
        }
    }

    let mut len = 0;
    // SAFETY: conn is live and not used concurrently, and len and the schema name
    // remain valid for the duration of the call. No SQLite-owned pointer is borrowed.
    let ptr = unsafe { ffi::sqlite3_serialize(conn.handle(), c"main".as_ptr(), &mut len, 0) };
    let image = Image(
        NonNull::new(ptr)
            .ok_or_else(|| io::Error::other("SQLite snapshot serialization failed"))?,
    );
    let len = isize::try_from(len)
        .ok()
        .filter(|n| *n >= 100)
        .ok_or_else(|| io::Error::other("invalid SQLite snapshot size"))? as usize;
    // SAFETY: a non-null serialization result owns len initialized bytes; Image
    // keeps the allocation alive until the last use of this slice.
    let bytes = unsafe { std::slice::from_raw_parts(image.0.as_ptr(), len) };
    // The image includes all committed and staged pages, so no WAL is needed.
    // Set both SQLite header format versions (bytes 18 and 19) to rollback mode.
    file.write_all(&bytes[..18])?;
    file.write_all(&[1, 1])?;
    file.write_all(&bytes[20..])
}

pub(super) fn set_document_kind_in_tx(
    conn: &Connection,
    kind: DocumentKind,
) -> Result<(), ContainerError> {
    if !container_meta_has_column(conn, "document_kind")? {
        conn.execute_batch(
            "ALTER TABLE container_meta
             ADD COLUMN document_kind TEXT NOT NULL DEFAULT 'part'
             CHECK (document_kind IN ('part', 'assembly'));",
        )?;
    }
    conn.execute(
        "UPDATE container_meta SET document_kind = ?1, updated_at_ms = ?2
         WHERE singleton_id = 1 AND document_kind <> ?1",
        params![kind.as_str(), unix_now_ms()],
    )?;
    Ok(())
}

fn load_branch_graph_with_seq_from_conn(
    conn: &Connection,
    branch_name: &str,
) -> Result<(CanonicalGraph, i64), ContainerError> {
    let head_seq = super::branches::branch_head_from_conn(conn, branch_name)?;
    let graph = load_branch_graph_from_conn(conn, branch_name)?;
    Ok((graph, head_seq))
}

fn load_graph_blobs_from_conn(
    conn: &Connection,
    graph: &CanonicalGraph,
) -> Result<BTreeMap<String, Vec<u8>>, ContainerError> {
    if graph.blobs.is_empty() {
        return Ok(BTreeMap::new());
    }

    let mut blobs = BTreeMap::new();
    for entry in graph.blobs.values() {
        let path = checked_blob_path(&entry.relative_path)?;
        match blobs.entry(path) {
            Entry::Vacant(slot) => {
                let mut bytes = Vec::new();
                stream_blob_by_sha256(conn, &entry.sha256, entry.byte_len, slot.key(), &mut bytes)?;
                slot.insert(bytes);
            }
            Entry::Occupied(slot) => {
                let bytes = slot.get();
                if bytes.len() as u64 != entry.byte_len || compute_sha256_hex(bytes) != entry.sha256
                {
                    return Err(ContainerError::BlobHashMismatch {
                        path: slot.key().clone(),
                    });
                }
            }
        }
    }
    Ok(blobs)
}

pub(crate) struct MetaRow {
    pub(crate) format_version: u32,
    pub(crate) ir_schema_version: u32,
    pub(crate) project_name: String,
    pub(crate) document_kind: DocumentKind,
    pub(crate) kernel: KernelFingerprint,
    pub(crate) entry_graph: String,
    pub(crate) kcl_view_path: Option<String>,
    pub(crate) active_branch: String,
    pub(crate) kcl_projection_policy: KclProjectionPolicy,
    pub(crate) kcl_view_text: Option<String>,
    pub(crate) cadpack_sha256: Option<String>,
}

impl MetaRow {
    fn manifest(&self) -> ContainerManifest {
        ContainerManifest {
            format_version: self.format_version,
            ir_schema_version: self.ir_schema_version,
            project_name: self.project_name.clone(),
            document_kind: self.document_kind,
            created_with_kernel: self.kernel.clone(),
            entry_graph: self.entry_graph.clone(),
            kcl_view: (self.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced)
                .then(|| self.kcl_view_path.clone())
                .flatten(),
            kcl_projection_policy: self.kcl_projection_policy,
        }
    }
}

fn container_meta_has_column(conn: &Connection, column: &str) -> Result<bool, ContainerError> {
    let mut stmt = conn.prepare("PRAGMA table_info(container_meta)")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn read_meta_row(conn: &Connection) -> Result<MetaRow, ContainerError> {
    let has_document_kind = container_meta_has_column(conn, "document_kind")?;
    let sql = if has_document_kind {
        "SELECT format_version, ir_schema_version, project_name, kernel_id, kernel_version,
                entry_graph, kcl_view_path, active_branch, kcl_projection_policy,
                kcl_view_text, cadpack_sha256, document_kind
         FROM container_meta WHERE singleton_id = 1"
    } else {
        "SELECT format_version, ir_schema_version, project_name, kernel_id, kernel_version,
                entry_graph, kcl_view_path, active_branch, kcl_projection_policy,
                kcl_view_text, cadpack_sha256, 'part' AS document_kind
         FROM container_meta WHERE singleton_id = 1"
    };
    conn.query_row(sql, [], |row| {
        let policy_str: String = row.get(8)?;
        let kind_str: String = row.get(11)?;
        Ok(MetaRow {
            format_version: row.get::<_, i64>(0)? as u32,
            ir_schema_version: row.get::<_, i64>(1)? as u32,
            project_name: row.get(2)?,
            document_kind: DocumentKind::parse_str(&kind_str).unwrap_or_default(),
            kernel: KernelFingerprint {
                kernel_id: row.get(3)?,
                kernel_version: row.get(4)?,
            },
            entry_graph: row.get(5)?,
            kcl_view_path: row.get(6)?,
            active_branch: row.get(7)?,
            kcl_projection_policy: KclProjectionPolicy::parse_str(&policy_str).unwrap_or_default(),
            kcl_view_text: row.get(9)?,
            cadpack_sha256: row.get(10)?,
        })
    })
    .optional()?
    .ok_or_else(|| ContainerError::MissingEntry("container_meta".to_owned()))
}

pub(super) fn populate_initial_project(
    conn: &mut Connection,
    manifest: &ContainerManifest,
    project: &AicadProject,
    now_ms: i64,
) -> Result<(), ContainerError> {
    let merkle_hashes = compute_node_merkle_hashes(&project.graph)?;
    let branch_name = "main";
    let length_unit = length_unit_str(project.graph.units.length);
    let angle_unit = angle_unit_str(project.graph.units.angle);
    let units_json = serde_json::to_string(&project.graph.units)?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let cadpack_sha256 = if let Some(cadpack_bytes) = &project.cadpack_bytes {
        let sha = compute_sha256_hex(cadpack_bytes);
        upsert_content_addressed_blob_at(
            &tx,
            &sha,
            "__cadpack__",
            branch_name,
            "cadpack",
            "cache/scene.cadpack",
            cadpack_bytes,
            now_ms,
        )?;
        Some(sha)
    } else {
        None
    };

    let kcl_view_text = if manifest.kcl_projection_policy == KclProjectionPolicy::MaterializedSynced
    {
        project.kcl_view.as_deref()
    } else {
        None
    };

    tx.execute(
        "INSERT INTO container_meta (
            singleton_id, format_version, ir_schema_version, project_name, document_kind,
            kernel_id, kernel_version, entry_graph, kcl_view_path, graph_id,
            length_unit, angle_unit, active_branch, kcl_projection_policy,
            kcl_view_text, cadpack_sha256, created_at_ms, updated_at_ms
         ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)",
        params![
            i64::from(manifest.format_version),
            i64::from(manifest.ir_schema_version),
            manifest.project_name,
            manifest.document_kind.as_str(),
            manifest.created_with_kernel.kernel_id,
            manifest.created_with_kernel.kernel_version,
            manifest.entry_graph,
            manifest.kcl_view,
            project.graph.graph_id,
            length_unit,
            angle_unit,
            branch_name,
            manifest.kcl_projection_policy.as_str(),
            kcl_view_text,
            cadpack_sha256,
            now_ms,
        ],
    )?;

    tx.execute(
        "INSERT INTO branches (
            branch_name, head_seq, base_branch, base_seq, purpose, status,
            gate_score, graph_id, length_unit, angle_unit, units_json, created_at_ms
         ) VALUES (?1, 0, NULL, NULL, 'main', 'active', NULL, ?2, ?3, ?4, ?5, ?6)",
        params![
            branch_name,
            project.graph.graph_id,
            length_unit,
            angle_unit,
            units_json,
            now_ms,
        ],
    )?;

    for param in project.graph.parameters.values() {
        upsert_parameter_row(&tx, branch_name, param)?;
    }

    for node in project.graph.nodes.values() {
        let merkle = &merkle_hashes[&node.id];
        insert_node_row(&tx, branch_name, node, merkle)?;
    }

    for (ordinal, output_id) in project.graph.outputs.iter().enumerate() {
        tx.execute(
            "INSERT INTO graph_outputs (branch_name, ordinal, node_id) VALUES (?1, ?2, ?3)",
            params![branch_name, ordinal as i64, output_id.0],
        )?;
    }

    for ext_ref in project.graph.external_refs.values() {
        upsert_external_ref_row(&tx, branch_name, ext_ref)?;
    }

    for blob_entry in project.graph.blobs.values() {
        let bytes = &project.blobs[&blob_entry.relative_path];
        upsert_content_addressed_blob_at(
            &tx,
            &blob_entry.sha256,
            &blob_entry.handle.0,
            branch_name,
            blob_kind_str(blob_entry.kind),
            &blob_entry.relative_path,
            bytes,
            now_ms,
        )?;
        tx.execute(
            "INSERT INTO graph_blobs (branch_name, handle, blob_kind, sha256, byte_len, relative_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                branch_name,
                blob_entry.handle.0,
                blob_kind_str(blob_entry.kind),
                blob_entry.sha256,
                blob_entry.byte_len as i64,
                blob_entry.relative_path,
            ],
        )?;
    }

    for (ordinal, pmi) in project.engineering.pmi.iter().enumerate() {
        tx.execute(
            "INSERT INTO engineering_meta (branch_name, category, ordinal, record_key, topo_ref_json, record_json)
             VALUES (?1, 'pmi', ?2, ?3, ?4, ?5)",
            params![
                branch_name,
                ordinal as i64,
                pmi.id,
                serde_json::to_string(&pmi.target)?,
                serde_json::to_string(pmi)?,
            ],
        )?;
    }
    for (ordinal, appearance) in project.engineering.appearances.iter().enumerate() {
        tx.execute(
            "INSERT INTO engineering_meta (branch_name, category, ordinal, record_key, topo_ref_json, record_json)
             VALUES (?1, 'appearance', ?2, ?3, ?4, ?5)",
            params![
                branch_name,
                ordinal as i64,
                format!("appearance_{ordinal}"),
                serde_json::to_string(&appearance.target)?,
                serde_json::to_string(appearance)?,
            ],
        )?;
    }
    for (ordinal, bom) in project.engineering.bom.iter().enumerate() {
        tx.execute(
            "INSERT INTO engineering_meta (branch_name, category, ordinal, record_key, topo_ref_json, record_json)
             VALUES (?1, 'bom', ?2, ?3, NULL, ?4)",
            params![
                branch_name,
                ordinal as i64,
                bom.part_number,
                serde_json::to_string(bom)?,
            ],
        )?;
    }

    for (id, sheet) in &project.drawings {
        let expected_path = crate::directory_store::drawing_path(id)?;
        if sheet.sheet_id != *id {
            return Err(ContainerError::DrawingIdMismatch {
                path: expected_path,
                sheet_id: sheet.sheet_id.clone(),
            });
        }
        tx.execute(
            "INSERT INTO drawing_sheets (branch_name, sheet_id, title, paper_size, views_json, dimensions_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                branch_name,
                sheet.sheet_id,
                sheet.title,
                sheet.paper_size,
                serde_json::to_string(&sheet.views)?,
                serde_json::to_string(&sheet.dimensions)?,
            ],
        )?;
    }

    if let Some(cache) = &project.last_known_good {
        let (compression, stored) = compress_payload(&cache.brep_bytes)?;
        tx.execute(
            "INSERT INTO whole_graph_brep_cache (
                branch_name, kernel_id, kernel_version, graph_sha256,
                compression, uncompressed_len, brep_payload
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                branch_name,
                cache.kernel.kernel_id,
                cache.kernel.kernel_version,
                cache.graph_sha256,
                compression,
                cache.brep_bytes.len() as i64,
                stored,
            ],
        )?;
    }

    if let Some(report) = &project.verification_report {
        upsert_verification_report_row(&tx, branch_name, report, now_ms)?;
    }

    tx.commit()?;
    Ok(())
}

pub(crate) fn load_branch_graph_from_conn(
    conn: &Connection,
    branch_name: &str,
) -> Result<CanonicalGraph, ContainerError> {
    let mut graph = load_stored_branch_graph(conn, branch_name)?;
    graph.evaluate_formulas()?;
    Ok(graph)
}

// Patches need the persisted values to detect legacy formula values normalized on load.
pub(super) fn load_stored_branch_graph(
    conn: &Connection,
    branch_name: &str,
) -> Result<CanonicalGraph, ContainerError> {
    let ir_schema_version: u32 = conn.query_row(
        "SELECT ir_schema_version FROM container_meta WHERE singleton_id = 1",
        [],
        |row| Ok(row.get::<_, i64>(0)? as u32),
    )?;
    let (graph_id, units_json): (String, String) = conn
        .query_row(
            "SELECT graph_id, units_json FROM branches WHERE branch_name = ?1",
            params![branch_name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| ContainerError::UnknownBranch(branch_name.to_owned()))?;
    let units: UnitSystem = serde_json::from_str(&units_json)?;

    let mut parameters = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT param_name, ir_type, value_json, formula
             FROM graph_parameters WHERE branch_name = ?1 ORDER BY param_name ASC",
        )?;
        let rows = stmt.query_map(params![branch_name], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        for row in rows {
            let (param_name, ir_type_str, value_json, formula) = row?;
            let ir_type: IrType = serde_json::from_str(&ir_type_str)?;
            let value: IrValue = serde_json::from_str(&value_json)?;
            parameters.insert(
                param_name.clone(),
                ParameterDef {
                    name: ParamId(param_name),
                    ir_type,
                    value,
                    formula,
                },
            );
        }
    }

    let mut blobs = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT handle, blob_kind, sha256, byte_len, relative_path
             FROM graph_blobs WHERE branch_name = ?1 ORDER BY handle ASC",
        )?;
        let rows = stmt.query_map(params![branch_name], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (handle, kind_str, sha256, byte_len, relative_path) = row?;
            blobs.insert(
                handle.clone(),
                BlobManifestEntry {
                    handle: BlobHandle(handle),
                    kind: parse_blob_kind(&kind_str)?,
                    sha256,
                    byte_len: byte_len as u64,
                    relative_path,
                },
            );
        }
    }

    let mut external_refs = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT ref_id, container_path, expected_sha256, target_graph_id, payload_policy, overrides_json
             FROM graph_external_refs WHERE branch_name = ?1 ORDER BY ref_id ASC",
        )?;
        let rows = stmt.query_map(params![branch_name], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (
                ref_id,
                container_path,
                expected_sha256,
                target_graph_id,
                policy_str,
                overrides_json,
            ) = row?;
            let payload_policy = match policy_str.as_str() {
                "deferred_payload" => PayloadPolicy::DeferredPayload,
                _ => PayloadPolicy::Eager,
            };
            let overrides: BTreeMap<String, IrValue> = serde_json::from_str(&overrides_json)?;
            external_refs.insert(
                ref_id.clone(),
                ExternalRefDef {
                    ref_id: ExternalRefId(ref_id),
                    container_path,
                    expected_sha256,
                    target_graph_id,
                    payload_policy,
                    overrides,
                },
            );
        }
    }

    let mut nodes = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT node_id, name, kind_json, inputs_json, output_type,
                    state_json, kernel_op_version, metadata_json
             FROM graph_nodes WHERE branch_name = ?1 ORDER BY node_id ASC",
        )?;
        let rows = stmt.query_map(params![branch_name], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;
        for row in rows {
            let (
                node_id,
                name,
                kind_json,
                inputs_json,
                output_type_json,
                state_json,
                kernel_op_version,
                metadata_json,
            ) = row?;
            let kind: NodeKind = serde_json::from_str(&kind_json)?;
            let inputs: BTreeMap<String, IrValue> = serde_json::from_str(&inputs_json)?;
            let output_type: IrType = serde_json::from_str(&output_type_json)?;
            let state: NodeState = serde_json::from_str(&state_json)?;
            let metadata: BTreeMap<String, String> = serde_json::from_str(&metadata_json)?;
            nodes.insert(
                node_id.clone(),
                IrNode {
                    id: NodeId(node_id),
                    name,
                    kind,
                    inputs,
                    output_type,
                    state,
                    kernel_op_version,
                    metadata,
                },
            );
        }
    }

    let mut outputs = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT node_id FROM graph_outputs WHERE branch_name = ?1 ORDER BY ordinal ASC",
        )?;
        let rows = stmt.query_map(params![branch_name], |row| row.get::<_, String>(0))?;
        for row in rows {
            outputs.push(NodeId(row?));
        }
    }

    let graph = CanonicalGraph {
        ir_schema_version,
        graph_id,
        units,
        parameters,
        blobs,
        external_refs,
        nodes,
        outputs,
    };
    validate_graph(&graph)?;
    Ok(graph)
}

pub(crate) fn load_engineering_from_conn(
    conn: &Connection,
    branch_name: &str,
) -> Result<EngineeringMetadata, ContainerError> {
    let mut engineering = EngineeringMetadata::default();
    let mut stmt = conn.prepare(
        "SELECT category, record_json FROM engineering_meta
         WHERE branch_name = ?1 ORDER BY category ASC, ordinal ASC",
    )?;
    let rows = stmt.query_map(params![branch_name], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (category, record_json) = row?;
        match category.as_str() {
            "pmi" => {
                let item: PmiAnnotation = serde_json::from_str(&record_json)?;
                engineering.pmi.push(item);
            }
            "appearance" => {
                let item: AppearanceOverride = serde_json::from_str(&record_json)?;
                engineering.appearances.push(item);
            }
            "bom" => {
                let item: BomItem = serde_json::from_str(&record_json)?;
                engineering.bom.push(item);
            }
            _ => {}
        }
    }
    Ok(engineering)
}

pub(crate) fn load_drawings_from_conn(
    conn: &Connection,
    branch_name: &str,
) -> Result<BTreeMap<String, DrawingSheet>, ContainerError> {
    let mut drawings = BTreeMap::new();
    let mut stmt = conn.prepare(
        "SELECT sheet_id, title, paper_size, views_json, dimensions_json
         FROM drawing_sheets WHERE branch_name = ?1 ORDER BY sheet_id ASC",
    )?;
    let rows = stmt.query_map(params![branch_name], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (sheet_id, title, paper_size, views_json, dimensions_json) = row?;
        drawings.insert(
            sheet_id.clone(),
            DrawingSheet {
                sheet_id,
                title,
                paper_size,
                views: serde_json::from_str(&views_json)?,
                dimensions: serde_json::from_str(&dimensions_json)?,
            },
        );
    }
    Ok(drawings)
}

pub(crate) fn load_verification_report_from_conn(
    conn: &Connection,
    branch_name: &str,
) -> Result<Option<VerificationReport>, ContainerError> {
    if !verification_reports_table_exists(conn)? {
        return Ok(None);
    }
    let report_json: Option<String> = conn
        .query_row(
            "SELECT report_json FROM verification_reports WHERE branch_name = ?1",
            params![branch_name],
            |row| row.get(0),
        )
        .optional()?;
    match report_json {
        Some(json) => Ok(Some(serde_json::from_str(&json)?)),
        None => Ok(None),
    }
}

pub(super) fn verification_reports_table_exists(conn: &Connection) -> Result<bool, ContainerError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'verification_reports'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

pub(crate) fn redo_stack_table_exists(conn: &Connection) -> Result<bool, ContainerError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'redo_stack'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

pub(super) fn ensure_redo_stack_table(conn: &Connection) -> Result<(), ContainerError> {
    if !redo_stack_table_exists(conn)? {
        conn.execute_batch(super::schema::REDO_STACK_DDL)?;
    }
    Ok(())
}

pub(super) fn upsert_verification_report_row(
    conn: &Connection,
    branch_name: &str,
    report: &VerificationReport,
    updated_at_ms: i64,
) -> Result<(), ContainerError> {
    let report_json = serde_json::to_string(report)?;
    conn.execute(
        "INSERT INTO verification_reports (
            branch_name, schema_version, overall_status, kernel_provider,
            kernel_version, authoritative, report_json, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(branch_name) DO UPDATE SET
             schema_version = excluded.schema_version,
             overall_status = excluded.overall_status,
             kernel_provider = excluded.kernel_provider,
             kernel_version = excluded.kernel_version,
             authoritative = excluded.authoritative,
             report_json = excluded.report_json,
             updated_at_ms = excluded.updated_at_ms",
        params![
            branch_name,
            i64::from(report.schema_version),
            report.overall_status.as_str(),
            report.kernel_identity.provider,
            report.kernel_identity.version,
            i64::from(report.kernel_identity.authoritative),
            report_json,
            updated_at_ms,
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_parameter_row(
    conn: &Connection,
    branch_name: &str,
    param: &ParameterDef,
) -> Result<(), ContainerError> {
    conn.execute(
        "INSERT INTO graph_parameters (branch_name, param_name, ir_type, value_json, formula)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(branch_name, param_name) DO UPDATE SET
             ir_type = excluded.ir_type,
             value_json = excluded.value_json,
             formula = excluded.formula",
        params![
            branch_name,
            param.name.0,
            serde_json::to_string(&param.ir_type)?,
            serde_json::to_string(&param.value)?,
            param.formula,
        ],
    )?;
    Ok(())
}

fn insert_node_row(
    conn: &Connection,
    branch_name: &str,
    node: &IrNode,
    merkle_hash: &str,
) -> Result<(), ContainerError> {
    upsert_node_row(conn, branch_name, node, merkle_hash)
}

pub(super) fn upsert_node_row(
    conn: &Connection,
    branch_name: &str,
    node: &IrNode,
    merkle_hash: &str,
) -> Result<(), ContainerError> {
    conn.execute(
        "INSERT INTO graph_nodes (
            branch_name, node_id, name, kind_json, inputs_json, output_type,
            state_json, kernel_op_version, metadata_json, merkle_hash
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(branch_name, node_id) DO UPDATE SET
             name = excluded.name,
             kind_json = excluded.kind_json,
             inputs_json = excluded.inputs_json,
             output_type = excluded.output_type,
             state_json = excluded.state_json,
             kernel_op_version = excluded.kernel_op_version,
             metadata_json = excluded.metadata_json,
             merkle_hash = excluded.merkle_hash",
        params![
            branch_name,
            node.id.0,
            node.name,
            serde_json::to_string(&node.kind)?,
            serde_json::to_string(&node.inputs)?,
            serde_json::to_string(&node.output_type)?,
            serde_json::to_string(&node.state)?,
            node.kernel_op_version,
            serde_json::to_string(&node.metadata)?,
            merkle_hash,
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_external_ref_row(
    conn: &Connection,
    branch_name: &str,
    ext: &ExternalRefDef,
) -> Result<(), ContainerError> {
    let policy_str = match ext.payload_policy {
        PayloadPolicy::Eager => "eager",
        PayloadPolicy::DeferredPayload => "deferred_payload",
    };
    conn.execute(
        "INSERT INTO graph_external_refs (
            branch_name, ref_id, container_path, expected_sha256,
            target_graph_id, payload_policy, overrides_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(branch_name, ref_id) DO UPDATE SET
             container_path = excluded.container_path,
             expected_sha256 = excluded.expected_sha256,
             target_graph_id = excluded.target_graph_id,
             payload_policy = excluded.payload_policy,
             overrides_json = excluded.overrides_json",
        params![
            branch_name,
            ext.ref_id.0,
            ext.container_path,
            ext.expected_sha256,
            ext.target_graph_id,
            policy_str,
            serde_json::to_string(&ext.overrides)?,
        ],
    )?;
    Ok(())
}

const fn length_unit_str(unit: LengthUnit) -> &'static str {
    match unit {
        LengthUnit::Mm => "mm",
        LengthUnit::M => "m",
        LengthUnit::In => "in",
        LengthUnit::Um => "um",
        LengthUnit::Cm => "cm",
        LengthUnit::Ft => "ft",
    }
}

const fn angle_unit_str(unit: AngleUnit) -> &'static str {
    match unit {
        AngleUnit::Deg => "deg",
        AngleUnit::Rad => "rad",
    }
}
