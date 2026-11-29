"""AI Best-of-N candidate patch exploration on lightweight container branches.

Architecture boundary: this module NEVER touches relational database drivers or raw SQL.
All branch creation, checkout, atomic ``GraphPatch`` application, and DFM
verification flow strictly through ``cad-cli project`` contracts.
"""

from __future__ import annotations

import copy
import json
import math
import os
import shutil
import subprocess
import tempfile
from collections.abc import Callable, Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from statistics import mean, pstdev
from typing import TYPE_CHECKING, Any

from .compiler_bridge import discover_cad_cli
from .daemon_client import (
    CadDaemonClient,
    CadDaemonError,
    DaemonMethodUnsupported,
    DaemonTimeoutError,
)
from .grpo_dataset_pipeline import (
    GrpoPromptGroup,
    RewardWeights,
    RolloutCandidateMetrics,
    compute_grpo_group_advantages,
    export_grpo_training_jsonl,
    rollout_metrics_from_verification_report,
)
from .llm import LLMConfigError
from .runtime_client import DEFAULT_DAEMON_POOL, _discovery_mismatches_project

if TYPE_CHECKING:
    from .contracts import DesignContract
    from .graph_patch_agent import TrackRoute, TrajectoryLogger
    from .semantic_agent import EditContext, SemanticPlanner

_CLI_TIMEOUT_SEC = 120.0


class BranchExplorationError(RuntimeError):
    """Raised when ``BranchPatchExplorer`` cannot execute CLI branch operations."""


@dataclass(frozen=True, slots=True)
class CandidatePatchSpec:
    """One candidate ``GraphPatch`` proposed during Best-of-N rollout sampling."""

    candidate_id: str
    description: str
    patch: dict[str, Any]

    def __post_init__(self) -> None:
        cid = _validate_branch_segment(self.candidate_id, "candidate_id")
        if not isinstance(self.description, str):
            raise TypeError("description must be a string")
        if not isinstance(self.patch, dict):
            raise TypeError("patch must be a dict")
        object.__setattr__(self, "candidate_id", cid)
        object.__setattr__(self, "patch", copy.deepcopy(self.patch))

    def to_dict(self) -> dict[str, Any]:
        return {
            "candidate_id": self.candidate_id,
            "description": self.description,
            "patch": copy.deepcopy(self.patch),
        }


@dataclass(frozen=True, slots=True)
class CandidateGateVerdict:
    """Verification outcome returned by a pluggable gate/reward callback."""

    gate_passed: bool
    score: float
    diagnostics: list[str]
    kept_node_cache_hits: int = 0

    def __post_init__(self) -> None:
        if not isinstance(self.gate_passed, bool):
            raise TypeError("gate_passed must be a bool")
        score = _require_finite_float(self.score, "score")
        hits = _require_nonneg_int(self.kept_node_cache_hits, "kept_node_cache_hits")
        diags = _normalize_diagnostics(self.diagnostics)
        object.__setattr__(self, "score", score)
        object.__setattr__(self, "diagnostics", diags)
        object.__setattr__(self, "kept_node_cache_hits", hits)


@dataclass(frozen=True, slots=True)
class CandidateEvalOutcome:
    """Outcome of evaluating a single candidate branch in Best-of-N exploration."""

    candidate_id: str
    branch_name: str
    applied_ok: bool
    gate_passed: bool
    score: float
    diagnostics: list[str]
    kept_node_cache_hits: int = 0

    def __post_init__(self) -> None:
        if not isinstance(self.candidate_id, str) or not self.candidate_id.strip():
            raise ValueError("candidate_id must be a non-empty string")
        if not isinstance(self.branch_name, str) or not self.branch_name.strip():
            raise ValueError("branch_name must be a non-empty string")
        if not isinstance(self.applied_ok, bool):
            raise TypeError("applied_ok must be a bool")
        if not isinstance(self.gate_passed, bool):
            raise TypeError("gate_passed must be a bool")
        score = _require_finite_float(self.score, "score")
        hits = _require_nonneg_int(self.kept_node_cache_hits, "kept_node_cache_hits")
        diags = _normalize_diagnostics(self.diagnostics)
        object.__setattr__(self, "score", score)
        object.__setattr__(self, "diagnostics", diags)
        object.__setattr__(self, "kept_node_cache_hits", hits)

    def to_dict(self) -> dict[str, Any]:
        return {
            "candidate_id": self.candidate_id,
            "branch_name": self.branch_name,
            "applied_ok": self.applied_ok,
            "gate_passed": self.gate_passed,
            "score": self.score,
            "diagnostics": list(self.diagnostics),
            "kept_node_cache_hits": self.kept_node_cache_hits,
        }


@dataclass(frozen=True, slots=True)
class BestOfNExplorationResult:
    """Summary of a Best-of-N multi-branch candidate patch exploration run."""

    base_branch: str
    active_branch: str
    winner_candidate_id: str | None
    winner_branch: str | None
    winner_score: float | None
    rolled_back_to_base: bool
    outcomes: list[CandidateEvalOutcome]
    grpo_record: dict[str, Any] | None = None

    def __post_init__(self) -> None:
        if not isinstance(self.base_branch, str) or not self.base_branch.strip():
            raise ValueError("base_branch must be a non-empty string")
        if not isinstance(self.active_branch, str) or not self.active_branch.strip():
            raise ValueError("active_branch must be a non-empty string")
        if not isinstance(self.rolled_back_to_base, bool):
            raise TypeError("rolled_back_to_base must be a bool")
        if self.winner_score is not None:
            object.__setattr__(
                self,
                "winner_score",
                _require_finite_float(self.winner_score, "winner_score"),
            )
        object.__setattr__(self, "outcomes", list(self.outcomes))
        if self.grpo_record is not None:
            object.__setattr__(self, "grpo_record", copy.deepcopy(self.grpo_record))

    def to_dict(self) -> dict[str, Any]:
        return {
            "base_branch": self.base_branch,
            "active_branch": self.active_branch,
            "winner_candidate_id": self.winner_candidate_id,
            "winner_branch": self.winner_branch,
            "winner_score": self.winner_score,
            "rolled_back_to_base": self.rolled_back_to_base,
            "outcomes": [item.to_dict() for item in self.outcomes],
            "grpo_record": copy.deepcopy(self.grpo_record),
        }


@dataclass(frozen=True, slots=True)
class SemanticRolloutConfig:
    """Configuration for V2 semantic Best-of-N candidate rollout over SQLite branches."""

    num_candidates: int = 3
    base_branch: str = "main"
    branch_prefix: str = "ai/cand"
    track: str = "parametric_brep"
    require_full_pass: bool = False
    reward_weights: RewardWeights | None = None
    grpo_out_path: Path | None = None
    append_grpo: bool = True
    prompt_id: str | None = None
    max_workers: int = 0
    parallel_planning: bool = True

    def __post_init__(self) -> None:
        if isinstance(self.num_candidates, bool) or not isinstance(self.num_candidates, int) or self.num_candidates < 1:
            raise ValueError("num_candidates must be a positive integer")
        if isinstance(self.max_workers, bool) or not isinstance(self.max_workers, int) or self.max_workers < 0:
            raise ValueError("max_workers must be a non-negative integer")
        if not isinstance(self.parallel_planning, bool):
            raise TypeError("parallel_planning must be a bool")
        base = _validate_branch_name(self.base_branch, "base_branch")
        prefix = _validate_branch_name(self.branch_prefix, "branch_prefix")
        object.__setattr__(self, "base_branch", base)
        object.__setattr__(self, "branch_prefix", prefix)
        if self.grpo_out_path is not None:
            object.__setattr__(self, "grpo_out_path", Path(self.grpo_out_path))


def _resolve_worker_count(num_items: int, max_workers: int) -> int:
    if isinstance(max_workers, bool) or not isinstance(max_workers, int) or max_workers < 0:
        raise ValueError("max_workers must be a non-negative integer")
    if num_items <= 1:
        return 1
    if max_workers == 0:
        return max(1, min(num_items, os.cpu_count() or 4))
    return max(1, min(num_items, max_workers))


@dataclass(frozen=True, slots=True)
class SemanticCandidateOutcome:
    """Verification & GRPO scoring outcome for one V2 semantic candidate branch."""

    candidate_id: str
    branch_name: str
    commands: list[dict[str, Any]]
    commands_json: str
    applied_ok: bool
    overall_status: str
    gate_passed: bool
    reward: float
    group_advantage: float
    reward_breakdown: dict[str, float]
    diagnostics: list[str]
    verification: dict[str, Any] | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "candidate_id": self.candidate_id,
            "branch_name": self.branch_name,
            "commands": copy.deepcopy(self.commands),
            "commands_json": self.commands_json,
            "applied_ok": self.applied_ok,
            "overall_status": self.overall_status,
            "gate_passed": self.gate_passed,
            "reward": self.reward,
            "group_advantage": self.group_advantage,
            "reward_breakdown": dict(self.reward_breakdown),
            "diagnostics": list(self.diagnostics),
            "verification": copy.deepcopy(self.verification),
        }


