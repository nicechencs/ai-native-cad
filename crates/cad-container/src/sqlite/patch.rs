use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Instant,
};

use cad_ir::{
    BlobHandle, CanonicalGraph, ExternalRefId, GraphPatch, IrError, NodeId, ParamId, PatchOp,
    compute_dirty_node_merkle_hashes, validate_graph,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    ContainerError, DocumentKind,
    blobs::{checked_blob_path, compute_sha256_hex},
};

use super::{
    CommittedBranchSnapshot, OplogActor, OplogEntry, SqliteContainer,
    blobs::blob_kind_str,
    branches::{active_branch_from_conn, branch_head_from_conn, ensure_branch_exists},
    commit_with_cancel,
    project_io::{
        ensure_redo_stack_table, load_branch_graph_from_conn, load_stored_branch_graph,
        publish_clean_snapshot, redo_stack_table_exists, set_document_kind_in_tx,
        stage_clean_snapshot, upsert_external_ref_row, upsert_node_row, upsert_parameter_row,
        verification_reports_table_exists,
    },
    unix_now_ms,
};

/// Apply an incremental `GraphPatch` directly in-place on a SQLite `.aicad` container inside one ACID transaction.
pub fn apply_patch_in_place(
    path: &Path,
    patch: &GraphPatch,
    branch_opt: Option<&str>,
) -> Result<OplogEntry, ContainerError> {
    apply_patch_in_place_with_expected_seq(path, patch, branch_opt, OplogActor::HumanGui, None)
}

/// Apply an incremental `GraphPatch` in-place with an explicit provenance actor and atomic `expected_seq` guard.
pub fn apply_patch_in_place_with_expected_seq(
    path: &Path,
    patch: &GraphPatch,
    branch_opt: Option<&str>,
    actor: OplogActor,
    expected_seq: Option<u64>,
) -> Result<OplogEntry, ContainerError> {
    let started = Instant::now();
    let res = (|| {
        let mut container = SqliteContainer::open(path)?;
        container.apply_patch_with_expected_seq(patch, branch_opt, actor, expected_seq)
    })();
    if let Err(err) = &res {
        crate::log_container_error(
            "cad-container.sqlite",
            "apply_patch_in_place",
            path,
            started.elapsed().as_millis() as u64,
            err,
        );
    }
    res
}

impl SqliteContainer {
    /// Apply an atomic `GraphPatch` incrementally inside a single SQLite transaction,
    /// appending an `oplog` record with exact inverse patch and advancing `head_seq`.
    pub fn apply_patch(
        &mut self,
        patch: &GraphPatch,
        branch_opt: Option<&str>,
    ) -> Result<OplogEntry, ContainerError> {
        self.apply_patch_with_expected_seq(patch, branch_opt, OplogActor::HumanGui, None)
    }

    /// Apply an atomic `GraphPatch` incrementally with an explicit provenance actor.
    pub fn apply_patch_with_actor(
        &mut self,
        patch: &GraphPatch,
        branch_opt: Option<&str>,
        actor: OplogActor,
    ) -> Result<OplogEntry, ContainerError> {
        self.apply_patch_with_expected_seq(patch, branch_opt, actor, None)
    }

    /// Apply an atomic `GraphPatch` incrementally with an explicit provenance actor and
    /// an atomic `expected_seq` optimistic concurrency guard checked inside `BEGIN IMMEDIATE`.
    pub fn apply_patch_with_expected_seq(
        &mut self,
        patch: &GraphPatch,
        branch_opt: Option<&str>,
        actor: OplogActor,
        expected_seq: Option<u64>,
    ) -> Result<OplogEntry, ContainerError> {
        self.apply_patch_with_cancel(patch, branch_opt, actor, expected_seq, None)
    }

    /// Apply a patch with a cancellation check after staging changes under the write lock.
    pub fn apply_patch_with_cancel(
        &mut self,
        patch: &GraphPatch,
        branch_opt: Option<&str>,
        actor: OplogActor,
        expected_seq: Option<u64>,
        cancel_check: Option<&dyn Fn() -> bool>,
    ) -> Result<OplogEntry, ContainerError> {
        let started = Instant::now();
        let res = self.apply_patch_with_expected_seq_inner(
            patch,
            branch_opt,
            actor,
            expected_seq,
            cancel_check,
        );
        if let Err(err) = &res {
            crate::log_container_error(
                "cad-container.sqlite",
                "apply_patch",
                &self.path,
                started.elapsed().as_millis() as u64,
                err,
            );
        }
        res
    }

    fn apply_patch_with_expected_seq_inner(
        &mut self,
        patch: &GraphPatch,
        branch_opt: Option<&str>,
        actor: OplogActor,
        expected_seq: Option<u64>,
        cancel_check: Option<&dyn Fn() -> bool>,
    ) -> Result<OplogEntry, ContainerError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let branch_name = resolve_branch_in_tx(&tx, branch_opt)?;

