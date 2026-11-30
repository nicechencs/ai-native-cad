//! `cad-cli api apply`: one atomic batch of semantic commands.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use cad_api::{ChangeSummary, NodeRecoveryHint, SemanticCommand, apply_commands};
use cad_container::{BranchPurpose, OplogActor, SqliteContainer};
use cad_evaluator::{GraphEvaluator, PreloadedExternalRefs, ProjectEvalInput};
use cad_ir::NodeState;
use cad_runtime::{Actor, BranchTarget, DocumentSession, ExecOutcome, RuntimeError, SolidDigest};
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::{Value, json};

use crate::runtime_host::{self, HostError, LiveClient};

#[derive(Args)]
pub(crate) struct ApiArgs {
    #[command(subcommand)]
    command: ApiCommand,
}

#[derive(Subcommand)]
enum ApiCommand {
    /// Apply a batch of semantic commands and print the new revision.
    Apply {
        /// `.aicad` project to open or create.
        #[arg(long, value_name = "PATH")]
        project: Option<PathBuf>,
        /// Workspace root. Relative project paths stay inside this directory.
        #[arg(long, value_name = "DIR", default_value = ".")]
        workspace: PathBuf,
        /// JSON array, one command object, or `@path` to a JSON file.
        #[arg(long, value_name = "JSON_OR_@FILE")]
        commands: Option<String>,
        /// Reject the batch when the target branch is no longer at this revision.
        #[arg(long, value_name = "REV")]
        expected_revision: Option<u64>,
        /// Branch to write. A missing name is created from `main`.
        #[arg(long, value_name = "NAME")]
        branch: Option<String>,
        /// Stay in this process even when a desktop Live-Attach host is running.
        #[arg(long)]
        headless: bool,
        /// Print the outcome as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(crate) fn run(args: ApiArgs) -> ExitCode {
    match args.command {
        ApiCommand::Apply {
            project,
            workspace,
            commands,
            expected_revision,
            branch,
            headless,
            json,
        } => apply(
            project,
            workspace,
            commands,
            expected_revision,
            branch,
            headless,
            json,
        ),
    }
}

fn apply(
    project: Option<PathBuf>,
    workspace: PathBuf,
    commands: Option<String>,
    expected_revision: Option<u64>,
    branch: Option<String>,
    headless: bool,
    json: bool,
) -> ExitCode {
    let Some(commands) = commands else {
        return fail(
            json,
            &HostError::new(
                "E400_INVALID_COMMAND",
                "api apply requires --commands <json-or-@file>",
            ),
        );
    };
    let commands = match load_commands(&commands) {
        Ok(commands) => commands,
        Err(err) => return fail(json, &err),
    };
    if let Some(live) = runtime_host::try_live_client(&workspace, project.as_deref(), headless) {
        return match apply_live(&live, commands, expected_revision, branch.as_deref()) {
            Ok(outcome) => print_outcome(&outcome, json),
            Err(err) => fail(json, &err),
        };
    }
    let project = match runtime_host::require_project(project.as_deref()) {
        Ok(project) => project,
        Err(err) => return fail(json, &err),
    };
    let mut session = match runtime_host::open_or_create(&workspace, project) {
        Ok(session) => session,
        Err(err) => return fail(json, &err),
    };
    match apply_batch(
        &mut session,
        commands,
        expected_revision,
        branch.as_deref(),
        None,
    ) {
        Ok(outcome) => print_outcome(&outcome, json),
        Err(err) => fail(json, &HostError::from_runtime(err)),
    }
}

fn apply_live(
    live: &LiveClient,
    commands: Vec<SemanticCommand>,
    expected_revision: Option<u64>,
    branch: Option<&str>,
) -> Result<ExecOutcome, HostError> {
    const LIVE_DEFAULT_PREVIEW_BRANCH: &str = "agent/cad-cli/api-apply";
    let trimmed_branch = branch.map(str::trim).filter(|name| !name.is_empty());
    let listed_branches = || -> Result<Vec<serde_json::Value>, HostError> {
        let listed = live.call_tool("cad_branch_control", json!({ "action": "list" }))?;
        Ok(listed["branches"].as_array().cloned().unwrap_or_default())
    };
    let head_of = |branches: &[serde_json::Value], name: &str| -> Option<u64> {
        branches
            .iter()
            .find(|item| item["branch_name"].as_str() == Some(name))
            .and_then(|item| item["head_seq"].as_u64())
    };
    let expected = match expected_revision {
        Some(rev) => rev,
        None => {
            let branches = listed_branches()?;
            let target_lookup = trimmed_branch.unwrap_or(LIVE_DEFAULT_PREVIEW_BRANCH);
            if let Some(head) = head_of(&branches, target_lookup) {
                head
            } else {
                let ctx = live.call_tool("cad_session_context", json!({}))?;
                ctx["revision"].as_u64().ok_or_else(|| {
                    HostError::new("E_IO", "live-attach session context omitted revision")
                })?
            }
        }
    };
    let branch_policy = match trimmed_branch {
        None => "preview".to_owned(),
        Some("main") => "main".to_owned(),
        Some(name) => {
            let branches = listed_branches()?;
            if head_of(&branches, name).is_none() {
                return Err(HostError::new(
                    "E_UNKNOWN_BRANCH",
                    format!(
                        "branch `{name}` does not exist on the live-attached desktop host; pass --headless to fork a new named branch or omit --branch to target the default preview branch `{LIVE_DEFAULT_PREVIEW_BRANCH}`"
                    ),
                ));
            }
            format!("named:{name}")
        }
    };
    let payload = live.call_tool(
        "cad_apply_commands",
        json!({
            "expected_revision": expected,
            "actor": {
                "kind": "external_agent",
                "client": "cad-cli",
                "session_id": "api-apply",
            },
            "branch_policy": branch_policy,
            "commands": commands,
        }),
    )?;
    serde_json::from_value(payload).map_err(|err| {
        HostError::new(
            "E_IO",
            format!("cannot decode live-attach apply outcome: {err}"),
        )
    })
}

pub(crate) fn apply_batch(
    session: &mut DocumentSession,
    commands: Vec<SemanticCommand>,
    expected_revision: Option<u64>,
    branch: Option<&str>,
    actor: Option<Actor>,
) -> Result<ExecOutcome, cad_runtime::RuntimeError> {
    let actor = actor.unwrap_or_else(|| Actor::ExternalAgent {
        client: "cad-cli".to_owned(),
        session_id: "api-apply".to_owned(),
    });
    let target = match branch.map(str::trim).filter(|name| !name.is_empty()) {
        None => BranchTarget::Active,
        Some("main") => BranchTarget::Main,
        Some(name) if name == session.active_branch() => BranchTarget::Active,
        Some(name) => {
            if !session
                .list_branches()?
                .iter()
                .any(|info| info.branch_name == name)
            {
                return fork_and_apply(session, name, expected_revision, actor, commands);
            }
            BranchTarget::Named(name.to_owned())
        }
    };
    session.exec_semantic_cmds(expected_revision, actor, target, commands)
}

fn fork_and_apply(
    session: &DocumentSession,
    branch: &str,
    expected_revision: Option<u64>,
    actor: Actor,
    commands: Vec<SemanticCommand>,
) -> Result<ExecOutcome, RuntimeError> {
    let cancel = session.cancel_token();
    if cancel.is_cancelled() {
        return Err(RuntimeError::Cancelled);
    }
    let mut container = SqliteContainer::open(session.path())?;
    let (base, seq) = container.load_branch_graph_with_seq("main")?;
    let seen = u64::try_from(seq).unwrap_or_default();
    if let Some(expected) = expected_revision.filter(|expected| *expected != seen) {
        return Err(RuntimeError::RevisionConflict {
            expected,
            actual: seen,
            latest_summary: format!("main revision {seen}"),
        });
    }

    let applied = apply_commands(&base, &commands)?;
    let graph = &applied.graph;
    let blobs = container.load_graph_blobs(graph)?;
    let external_refs = PreloadedExternalRefs::preload_from_sqlite(&container, graph)?;
    let mut evaluator = GraphEvaluator::with_shared_merkle_cache(
        session.kernel().as_ref(),
        session.shared_merkle_cache(),
    );
    evaluator.set_kernel_fingerprint(session.kernel_fingerprint());
    let report = evaluator
        .evaluate_project_input(&ProjectEvalInput {
            graph,
            blobs: &blobs,
            parent_container: Some(session.path()),
            workspace_root: Some(session.workspace_root()),
            external_refs: Some(&external_refs),
        })
        .map_err(|err| RuntimeError::Eval(err.to_string()))?;
    let (solid_ids, pattern_ids) = report.terminal_solid_and_pattern_ids(graph);
    let (mut output_count, mut volume, mut bbox) = report.implicit_output_summary();
    let use_terminal = output_count > 0 || !solid_ids.is_empty() || !pattern_ids.is_empty();
    for (id, solid) in &report.output_solids {
        if !use_terminal || solid_ids.contains(id) {
            let check = report
                .output_checks
                .get(id)
                .cloned()
                .unwrap_or_else(|| session.kernel().check_solid(solid));
            output_count += 1;
            volume += check.volume_mm3;
            bbox = bbox.union(check.bbox_mm);
        }
    }
    for (id, pattern) in &report.output_instanced_patterns {
        if !use_terminal || pattern_ids.contains(id) {
            output_count += 1;
            volume += pattern.total_volume_mm3.unwrap_or_else(|| {
                pattern.prototype_check.volume_mm3 * pattern.total_instances as f64
            });
            bbox = bbox.union(pattern.total_bbox_mm);
        }
    }
    let (bbox_min, bbox_max) = if bbox.is_valid() {
        (bbox.min, bbox.max)
    } else {
        ([0.0; 3], [0.0; 3])
    };
    let recovery_hints = report
        .node_reports
        .iter()
        .filter_map(|(id, item)| {
            serde_json::to_value(item.recovery_hint.as_ref()?)
                .ok()
                .map(|hint| NodeRecoveryHint {
                    node_id: id.clone(),
                    hint,
                })
        })
        .collect();
    let solids = SolidDigest {
        output_count,
        valid_nodes: report
            .node_reports
            .values()
            .filter(|item| item.status == NodeState::Valid)
            .count(),
        total_volume_mm3: volume,
        bbox_min,
        bbox_max,
        cache_hits: report.cache_hits,
        cache_misses: report.cache_misses,
        recomputed_nodes: report.recomputed_nodes,
    };
    if cancel.is_cancelled() {
        return Err(RuntimeError::Cancelled);
    }
    let (revision, summary) = if applied.patch.ops.is_empty() {
        container.create_branch_with_purpose_and_expected_seq(
            branch,
            Some("main"),
            BranchPurpose::AiCandidate,
            Some(seen),
        )?;
        (
            seen,
            ChangeSummary {
                title: "No semantic changes".to_owned(),
                lines: Vec::new(),
                changes: Vec::new(),
            },
        )
    } else {
        let actor = match actor {
            Actor::HumanUi => OplogActor::HumanGui,
            Actor::BuiltinAgent | Actor::ExternalAgent { .. } => OplogActor::AiAgent,
            Actor::PythonSdk => OplogActor::PythonSdk,
            Actor::KclView => OplogActor::KclSync,
        };
        let entry = container.fork_branch_and_apply_patch(
            branch,
            Some("main"),
            BranchPurpose::AiCandidate,
            Some(seen),
            &applied.patch,
            actor,
            Some(&|| cancel.is_cancelled()),
        )?;
        (
            u64::try_from(entry.seq).unwrap_or_default(),
            applied.summary,
        )
    };
    Ok(ExecOutcome {
        revision,
        branch: branch.to_owned(),
        summary,
        created_nodes: applied.created_nodes,
        modified_nodes: applied.modified_nodes,
        deleted_nodes: applied.deleted_nodes,
        solids,
        recovery_hints,
    })
}

fn load_commands(spec: &str) -> Result<Vec<SemanticCommand>, HostError> {
    let text = if let Some(path) = spec.strip_prefix('@') {
        if path.is_empty() {
            return Err(HostError::new(
                "E400_INVALID_COMMAND",
                "commands @file path is empty",
            ));
        }
        fs::read_to_string(path).map_err(|err| {
            HostError::new("E_IO", format!("cannot read commands file `{path}`: {err}"))
        })?
    } else {
        spec.to_owned()
    };
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}').trim()).map_err(|err| {
        HostError::new(
            "E400_INVALID_COMMAND",
            format!("commands are not JSON: {err}"),
        )
    })?;
    parse_commands_value(value)
}