@dataclass(frozen=True, slots=True)
class SemanticBestOfNResult:
    """Summary of a V2 semantic Best-of-N rollout with GRPO group advantages."""

    base_branch: str
    active_branch: str
    winner_candidate_id: str | None
    winner_branch: str | None
    winner_score: float | None
    rolled_back_to_base: bool
    outcomes: list[SemanticCandidateOutcome]
    grpo_group: GrpoPromptGroup
    grpo_out_path: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "base_branch": self.base_branch,
            "active_branch": self.active_branch,
            "winner_candidate_id": self.winner_candidate_id,
            "winner_branch": self.winner_branch,
            "winner_score": self.winner_score,
            "rolled_back_to_base": self.rolled_back_to_base,
            "outcomes": [item.to_dict() for item in self.outcomes],
            "grpo_group": {
                "prompt_id": self.grpo_group.prompt_id,
                "prompt_text": self.grpo_group.prompt_text,
                "mean_reward": self.grpo_group.mean_reward,
                "std_reward": self.grpo_group.std_reward,
                "candidates": [
                    {
                        "candidate_id": c.candidate_id,
                        "track": c.track,
                        "patch_json": c.patch_json,
                        "reward_breakdown": dict(c.reward_breakdown),
                        "total_reward": c.total_reward,
                        "group_advantage": c.group_advantage,
                    }
                    for c in self.grpo_group.candidates
                ],
            },
            "grpo_out_path": self.grpo_out_path,
        }


CliRunner = Callable[..., subprocess.CompletedProcess[str]]
GateEvaluator = Callable[
    [Path, str, CandidatePatchSpec],
    CandidateGateVerdict | Mapping[str, Any] | tuple[Any, ...],
]