        let old_head_seq = branch_head_from_conn(&tx, &branch_name)?;
        check_expected_seq(old_head_seq, expected_seq)?;
        let entry = apply_forward_patch_in_tx(&tx, &branch_name, old_head_seq, patch, actor)?;

        commit_with_cancel(tx, cancel_check)?;
        Ok(entry)
    }

    /// Save on the active branch, checking both CAS coordinates under the write lock.
    /// An empty patch captures the same receipt without adding an oplog entry.
    /// If requested, stage a standalone database from this transaction before committing.
    pub fn apply_patch_snapshot(
        &mut self,
        patch: &GraphPatch,
        expected_branch: Option<&str>,
        expected_seq: Option<u64>,
        document_kind: Option<DocumentKind>,
        out_snapshot: Option<&Path>,
    ) -> Result<CommittedBranchSnapshot, ContainerError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let branch = checked_active_branch(&tx, expected_branch)?;
        let old_head_seq = branch_head_from_conn(&tx, &branch)?;
        check_expected_seq(old_head_seq, expected_seq)?;
        let entry = if patch.ops.is_empty() {
            None
        } else {
            Some(apply_forward_patch_in_tx(
                &tx,
                &branch,
                old_head_seq,
                patch,
                OplogActor::HumanGui,
            )?)
        };
        if let Some(kind) = document_kind {
            set_document_kind_in_tx(&tx, kind)?;
        }
        self.commit_document_snapshot(tx, entry, out_snapshot)
    }

    /// Undo the active branch tip and capture the resulting graph and history atomically.
    pub fn undo_latest_snapshot(
        &mut self,
        expected_branch: Option<&str>,
        expected_seq: Option<u64>,
        out_snapshot: Option<&Path>,
    ) -> Result<CommittedBranchSnapshot, ContainerError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let branch = checked_active_branch(&tx, expected_branch)?;
        let history = self.branch_undo_history(&branch)?;
        check_expected_seq(history.head_seq, expected_seq)?;
        if !history.can_undo {
            return Err(ContainerError::NothingToUndo(branch));
        }
        let (entry, _) = undo_latest_in_tx(&tx, &branch, expected_seq)?;
        self.commit_document_snapshot(tx, Some(entry), out_snapshot)
    }

    fn commit_document_snapshot(
        &self,
        tx: Transaction<'_>,
        entry: Option<OplogEntry>,
        out_snapshot: Option<&Path>,
    ) -> Result<CommittedBranchSnapshot, ContainerError> {
        let receipt = self.read_document_snapshot(entry)?;
        let export = stage_clean_snapshot(&tx, out_snapshot)?;
        commit_with_cancel(tx, None)?;
        publish_clean_snapshot(export, out_snapshot)?;
        Ok(receipt)
    }

    /// Undo the latest `oplog` commit on `branch_opt` (or active branch), pushing it onto `redo_stack`.
    pub fn undo_latest(
        &mut self,
        branch_opt: Option<&str>,
        expected_seq: Option<u64>,
    ) -> Result<(OplogEntry, CanonicalGraph), ContainerError> {
        let started = Instant::now();
        let res = self.undo_latest_inner(branch_opt, expected_seq);
        if let Err(err) = &res {
            crate::log_container_error(
                "cad-container.sqlite",
                "undo_latest",
                &self.path,
                started.elapsed().as_millis() as u64,
                err,
            );
        }
        res
    }

    fn undo_latest_inner(
        &mut self,
        branch_opt: Option<&str>,
        expected_seq: Option<u64>,
    ) -> Result<(OplogEntry, CanonicalGraph), ContainerError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let branch_name = resolve_branch_in_tx(&tx, branch_opt)?;

        let result = undo_latest_in_tx(&tx, &branch_name, expected_seq)?;
        tx.commit()?;
        Ok(result)
    }

    /// Re-apply the most recently undone entry from `redo_stack` on `branch_opt` (or active branch),
    /// appending a new monotonic `oplog` commit and leaving older `redo_stack` entries intact.
    pub fn redo_latest(
        &mut self,
        branch_opt: Option<&str>,
        expected_seq: Option<u64>,
    ) -> Result<(OplogEntry, CanonicalGraph), ContainerError> {
        let started = Instant::now();
        let res = self.redo_latest_inner(branch_opt, expected_seq);
        if let Err(err) = &res {
            crate::log_container_error(
                "cad-container.sqlite",
                "redo_latest",
                &self.path,
                started.elapsed().as_millis() as u64,
                err,
            );
        }
        res
    }

    fn redo_latest_inner(
        &mut self,
        branch_opt: Option<&str>,
        expected_seq: Option<u64>,
    ) -> Result<(OplogEntry, CanonicalGraph), ContainerError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let branch_name = resolve_branch_in_tx(&tx, branch_opt)?;

        let old_head_seq: i64 = tx.query_row(
            "SELECT head_seq FROM branches WHERE branch_name = ?1",
            params![branch_name],
            |row| row.get(0),
        )?;
        let actual_seq = u64::try_from(old_head_seq).unwrap_or(0);
        if let Some(expected) = expected_seq
            && expected != actual_seq
        {
            return Err(ContainerError::RevisionConflict {
                expected,
                actual: actual_seq,
            });
        }

        if !redo_stack_table_exists(&tx)? {
            return Err(ContainerError::NothingToRedo(branch_name));
        }

        let top_redo: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT redo_id, actor, patch_json
                 FROM redo_stack
                 WHERE branch_name = ?1
                 ORDER BY redo_id DESC
                 LIMIT 1",
                params![branch_name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((redo_id, actor_str, patch_json)) = top_redo else {
            return Err(ContainerError::NothingToRedo(branch_name));
        };

        let patch: GraphPatch = serde_json::from_str(&patch_json)?;
        let actor = OplogActor::parse(&actor_str);
        let entry = apply_patch_in_tx(&tx, &branch_name, old_head_seq, &patch, actor)?;
        tx.execute(
            "DELETE FROM redo_stack WHERE redo_id = ?1",
            params![redo_id],
        )?;
        let graph = load_branch_graph_from_conn(&tx, &branch_name)?;
        tx.commit()?;
        Ok((entry, graph))
    }

    /// Roll the active branch back to `target_seq` by applying stored inverse patches atomically.
    pub fn rollback_to_seq(&mut self, target_seq: i64) -> Result<CanonicalGraph, ContainerError> {
        self.rollback_to_seq_with_expected_seq(target_seq, None)
    }

    /// Roll the active branch back to `target_seq` atomically after verifying `expected_head_seq`.
    pub fn rollback_to_seq_with_expected_seq(
        &mut self,
        target_seq: i64,
        expected_head_seq: Option<i64>,
    ) -> Result<CanonicalGraph, ContainerError> {
        self.rollback_branch_to_seq_inner(None, None, target_seq, expected_head_seq)
    }

    /// Roll back the active branch only if both its name and exact head still match.
    pub fn undo_to_seq_checked(
        &mut self,
        expected_branch: &str,
        expected_seq: i64,
        target_seq: i64,
    ) -> Result<CanonicalGraph, ContainerError> {
        self.rollback_branch_to_seq_inner(
            None,
            Some(expected_branch),
            target_seq,
            Some(expected_seq),
        )
    }

    /// Roll `branch_name` back to `target_seq` by applying stored inverse patches atomically.
    pub fn rollback_branch_to_seq(
        &mut self,
        branch_name: &str,
        target_seq: i64,
    ) -> Result<CanonicalGraph, ContainerError> {
        self.rollback_branch_to_seq_with_expected_seq(branch_name, target_seq, None)
    }

    /// Roll `branch_name` back to `target_seq` atomically after verifying `expected_head_seq`.
    pub fn rollback_branch_to_seq_with_expected_seq(
        &mut self,
        branch_name: &str,
        target_seq: i64,
        expected_head_seq: Option<i64>,
    ) -> Result<CanonicalGraph, ContainerError> {
        let started = Instant::now();
        let res = self.rollback_branch_to_seq_inner(
            Some(branch_name),
            None,
            target_seq,
            expected_head_seq,
        );
        if let Err(err) = &res {
            crate::log_container_error(
                "cad-container.sqlite",
                "rollback",
                &self.path,
                started.elapsed().as_millis() as u64,
                err,
            );
        }
        res
    }

    fn rollback_branch_to_seq_inner(
        &mut self,
        branch_opt: Option<&str>,
        expected_active_branch: Option<&str>,
        target_seq: i64,
        expected_head_seq: Option<i64>,
    ) -> Result<CanonicalGraph, ContainerError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let branch_name = resolve_branch_in_tx(&tx, branch_opt)?;
        if let Some(expected) = expected_active_branch
            && expected != branch_name
        {
            return Err(ContainerError::ActiveBranchConflict {
                expected: expected.to_owned(),
                actual: branch_name,
            });
        }
        if let Some(expected) = expected_head_seq {
            let head_seq: i64 = tx
                .query_row(
                    "SELECT head_seq FROM branches WHERE branch_name = ?1",
                    params![branch_name],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| ContainerError::UnknownBranch(branch_name.to_owned()))?;
            if head_seq != expected {
                return Err(ContainerError::RevisionConflict {
                    expected: u64::try_from(expected).unwrap_or(0),
                    actual: u64::try_from(head_seq).unwrap_or(0),
                });
            }
        }
        let graph = rollback_branch_to_seq_in_tx(&tx, &branch_name, target_seq)?;
        tx.commit()?;
        Ok(graph)
    }
}