pub(crate) fn parse_commands_value(value: Value) -> Result<Vec<SemanticCommand>, HostError> {
    let list = if value.is_array() {
        value
    } else if value.is_object() {
        Value::Array(vec![value])
    } else {
        return Err(HostError::new(
            "E400_INVALID_COMMAND",
            "commands must be a SemanticCommand or a JSON array",
        ));
    };
    if list.as_array().is_some_and(Vec::is_empty) {
        return Err(HostError::new(
            "E400_INVALID_COMMAND",
            "commands must contain at least one SemanticCommand",
        ));
    }
    serde_json::from_value(list).map_err(|err| {
        HostError::new(
            "E400_INVALID_COMMAND",
            format!("invalid SemanticCommand batch: {err}"),
        )
    })
}

fn print_outcome(outcome: &ExecOutcome, json: bool) -> ExitCode {
    if json {
        return print_value(outcome);
    }
    println!(
        "applied revision {} on branch {}",
        outcome.revision, outcome.branch
    );
    if !outcome.summary.title.is_empty() {
        println!("{}", outcome.summary.title);
    }
    if !outcome.created_nodes.is_empty() {
        let ids: Vec<_> = outcome
            .created_nodes
            .iter()
            .map(|id| id.0.as_str())
            .collect();
        println!("created: {}", ids.join(", "));
    }
    ExitCode::SUCCESS
}

fn print_value(value: &impl Serialize) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => fail(
            true,
            &HostError::new("E_IO", format!("cannot encode JSON: {err}")),
        ),
    }
}

fn fail(json: bool, err: &HostError) -> ExitCode {
    let runtime_code = if err.code == "E_IO" {
        cad_observe::codes::R016_IO_ERROR
    } else {
        cad_observe::codes::R011_IPC_FAILED
    };
    tracing::error!(
        component = "cad-cli",
        operation = "api",
        code = runtime_code,
        error_type = %err.code,
        "{}",
        cad_observe::sanitize_message(&err.message)
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "status": "error",
                "code": err.code,
                "message": err.message,
            })
        );
    }
    eprintln!("error: {}: {}", err.code, err.message);
    ExitCode::from(1)
}