class BranchPatchExplorer:
    """Explore ``N`` candidate ``GraphPatch`` specs across lightweight container branches.

    Workflow per candidate ``i``:
    1. ``cad-cli project branch <path> create <branch_name> --from <base_branch> --purpose ai_candidate --json``
    2. ``cad-cli project branch <path> checkout <branch_name> --json`` +
       ``cad-cli project apply-patch <path> --patch <tmp.json> --branch <branch_name> --json``
    3. Evaluate candidate via ``gate_evaluator`` or ``cad-cli project dfm-check``
    4. Activate the highest-scoring gate-passing branch, or losslessly checkout
       ``base_branch`` when every candidate fails so the trunk stays 100% clean.
    """

    def __init__(
        self,
        *,
        cli_bin: str | Path | None = None,
        cli_runner: CliRunner | None = None,
        gate_evaluator: GateEvaluator | None = None,
        min_wall_mm: float = 1.5,
        min_draft_deg: float = 1.0,
        pull_dir: Sequence[float] = (0.0, 0.0, 1.0),
        trajectory_logger: TrajectoryLogger | None = None,
        grpo_jsonl_path: str | Path | None = None,
        clock: Callable[[], str] | None = None,
        timeout_sec: float = _CLI_TIMEOUT_SEC,
        daemon_client: CadDaemonClient | None = None,
        max_workers: int = 0,
    ) -> None:
        self._cli_bin = Path(cli_bin) if cli_bin is not None else None
        self._cli_runner = cli_runner
        self._gate_evaluator = gate_evaluator
        self._daemon_client = daemon_client
        if isinstance(max_workers, bool) or not isinstance(max_workers, int) or max_workers < 0:
            raise ValueError("max_workers must be a non-negative integer")
        self._default_max_workers = max_workers
        self._min_wall_mm = _require_finite_float(min_wall_mm, "min_wall_mm")
        if self._min_wall_mm < 0.0:
            raise ValueError("min_wall_mm must be nonnegative")
        self._min_draft_deg = _require_finite_float(min_draft_deg, "min_draft_deg")
        if isinstance(pull_dir, (str, bytes)) or len(pull_dir) != 3:
            raise ValueError("pull_dir must contain three coordinates")
        self._pull_dir = tuple(_require_finite_float(v, "pull_dir") for v in pull_dir)
        self._trajectory_logger = trajectory_logger
        self._grpo_jsonl_path = Path(grpo_jsonl_path) if grpo_jsonl_path is not None else None
        self._clock = clock or _utc_timestamp
        self._timeout_sec = _require_finite_float(timeout_sec, "timeout_sec")
        if self._timeout_sec <= 0.0:
            raise ValueError("timeout_sec must be positive")

    def explore_candidates(
        self,
        project_path: str | Path,
        candidates: Sequence[CandidatePatchSpec],
        *,
        base_branch: str = "main",
        branch_prefix: str = "ai-cand",
        prompt: str = "",
        prompt_id: str | None = None,
        task_route: str | TrackRoute | None = None,
        max_workers: int = 0,
    ) -> BestOfNExplorationResult:
        """Alias for :meth:`explore` supporting ``max_workers`` parallel candidate evaluation."""
        return self.explore(
            project_path,
            candidates,
            base_branch=base_branch,
            branch_prefix=branch_prefix,
            prompt=prompt,
            prompt_id=prompt_id,
            task_route=task_route,
            max_workers=max_workers,
        )

    def explore(
        self,
        project_path: str | Path,
        candidates: Sequence[CandidatePatchSpec],
        *,
        base_branch: str = "main",
        branch_prefix: str = "ai-cand",
        prompt: str = "",
        prompt_id: str | None = None,
        task_route: str | TrackRoute | None = None,
        max_workers: int = 0,
    ) -> BestOfNExplorationResult:
        """Run Best-of-N candidate evaluation and checkout the winning branch or ``base_branch``."""
        target = Path(project_path)
        base = _validate_branch_name(base_branch, "base_branch")
        prefix = _validate_branch_name(branch_prefix, "branch_prefix") if branch_prefix else ""

        candidate_list = list(candidates)
        if not candidate_list:
            raise ValueError("candidates must contain at least one CandidatePatchSpec")
        seen_ids: set[str] = set()
        for spec in candidate_list:
            if not isinstance(spec, CandidatePatchSpec):
                raise TypeError("every item in candidates must be a CandidatePatchSpec")
            if spec.candidate_id in seen_ids:
                raise ValueError(f"duplicate candidate_id {spec.candidate_id!r}")
            seen_ids.add(spec.candidate_id)

        cli_exec = self._resolve_cli_executable()
        req_workers = max_workers if max_workers != 0 else self._default_max_workers
        if self._cli_runner is not None and req_workers == 0:
            effective_workers = 1
        else:
            effective_workers = _resolve_worker_count(len(candidate_list), req_workers)

        if (
            effective_workers > 1
            and len(candidate_list) > 1
            and self._gate_evaluator is None
            and self._cli_runner is None
            and target.exists()
        ):
            outcomes = self._explore_patches_parallel_snapshots(
                cli_exec=cli_exec,
                target=target,
                base=base,
                prefix=prefix,
                candidates=candidate_list,
                max_workers=effective_workers,
            )
        else:
            outcomes = []
            for spec in candidate_list:
                branch_name = f"{prefix}/{spec.candidate_id}" if prefix else spec.candidate_id
                outcome = self._evaluate_one_candidate(
                    cli_exec=cli_exec,
                    project_path=target,
                    base_branch=base,
                    branch_name=branch_name,
                    spec=spec,
                )
                outcomes.append(outcome)

        passing = [item for item in outcomes if item.applied_ok and item.gate_passed]
        if passing:
            winner = max(passing, key=lambda item: item.score)
            checkout_ok, _, checkout_err = self._run_cli_json(
                cli_exec,
                ["project", "branch", str(target), "checkout", winner.branch_name, "--json"],
            )
            if not checkout_ok:
                raise BranchExplorationError(
                    f"failed to checkout winning branch {winner.branch_name!r}: {checkout_err}"
                )
            active_branch = winner.branch_name
            winner_id: str | None = winner.candidate_id
            winner_branch: str | None = winner.branch_name
            winner_score: float | None = winner.score
            rolled_back = False
        else:
            rollback_ok, _, rollback_err = self._run_cli_json(
                cli_exec,
                ["project", "branch", str(target), "checkout", base, "--json"],
            )
            if not rollback_ok:
                raise BranchExplorationError(
                    f"failed to restore base branch {base!r} after candidate failures: {rollback_err}"
                )
            active_branch = base
            winner_id = None
            winner_branch = None
            winner_score = None
            rolled_back = True

        route_str = _resolve_route(prompt, task_route)
        grpo_row = _build_grpo_record(
            prompt_id=prompt_id or f"best-of-n-{self._clock()}",
            prompt=prompt,
            task_route=route_str,
            base_branch=base,
            winner_candidate_id=winner_id,
            specs=candidate_list,
            outcomes=outcomes,
        )
        if self._grpo_jsonl_path is not None:
            _append_jsonl_row(self._grpo_jsonl_path, grpo_row)

        if self._trajectory_logger is not None:
            from .graph_patch_agent import TrajectoryRecord

            base_tag = _digest_label(f"{target}:{base}")
            for spec, outcome in zip(candidate_list, outcomes, strict=True):
                safe_patch = _sanitize_for_json(spec.patch)
                after_tag = (
                    _digest_label(f"{target}:{outcome.branch_name}:{canonical_patch_json(safe_patch)}")
                    if outcome.applied_ok
                    else base_tag
                )
                patch_id = str(spec.patch.get("patch_id") or spec.candidate_id)
                self._trajectory_logger.append(
                    TrajectoryRecord(
                        timestamp_utc=self._clock(),
                        task_route=route_str,
                        prompt=prompt,
                        patch_id=patch_id,
                        before_graph_sha256=base_tag,
                        after_graph_sha256=after_tag,
                        patch=safe_patch,
                        verified_ok=outcome.applied_ok and outcome.gate_passed,
                        reward_score=outcome.score,
                    )
                )

        return BestOfNExplorationResult(
            base_branch=base,
            active_branch=active_branch,
            winner_candidate_id=winner_id,
            winner_branch=winner_branch,
            winner_score=winner_score,
            rolled_back_to_base=rolled_back,
            outcomes=outcomes,
            grpo_record=grpo_row,
        )

    def _evaluate_one_candidate(
        self,
        *,
        cli_exec: str,
        project_path: Path,
        base_branch: str,
        branch_name: str,
        spec: CandidatePatchSpec,
    ) -> CandidateEvalOutcome:
        patch_error = _validate_patch_object(spec.patch)
        if patch_error is not None:
            return CandidateEvalOutcome(
                candidate_id=spec.candidate_id,
                branch_name=branch_name,
                applied_ok=False,
                gate_passed=False,
                score=0.0,
                diagnostics=[patch_error],
                kept_node_cache_hits=0,
            )

        create_ok, _, create_err = self._run_cli_json(
            cli_exec,
            [
                "project",
                "branch",
                str(project_path),
                "create",
                branch_name,
                "--from",
                base_branch,
                "--purpose",
                "ai_candidate",
                "--json",
            ],
        )
        if not create_ok:
            return CandidateEvalOutcome(
                candidate_id=spec.candidate_id,
                branch_name=branch_name,
                applied_ok=False,
                gate_passed=False,
                score=0.0,
                diagnostics=[f"branch create failed: {create_err}"],
                kept_node_cache_hits=0,
            )

        checkout_ok, _, checkout_err = self._run_cli_json(
            cli_exec,
            ["project", "branch", str(project_path), "checkout", branch_name, "--json"],
        )
        if not checkout_ok:
            return CandidateEvalOutcome(
                candidate_id=spec.candidate_id,
                branch_name=branch_name,
                applied_ok=False,
                gate_passed=False,
                score=0.0,
                diagnostics=[f"branch checkout failed: {checkout_err}"],
                kept_node_cache_hits=0,
            )

        patch_text = canonical_patch_json(spec.patch)
        temp_patch_path: Path | None = None
        try:
            with tempfile.NamedTemporaryFile(
                mode="w",
                encoding="utf-8",
                prefix=f"cand-{spec.candidate_id}-",
                suffix=".json",
                delete=False,
            ) as handle:
                handle.write(patch_text)
                temp_patch_path = Path(handle.name)

            apply_ok, apply_payload, apply_err = self._run_cli_json(
                cli_exec,
                [
                    "project",
                    "apply-patch",
                    str(project_path),
                    "--patch",
                    str(temp_patch_path),
                    "--branch",
                    branch_name,
                    "--json",
                ],
            )
        finally:
            if temp_patch_path is not None:
                temp_patch_path.unlink(missing_ok=True)

        if not apply_ok:
            return CandidateEvalOutcome(
                candidate_id=spec.candidate_id,
                branch_name=branch_name,
                applied_ok=False,
                gate_passed=False,
                score=0.0,
                diagnostics=[f"apply-patch rejected: {apply_err}"],
                kept_node_cache_hits=0,
            )

        apply_cache_hits = _extract_cache_hits(apply_payload)

        if self._gate_evaluator is not None:
            verdict = _coerce_gate_verdict(
                self._gate_evaluator(project_path, branch_name, spec),
                default_cache_hits=apply_cache_hits,
            )
        else:
            verdict = self._run_default_dfm_gate(
                cli_exec=cli_exec,
                project_path=project_path,
                default_cache_hits=apply_cache_hits,
            )

        return CandidateEvalOutcome(
            candidate_id=spec.candidate_id,
            branch_name=branch_name,
            applied_ok=True,
            gate_passed=verdict.gate_passed,
            score=verdict.score,
            diagnostics=verdict.diagnostics,
            kept_node_cache_hits=verdict.kept_node_cache_hits,
        )

    def _run_default_dfm_gate(
        self,
        *,
        cli_exec: str,
        project_path: Path,
        default_cache_hits: int,
    ) -> CandidateGateVerdict:
        pull_str = ",".join(format(v, ".16g") for v in self._pull_dir)
        ok, payload, err = self._run_cli_json(
            cli_exec,
            [
                "project",
                "dfm-check",
                str(project_path),
                "--min-wall-mm",
                format(self._min_wall_mm, ".16g"),
                "--min-draft-deg",
                format(self._min_draft_deg, ".16g"),
                "--pull-dir",
                pull_str,
                "--json",
            ],
        )
        if not ok or payload is None:
            return CandidateGateVerdict(
                gate_passed=False,
                score=0.0,
                diagnostics=[f"dfm-check failed: {err}"],
                kept_node_cache_hits=default_cache_hits,
            )

        passed = bool(payload.get("passed", False))
        interference = payload.get("interference")
        dfm = payload.get("dfm")
        pair_count = (
            int(interference.get("pair_count", 0))
            if isinstance(interference, Mapping)
            and isinstance(interference.get("pair_count"), int)
            and not isinstance(interference.get("pair_count"), bool)
            else 0
        )
        violation_count = (
            int(dfm.get("violation_count", 0))
            if isinstance(dfm, Mapping)
            and isinstance(dfm.get("violation_count"), int)
            and not isinstance(dfm.get("violation_count"), bool)
            else 0
        )
        issue_count = max(0, pair_count) + max(0, violation_count)
        cache_hits = max(default_cache_hits, _extract_cache_hits(payload))

        explicit_score = payload.get("reward_score")
        if isinstance(explicit_score, (int, float)) and not isinstance(explicit_score, bool):
            score = float(explicit_score) if math.isfinite(float(explicit_score)) else 0.0
        elif passed:
            score = 1.0 / (1.0 + issue_count)
        else:
            score = 0.25 / (1.0 + issue_count)

        diagnostics: list[str] = []
        if passed:
            diagnostics.append("DFM gate passed")
        else:
            diagnostics.append(
                f"DFM gate failed: {pair_count} interference pair(s), {violation_count} violation(s)"
            )
        return CandidateGateVerdict(
            gate_passed=passed,
            score=score,
            diagnostics=diagnostics,
            kept_node_cache_hits=cache_hits,
        )

    def explore_semantic_candidates(
        self,
        project_path: str | Path,
        planner: SemanticPlanner,
        *,
        workspace_root: str | Path | None = None,
        contract: DesignContract | None = None,
        intent: str = "",
        target: str | None = None,
        instruction: str = "",
        edit_context: EditContext | None = None,
        config: SemanticRolloutConfig | None = None,
        max_workers: int | None = None,
    ) -> SemanticBestOfNResult:
        """Run V2 Best-of-N semantic candidate rollouts over SQLite preview branches + L0-L4 verification.

        Creates isolated branches ``<branch_prefix>-1..N`` (default ``ai/cand-1..N``), applies each
        candidate ``SemanticCommand`` batch atomically via ``cad-cli api apply``, runs zero-trust
        L0-L4 verification via ``cad-cli verify`` (or parallel ``batch_verify_branches`` / isolated
        snapshot clones), computes GRPO group-relative advantages via ``grpo_dataset_pipeline``,
        selects the highest-scoring passing branch (or rolls back cleanly to ``base_branch``), and
        optionally exports/appends a GRPO JSONL record.
        """
        cfg = config or SemanticRolloutConfig()
        editing = target is not None and bool(str(target).strip())
        if editing:
            if not instruction or not instruction.strip():
                raise ValueError("instruction must be non-empty when target is provided")
            prompt_text = instruction.strip()
        else:
            if contract is None:
                raise ValueError("contract is required for 0->1 semantic creation rollouts")
            prompt_text = (intent or contract.summary or contract.part_name).strip()

        proj = Path(project_path)
        ws_root = Path(workspace_root) if workspace_root is not None else proj.parent
        cli_exec = self._resolve_cli_executable()

        req_workers = cfg.max_workers if max_workers is None else max_workers
        if req_workers == 0 and max_workers is None and self._default_max_workers != 0:
            req_workers = self._default_max_workers
        if self._cli_runner is not None and self._daemon_client is None and req_workers == 0:
            effective_workers = 1
        else:
            effective_workers = _resolve_worker_count(cfg.num_candidates, req_workers)

        from .semantic_agent import (
            SemanticCommandError,
            _assert_local_batch,
            enforce_honest_verdict,
            validate_semantic_batch,
        )

        try:
            from .llm_semantic_planner import LLMPlanError
        except Exception:  # pragma: no cover - defensive import guard
            LLMPlanError = ValueError  # type: ignore[misc, assignment]

        resolved_edit_context = edit_context
        if editing and resolved_edit_context is None:
            resolved_edit_context = self._fetch_edit_context(
                cli_exec=cli_exec,
                project_path=proj,
                workspace_root=ws_root,
                target=str(target).strip(),
            )

        planned_entries, prior_diagnostics = self._plan_semantic_candidates(
            cfg=cfg,
            planner=planner,
            editing=editing,
            target=str(target).strip() if editing else "",
            instruction=instruction.strip() if editing else "",
            resolved_edit_context=resolved_edit_context,
            contract=contract,
            intent=intent,
            effective_workers=effective_workers,
            validate_fn=validate_semantic_batch,
            assert_local_fn=_assert_local_batch,
            plan_errors=(SemanticCommandError, LLMPlanError, ValueError, TypeError),
        )

        raw_candidates = self._execute_and_verify_semantic_candidates(
            planned_entries=planned_entries,
            prior_diagnostics=prior_diagnostics,
            cli_exec=cli_exec,
            proj=proj,
            ws_root=ws_root,
            cfg=cfg,
            contract=contract,
            effective_workers=effective_workers,
            enforce_honest_verdict_fn=enforce_honest_verdict,
        )

        metrics_list = [
            rollout_metrics_from_verification_report(
                candidate_id=raw["candidate_id"],
                track=cfg.track,
                patch_json=raw["commands_json"],
                report=raw["verification"] or {},
                applied_ok=raw["applied_ok"],
            )
            for raw in raw_candidates
        ]

        effective_prompt_id = cfg.prompt_id or f"prompt-{_digest_label(prompt_text)[:12]}"
        grpo_group = compute_grpo_group_advantages(
            effective_prompt_id,
            prompt_text,
            metrics_list,
            weights=cfg.reward_weights,
        )

        outcomes: list[SemanticCandidateOutcome] = []
        for raw, scored in zip(raw_candidates, grpo_group.candidates, strict=True):
            outcomes.append(
                SemanticCandidateOutcome(
                    candidate_id=raw["candidate_id"],
                    branch_name=raw["branch_name"],
                    commands=raw["commands"],
                    commands_json=raw["commands_json"],
                    applied_ok=raw["applied_ok"],
                    overall_status=raw["overall_status"],
                    gate_passed=raw["gate_passed"],
                    reward=scored.total_reward,
                    group_advantage=scored.group_advantage,
                    reward_breakdown=dict(scored.reward_breakdown),
                    diagnostics=raw["diagnostics"],
                    verification=raw["verification"],
                )
            )

        passing_indexed = [
            (index, item)
            for index, item in enumerate(outcomes)
            if item.applied_ok and item.gate_passed
        ]
        if passing_indexed:
            _, winner = max(
                passing_indexed,
                key=lambda pair: (
                    pair[1].reward,
                    1 if pair[1].overall_status == "PASS" else 0,
                    -pair[0],
                ),
            )
            co_ok, _, co_err = self._run_cli_json(
                cli_exec,
                ["project", "branch", str(proj), "checkout", winner.branch_name, "--json"],
            )
            if not co_ok:
                raise BranchExplorationError(
                    f"failed to checkout winning branch {winner.branch_name!r}: {co_err}"
                )
            active_branch = winner.branch_name
            winner_id: str | None = winner.candidate_id
            winner_branch: str | None = winner.branch_name
            winner_score: float | None = winner.reward
            rolled_back = False
        else:
            co_ok, _, co_err = self._run_cli_json(
                cli_exec,
                ["project", "branch", str(proj), "checkout", cfg.base_branch, "--json"],
            )
            if not co_ok:
                raise BranchExplorationError(
                    f"failed to rollback to base branch {cfg.base_branch!r}: {co_err}"
                )
            active_branch = cfg.base_branch
            winner_id = None
            winner_branch = None
            winner_score = None
            rolled_back = True

        out_path = cfg.grpo_out_path or self._grpo_jsonl_path
        written_path: str | None = None
        if out_path is not None:
            export_grpo_training_jsonl([grpo_group], out_path, append=cfg.append_grpo)
            written_path = str(out_path)

        return SemanticBestOfNResult(
            base_branch=cfg.base_branch,
            active_branch=active_branch,
            winner_candidate_id=winner_id,
            winner_branch=winner_branch,
            winner_score=winner_score,
            rolled_back_to_base=rolled_back,
            outcomes=outcomes,
            grpo_group=grpo_group,
            grpo_out_path=written_path,
        )

    def _plan_semantic_candidates(
        self,
        *,
        cfg: SemanticRolloutConfig,
        planner: SemanticPlanner,
        editing: bool,
        target: str,
        instruction: str,
        resolved_edit_context: EditContext | None,
        contract: DesignContract | None,
        intent: str,
        effective_workers: int,
        validate_fn: Callable[[Sequence[Mapping[str, Any]]], list[dict[str, Any]]],
        assert_local_fn: Callable[..., None],
        plan_errors: tuple[type[BaseException], ...],
    ) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
        prior_diagnostics: list[dict[str, Any]] = []

        def plan_one(idx: int, diags_snapshot: list[dict[str, Any]]) -> dict[str, Any]:
            candidate_id = f"cand-{idx}"
            branch_name = f"{cfg.branch_prefix}-{idx}"
            try:
                if editing:
                    assert resolved_edit_context is not None
                    proposed = planner.plan_local_edit(
                        target=target,
                        instruction=instruction,
                        context=resolved_edit_context,
                        diagnostics=diags_snapshot,
                        attempt=idx - 1,
                    )
                    commands = validate_fn(proposed)
                    assert_local_fn(commands, resolved_edit_context)
                else:
                    assert contract is not None
                    from .semantic_agent import ensure_full_design_contract_commands

                    proposed = planner.plan_creation(
                        contract,
                        intent,
                        diagnostics=diags_snapshot,
                        attempt=idx - 1,
                    )
                    commands = ensure_full_design_contract_commands(
                        validate_fn(proposed),
                        contract,
                    )
                return {
                    "idx": idx,
                    "candidate_id": candidate_id,
                    "branch_name": branch_name,
                    "commands": commands,
                    "commands_json": canonical_commands_json(commands),
                    "planned_ok": True,
                    "diagnostics": [],
                    "prior_diag": None,
                }
            except LLMConfigError:
                raise
            except plan_errors as exc:
                msg = f"planner rejected candidate {candidate_id}: {exc}"
                return {
                    "idx": idx,
                    "candidate_id": candidate_id,
                    "branch_name": branch_name,
                    "commands": [],
                    "commands_json": "[]",
                    "planned_ok": False,
                    "diagnostics": [msg],
                    "prior_diag": {"code": "E_PLANNER", "message": msg},
                }

        if effective_workers > 1 and cfg.num_candidates > 1 and cfg.parallel_planning:
            snapshot = list(prior_diagnostics)
            with ThreadPoolExecutor(max_workers=effective_workers) as pool:
                futures = [
                    pool.submit(plan_one, idx, list(snapshot))
                    for idx in range(1, cfg.num_candidates + 1)
                ]
                entries = [future.result() for future in futures]
            for entry in entries:
                if entry["prior_diag"] is not None:
                    prior_diagnostics.append(entry["prior_diag"])
            return entries, prior_diagnostics

        entries = []
        for idx in range(1, cfg.num_candidates + 1):
            entry = plan_one(idx, list(prior_diagnostics))
            if entry["prior_diag"] is not None:
                prior_diagnostics.append(entry["prior_diag"])
            entries.append(entry)
        return entries, prior_diagnostics

    def _resolve_daemon_for_rollout(
        self,
        cli_exec: str,
        ws_root: Path,
    ) -> CadDaemonClient | None:
        if self._daemon_client is not None:
            return self._daemon_client
        if (
            self._cli_runner is not None
            or os.environ.get("AICAD_NO_DAEMON") == "1"
            or os.environ.get("CAD_AGENT_DISABLE_DAEMON") == "1"
        ):
            return None
        cli_path = Path(cli_exec)
        if not cli_path.is_file():
            return None
        if DEFAULT_DAEMON_POOL.is_method_unsupported(cli_exec, ws_root, "batch_verify_branches"):
            return None
        return DEFAULT_DAEMON_POOL.get_or_create(cli_exec, ws_root)

    def _execute_and_verify_semantic_candidates(
        self,
        *,
        planned_entries: list[dict[str, Any]],
        prior_diagnostics: list[dict[str, Any]],
        cli_exec: str,
        proj: Path,
        ws_root: Path,
        cfg: SemanticRolloutConfig,
        contract: DesignContract | None,
        effective_workers: int,
        enforce_honest_verdict_fn: Callable[..., Any],
    ) -> list[dict[str, Any]]:
        valid_entries = [entry for entry in planned_entries if entry["planned_ok"]]
        if not valid_entries:
            return [self._failed_semantic_raw(entry) for entry in planned_entries]

        daemon = self._resolve_daemon_for_rollout(cli_exec, ws_root)
        if daemon is not None and proj.exists():
            fast_results = self._try_daemon_batch_rollout(
                daemon=daemon,
                cli_exec=cli_exec,
                ws_root=ws_root,
                proj=proj,
                planned_entries=planned_entries,
                cfg=cfg,
                contract=contract,
                effective_workers=effective_workers,
                enforce_honest_verdict_fn=enforce_honest_verdict_fn,
            )
            if fast_results is not None:
                return fast_results

        if effective_workers > 1 and len(valid_entries) > 1 and self._cli_runner is None:
            return self._run_semantic_parallel_snapshots(
                planned_entries=planned_entries,
                cli_exec=cli_exec,
                proj=proj,
                ws_root=ws_root,
                cfg=cfg,
                contract=contract,
                effective_workers=effective_workers,
                enforce_honest_verdict_fn=enforce_honest_verdict_fn,
            )

        if effective_workers > 1 and len(valid_entries) > 1 and self._cli_runner is not None:
            results_by_idx: dict[int, dict[str, Any]] = {}
            with ThreadPoolExecutor(max_workers=effective_workers) as pool:
                futures = {
                    entry["idx"]: pool.submit(
                        self._execute_one_semantic_candidate,
                        entry=entry,
                        cli_exec=cli_exec,
                        proj=proj,
                        ws_root=ws_root,
                        cfg=cfg,
                        contract=contract,
                        enforce_honest_verdict_fn=enforce_honest_verdict_fn,
                    )
                    for entry in valid_entries
                }
                for idx, future in futures.items():
                    results_by_idx[idx] = future.result()[0]
            return [
                results_by_idx[entry["idx"]] if entry["planned_ok"] else self._failed_semantic_raw(entry)
                for entry in planned_entries
            ]

        raw_candidates: list[dict[str, Any]] = []
        for entry in planned_entries:
            if not entry["planned_ok"]:
                raw_candidates.append(self._failed_semantic_raw(entry))
                continue
            raw, new_diags = self._execute_one_semantic_candidate(
                entry=entry,
                cli_exec=cli_exec,
                proj=proj,
                ws_root=ws_root,
                cfg=cfg,
                contract=contract,
                enforce_honest_verdict_fn=enforce_honest_verdict_fn,
            )
            prior_diagnostics.extend(new_diags)
            raw_candidates.append(raw)
        return raw_candidates

    def _try_daemon_batch_rollout(
        self,
        *,
        daemon: CadDaemonClient,
        cli_exec: str,
        ws_root: Path,
        proj: Path,
        planned_entries: list[dict[str, Any]],
        cfg: SemanticRolloutConfig,
        contract: DesignContract | None,
        effective_workers: int,
        enforce_honest_verdict_fn: Callable[..., Any],
    ) -> list[dict[str, Any]] | None:
        applied_entries: list[dict[str, Any]] = []
        created_branches: list[str] = []
        pre_outcomes: dict[int, dict[str, Any]] = {}

        def cleanup_created_branches() -> None:
            for created in created_branches:
                try:
                    daemon.branch_op(proj, "delete", branch_name=created)
                except Exception:
                    pass

        for entry in planned_entries:
            if not entry["planned_ok"]:
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(entry)
                continue
            branch_name = entry["branch_name"]
            try:
                daemon.branch_op(
                    proj,
                    "create",
                    branch_name=branch_name,
                    from_branch=cfg.base_branch,
                    purpose="ai_candidate",
                )
                created_branches.append(branch_name)
            except DaemonMethodUnsupported:
                if self._daemon_client is None:
                    DEFAULT_DAEMON_POOL.mark_method_unsupported(cli_exec, ws_root, "branch_op")
                cleanup_created_branches()
                return None
            except DaemonTimeoutError as exc:
                cleanup_created_branches()
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(
                    entry,
                    diagnostic=f"E_TIMEOUT: daemon timed out creating {branch_name}: {exc}",
                )
                for rem in planned_entries:
                    if rem["idx"] not in pre_outcomes:
                        pre_outcomes[rem["idx"]] = self._failed_semantic_raw(
                            rem,
                            diagnostic=f"E_TIMEOUT: rollout aborted after daemon timeout on {branch_name}",
                        )
                return [pre_outcomes[rem["idx"]] for rem in planned_entries]
            except CadDaemonError as exc:
                if exc.code is None and exc.data is None:
                    cleanup_created_branches()
                    return None
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(
                    entry, diagnostic=f"branch create failed for {branch_name}: {exc}"
                )
                continue

            try:
                daemon.api_apply(proj, entry["commands"], branch=branch_name)
            except DaemonMethodUnsupported:
                if self._daemon_client is None:
                    DEFAULT_DAEMON_POOL.mark_method_unsupported(cli_exec, ws_root, "api_apply")
                cleanup_created_branches()
                return None
            except DaemonTimeoutError as exc:
                # Never fall back to subprocesses on a timed-out mutating api_apply.
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(
                    entry,
                    diagnostic=f"E_TIMEOUT: daemon timed out applying {branch_name} (uncertain_outcome=True): {exc}",
                )
                for rem in planned_entries:
                    if rem["idx"] not in pre_outcomes:
                        pre_outcomes[rem["idx"]] = self._failed_semantic_raw(
                            rem,
                            applied_ok=rem in applied_entries,
                            diagnostic=f"E_TIMEOUT: rollout aborted after daemon timeout on {branch_name}",
                        )
                return [pre_outcomes[rem["idx"]] for rem in planned_entries]
            except CadDaemonError as exc:
                if exc.code is None and exc.data is None:
                    cleanup_created_branches()
                    return None
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(
                    entry, diagnostic=f"api apply failed on {branch_name}: {exc}"
                )
                continue
            applied_entries.append(entry)

        if not applied_entries:
            return [pre_outcomes[entry["idx"]] for entry in planned_entries]

        branch_names = [entry["branch_name"] for entry in applied_entries]
        try:
            batch_payload = daemon.batch_verify_branches(proj, branch_names)
        except DaemonMethodUnsupported:
            if self._daemon_client is None:
                DEFAULT_DAEMON_POOL.mark_method_unsupported(cli_exec, ws_root, "batch_verify_branches")
            # Branches are already created & applied on `proj`; verify them in parallel on snapshots.
            verified_map = self._verify_existing_branches_parallel_snapshots(
                cli_exec=cli_exec,
                proj=proj,
                ws_root=ws_root,
                cfg=cfg,
                entries=applied_entries,
                effective_workers=effective_workers,
                contract=contract,
                enforce_honest_verdict_fn=enforce_honest_verdict_fn,
            )
            for entry in applied_entries:
                pre_outcomes[entry["idx"]] = verified_map[entry["idx"]]
            return [pre_outcomes[entry["idx"]] for entry in planned_entries]
        except DaemonTimeoutError as exc:
            for entry in applied_entries:
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(
                    entry,
                    applied_ok=True,
                    diagnostic=f"E_TIMEOUT: batch_verify_branches timed out on {entry['branch_name']}: {exc}",
                )
            return [pre_outcomes[entry["idx"]] for entry in planned_entries]
        except CadDaemonError as exc:
            if exc.code is None and exc.data is None:
                return None
            for entry in applied_entries:
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(
                    entry,
                    applied_ok=True,
                    diagnostic=f"batch_verify_branches failed on {entry['branch_name']}: {exc}",
                )
            return [pre_outcomes[entry["idx"]] for entry in planned_entries]

        per_branch = _extract_batch_verify_map(batch_payload)
        for entry in applied_entries:
            branch_name = entry["branch_name"]
            ver_payload = per_branch.get(branch_name)
            if ver_payload is None:
                pre_outcomes[entry["idx"]] = self._failed_semantic_raw(
                    entry,
                    applied_ok=True,
                    diagnostic=f"verify failed on {branch_name}: missing branch result",
                )
                continue
            overall_status, gate_passed, verification_payload, diags, _ = _score_verification_payload(
                ver_payload,
                contract=contract,
                require_full_pass=cfg.require_full_pass,
                enforce_honest_verdict_fn=enforce_honest_verdict_fn,
            )
            pre_outcomes[entry["idx"]] = {
                "candidate_id": entry["candidate_id"],
                "branch_name": branch_name,
                "commands": entry["commands"],
                "commands_json": entry["commands_json"],
                "applied_ok": True,
                "overall_status": overall_status,
                "gate_passed": gate_passed,
                "diagnostics": diags,
                "verification": verification_payload,
            }
        return [pre_outcomes[entry["idx"]] for entry in planned_entries]

    def _verify_existing_branches_parallel_snapshots(
        self,
        *,
        cli_exec: str,
        proj: Path,
        ws_root: Path,
        cfg: SemanticRolloutConfig,
        entries: list[dict[str, Any]],
        effective_workers: int,
        contract: DesignContract | None,
        enforce_honest_verdict_fn: Callable[..., Any],
    ) -> dict[int, dict[str, Any]]:
        snap_root, snap_ws = _make_rollout_temp_dir(ws_root)
        try:
            def verify_one(entry: dict[str, Any]) -> tuple[int, dict[str, Any]]:
                branch_name = entry["branch_name"]
                snap_proj = _snapshot_project(proj, snap_root, f"ver_{entry['idx']}")
                co_ok, _, co_err = self._run_cli_json(
                    cli_exec,
                    ["project", "branch", str(snap_proj), "checkout", branch_name, "--json"],
                )
                if not co_ok:
                    return entry["idx"], self._failed_semantic_raw(
                        entry,
                        applied_ok=True,
                        diagnostic=f"checkout failed for {branch_name}: {co_err}",
                    )
                ver_ok, ver_payload, ver_err = self._run_cli_json(
                    cli_exec,
                    ["verify", "--project", str(snap_proj), "--workspace", str(snap_ws), "--headless", "--json"],
                )
                if ver_payload is not None:
                    overall_status, gate_passed, verification_payload, diags, _ = _score_verification_payload(
                        ver_payload,
                        contract=contract,
                        require_full_pass=cfg.require_full_pass,
                        enforce_honest_verdict_fn=enforce_honest_verdict_fn,
                    )
                    return entry["idx"], {
                        "candidate_id": entry["candidate_id"],
                        "branch_name": branch_name,
                        "commands": entry["commands"],
                        "commands_json": entry["commands_json"],
                        "applied_ok": True,
                        "overall_status": overall_status,
                        "gate_passed": gate_passed,
                        "diagnostics": diags,
                        "verification": verification_payload,
                    }
                return entry["idx"], self._failed_semantic_raw(
                    entry,
                    applied_ok=True,
                    diagnostic=f"verify failed on {branch_name}: {ver_err}" if not ver_ok else "verify returned empty payload",
                )

            out: dict[int, dict[str, Any]] = {}
            with ThreadPoolExecutor(max_workers=max(1, min(effective_workers, len(entries)))) as pool:
                for idx, raw in pool.map(verify_one, entries):
                    out[idx] = raw
            return out
        finally:
            shutil.rmtree(snap_root, ignore_errors=True)

    def _run_semantic_parallel_snapshots(
        self,
        *,
        planned_entries: list[dict[str, Any]],
        cli_exec: str,
        proj: Path,
        ws_root: Path,
        cfg: SemanticRolloutConfig,
        contract: DesignContract | None,
        effective_workers: int,
        enforce_honest_verdict_fn: Callable[..., Any],
    ) -> list[dict[str, Any]]:
        valid_entries = [entry for entry in planned_entries if entry["planned_ok"]]
        snap_root, snap_ws = _make_rollout_temp_dir(ws_root)
        proj_exists = proj.exists()
        try:
            def run_one(entry: dict[str, Any]) -> tuple[int, dict[str, Any]]:
                snap_proj = _snapshot_project(proj, snap_root, f"sem_{entry['idx']}")
                raw, _ = self._execute_one_semantic_candidate(
                    entry=entry,
                    cli_exec=cli_exec,
                    proj=snap_proj,
                    ws_root=snap_ws,
                    cfg=cfg,
                    contract=contract,
                    enforce_honest_verdict_fn=enforce_honest_verdict_fn,
                    create_branch=proj_exists,
                    restore_base=False,
                )
                return entry["idx"], raw

            results_by_idx: dict[int, dict[str, Any]] = {}
            with ThreadPoolExecutor(max_workers=max(1, min(effective_workers, len(valid_entries)))) as pool:
                for idx, raw in pool.map(run_one, valid_entries):
                    results_by_idx[idx] = raw
        finally:
            shutil.rmtree(snap_root, ignore_errors=True)

        # Materialize applied candidate branches back onto the real target container.
        for entry in valid_entries:
            idx = entry["idx"]
            raw = results_by_idx[idx]
            if not raw["applied_ok"]:
                continue
            branch_name = entry["branch_name"]
            if proj.exists():
                create_ok, _, create_err = self._run_cli_json(
                    cli_exec,
                    [
                        "project",
                        "branch",
                        str(proj),
                        "create",
                        branch_name,
                        "--from",
                        cfg.base_branch,
                        "--purpose",
                        "ai_candidate",
                        "--json",
                    ],
                )
                if not create_ok:
                    results_by_idx[idx] = self._failed_semantic_raw(
                        entry,
                        diagnostic=f"branch create failed for {branch_name}: {create_err}",
                    )
                    continue
            apply_ok, _, apply_err = self._apply_commands_cli(
                cli_exec=cli_exec,
                proj=proj,
                ws_root=ws_root,
                branch_name=branch_name,
                commands_json=entry["commands_json"],
                idx=idx,
            )
            if not apply_ok:
                results_by_idx[idx] = self._failed_semantic_raw(
                    entry,
                    diagnostic=f"api apply failed on {branch_name}: {apply_err}",
                )

        return [
            results_by_idx[entry["idx"]] if entry["planned_ok"] else self._failed_semantic_raw(entry)
            for entry in planned_entries
        ]

    def _explore_patches_parallel_snapshots(
        self,
        *,
        cli_exec: str,
        target: Path,
        base: str,
        prefix: str,
        candidates: list[CandidatePatchSpec],
        max_workers: int,
    ) -> list[CandidateEvalOutcome]:
        ws_root = target.parent
        snap_root, _ = _make_rollout_temp_dir(ws_root)
        try:
            def eval_snap(pair: tuple[int, CandidatePatchSpec]) -> tuple[int, CandidateEvalOutcome]:
                idx, spec = pair
                branch_name = f"{prefix}/{spec.candidate_id}" if prefix else spec.candidate_id
                snap_proj = _snapshot_project(target, snap_root, f"patch_{idx}")
                outcome = self._evaluate_one_candidate(
                    cli_exec=cli_exec,
                    project_path=snap_proj,
                    base_branch=base,
                    branch_name=branch_name,
                    spec=spec,
                )
                return idx, outcome

            outcomes_by_idx: dict[int, CandidateEvalOutcome] = {}
            with ThreadPoolExecutor(max_workers=max_workers) as pool:
                for idx, outcome in pool.map(eval_snap, enumerate(candidates)):
                    outcomes_by_idx[idx] = outcome
        finally:
            shutil.rmtree(snap_root, ignore_errors=True)

        # Materialize applied candidate branches onto target container in order.
        outcomes: list[CandidateEvalOutcome] = []
        for idx, spec in enumerate(candidates):
            outcome = outcomes_by_idx[idx]
            if not outcome.applied_ok:
                outcomes.append(outcome)
                continue
            create_ok, _, create_err = self._run_cli_json(
                cli_exec,
                [
                    "project",
                    "branch",
                    str(target),
                    "create",
                    outcome.branch_name,
                    "--from",
                    base,
                    "--purpose",
                    "ai_candidate",
                    "--json",
                ],
            )
            if not create_ok:
                outcomes.append(
                    CandidateEvalOutcome(
                        candidate_id=spec.candidate_id,
                        branch_name=outcome.branch_name,
                        applied_ok=False,
                        gate_passed=False,
                        score=0.0,
                        diagnostics=[f"branch create failed: {create_err}"],
                        kept_node_cache_hits=0,
                    )
                )
                continue
            patch_text = canonical_patch_json(spec.patch)
            temp_patch_path: Path | None = None
            try:
                with tempfile.NamedTemporaryFile(
                    mode="w",
                    encoding="utf-8",
                    prefix=f"cand-{spec.candidate_id}-",
                    suffix=".json",
                    delete=False,
                ) as handle:
                    handle.write(patch_text)
                    temp_patch_path = Path(handle.name)
                apply_ok, _, apply_err = self._run_cli_json(
                    cli_exec,
                    [
                        "project",
                        "apply-patch",
                        str(target),
                        "--patch",
                        str(temp_patch_path),
                        "--branch",
                        outcome.branch_name,
                        "--json",
                    ],
                )
            finally:
                if temp_patch_path is not None:
                    temp_patch_path.unlink(missing_ok=True)
            if not apply_ok:
                outcomes.append(
                    CandidateEvalOutcome(
                        candidate_id=spec.candidate_id,
                        branch_name=outcome.branch_name,
                        applied_ok=False,
                        gate_passed=False,
                        score=0.0,
                        diagnostics=[f"apply-patch rejected: {apply_err}"],
                        kept_node_cache_hits=0,
                    )
                )
                continue
            outcomes.append(outcome)
        return outcomes

    def _apply_commands_cli(
        self,
        *,
        cli_exec: str,
        proj: Path,
        ws_root: Path,
        branch_name: str,
        commands_json: str,
        idx: int,
    ) -> tuple[bool, dict[str, Any] | None, str]:
        tmp_cmd_file: Path | None = None
        try:
            with tempfile.NamedTemporaryFile(
                mode="w",
                encoding="utf-8",
                suffix=".json",
                prefix=f"aicad_cand_{idx}_",
                delete=False,
            ) as fh:
                fh.write(commands_json)
                tmp_cmd_file = Path(fh.name)
            argv = [
                "api",
                "apply",
                "--project",
                str(proj),
                "--workspace",
                str(ws_root),
                "--branch",
                branch_name,
                "--commands",
                f"@{tmp_cmd_file}",
            ]
            if _should_force_headless(ws_root, proj):
                argv.append("--headless")
            argv.append("--json")
            return self._run_cli_json(
                cli_exec,
                argv,
            )
        finally:
            if tmp_cmd_file is not None:
                tmp_cmd_file.unlink(missing_ok=True)

    @staticmethod
    def _failed_semantic_raw(
        entry: dict[str, Any],
        *,
        applied_ok: bool = False,
        diagnostic: str | None = None,
    ) -> dict[str, Any]:
        diags = list(entry["diagnostics"])
        if diagnostic:
            diags.append(diagnostic)
        return {
            "candidate_id": entry["candidate_id"],
            "branch_name": entry["branch_name"],
            "commands": entry["commands"],
            "commands_json": entry["commands_json"],
            "applied_ok": applied_ok,
            "overall_status": "FAIL",
            "gate_passed": False,
            "diagnostics": diags,
            "verification": None,
        }

    def _execute_one_semantic_candidate(
        self,
        *,
        entry: dict[str, Any],
        cli_exec: str,
        proj: Path,
        ws_root: Path,
        cfg: SemanticRolloutConfig,
        contract: DesignContract | None,
        enforce_honest_verdict_fn: Callable[..., Any],
        create_branch: bool = True,
        restore_base: bool = True,
    ) -> tuple[dict[str, Any], list[dict[str, Any]]]:
        idx = entry["idx"]
        candidate_id = entry["candidate_id"]
        branch_name = entry["branch_name"]
        commands = entry["commands"]
        commands_json = entry["commands_json"]
        diagnostics = list(entry["diagnostics"])
        new_prior: list[dict[str, Any]] = []

        if create_branch:
            create_ok, _, create_err = self._run_cli_json(
                cli_exec,
                [
                    "project",
                    "branch",
                    str(proj),
                    "create",
                    branch_name,
                    "--from",
                    cfg.base_branch,
                    "--purpose",
                    "ai_candidate",
                    "--json",
                ],
            )
            if not create_ok:
                msg = f"branch create failed for {branch_name}: {create_err}"
                diagnostics.append(msg)
                new_prior.append({"code": "E_BRANCH_CREATE", "message": msg})
                return (
                    {
                        "candidate_id": candidate_id,
                        "branch_name": branch_name,
                        "commands": commands,
                        "commands_json": commands_json,
                        "applied_ok": False,
                        "overall_status": "FAIL",
                        "gate_passed": False,
                        "diagnostics": diagnostics,
                        "verification": None,
                    },
                    new_prior,
                )

        apply_ok, apply_payload, apply_err = self._apply_commands_cli(
            cli_exec=cli_exec,
            proj=proj,
            ws_root=ws_root,
            branch_name=branch_name,
            commands_json=commands_json,
            idx=idx,
        )
        if not apply_ok:
            msg = f"api apply failed on {branch_name}: {apply_err}"
            diagnostics.append(msg)
            new_prior.append(
                {
                    "code": (apply_payload or {}).get("code", "E_APPLY_FAILED"),
                    "message": msg,
                }
            )
            return (
                {
                    "candidate_id": candidate_id,
                    "branch_name": branch_name,
                    "commands": commands,
                    "commands_json": commands_json,
                    "applied_ok": False,
                    "overall_status": "FAIL",
                    "gate_passed": False,
                    "diagnostics": diagnostics,
                    "verification": None,
                },
                new_prior,
            )

        overall_status = "FAIL"
        gate_passed = False
        verification_payload: dict[str, Any] | None = None
        pending_exc: BaseException | None = None
        try:
            co_ok, _, co_err = self._run_cli_json(
                cli_exec,
                ["project", "branch", str(proj), "checkout", branch_name, "--json"],
            )
            if not co_ok:
                diagnostics.append(f"checkout failed for {branch_name}: {co_err}")
            else:
                verify_argv = [
                    "verify",
                    "--project",
                    str(proj),
                    "--workspace",
                    str(ws_root),
                ]
                if _should_force_headless(ws_root, proj):
                    verify_argv.append("--headless")
                verify_argv.append("--json")
                ver_ok, ver_payload, ver_err = self._run_cli_json(
                    cli_exec,
                    verify_argv,
                )
                if ver_payload is not None:
                    overall_status, gate_passed, verification_payload, check_diags, prior_diags = (
                        _score_verification_payload(
                            ver_payload,
                            contract=contract,
                            require_full_pass=cfg.require_full_pass,
                            enforce_honest_verdict_fn=enforce_honest_verdict_fn,
                        )
                    )
                    diagnostics.extend(check_diags)
                    new_prior.extend(prior_diags)
                elif not ver_ok:
                    msg = f"verify failed on {branch_name}: {ver_err}"
                    diagnostics.append(msg)
                    new_prior.append({"code": "E_VERIFY_FAILED", "message": msg})
        except BaseException as exc:
            pending_exc = exc
            raise
        finally:
            if restore_base:
                restore_ok, _, restore_err = self._run_cli_json(
                    cli_exec,
                    ["project", "branch", str(proj), "checkout", cfg.base_branch, "--json"],
                )
                if not restore_ok:
                    restore_msg = f"failed to restore base branch {cfg.base_branch!r}: {restore_err}"
                    if pending_exc is not None:
                        pending_exc.add_note(restore_msg)
                    else:
                        raise BranchExplorationError(restore_msg)

        return (
            {
                "candidate_id": candidate_id,
                "branch_name": branch_name,
                "commands": commands,
                "commands_json": commands_json,
                "applied_ok": True,
                "overall_status": overall_status,
                "gate_passed": gate_passed,
                "diagnostics": diagnostics,
                "verification": verification_payload,
            },
            new_prior,
        )

    def _fetch_edit_context(
        self,
        *,
        cli_exec: str,
        project_path: Path,
        workspace_root: Path,
        target: str,
    ) -> EditContext:
        from .semantic_agent import EditContext

        query_argv = [
            "query",
            "--project",
            str(project_path),
            "--workspace",
            str(workspace_root),
        ]
        if _should_force_headless(workspace_root, project_path):
            query_argv.append("--headless")
        query_argv.extend(["--json", "explain", "--target", target])
        ok, payload, err = self._run_cli_json(
            cli_exec,
            query_argv,
        )
        if not ok or payload is None:
            raise BranchExplorationError(f"query explain failed for target {target!r}: {err}")
        explanation = payload.get("explanation") if isinstance(payload.get("explanation"), dict) else {}
        node_ids: list[str] = []
        for candidate_key in ("node_id", "target"):
            val = explanation.get(candidate_key)
            if isinstance(val, str) and val.strip() and val.strip() not in node_ids:
                node_ids.append(val.strip())
        if not node_ids and target:
            node_ids.append(target)
        params: list[str] = []
        raw_params = explanation.get("parameters") or explanation.get("bound_parameters") or []
        if isinstance(raw_params, Sequence) and not isinstance(raw_params, (str, bytes)):
            for item in raw_params:
                if isinstance(item, str) and item.strip():
                    params.append(item.strip())
                elif isinstance(item, Mapping) and isinstance(item.get("name"), str):
                    params.append(item["name"].strip())
        return EditContext(
            target=target,
            explanation=explanation,
            slice_context=payload,
            editable_node_ids=tuple(node_ids),
            allowed_parameters=tuple(dict.fromkeys(params)),
        )

    def _resolve_cli_executable(self) -> str:
        if self._cli_bin is not None:
            if self._cli_runner is not None:
                return str(self._cli_bin)
            if not self._cli_bin.is_file():
                raise BranchExplorationError(f"cad-cli was not found at {self._cli_bin}")
            return str(self._cli_bin.resolve())

        discovered = discover_cad_cli()
        if discovered is not None:
            return str(discovered)
        if self._cli_runner is not None:
            return "cad-cli"
        raise BranchExplorationError(
            "cad-cli was not found (pass cli_bin, set CAD_CLI_BIN, or build target/debug/cad-cli)"
        )

    def _run_cli_json(
        self,
        cli_exec: str,
        sub_args: list[str],
    ) -> tuple[bool, dict[str, Any] | None, str]:
        cmd = [cli_exec, *sub_args]
        try:
            if self._cli_runner is not None:
                completed = self._cli_runner(cmd)
            else:
                completed = subprocess.run(
                    cmd,
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    errors="replace",
                    timeout=self._timeout_sec,
                    check=False,
                )
        except subprocess.TimeoutExpired:
            return False, None, f"cad-cli timed out after {self._timeout_sec}s"
        except OSError as exc:
            return False, None, f"failed to launch cad-cli: {exc}"

        payload = _parse_json_dict(completed.stdout or "")
        if completed.returncode != 0:
            return False, payload, _extract_cli_error(completed, payload)
        if payload is None:
            return False, None, "cad-cli did not return a JSON object"
        status = payload.get("status")
        if status is not None and status != "ok":
            return False, payload, _extract_cli_error(completed, payload)
        return True, payload, ""


