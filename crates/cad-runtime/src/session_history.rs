use std::time::Instant;

use cad_api::{CanonicalGraph, ChangeSummary, NodeId};
use cad_container::{BranchInfo, BranchPurpose, ContainerError, PromotionOptions, SqliteContainer};

use crate::error::{RuntimeError, log_runtime_error};
use crate::session::{DocumentSession, to_oplog};
use crate::types::{
    Actor, BBoxDelta, BranchDiff, CancelToken, ExecOutcome, HistoryDirection, HistoryOutcome,
    LiveAttachOperation, MetricDelta, RuntimeMode, ensure_running,
};

impl DocumentSession {
    pub fn undo(&mut self) -> Result<HistoryOutcome, RuntimeError> {
        self.undo_cancellable(None)
    }

    pub fn undo_cancellable(
        &mut self,
        extra: Option<&CancelToken>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        self.undo_cancellable_at(None, extra)
    }

    /// Undo the latest commit on the active branch with optional host-issued approval.
    pub fn undo_with_approval(
        &mut self,
        actor: Actor,
        expected_revision: Option<u64>,
        approval_token: Option<&str>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        ensure_running(&self.cancel, None)?;
        let branch = self.active_branch.clone();
        if self.mode == RuntimeMode::LiveAttached
            && (matches!(actor, Actor::ExternalAgent { .. }) || approval_token.is_some())
        {
            self.authorize_live_attach_mutation(
                LiveAttachOperation::Undo,
                &branch,
                expected_revision,
                approval_token,
            )?;
        }
        self.undo_cancellable_at(expected_revision, None)
    }