fn undo_latest_in_tx(
    tx: &Connection,
    branch_name: &str,
    expected_seq: Option<u64>,
) -> Result<(OplogEntry, CanonicalGraph), ContainerError> {
    let (head_seq, base_seq): (i64, Option<i64>) = tx.query_row(
        "SELECT head_seq, base_seq FROM branches WHERE branch_name = ?1",
        params![branch_name],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    check_expected_seq(head_seq, expected_seq)?;

    if head_seq <= base_seq.unwrap_or(0) {
        return Err(ContainerError::NothingToUndo(branch_name.to_owned()));
    }

    struct TipOplogRow {
        seq: i64,
        parent_seq: Option<i64>,
        patch_id: String,
        actor: String,
        description: String,
        patch_json: String,
        outputs_merkle: String,
        created_at_ms: i64,
    }

    let tip_row: Option<TipOplogRow> = tx
        .query_row(
            "SELECT seq, parent_seq, patch_id, actor, description, patch_json, outputs_merkle, created_at_ms
             FROM oplog
             WHERE branch_name = ?1 AND seq = ?2",
            params![branch_name, head_seq],
            |row| {
                Ok(TipOplogRow {
                    seq: row.get(0)?,
                    parent_seq: row.get(1)?,
                    patch_id: row.get(2)?,
                    actor: row.get(3)?,
                    description: row.get(4)?,
                    patch_json: row.get(5)?,
                    outputs_merkle: row.get(6)?,
                    created_at_ms: row.get(7)?,
                })
            },
        )
        .optional()?;
    let Some(TipOplogRow {
        seq,
        parent_seq,
        patch_id,
        actor: actor_str,
        description,
        patch_json,
        outputs_merkle,
        created_at_ms,
    }) = tip_row
    else {
        return Err(ContainerError::NothingToUndo(branch_name.to_owned()));
    };

    let undone_entry = OplogEntry {
        seq,
        branch_name: branch_name.to_owned(),
        parent_seq,
        patch_id,
        actor: OplogActor::parse(&actor_str),
        description,
        patch: serde_json::from_str(&patch_json)?,
        outputs_merkle,
        created_at_ms,
    };
    let target_seq = parent_seq.unwrap_or(0);
    let restored_graph = rollback_branch_to_seq_in_tx(tx, branch_name, target_seq)?;
    Ok((undone_entry, restored_graph))
}

fn checked_active_branch(
    conn: &Connection,
    expected: Option<&str>,
) -> Result<String, ContainerError> {
    let actual = active_branch_from_conn(conn)?;
    if let Some(expected) = expected.filter(|expected| *expected != actual) {
        return Err(ContainerError::ActiveBranchConflict {
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(actual)
}

fn check_expected_seq(head: i64, expected: Option<u64>) -> Result<(), ContainerError> {
    let actual = u64::try_from(head).unwrap_or(0);
    if let Some(expected) = expected.filter(|expected| *expected != actual) {
        return Err(ContainerError::RevisionConflict { expected, actual });
    }
    Ok(())
}

fn apply_forward_patch_in_tx(
    tx: &Connection,
    branch: &str,
    head: i64,
    patch: &GraphPatch,
    actor: OplogActor,
) -> Result<OplogEntry, ContainerError> {
    let entry = apply_patch_in_tx(tx, branch, head, patch, actor)?;
    ensure_redo_stack_table(tx)?;
    tx.execute("DELETE FROM redo_stack WHERE branch_name = ?1", [branch])?;
    Ok(entry)
}

fn resolve_branch_in_tx(
    tx: &Connection,
    branch_opt: Option<&str>,
) -> Result<String, ContainerError> {
    match branch_opt {
        Some(name) => {
            ensure_branch_exists(tx, name)?;
            Ok(name.to_owned())
        }
        None => active_branch_from_conn(tx),
    }
}

pub(super) fn apply_patch_in_tx(
    tx: &Connection,
    branch_name: &str,
    old_head_seq: i64,
    patch: &GraphPatch,
    actor: OplogActor,
) -> Result<OplogEntry, ContainerError> {
    let current_graph = load_stored_branch_graph(tx, branch_name)?;
    let old_merkle_hashes = load_branch_merkle_map(tx, branch_name)?;

    let (staged_graph, inverse_patch) = stage_patch_with_inverse(&current_graph, patch)?;
    let new_merkle_hashes = apply_incremental_sql_delta(
        tx,
        branch_name,
        &patch.ops,
        &current_graph,
        &staged_graph,
        &old_merkle_hashes,
    )?;

    let outputs_merkle = compute_outputs_merkle(&staged_graph, &new_merkle_hashes);
    let now_ms = unix_now_ms();
    let patch_json = serde_json::to_string(patch)?;
    let inverse_patch_json = serde_json::to_string(&inverse_patch)?;

    let parent_seq = (old_head_seq > 0).then_some(old_head_seq);
    tx.execute(
        "INSERT INTO oplog (
            branch_name, parent_seq, patch_id, actor, description,
            patch_json, inverse_patch_json, outputs_merkle, created_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            branch_name,
            parent_seq,
            patch.patch_id,
            actor.as_str(),
            patch.description,
            patch_json,
            inverse_patch_json,
            outputs_merkle,
            now_ms,
        ],
    )?;
    let new_seq = tx.last_insert_rowid();

    tx.execute(
        "UPDATE branches SET head_seq = ?2 WHERE branch_name = ?1",
        params![branch_name, new_seq],
    )?;
    // Invalidate any stale persisted verification report on this branch once its graph changes.
    if verification_reports_table_exists(tx)? {
        tx.execute(
            "DELETE FROM verification_reports WHERE branch_name = ?1",
            params![branch_name],
        )?;
    }
    tx.execute(
        "UPDATE container_meta SET updated_at_ms = ?1 WHERE singleton_id = 1",
        params![now_ms],
    )?;

    Ok(OplogEntry {
        seq: new_seq,
        branch_name: branch_name.to_owned(),
        parent_seq,
        patch_id: patch.patch_id.clone(),
        actor,
        description: patch.description.clone(),
        patch: patch.clone(),
        outputs_merkle,
        created_at_ms: now_ms,
    })
}

struct UndoOplogRow {
    seq: i64,
    parent_seq: Option<i64>,
    actor: String,
    description: String,
    patch_json: String,
    inverse_patch_json: Option<String>,
}

fn rollback_branch_to_seq_in_tx(
    tx: &Connection,
    branch_name: &str,
    target_seq: i64,
) -> Result<CanonicalGraph, ContainerError> {
    let (head_seq, base_seq): (i64, Option<i64>) = tx
        .query_row(
            "SELECT head_seq, base_seq FROM branches WHERE branch_name = ?1",
            params![branch_name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| ContainerError::UnknownBranch(branch_name.to_owned()))?;

    let floor_seq = base_seq.unwrap_or(0);
    if target_seq < floor_seq || target_seq > head_seq {
        return Err(ContainerError::InvalidRollbackTarget {
            branch: branch_name.to_owned(),
            target_seq,
            head_seq,
        });
    }
    if target_seq == head_seq {
        return load_branch_graph_from_conn(tx, branch_name);
    }

    if target_seq > floor_seq {
        let target_exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM oplog WHERE branch_name = ?1 AND seq = ?2",
                params![branch_name, target_seq],
                |row| row.get(0),
            )
            .optional()?;
        if target_exists.is_none() {
            return Err(ContainerError::InvalidRollbackTarget {
                branch: branch_name.to_owned(),
                target_seq,
                head_seq,
            });
        }
    }

    let entries_to_undo: Vec<UndoOplogRow> = {
        let mut stmt = tx.prepare(
            "SELECT seq, parent_seq, actor, description, patch_json, inverse_patch_json
             FROM oplog
             WHERE branch_name = ?1 AND seq > ?2
             ORDER BY seq DESC",
        )?;
        let rows = stmt.query_map(params![branch_name, target_seq], |row| {
            Ok(UndoOplogRow {
                seq: row.get(0)?,
                parent_seq: row.get(1)?,
                actor: row.get(2)?,
                description: row.get(3)?,
                patch_json: row.get(4)?,
                inverse_patch_json: row.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    if entries_to_undo.is_empty() {
        return Err(ContainerError::InvalidRollbackTarget {
            branch: branch_name.to_owned(),
            target_seq,
            head_seq,
        });
    }

    // Verify the undo chain reaches `target_seq` without any vacuum-pruned gap.
    let mut expected_seq = head_seq;
    for row in &entries_to_undo {
        if row.seq != expected_seq || row.inverse_patch_json.is_none() {
            return Err(ContainerError::InvalidRollbackTarget {
                branch: branch_name.to_owned(),
                target_seq,
                head_seq,
            });
        }
        expected_seq = row.parent_seq.unwrap_or(0);
    }
    if expected_seq != target_seq {
        return Err(ContainerError::InvalidRollbackTarget {
            branch: branch_name.to_owned(),
            target_seq,
            head_seq,
        });
    }

    let previous_graph = load_stored_branch_graph(tx, branch_name)?;
    let old_merkle_hashes = load_branch_merkle_map(tx, branch_name)?;
    let mut graph = previous_graph.clone();
    graph.evaluate_formulas()?;
    let mut undo_ops = Vec::new();

    for row in &entries_to_undo {
        let inv_json = row
            .inverse_patch_json
            .as_deref()
            .expect("checked non-empty inverse_patch_json");
        let inverse_patch: GraphPatch = serde_json::from_str(inv_json)?;
        for op in &inverse_patch.ops {
            apply_single_op_unchecked(&mut graph, op)?;
        }
        graph.evaluate_formulas()?;
        validate_graph(&graph)?;
        undo_ops.extend(inverse_patch.ops);
    }
    apply_incremental_sql_delta(
        tx,
        branch_name,
        &undo_ops,
        &previous_graph,
        &graph,
        &old_merkle_hashes,
    )?;

    ensure_redo_stack_table(tx)?;
    let now_ms = unix_now_ms();
    {
        let mut redo_stmt = tx.prepare(
            "INSERT INTO redo_stack (branch_name, actor, description, patch_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        // `entries_to_undo` is `seq DESC`, so the entry closest to `target_seq` gets the highest `redo_id` (LIFO top).
        for row in &entries_to_undo {
            redo_stmt.execute(params![
                branch_name,
                row.actor,
                row.description,
                row.patch_json,
                now_ms,
            ])?;
        }
    }

    tx.execute(
        "DELETE FROM oplog WHERE branch_name = ?1 AND seq > ?2",
        params![branch_name, target_seq],
    )?;
    tx.execute(
        "UPDATE branches SET head_seq = ?2 WHERE branch_name = ?1",
        params![branch_name, target_seq],
    )?;
    // Invalidate any stale persisted verification report on this branch after rollback.
    if verification_reports_table_exists(tx)? {
        tx.execute(
            "DELETE FROM verification_reports WHERE branch_name = ?1",
            params![branch_name],
        )?;
    }
    tx.execute(
        "UPDATE container_meta SET updated_at_ms = ?1 WHERE singleton_id = 1",
        params![now_ms],
    )?;

    Ok(graph)
}

fn stage_patch_with_inverse(
    original: &CanonicalGraph,
    patch: &GraphPatch,
) -> Result<(CanonicalGraph, GraphPatch), ContainerError> {
    let mut staged = original.clone();
    staged.evaluate_formulas()?;
    let mut undo_ops_rev = Vec::with_capacity(patch.ops.len());

    for op in &patch.ops {
        let inverse_op = match op {
            PatchOp::UpsertParameter(param) => match staged.parameters.get(&param.name.0) {
                Some(prev) => PatchOp::UpsertParameter(prev.clone()),
                None => PatchOp::RemoveParameter {
                    name: param.name.0.clone(),
                },
            },
            PatchOp::RemoveParameter { name } => {
                let prev = staged
                    .parameters
                    .get(name)
                    .ok_or_else(|| IrError::DanglingParameter(ParamId(name.clone())))?
                    .clone();
                PatchOp::UpsertParameter(prev)
            }
            PatchOp::UpsertBlob(blob) => match staged.blobs.get(&blob.handle.0) {
                Some(prev) => PatchOp::UpsertBlob(prev.clone()),
                None => PatchOp::RemoveBlob {
                    handle: blob.handle.0.clone(),
                },
            },
            PatchOp::RemoveBlob { handle } => {
                let prev = staged
                    .blobs
                    .get(handle)
                    .ok_or_else(|| IrError::DanglingBlob(BlobHandle(handle.clone())))?
                    .clone();
                PatchOp::UpsertBlob(prev)
            }
            PatchOp::UpsertExternalRef(ext) => match staged.external_refs.get(&ext.ref_id.0) {
                Some(prev) => PatchOp::UpsertExternalRef(prev.clone()),
                None => PatchOp::RemoveExternalRef {
                    ref_id: ext.ref_id.0.clone(),
                },
            },
            PatchOp::RemoveExternalRef { ref_id } => {
                let prev = staged
                    .external_refs
                    .get(ref_id)
                    .ok_or_else(|| IrError::DanglingExternalRef(ExternalRefId(ref_id.clone())))?
                    .clone();
                PatchOp::UpsertExternalRef(prev)
            }
            PatchOp::AddNode(node) => {
                if staged.nodes.contains_key(&node.id.0) {
                    return Err(ContainerError::Ir(IrError::DuplicateId {
                        entity: "node",
                        id: node.id.0.clone(),
                    }));
                }
                PatchOp::RemoveNode {
                    id: node.id.clone(),
                }
            }
            PatchOp::UpdateNode { id, .. } => {
                let prev = staged
                    .nodes
                    .get(&id.0)
                    .ok_or_else(|| IrError::DanglingNode(id.clone()))?;
                PatchOp::UpdateNode {
                    id: id.clone(),
                    name: Some(prev.name.clone()),
                    inputs: Some(prev.inputs.clone()),
                    kind: Some(prev.kind.clone()),
                }
            }
            PatchOp::RemoveNode { id } => {
                let prev = staged
                    .nodes
                    .get(&id.0)
                    .ok_or_else(|| IrError::DanglingNode(id.clone()))?
                    .clone();
                PatchOp::AddNode(prev)
            }
            PatchOp::SetNodeState { id, .. } => {
                let prev = staged
                    .nodes
                    .get(&id.0)
                    .ok_or_else(|| IrError::DanglingNode(id.clone()))?;
                PatchOp::SetNodeState {
                    id: id.clone(),
                    state: prev.state.clone(),
                }
            }
            PatchOp::SetOutputs(_) => PatchOp::SetOutputs(staged.outputs.clone()),
        };

        apply_single_op_unchecked(&mut staged, op)?;
        undo_ops_rev.push(inverse_op);
    }

    staged.evaluate_formulas()?;
    undo_ops_rev.reverse();

    let inverse_patch = GraphPatch {
        patch_id: format!("inverse:{}", patch.patch_id),
        description: format!("Undo {}", patch.description),
        ops: undo_ops_rev,
    };
    Ok((staged, inverse_patch))
}

fn apply_single_op_unchecked(staged: &mut CanonicalGraph, op: &PatchOp) -> Result<(), IrError> {
    match op {
        PatchOp::UpsertParameter(param) => {
            staged
                .parameters
                .insert(param.name.0.clone(), param.clone());
        }
        PatchOp::RemoveParameter { name } => {
            staged
                .parameters
                .remove(name)
                .ok_or_else(|| IrError::DanglingParameter(ParamId(name.clone())))?;
        }
        PatchOp::UpsertBlob(blob) => {
            staged.blobs.insert(blob.handle.0.clone(), blob.clone());
        }
        PatchOp::RemoveBlob { handle } => {
            staged
                .blobs
                .remove(handle)
                .ok_or_else(|| IrError::DanglingBlob(BlobHandle(handle.clone())))?;
        }
        PatchOp::UpsertExternalRef(ext) => {
            staged
                .external_refs
                .insert(ext.ref_id.0.clone(), ext.clone());
        }
        PatchOp::RemoveExternalRef { ref_id } => {
            staged
                .external_refs
                .remove(ref_id)
                .ok_or_else(|| IrError::DanglingExternalRef(ExternalRefId(ref_id.clone())))?;
        }
        PatchOp::AddNode(node) => {
            if staged.nodes.contains_key(&node.id.0) {
                return Err(IrError::DuplicateId {
                    entity: "node",
                    id: node.id.0.clone(),
                });
            }
            staged.nodes.insert(node.id.0.clone(), node.clone());
        }
        PatchOp::UpdateNode {
            id,
            name,
            inputs,
            kind,
        } => {
            let node = staged
                .nodes
                .get_mut(&id.0)
                .ok_or_else(|| IrError::DanglingNode(id.clone()))?;
            if let Some(name) = name {
                node.name.clone_from(name);
            }
            if let Some(inputs) = inputs {
                node.inputs.clone_from(inputs);
            }
            if let Some(kind) = kind {
                node.kind.clone_from(kind);
            }
        }
        PatchOp::RemoveNode { id } => {
            staged
                .nodes
                .remove(&id.0)
                .ok_or_else(|| IrError::DanglingNode(id.clone()))?;
        }
        PatchOp::SetNodeState { id, state } => {
            staged
                .nodes
                .get_mut(&id.0)
                .ok_or_else(|| IrError::DanglingNode(id.clone()))?
                .state
                .clone_from(state);
        }
        PatchOp::SetOutputs(outputs) => staged.outputs.clone_from(outputs),
    }
    Ok(())
}

fn apply_incremental_sql_delta(
    conn: &Connection,
    branch_name: &str,
    ops: &[PatchOp],
    previous_graph: &CanonicalGraph,
    staged_graph: &CanonicalGraph,
    old_merkle_hashes: &BTreeMap<NodeId, String>,
) -> Result<BTreeMap<NodeId, String>, ContainerError> {
    let mut touched_params = BTreeMap::<String, bool>::new();
    let mut touched_blobs = BTreeMap::<String, bool>::new();
    let mut touched_ext_refs = BTreeMap::<String, bool>::new();
    let mut touched_nodes = BTreeMap::<String, bool>::new();
    let mut outputs_changed = false;

    for op in ops {
        match op {
            PatchOp::UpsertParameter(p) => {
                touched_params.insert(p.name.0.clone(), true);
            }
            PatchOp::RemoveParameter { name } => {
                touched_params.insert(name.clone(), false);
            }
            PatchOp::UpsertBlob(b) => {
                touched_blobs.insert(b.handle.0.clone(), true);
            }
            PatchOp::RemoveBlob { handle } => {
                touched_blobs.insert(handle.clone(), false);
            }
            PatchOp::UpsertExternalRef(r) => {
                touched_ext_refs.insert(r.ref_id.0.clone(), true);
            }
            PatchOp::RemoveExternalRef { ref_id } => {
                touched_ext_refs.insert(ref_id.clone(), false);
            }
            PatchOp::AddNode(n) => {
                touched_nodes.insert(n.id.0.clone(), true);
            }
            PatchOp::UpdateNode { id, .. } | PatchOp::SetNodeState { id, .. } => {
                touched_nodes.insert(id.0.clone(), true);
            }
            PatchOp::RemoveNode { id } => {
                touched_nodes.insert(id.0.clone(), false);
            }
            PatchOp::SetOutputs(_) => {
                outputs_changed = true;
            }
        }
    }

    // Persist any formula-derived parameters whose recomputed values changed.
    for (name, param) in &staged_graph.parameters {
        if previous_graph.parameters.get(name) != Some(param) {
            touched_params.insert(name.clone(), true);
        }
    }

    let dirty_seeds: BTreeSet<NodeId> = touched_nodes
        .keys()
        .chain(touched_params.keys())
        .chain(touched_blobs.keys())
        .chain(touched_ext_refs.keys())
        .map(|id| NodeId(id.clone()))
        .collect();
    let (new_merkle_hashes, recomputed) =
        compute_dirty_node_merkle_hashes(staged_graph, old_merkle_hashes, &dirty_seeds)?;

    for (name, present) in touched_params {
        if present {
            let param = &staged_graph.parameters[&name];
            upsert_parameter_row(conn, branch_name, param)?;
        } else {
            conn.execute(
                "DELETE FROM graph_parameters WHERE branch_name = ?1 AND param_name = ?2",
                params![branch_name, name],
            )?;
        }
    }

    for (handle, present) in touched_blobs {
        if present {
            let entry = &staged_graph.blobs[&handle];
            checked_blob_path(&entry.relative_path)?;
            let exists_in_store: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM blobs WHERE sha256 = ?1",
                    params![entry.sha256],
                    |r| r.get(0),
                )
                .optional()?;
            if exists_in_store.is_none() {
                return Err(ContainerError::MissingBlob(entry.relative_path.clone()));
            }
            conn.execute(
                "INSERT INTO graph_blobs (branch_name, handle, blob_kind, sha256, byte_len, relative_path)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(branch_name, handle) DO UPDATE SET
                     blob_kind = excluded.blob_kind,
                     sha256 = excluded.sha256,
                     byte_len = excluded.byte_len,
                     relative_path = excluded.relative_path",
                params![
                    branch_name,
                    entry.handle.0,
                    blob_kind_str(entry.kind),
                    entry.sha256,
                    entry.byte_len as i64,
                    entry.relative_path,
                ],
            )?;
        } else {
            conn.execute(
                "DELETE FROM graph_blobs WHERE branch_name = ?1 AND handle = ?2",
                params![branch_name, handle],
            )?;
        }
    }

    for (ref_id, present) in touched_ext_refs {
        if present {
            let ext = &staged_graph.external_refs[&ref_id];
            upsert_external_ref_row(conn, branch_name, ext)?;
        } else {
            conn.execute(
                "DELETE FROM graph_external_refs WHERE branch_name = ?1 AND ref_id = ?2",
                params![branch_name, ref_id],
            )?;
        }
    }

    // 1. Upsert added/updated nodes first so `SetOutputs` foreign keys succeed.
    for (node_id, present) in &touched_nodes {
        if *present {
            let node = &staged_graph.nodes[node_id];
            let merkle = &new_merkle_hashes[&node.id];
            upsert_node_row(conn, branch_name, node, merkle)?;
        }
    }

    // 2. Refresh outputs before deleting removed nodes so `graph_outputs` never dangles.
    if outputs_changed {
        conn.execute(
            "DELETE FROM graph_outputs WHERE branch_name = ?1",
            params![branch_name],
        )?;
        for (ordinal, out_id) in staged_graph.outputs.iter().enumerate() {
            conn.execute(
                "INSERT INTO graph_outputs (branch_name, ordinal, node_id) VALUES (?1, ?2, ?3)",
                params![branch_name, ordinal as i64, out_id.0],
            )?;
        }
    }

    // 3. Delete removed nodes.
    for (node_id, present) in &touched_nodes {
        if !*present {
            conn.execute(
                "DELETE FROM graph_nodes WHERE branch_name = ?1 AND node_id = ?2",
                params![branch_name, node_id],
            )?;
        }
    }

    // 4. Update `merkle_hash` only on downstream surviving nodes whose Merkle hash actually changed.
    for node_id in recomputed {
        let new_hash = &new_merkle_hashes[&node_id];
        if touched_nodes.get(&node_id.0) == Some(&true) {
            continue;
        }
        if old_merkle_hashes.get(&node_id) != Some(new_hash) {
            conn.execute(
                "UPDATE graph_nodes SET merkle_hash = ?3 WHERE branch_name = ?1 AND node_id = ?2",
                params![branch_name, node_id.0, new_hash],
            )?;
        }
    }

    Ok(new_merkle_hashes)
}

fn load_branch_merkle_map(
    conn: &Connection,
    branch_name: &str,
) -> Result<BTreeMap<NodeId, String>, ContainerError> {
    let mut map = BTreeMap::new();
    let mut stmt =
        conn.prepare("SELECT node_id, merkle_hash FROM graph_nodes WHERE branch_name = ?1")?;
    let rows = stmt.query_map(params![branch_name], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, hash) = row?;
        map.insert(NodeId(id), hash);
    }
    Ok(map)
}

fn compute_outputs_merkle(
    graph: &CanonicalGraph,
    merkle_hashes: &BTreeMap<NodeId, String>,
) -> String {
    let mut joined = String::new();
    for (idx, out_id) in graph.outputs.iter().enumerate() {
        if idx > 0 {
            joined.push(':');
        }
        if let Some(h) = merkle_hashes.get(out_id) {
            joined.push_str(h);
        }
    }
    compute_sha256_hex(joined.as_bytes())
}