def _should_force_headless(ws_root: Path, proj: Path) -> bool:
    if ".aicad-rollout-" in str(proj):
        return True
    return _discovery_mismatches_project(ws_root, proj)


def _make_rollout_temp_dir(ws_root: Path) -> tuple[Path, Path]:
    try:
        snap_root = Path(tempfile.mkdtemp(prefix=".aicad-rollout-", dir=ws_root))
        return snap_root, ws_root
    except OSError:
        snap_root = Path(tempfile.mkdtemp(prefix="aicad-rollout-"))
        return snap_root, snap_root


def _snapshot_project(proj: Path, snap_root: Path, label: str) -> Path:
    if proj.is_dir():
        dest = snap_root / f"{label}.aicad"
        shutil.copytree(proj, dest)
        return dest
    dest = snap_root / f"{label}.aicad"
    if proj.is_file():
        shutil.copy2(proj, dest)
        for suffix in ("-wal", "-shm"):
            sidecar = Path(f"{proj}{suffix}")
            if sidecar.is_file():
                shutil.copy2(sidecar, Path(f"{dest}{suffix}"))
    return dest


def _extract_batch_verify_map(batch_payload: Mapping[str, Any]) -> dict[str, dict[str, Any]]:
    mapping: dict[str, dict[str, Any]] = {}
    branches_obj = batch_payload.get("branches")
    if isinstance(branches_obj, Mapping):
        for name, val in branches_obj.items():
            if isinstance(val, Mapping):
                mapping[str(name)] = dict(val)
    for list_key in ("results", "verifications"):
        items = batch_payload.get(list_key)
        if isinstance(items, list):
            for item in items:
                if not isinstance(item, Mapping):
                    continue
                bname = item.get("branch") or item.get("branch_name")
                if isinstance(bname, str) and bname.strip():
                    mapping[bname.strip()] = dict(item)
    return mapping