    fn undo_cancellable_at(
        &mut self,
        expected_revision: Option<u64>,
        extra: Option<&CancelToken>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        let started = Instant::now();
        let res = self.undo_cancellable_at_inner(expected_revision, extra);
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(outcome) => cad_observe::tracing::info!(
                component = "cad-runtime.history",
                operation = "undo",
                duration_ms,
                "undo moved to revision {}",
                outcome.revision
            ),
            Err(err) => log_runtime_error(
                "cad-runtime.history",
                "undo",
                Some(&self.path),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn undo_cancellable_at_inner(
        &mut self,
        expected_revision: Option<u64>,
        extra: Option<&CancelToken>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        ensure_running(&self.cancel, extra)?;
        let branch = self.active_branch.clone();
        let expected_seq = expected_revision.or(Some(self.revision));
        let (undone, graph) = self
            .container
            .undo_latest(Some(&branch), expected_seq)
            .map_err(|err| self.map_container_err(&branch, err))?;
        let parent = seq_to_rev(undone.parent_seq.unwrap_or(0));
        self.install_active(graph, parent)
            .map_err(|err| err.after_commit(&branch, Some(parent)))?;
        Ok(HistoryOutcome {
            revision: self.revision,
            branch,
            direction: HistoryDirection::Undo,
        })
    }

    pub fn redo(&mut self) -> Result<HistoryOutcome, RuntimeError> {
        self.redo_cancellable(None)
    }

    pub fn redo_cancellable(
        &mut self,
        extra: Option<&CancelToken>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        self.redo_cancellable_at(None, extra)
    }

    /// Redo the most recently undone commit on the active branch with optional host-issued approval.
    pub fn redo_with_approval(
        &mut self,
        actor: Actor,
        expected_revision: Option<u64>,
        approval_token: Option<&str>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        ensure_running(&self.cancel, None)?;
        let branch = self.active_branch.clone();
        if self.mode == RuntimeMode::LiveAttached
            && (matches!(actor, Actor::ExternalAgent { .. }) || approval_token.is_some())
        {
            self.authorize_live_attach_mutation(
                LiveAttachOperation::Redo,
                &branch,
                expected_revision,
                approval_token,
            )?;
        }
        self.redo_cancellable_at(expected_revision, None)
    }

    fn redo_cancellable_at(
        &mut self,
        expected_revision: Option<u64>,
        extra: Option<&CancelToken>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        let started = Instant::now();
        let res = self.redo_cancellable_at_inner(expected_revision, extra);
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(outcome) => cad_observe::tracing::info!(
                component = "cad-runtime.history",
                operation = "redo",
                duration_ms,
                "redo moved to revision {}",
                outcome.revision
            ),
            Err(err) => log_runtime_error(
                "cad-runtime.history",
                "redo",
                Some(&self.path),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn redo_cancellable_at_inner(
        &mut self,
        expected_revision: Option<u64>,
        extra: Option<&CancelToken>,
    ) -> Result<HistoryOutcome, RuntimeError> {
        ensure_running(&self.cancel, extra)?;
        let branch = self.active_branch.clone();
        let expected_seq = expected_revision.or(Some(self.revision));
        let (entry, graph) = self
            .container
            .redo_latest(Some(&branch), expected_seq)
            .map_err(|err| self.map_container_err(&branch, err))?;
        let revision = seq_to_rev(entry.seq);
        self.install_active(graph, revision)
            .map_err(|err| err.after_commit(&branch, Some(revision)))?;
        Ok(HistoryOutcome {
            revision: self.revision,
            branch,
            direction: HistoryDirection::Redo,
        })
    }

    /// Fork `branch_name` from `main` without checking it out.
    pub fn branch_preview(&mut self, branch_name: &str) -> Result<BranchInfo, RuntimeError> {
        self.branch_preview_at(branch_name, None)
    }

    /// Fork `branch_name` from `main` atomically checking `expected_base_seq` inside SQLite.
    pub fn branch_preview_at(
        &mut self,
        branch_name: &str,
        expected_base_seq: Option<u64>,
    ) -> Result<BranchInfo, RuntimeError> {
        let started = Instant::now();
        let res = (|| -> Result<BranchInfo, RuntimeError> {
            let name = branch_name.trim();
            if name.is_empty() {
                return Err(RuntimeError::Invalid("branch name is empty".into()));
            }
            if name == "main" {
                return Err(RuntimeError::ProtectedBranch(name.to_owned()));
            }
            let purpose = if name.starts_with("preview/")
                || name.starts_with("agent/")
                || name.starts_with("ai/")
                || name.starts_with("cand")
            {
                BranchPurpose::AiCandidate
            } else {
                BranchPurpose::User
            };
            self.container
                .create_branch_with_purpose_and_expected_seq(
                    name,
                    Some("main"),
                    purpose,
                    expected_base_seq,
                )
                .map_err(|err| self.map_container_err("main", err))
        })();
        if let Err(err) = &res {
            log_runtime_error(
                "cad-runtime.history",
                "branch_preview",
                Some(&self.path),
                started.elapsed().as_millis() as u64,
                err,
            );
        }
        res
    }

    pub fn list_branches(&self) -> Result<Vec<BranchInfo>, RuntimeError> {
        self.container.list_branches().map_err(Into::into)
    }

    /// Parameter, node, volume, and bounding-box differences against `main`.
    pub fn diff_branch(&mut self, branch_name: &str) -> Result<BranchDiff, RuntimeError> {
        self.require_branch(branch_name)?;
        let main_graph = self.load_graph_for("main")?;
        let branch_graph = self.load_graph_for(branch_name)?;
        let (added_parameters, removed_parameters, changed_parameters) =
            diff_parameters(&main_graph, &branch_graph);
        // `node_delta` returns (created, modified, deleted). Created nodes are
        // additions on the branch; deleted nodes are present only on main.
        let (added_nodes, changed_nodes, removed_nodes) = node_delta(&main_graph, &branch_graph);
        let after = self.evaluate_graph(&branch_graph)?.digest;
        let before = self.evaluate_graph(&main_graph)?.digest;
        self.refresh_live_solids()?;
        Ok(BranchDiff {
            branch: branch_name.to_owned(),
            base: "main".to_owned(),
            added_parameters,
            removed_parameters,
            changed_parameters,
            added_nodes,
            removed_nodes,
            changed_nodes,
            volume_mm3: MetricDelta {
                before: before.total_volume_mm3,
                after: after.total_volume_mm3,
            },
            bbox: BBoxDelta {
                before_min: before.bbox_min,
                before_max: before.bbox_max,
                after_min: after.bbox_min,
                after_max: after.bbox_max,
            },
        })
    }

    /// Fast-forward `main` with the preview when `main` has not moved since the fork.
    pub fn commit_preview(&mut self, branch_name: &str) -> Result<ExecOutcome, RuntimeError> {
        self.commit_preview_inner(branch_name, None, None, None, None, false)
    }

    /// Fast-forward `main` with an explicit actor recorded on the merge oplog entry.
    pub fn commit_preview_with_actor(
        &mut self,
        branch_name: &str,
        actor: Actor,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.commit_preview_inner(branch_name, Some(actor), None, None, None, false)
    }

    pub fn commit_preview_cancellable(
        &mut self,
        branch_name: &str,
        extra: Option<&CancelToken>,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.commit_preview_inner(branch_name, None, extra, None, None, false)
    }

    /// Promote the candidate and check out `main` in the same SQLite transaction.
    pub fn commit_candidate_switching_to_main(
        &mut self,
        branch_name: &str,
    ) -> Result<ExecOutcome, RuntimeError> {
        self.commit_preview_inner(branch_name, None, None, None, None, true)
    }

    /// Fast-forward `main` with a preview branch after verifying optional host-issued approval.
    pub fn commit_preview_with_approval(
        &mut self,
        branch_name: &str,
        actor: Actor,
        expected_revision: Option<u64>,
        approval_token: Option<&str>,
    ) -> Result<ExecOutcome, RuntimeError> {
        ensure_running(&self.cancel, None)?;
        let auth = if self.mode == RuntimeMode::LiveAttached
            && (matches!(actor, Actor::ExternalAgent { .. }) || approval_token.is_some())
        {
            Some(self.authorize_live_attach_mutation(
                LiveAttachOperation::CommitPreview,
                branch_name,
                expected_revision,
                approval_token,
            )?)
        } else {
            None
        };
        let bound_preview_rev = expected_revision.or_else(|| auth.as_ref().map(|a| a.revision));
        let bound_main_rev = auth.as_ref().and_then(|a| a.main_revision);
        self.commit_preview_inner(
            branch_name,
            Some(actor),
            None,
            bound_preview_rev,
            bound_main_rev,
            false,
        )
    }

    pub(crate) fn commit_preview_inner(
        &mut self,
        branch_name: &str,
        explicit_actor: Option<Actor>,
        extra: Option<&CancelToken>,
        bound_preview_rev: Option<u64>,
        bound_main_rev: Option<u64>,
        checkout_main: bool,
    ) -> Result<ExecOutcome, RuntimeError> {
        let started = Instant::now();
        let res = self.commit_preview_impl(
            branch_name,
            explicit_actor,
            extra,
            bound_preview_rev,
            bound_main_rev,
            checkout_main,
        );
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(outcome) => cad_observe::tracing::info!(
                component = "cad-runtime.history",
                operation = "commit_preview",
                duration_ms,
                "committed preview branch (rev={})",
                outcome.revision
            ),
            Err(err) => log_runtime_error(
                "cad-runtime.history",
                "commit_preview",
                Some(&self.path),
                duration_ms,
                err,
            ),
        }
        res
    }

    fn commit_preview_impl(
        &mut self,
        branch_name: &str,
        explicit_actor: Option<Actor>,
        extra: Option<&CancelToken>,
        bound_preview_rev: Option<u64>,
        bound_main_rev: Option<u64>,
        checkout_main: bool,
    ) -> Result<ExecOutcome, RuntimeError> {
        ensure_running(&self.cancel, extra)?;
        if branch_name == "main" || branch_name.trim().is_empty() {
            return Err(RuntimeError::ProtectedBranch(branch_name.to_owned()));
        }
        let preview = self
            .branch_info(branch_name)?
            .ok_or_else(|| RuntimeError::UnknownBranch(branch_name.to_owned()))?;
        let base_revision = seq_to_rev(preview.base_seq.unwrap_or(0));
        let (main_graph, main_seq) = self.container.load_branch_graph_with_seq("main")?;
        let main_revision = seq_to_rev(main_seq);
        if main_revision != base_revision
            || bound_main_rev.is_some_and(|exp_main| main_revision != exp_main)
        {
            return Err(RuntimeError::PreviewDiverged {
                main_revision,
                base_revision,
            });
        }

        let merge_oplog_actor = match &explicit_actor {
            Some(actor) => to_oplog(actor),
            None => self
                .container
                .oplog_entries(Some(branch_name))?
                .last()
                .map(|entry| entry.actor)
                .unwrap_or_else(|| to_oplog(&self.actor)),
        };

        let (preview_graph, preview_seq) = self.container.load_branch_graph_with_seq(branch_name)?;
        let preview_revision = seq_to_rev(preview_seq);
        if let Some(exp_preview) = bound_preview_rev
            && preview_revision != exp_preview
        {
            return Err(self.conflict(exp_preview, preview_revision, branch_name)?);
        }

        let patch_id = format!("preview-merge-{}", branch_name.replace('/', "-"));
        let mut patch = cad_kcl_bridge::diff_graphs(&main_graph, &preview_graph, &patch_id);
        let (staged, summary, delta) = if patch.ops.is_empty() {
            (
                main_graph,
                ChangeSummary {
                    title: "No semantic changes".to_owned(),
                    lines: vec![format!("`{branch_name}` already matches main.")],
                    changes: Vec::new(),
                },
                (Vec::new(), Vec::new(), Vec::new()),
            )
        } else {
            patch.description = format!("commit preview {branch_name}");
            let mut staged = main_graph.clone();
            staged
                .apply_patch(&patch)
                .map_err(|err| RuntimeError::Eval(err.to_string()))?;
            let delta = node_delta(&main_graph, &staged);
            (
                staged,
                ChangeSummary {
                    title: patch.description.clone(),
                    lines: vec![format!("Merged `{branch_name}` into main.")],
                    changes: Vec::new(),
                },
                delta,
            )
        };
        ensure_running(&self.cancel, extra)?;
        let preflight = self.evaluate_graph(&staged)?;
        ensure_running(&self.cancel, extra)?;
        let cancel_check = || self.cancel.is_cancelled_with(extra);
        let entry = self
            .container
            .promote_branch_patch_with_options(
                branch_name,
                "main",
                &patch,
                merge_oplog_actor,
                main_seq,
                preview_seq,
                PromotionOptions {
                    checkout_main,
                    cancel_check: Some(&cancel_check),
                },
            )
            .map_err(|err| match err {
                ContainerError::BranchRevisionConflict { branch, actual, .. }
                    if branch == "main" =>
                {
                    RuntimeError::PreviewDiverged {
                        main_revision: actual,
                        base_revision,
                    }
                }
                ContainerError::BranchRevisionConflict {
                    branch,
                    expected,
                    actual,
                } => self
                    .conflict(expected, actual, &branch)
                    .unwrap_or_else(|err| err),
                other => self.map_container_err("main", other),
            })?;
        let revision = entry.map_or(main_revision, |entry| seq_to_rev(entry.seq));
        if checkout_main || self.active_branch == branch_name {
            self.active_branch = "main".to_owned();
        }
        self.revoke_live_attach_approvals_for_branch(branch_name);
        let (solids, recovery_hints) = self.adopt_committed("main", staged, revision, preflight)?;
        let (created_nodes, modified_nodes, deleted_nodes) = delta;
        Ok(ExecOutcome {
            revision,
            branch: "main".to_owned(),
            summary,
            created_nodes,
            modified_nodes,
            deleted_nodes,
            solids,
            recovery_hints,
        })
    }

    /// Drop a preview branch. `main` is left as it was.
    pub fn discard_preview(&mut self, branch_name: &str) -> Result<(), RuntimeError> {
        self.discard_preview_inner(branch_name, None)
    }

    /// Drop a preview branch after verifying optional host-issued approval.
    pub fn discard_preview_with_approval(
        &mut self,
        branch_name: &str,
        actor: Actor,
        expected_revision: Option<u64>,
        approval_token: Option<&str>,
    ) -> Result<(), RuntimeError> {
        ensure_running(&self.cancel, None)?;
        let auth = if self.mode == RuntimeMode::LiveAttached
            && (matches!(actor, Actor::ExternalAgent { .. }) || approval_token.is_some())
        {
            Some(self.authorize_live_attach_mutation(
                LiveAttachOperation::DiscardPreview,
                branch_name,
                expected_revision,
                approval_token,
            )?)
        } else {
            None
        };
        let bound_expected = expected_revision.or_else(|| auth.as_ref().map(|a| a.revision));
        self.discard_preview_inner(branch_name, bound_expected)
    }

    fn discard_preview_inner(
        &mut self,
        branch_name: &str,
        expected_revision: Option<u64>,
    ) -> Result<(), RuntimeError> {
        let started = Instant::now();
        let res = (|| -> Result<(), RuntimeError> {
            if branch_name == "main" || branch_name.trim().is_empty() {
                return Err(RuntimeError::ProtectedBranch(branch_name.to_owned()));
            }
            self.container
                .discard_branch_atomically(
                    branch_name,
                    "main",
                    expected_revision.map(|rev| i64::try_from(rev).unwrap_or(i64::MAX)),
                )
                .map_err(|err| match err {
                    ContainerError::RevisionConflict { expected, actual } => self
                        .conflict(expected, actual, branch_name)
                        .unwrap_or_else(|e| e),
                    other => self.map_container_err(branch_name, other),
                })?;
            self.revoke_live_attach_approvals_for_branch(branch_name);
            if self.active_branch == branch_name {
                self.refresh_checkout()
                    .map_err(|err| err.after_commit(branch_name, None))?;
            }
            Ok(())
        })();
        let duration_ms = started.elapsed().as_millis() as u64;
        match &res {
            Ok(()) => cad_observe::tracing::info!(
                component = "cad-runtime.history",
                operation = "discard_preview",
                duration_ms,
                "discarded preview branch"
            ),
            Err(err) => log_runtime_error(
                "cad-runtime.history",
                "discard_preview",
                Some(&self.path),
                duration_ms,
                err,
            ),
        }
        res
    }
}

pub(crate) fn seq_to_rev(seq: i64) -> u64 {
    u64::try_from(seq).unwrap_or(0)
}

pub(crate) fn head_of(container: &SqliteContainer, branch: &str) -> Result<u64, RuntimeError> {
    let branches = container.list_branches()?;
    let info = branches
        .into_iter()
        .find(|item| item.branch_name == branch)
        .ok_or_else(|| RuntimeError::UnknownBranch(branch.to_owned()))?;
    Ok(seq_to_rev(info.head_seq))
}

pub(crate) fn latest_summary(
    container: &SqliteContainer,
    branch: &str,
    revision: u64,
) -> Result<String, RuntimeError> {
    if revision == 0 {
        return Ok(format!(
            "branch {branch} is at the baseline (revision 0)"
        ));
    }
    let entries = container.oplog_entries(Some(branch))?;
    if let Some(entry) = entries
        .iter()
        .find(|entry| seq_to_rev(entry.seq) == revision)
    {
        return Ok(entry.description.clone());
    }
    Ok(format!("branch {branch} is at revision {revision}"))
}

pub(crate) fn diff_parameters(
    before: &CanonicalGraph,
    after: &CanonicalGraph,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    for (name, parameter) in &before.parameters {
        match after.parameters.get(name) {
            None => removed.push(name.clone()),
            Some(other) if other != parameter => changed.push(name.clone()),
            Some(_) => {}
        }
    }
    for name in after.parameters.keys() {
        if !before.parameters.contains_key(name) {
            added.push(name.clone());
        }
    }
    added.sort();
    removed.sort();
    changed.sort();
    (added, removed, changed)
}

/// `(created, modified, deleted)` node ids. `before` is the older graph.
pub(crate) fn node_delta(
    before: &CanonicalGraph,
    after: &CanonicalGraph,
) -> (Vec<NodeId>, Vec<NodeId>, Vec<NodeId>) {
    let mut created = Vec::new();
    let mut modified = Vec::new();
    let mut deleted = Vec::new();
    for (id, node) in &before.nodes {
        match after.nodes.get(id) {
            None => deleted.push(node.id.clone()),
            Some(other) if other != node => modified.push(node.id.clone()),
            Some(_) => {}
        }
    }
    for (id, node) in &after.nodes {
        if !before.nodes.contains_key(id) {
            created.push(node.id.clone());
        }
    }
    created.sort();
    modified.sort();
    deleted.sort();
    (created, modified, deleted)
}