def _score_verification_payload(
    ver_payload: Mapping[str, Any],
    *,
    contract: DesignContract | None,
    require_full_pass: bool,
    enforce_honest_verdict_fn: Callable[..., Any],
) -> tuple[str, bool, dict[str, Any], list[str], list[dict[str, Any]]]:
    from .contracts import VerificationReport, aggregate_tri_verdicts
    from .semantic_agent import verify_keep_in_bbox_check

    report_dict = (
        ver_payload.get("report")
        if isinstance(ver_payload.get("report"), Mapping)
        else (
            ver_payload.get("verification")
            if isinstance(ver_payload.get("verification"), Mapping)
            else ver_payload
        )
    )
    try:
        report_obj = VerificationReport.from_dict(copy.deepcopy(dict(report_dict)))
        solids = ver_payload.get("solids") if isinstance(ver_payload.get("solids"), Mapping) else None
        bbox_check = verify_keep_in_bbox_check(contract, solids, report_obj.checks)
        if bbox_check is not None:
            layers = dict(report_obj.layers)
            if bbox_check.status == "FAIL":
                layers["L2_interfaces_constraints"] = "FAIL"
            elif (
                bbox_check.status == "UNKNOWN"
                and layers.get("L2_interfaces_constraints") == "PASS"
            ):
                layers["L2_interfaces_constraints"] = "UNKNOWN"
            report_obj = VerificationReport(
                schema_version=report_obj.schema_version,
                overall_status=aggregate_tri_verdicts(layers.values()),
                kernel_identity=report_obj.kernel_identity,
                layers=layers,
                checks=[*report_obj.checks, bbox_check],
                summary=report_obj.summary,
            )
        verification_payload = enforce_honest_verdict_fn(
            report_obj,
            loads_declared=bool(contract is not None and contract.loads),
        ).to_dict()
    except Exception:
        verification_payload = copy.deepcopy(dict(report_dict))
    overall_status = str(verification_payload.get("overall_status", "FAIL")).upper()
    layers = verification_payload.get("layers") or {}
    l0 = str(layers.get("L0_structure_units", "FAIL")).upper()
    l1 = str(layers.get("L1_geometry_topology", "FAIL")).upper()
    l2 = str(layers.get("L2_interfaces_constraints", "FAIL")).upper()
    l3 = str(layers.get("L3_manufacturability_physics", "UNKNOWN")).upper()
    l4 = str(layers.get("L4_interop_roundtrip", "UNKNOWN")).upper()
    if require_full_pass:
        gate_passed = overall_status == "PASS"
    else:
        gate_passed = (
            l0 == "PASS"
            and l1 == "PASS"
            and l2 == "PASS"
            and l3 != "FAIL"
            and l4 != "FAIL"
            and overall_status != "FAIL"
        )
    diagnostics: list[str] = []
    prior_diags: list[dict[str, Any]] = []
    for chk in verification_payload.get("checks") or []:
        if isinstance(chk, Mapping) and str(chk.get("status", "")).upper() == "FAIL":
            c_code = str(chk.get("code", "CHECK_FAIL"))
            c_msg = str(chk.get("message", "verification check failed"))
            diagnostics.append(f"{c_code}: {c_msg}")
            prior_diags.append({"code": c_code, "message": c_msg})
    return overall_status, gate_passed, verification_payload, diagnostics, prior_diags


def canonical_patch_json(patch: Mapping[str, Any]) -> str:
    """Serialize a ``GraphPatch`` deterministically without NaN/Inf."""
    return json.dumps(
        dict(patch),
        ensure_ascii=False,
        sort_keys=True,
        separators=(",", ":"),
        allow_nan=False,
    )


def canonical_commands_json(commands: Sequence[Mapping[str, Any]]) -> str:
    """Serialize a V2 ``SemanticCommand`` batch deterministically without NaN/Inf."""
    return json.dumps(
        [dict(cmd) for cmd in commands],
        ensure_ascii=False,
        sort_keys=True,
        separators=(",", ":"),
        allow_nan=False,
    )


def _validate_patch_object(patch: Any) -> str | None:
    if not isinstance(patch, dict):
        return "patch must be a JSON object"
    patch_id = patch.get("patch_id")
    if not isinstance(patch_id, str) or not patch_id.strip():
        return "patch is missing a non-empty patch_id"
    ops = patch.get("ops")
    if not isinstance(ops, list) or not all(isinstance(op, Mapping) for op in ops):
        return "patch ops must be a list of operation objects"
    try:
        canonical_patch_json(patch)
    except (TypeError, ValueError) as exc:
        return f"patch is not valid finite JSON: {exc}"
    return None


def _coerce_gate_verdict(
    raw: CandidateGateVerdict | Mapping[str, Any] | tuple[Any, ...],
    *,
    default_cache_hits: int,
) -> CandidateGateVerdict:
    if isinstance(raw, CandidateGateVerdict):
        if raw.kept_node_cache_hits == 0 and default_cache_hits > 0:
            return CandidateGateVerdict(
                gate_passed=raw.gate_passed,
                score=raw.score,
                diagnostics=raw.diagnostics,
                kept_node_cache_hits=default_cache_hits,
            )
        return raw
    if isinstance(raw, Mapping):
        passed = bool(raw.get("gate_passed", raw.get("passed", False)))
        score = float(raw.get("score", raw.get("reward_score", 0.0)))
        diags = raw.get("diagnostics", [])
        hits = int(raw.get("kept_node_cache_hits", default_cache_hits))
        return CandidateGateVerdict(
            gate_passed=passed,
            score=score,
            diagnostics=_normalize_diagnostics(diags),
            kept_node_cache_hits=hits,
        )
    if isinstance(raw, tuple) and 2 <= len(raw) <= 4:
        passed = bool(raw[0])
        score = float(raw[1])
        diags = _normalize_diagnostics(raw[2]) if len(raw) >= 3 else []
        hits = int(raw[3]) if len(raw) == 4 else default_cache_hits
        return CandidateGateVerdict(
            gate_passed=passed,
            score=score,
            diagnostics=diags,
            kept_node_cache_hits=hits,
        )
    raise TypeError(
        "gate_evaluator must return CandidateGateVerdict, Mapping, or (gate_passed, score[, diagnostics[, cache_hits]])"
    )


def _sanitize_for_json(value: Any) -> Any:
    if isinstance(value, bool) or value is None or isinstance(value, (int, str)):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else f"<non-finite:{value}>"
    if isinstance(value, Mapping):
        return {str(k): _sanitize_for_json(v) for k, v in value.items()}
    if isinstance(value, Sequence) and not isinstance(value, (str, bytes)):
        return [_sanitize_for_json(item) for item in value]
    return repr(value)


def _build_grpo_record(
    *,
    prompt_id: str,
    prompt: str,
    task_route: str,
    base_branch: str,
    winner_candidate_id: str | None,
    specs: Sequence[CandidatePatchSpec],
    outcomes: Sequence[CandidateEvalOutcome],
) -> dict[str, Any]:
    rewards = [item.score for item in outcomes]
    avg = mean(rewards)
    std = pstdev(rewards)
    scale = std + 1e-6
    advantages = [(score - avg) / scale if std > 0.0 else 0.0 for score in rewards]
    return {
        "prompt_id": prompt_id,
        "prompt": prompt,
        "task_route": task_route,
        "base_branch": base_branch,
        "winner_candidate_id": winner_candidate_id,
        "candidate_ids": [spec.candidate_id for spec in specs],
        "branch_names": [item.branch_name for item in outcomes],
        "completions": [canonical_patch_json(_sanitize_for_json(spec.patch)) for spec in specs],
        "applied_ok": [item.applied_ok for item in outcomes],
        "gate_passed": [item.gate_passed for item in outcomes],
        "rewards": rewards,
        "advantages": advantages,
        "kept_node_cache_hits": [item.kept_node_cache_hits for item in outcomes],
    }


def _append_jsonl_row(path: Path, row: Mapping[str, Any]) -> None:
    line = json.dumps(
        dict(row),
        ensure_ascii=False,
        sort_keys=True,
        separators=(",", ":"),
        allow_nan=False,
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8", newline="\n") as handle:
        handle.write(line + "\n")


def _extract_cache_hits(payload: Mapping[str, Any] | None) -> int:
    if not isinstance(payload, Mapping):
        return 0
    for key in ("kept_node_cache_hits", "cache_hits", "node_brep_cache_hits", "node_brep_cache_count"):
        value = payload.get(key)
        if isinstance(value, int) and not isinstance(value, bool) and value >= 0:
            return value
    return 0


def _parse_json_dict(stdout: str) -> dict[str, Any] | None:
    text = stdout.strip()
    if not text:
        return None
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError:
        return None
    return parsed if isinstance(parsed, dict) else None


def _extract_cli_error(
    completed: subprocess.CompletedProcess[str],
    payload: Mapping[str, Any] | None,
) -> str:
    if isinstance(payload, Mapping):
        msg = payload.get("message")
        if isinstance(msg, str) and msg.strip():
            return msg.strip()
    detail = (completed.stderr or "").strip() or (completed.stdout or "").strip()
    return detail or f"cad-cli exited with code {completed.returncode}"


def _utc_timestamp() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def _resolve_route(prompt: str, task_route: str | TrackRoute | None) -> str:
    from .graph_patch_agent import TrackRoute, route_design_task

    if isinstance(task_route, TrackRoute):
        return task_route.track
    if isinstance(task_route, str) and task_route.strip():
        return task_route.strip()
    return route_design_task(prompt).track


def _digest_label(seed: str) -> str:
    import hashlib

    return hashlib.sha256(seed.encode("utf-8")).hexdigest()


def _validate_branch_segment(value: object, label: str) -> str:
    if not isinstance(value, str):
        raise TypeError(f"{label} must be a string")
    stripped = value.strip()
    if (
        not stripped
        or stripped in {".", ".."}
        or "/" in stripped
        or "\\" in stripped
        or any(ch.isspace() or ord(ch) < 32 for ch in stripped)
    ):
        raise ValueError(f"unsafe {label}: {value!r}")
    return stripped


def _validate_branch_name(value: object, label: str) -> str:
    if not isinstance(value, str):
        raise TypeError(f"{label} must be a string")
    stripped = value.strip()
    if (
        not stripped
        or stripped.startswith("/")
        or stripped.endswith("/")
        or "\\" in stripped
        or ".." in stripped
        or any(ch.isspace() or ord(ch) < 32 for ch in stripped)
    ):
        raise ValueError(f"unsafe {label}: {value!r}")
    parts = stripped.split("/")
    if any(not part or part in {".", ".."} for part in parts):
        raise ValueError(f"unsafe {label}: {value!r}")
    return stripped


def _normalize_diagnostics(value: Any) -> list[str]:
    if value is None:
        return []
    if isinstance(value, str):
        return [value]
    if isinstance(value, Sequence):
        return [str(item) for item in value]
    raise TypeError("diagnostics must be a sequence of strings")


def _require_finite_float(value: Any, label: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise TypeError(f"{label} must be a real number")
    number = float(value)
    if not math.isfinite(number):
        raise ValueError(f"{label} must be finite")
    return number


def _require_nonneg_int(value: Any, label: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"{label} must be an int")
    if value < 0:
        raise ValueError(f"{label} must be nonnegative")
    return value


__all__ = [
    "BestOfNExplorationResult",
    "BranchExplorationError",
    "BranchPatchExplorer",
    "CandidateEvalOutcome",
    "CandidateGateVerdict",
    "CandidatePatchSpec",
    "SemanticBestOfNResult",
    "SemanticCandidateOutcome",
    "SemanticRolloutConfig",
    "canonical_commands_json",
    "canonical_patch_json",
]
