"""Talk to one ``.aicad`` project through ``cad-cli`` session, api, query, and verify.

``RuntimeSession`` is the only session type. ``RuntimeClient`` and
``EngineeringSession`` are the same class under deprecated names. They do not
keep a second daemon or in-memory transport.
"""

from __future__ import annotations

import atexit
import inspect
import json
import math
import os
import re
import subprocess
import tempfile
from collections.abc import Callable, Mapping, Sequence
from numbers import Real
from pathlib import Path
from typing import Any

from aicad import _observe as _sdk_observe
from aicad._daemon import (
    DEFAULT_DAEMON_TIMEOUT,
    CadDaemonClient as _SdkDaemonClient,
    CadDaemonError as _SdkDaemonError,
    DaemonMethodUnsupported as _SdkDaemonUnsupported,
    DaemonProtocolError,
    DaemonTimeoutError,
    PersistentDaemonPool as _SdkDaemonPool,
    _DaemonDisconnected as _SdkDaemonDisconnected,
    find_cad_cli as _find_cad_cli,
)
from aicad.container import save_aicad_directory
from aicad.graph import GraphBuilder

CliRunner = Callable[[Sequence[str], str | None], Any]
DEFAULT_CLI_TIMEOUT: float = DEFAULT_DAEMON_TIMEOUT
_DEFAULT_SUBPROCESS_RUN = subprocess.run
_SDK_ERR_CODE_RE = re.compile(r"\b(E(?:\d+)?_[A-Z0-9_]+)\b")


class _SdkDaemonCompleted:
    def __init__(self, returncode: int, stdout: str, stderr: str) -> None:
        self.returncode = returncode
        self.stdout = stdout
        self.stderr = stderr


_SDK_DAEMON_POOL = _SdkDaemonPool()
atexit.register(_SDK_DAEMON_POOL.close_all)


def close_daemon_pool() -> None:
    """Close all persistent ``cad-cli daemon`` processes opened by ``RuntimeSession``."""
    _SDK_DAEMON_POOL.close_all()


class AicadProject:
    """A named graph that can be saved as an unpacked ``.aicad`` project."""

    def __init__(self, project_name: str, builder: GraphBuilder) -> None:
        self.project_name = project_name
        self.builder = builder

    def save(
        self,
        path: str | Path,
        *,
        kernel_fingerprint: Mapping[str, str] | None = None,
    ) -> Path:
        """Write the project directory and return its path."""
        return save_aicad_directory(
            Path(path),
            self.project_name,
            self.builder,
            kernel_fingerprint=kernel_fingerprint,
        )


def find_cad_cli(explicit_bin: str | Path | None = None) -> Path | None:
    """Look for the CLI in the explicit argument, environment, checkout, and PATH."""
    return _find_cad_cli(explicit_bin, source_file=__file__)


def _require_cad_cli(explicit_bin: str | Path | None) -> Path:
    binary = find_cad_cli(explicit_bin)
    if binary is None:
        raise FileNotFoundError("cad-cli was not found. Set CAD_CLI_BIN or add it to PATH.")
    return binary


def _json_object(data: str, context: str) -> dict[str, Any]:
    try:
        value = json.loads(data)
    except json.JSONDecodeError as exc:
        raise RuntimeError(f"{context} returned invalid JSON: {exc}") from exc
    if not isinstance(value, dict):
        raise RuntimeError(f"{context} did not return a JSON object")
    return value


def _validate_timeout(timeout: float | None) -> float | None:
    if timeout is None:
        return None
    if isinstance(timeout, bool) or not isinstance(timeout, Real):
        raise TypeError("timeout must be a positive real number or None")
    value = float(timeout)
    if not math.isfinite(value) or value <= 0.0:
        raise ValueError("timeout must be a positive finite number")
    return value


def _parse_error_payload(stdout: str) -> dict[str, Any] | None:
    text = stdout.strip()
    if not text:
        return None
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError:
        return None
    return parsed if isinstance(parsed, dict) else None


def _extract_recovery_hints(payload: Mapping[str, Any] | None) -> list[Any]:
    if payload is None:
        return []
    direct = payload.get("recovery_hints")
    if isinstance(direct, list):
        return list(direct)
    if isinstance(direct, Mapping):
        return [dict(direct)]
    message = payload.get("message")
    if isinstance(message, str):
        marker = "recovery_hints="
        idx = message.find(marker)
        if idx != -1:
            candidate = message[idx + len(marker) :].strip()
            try:
                parsed = json.loads(candidate)
            except json.JSONDecodeError:
                parsed = None
            if isinstance(parsed, list):
                return parsed
            if isinstance(parsed, Mapping):
                return [dict(parsed)]
            if candidate:
                return [candidate]
    return []


class CliError(RuntimeError):
    """``cad-cli`` exited non-zero or returned a structured tool error.

    Structured error fields (``.code``, ``.payload``, ``.recovery_hints``) are
    populated whenever ``cad-cli`` emits a JSON error payload.
    """

    def __init__(
        self,
        argv: Sequence[str],
        completed: Any,
        *,
        payload: dict[str, Any] | None = None,
    ) -> None:
        self.argv = [str(part) for part in argv]
        self.returncode = int(completed.returncode)
        self.stdout = completed.stdout or ""
        self.stderr = completed.stderr or ""
        parsed = dict(payload) if isinstance(payload, Mapping) else _parse_error_payload(self.stdout)
        self.payload: dict[str, Any] | None = parsed
        raw_code = parsed.get("code") if isinstance(parsed, dict) else None
        self.code: str | None = str(raw_code) if raw_code is not None and str(raw_code).strip() else None
        self.recovery_hints: list[Any] = _extract_recovery_hints(parsed)
        detail = _cli_detail(self.stdout, self.stderr, parsed=parsed)
        super().__init__(f"cad-cli failed ({self.returncode}): {detail}")


class UnsupportedSemanticTransport(RuntimeError):
    """Kept so older imports still resolve. The runtime no longer swallows CLI errors."""


def _cli_detail(
    stdout: str,
    stderr: str,
    *,
    parsed: dict[str, Any] | None = None,
) -> str:
    text = stdout.strip()
    if parsed is None:
        parsed = _parse_error_payload(stdout)
    parts: list[str] = []
    if isinstance(parsed, dict) and (
        parsed.get("code") or parsed.get("message") or parsed.get("status") == "error"
    ):
        code = parsed.get("code")
        message = parsed.get("message")
        if code and message:
            parts.append(f"{code}: {message}")
        elif message:
            parts.append(str(message))
        elif code:
            parts.append(str(code))
        elif text:
            parts.append(text)
    elif text:
        parts.append(text)
    error_text = stderr.strip()
    if error_text and error_text not in "\n".join(parts):
        parts.append(error_text)
    return "\n".join(parts) if parts else "cad-cli produced no error output"


def _branch_component(raw: str) -> str:
    cleaned: list[str] = []
    for char in raw.strip():
        if char.isascii() and (char.isalnum() or char in "-_."):
            cleaned.append(char)
        else:
            cleaned.append("_")
    text = "".join(cleaned).strip("_")
    return text or "sdk"


def _revision_token(expected_revision: int | None) -> str | None:
    if expected_revision is None:
        return None
    if isinstance(expected_revision, bool) or not isinstance(expected_revision, int):
        raise TypeError("expected_revision must be a non-negative int")
    if expected_revision < 0:
        raise ValueError("expected_revision must be a non-negative int")
    return str(expected_revision)


def _command_batch(commands: Sequence[Mapping[str, Any]]) -> list[dict[str, Any]]:
    if isinstance(commands, (str, bytes)) or not isinstance(commands, Sequence):
        raise TypeError("commands must be a list of SemanticCommand objects")
    batch: list[dict[str, Any]] = []
    for index, command in enumerate(commands):
        if not isinstance(command, Mapping):
            raise TypeError(f"commands[{index}] must be a SemanticCommand object")
        name = command.get("command")
        args = command.get("args")
        if not isinstance(name, str) or not name.strip():
            raise ValueError(f"commands[{index}] is missing a command name")
        if not isinstance(args, Mapping):
            raise ValueError(f"commands[{index}].args must be an object")
        batch.append({"command": name, "args": dict(args)})
    if not batch:
        raise ValueError("commands must contain at least one SemanticCommand")
    return batch


def _branch_name(branch: str, label: str) -> str:
    if not isinstance(branch, str) or not branch.strip():
        raise ValueError(f"{label} cannot be empty")
    return branch


def _strip_windows_verbatim(raw: str) -> str:
    if raw.startswith("\\\\?\\UNC\\"):
        return "\\\\" + raw[len("\\\\?\\UNC\\") :]
    if raw.startswith("\\\\?\\"):
        return raw[len("\\\\?\\") :]
    return raw


def _normalize_project_compare_path(workspace: Path, candidate: str | Path) -> Path | None:
    text = _strip_windows_verbatim(str(candidate).strip())
    if not text:
        return None
    raw = Path(text)
    base = Path(_strip_windows_verbatim(str(workspace)))
    path = raw if raw.is_absolute() else base / raw
    try:
        path = path.resolve()
    except (OSError, ValueError, RuntimeError):
        path = Path(os.path.abspath(path))
    return Path(_strip_windows_verbatim(str(path)))


def _same_project(left: Path | None, right: Path | None) -> bool:
    if left is None or right is None:
        return False
    try:
        return os.path.samefile(left, right)
    except (OSError, ValueError):
        return os.path.normcase(str(left)) == os.path.normcase(str(right))


def _call_daemon_with_timeout(
    daemon: Any,
    method: str,
    params: dict[str, Any],
    timeout: float | None,
) -> dict[str, Any]:
    try:
        sig = inspect.signature(daemon.call)
        accepts_timeout = "timeout" in sig.parameters or any(
            param.kind == inspect.Parameter.VAR_KEYWORD
            for param in sig.parameters.values()
        )
    except (TypeError, ValueError):
        accepts_timeout = False
    if accepts_timeout:
        return daemon.call(method, params, timeout=timeout)
    return daemon.call(method, params)


_MAX_INLINE_COMMANDS_BYTES = 8192


class RuntimeSession:
    """One project session driven by ``cad-cli session``, ``api``, ``query``, and ``verify``.

    Pass ``runner`` in tests. It receives ``(argv, stdin)`` and returns an object
    with ``returncode``, ``stdout``, and ``stderr``. A non-zero exit becomes
    :class:`CliError`. A missing binary is reported when no runner is installed.
    """

    def __init__(
        self,
        project: str | Path,
        *,
        workspace: str | Path | None = None,
        cad_cli_bin: str | Path | None = None,
        runner: CliRunner | None = None,
        client: str = "python-sdk",
        session_id: str = "sdk",
        timeout: float | None = DEFAULT_CLI_TIMEOUT,
        use_daemon: bool = True,
        trace_id: str | None = None,
        headless: bool = False,
    ) -> None:
        if not isinstance(client, str) or not client.strip():
            raise ValueError("client cannot be empty")
        if not isinstance(session_id, str) or not session_id.strip():
            raise ValueError("session_id cannot be empty")
        self.project = Path(project)
        self.workspace = Path(workspace) if workspace is not None else Path.cwd()
        self._cad_cli_bin = cad_cli_bin
        self._runner = runner
        self.client = client
        self.session_id = session_id
        self.timeout = _validate_timeout(timeout)
        self.use_daemon = bool(use_daemon)
        self.trace_id = (
            _sdk_observe.resolve_trace_id(trace_id)
            if trace_id is not None
            else _sdk_observe.current_trace_id()
        )
        self.headless = bool(headless)
        self.active_candidate: str | None = None

    @property
    def candidate_branch(self) -> str:
        """Preview branch name ``agent/<client>/<session_id>``."""
        return f"agent/{_branch_component(self.client)}/{_branch_component(self.session_id)}"

    def __enter__(self) -> RuntimeSession:
        return self

    def __exit__(self, *exc_info: object) -> None:
        return None

    def _resolve_session(self) -> tuple[str, bool]:
        """Select a project argument and whether it may attach to the live session."""
        project = _strip_windows_verbatim(str(self.project))
        if self.headless:
            return project, False
        discovery = self.workspace / ".aicad-runtime.json"
        try:
            payload = json.loads(discovery.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return project, False
        active = payload.get("active_project") if isinstance(payload, Mapping) else None
        if isinstance(active, str) and _same_project(
            _normalize_project_compare_path(self.workspace, active),
            _normalize_project_compare_path(self.workspace, project),
        ):
            # Pass the discovered spelling so the CLI can attach even when the explicit
            # path reaches the same file through an alias it does not recognize.
            return _strip_windows_verbatim(active.strip()), True
        return project, False

    def status(self) -> dict[str, Any]:
        """Return ``cad-cli session status --json``."""
        argv = [
            "session",
            "status",
            "--project",
            str(self.project),
            "--workspace",
            str(self.workspace),
        ]
        argv.append("--json")
        return self._invoke(
            argv,
            "cad-cli session status",
            rpc=("session_status", {"project_path": str(self.project)}, False),
            validate_project=True,
        )

    def apply(
        self,
        commands: Sequence[Mapping[str, Any]],
        *,
        expected_revision: int | None = None,
        branch: str | None = None,
    ) -> dict[str, Any]:
        """Apply a SemanticCommand batch with ``cad-cli api apply``.

        ``expected_revision`` is sent as ``--expected-revision`` when it is not
        ``None``. ``branch`` selects a candidate or any other branch. When
        ``branch`` is omitted, an open candidate is used if :meth:`open_candidate`
        was called. CLI failures raise :class:`CliError`.
        """
        batch = _command_batch(commands)
        revision = _revision_token(expected_revision)
        target = self.active_candidate if branch is None else _branch_name(branch, "branch")
        serialized = json.dumps(batch, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
        temp_path: Path | None = None
        commands_arg = serialized
        if len(serialized.encode("utf-8")) > _MAX_INLINE_COMMANDS_BYTES:
            fd, raw_path = tempfile.mkstemp(prefix="aicad-commands-", suffix=".json")
            temp_path = Path(raw_path)
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as handle:
                    handle.write(serialized)
            except Exception:
                temp_path.unlink(missing_ok=True)
                raise
            commands_arg = f"@{temp_path}"
        argv = [
            "api",
            "apply",
            "--project",
            str(self.project),
            "--workspace",
            str(self.workspace),
            "--commands",
            commands_arg,
        ]
        if revision is not None:
            argv.extend(["--expected-revision", revision])
        if target is not None:
            argv.extend(["--branch", target])
        argv.append("--json")
        rpc_params: dict[str, Any] = {
            "project_path": str(self.project),
            "commands": batch,
        }
        if expected_revision is not None:
            rpc_params["expected_revision"] = int(expected_revision)
        if target is not None:
            rpc_params["branch"] = target
        try:
            return self._invoke(
                argv,
                "cad-cli api apply",
                rpc=("api_apply", rpc_params, True),
            )
        finally:
            if temp_path is not None:
                temp_path.unlink(missing_ok=True)

    def apply_candidate(
        self,
        commands: Sequence[Mapping[str, Any]],
        *,
        expected_revision: int | None = None,
        branch: str | None = None,
    ) -> dict[str, Any]:
        """Apply onto the candidate branch, defaulting to :attr:`candidate_branch`."""
        target = self.candidate_branch if branch is None else _branch_name(branch, "branch")
        return self.apply(commands, expected_revision=expected_revision, branch=target)

    def query_summary(self) -> dict[str, Any]:
        """Return ``cad-cli query summary --json``."""
        return self._invoke(
            self._query_prefix() + ["summary"],
            "cad-cli query summary",
            rpc=("query_summary", {"project_path": str(self.project)}, False),
            validate_project=True,
        )

    def explain(self, target: str) -> dict[str, Any]:
        """Return ``cad-cli query explain --target`` for a node or parameter id."""
        if not isinstance(target, str) or not target.strip():
            raise ValueError("explain target cannot be empty")
        return self._invoke(
            self._query_prefix() + ["explain", "--target", target],
            "cad-cli query explain",
            rpc=("query_explain", {"project_path": str(self.project), "target": target}, False),
        )

    def verify(self) -> dict[str, Any]:
        """Return ``cad-cli verify --json``."""
        argv = [
            "verify",
            "--project",
            str(self.project),
            "--workspace",
            str(self.workspace),
        ]
        argv.append("--json")
        return self._invoke(
            argv,
            "cad-cli verify",
            rpc=("verify_project", {"project_path": str(self.project)}, False),
        )

    def create_candidate(self, name: str | None = None, *, from_branch: str = "main") -> dict[str, Any]:
        """Create an ``ai_candidate`` branch with ``cad-cli project branch create``."""
        branch = self.candidate_branch if name is None else _branch_name(name, "candidate branch")
        source = _branch_name(from_branch, "from_branch")
        return self._invoke(
            [
                "project",
                "branch",
                str(self.project),
                "create",
                branch,
                "--from",
                source,
                "--purpose",
                "ai_candidate",
                "--json",
            ],
            "cad-cli project branch create",
            rpc=(
                "branch_op",
                {
                    "action": "create",
                    "branch_name": branch,
                    "from_branch": source,
                    "purpose": "ai_candidate",
                },
                True,
            ),
        )

    def list_branches(self) -> dict[str, Any]:
        """Return ``cad-cli project branch list --json``."""
        return self._invoke(
            ["project", "branch", str(self.project), "list", "--json"],
            "cad-cli project branch list",
            rpc=("branch_op", {"action": "list"}, False),
        )

    def checkout_branch(self, branch: str) -> dict[str, Any]:
        """Switch the active branch with ``cad-cli project branch checkout``."""
        name = _branch_name(branch, "branch")
        return self._invoke(
            ["project", "branch", str(self.project), "checkout", name, "--json"],
            "cad-cli project branch checkout",
            rpc=("branch_op", {"action": "checkout", "branch_name": name}, True),
        )

    def open_candidate(self, name: str | None = None, *, from_branch: str = "main") -> dict[str, Any]:
        """Create a candidate branch and use it for later :meth:`apply` calls."""
        branch = self.candidate_branch if name is None else _branch_name(name, "candidate branch")
        report = self.create_candidate(branch, from_branch=from_branch)
        self.active_candidate = branch
        return report

    def undo(self) -> dict[str, Any]:
        """Step back one edit in the project history via ``cad_branch_control``."""
        return self._invoke_mcp_tool(
            "cad_branch_control",
            {"action": "undo"},
            "cad-cli mcp cad_branch_control(undo)",
        )

    def redo(self) -> dict[str, Any]:
        """Re-apply one undone edit via ``cad_branch_control``.

        SQLite-backed containers persist the redo stack per branch across
        processes, re-applying the undone patch as a new monotonic revision
        (``revision > undone_revision``). Raises :class:`CliError` with
        ``code == "E_NOTHING_TO_REDO"`` when the persisted redo stack is empty
        or was cleared by a subsequent forward mutation.
        """
        return self._invoke_mcp_tool(
            "cad_branch_control",
            {"action": "redo"},
            "cad-cli mcp cad_branch_control(redo)",
        )

    def diff_branch(self, branch: str | None = None) -> dict[str, Any]:
        """Diff a preview/candidate branch against ``main`` via ``cad_branch_control``."""
        target = self._resolve_preview_branch(branch)
        return self._invoke_mcp_tool(
            "cad_branch_control",
            {"action": "diff", "branch": target},
            "cad-cli mcp cad_branch_control(diff)",
        )

    def request_review(self, branch: str | None = None) -> dict[str, Any]:
        """Build a review diff payload for a preview branch via ``cad_branch_control``."""
        args: dict[str, Any] = {"action": "request_review"}
        if branch is not None:
            args["branch"] = _branch_name(branch, "branch")
        elif self.active_candidate is not None:
            args["branch"] = self.active_candidate
        return self._invoke_mcp_tool(
            "cad_branch_control",
            args,
            "cad-cli mcp cad_branch_control(request_review)",
        )

    def commit_preview(self, branch: str | None = None) -> dict[str, Any]:
        """Commit a preview branch onto ``main`` via ``cad_branch_control``."""
        target = self._resolve_preview_branch(branch)
        report = self._invoke_mcp_tool(
            "cad_branch_control",
            {"action": "commit_preview", "branch": target},
            "cad-cli mcp cad_branch_control(commit_preview)",
        )
        if self.active_candidate == target:
            self.active_candidate = None
        return report

    def discard_preview(self, branch: str | None = None) -> dict[str, Any]:
        """Discard a preview branch via ``cad_branch_control``."""
        target = self._resolve_preview_branch(branch)
        report = self._invoke_mcp_tool(
            "cad_branch_control",
            {"action": "discard_preview", "branch": target},
            "cad-cli mcp cad_branch_control(discard_preview)",
        )
        if self.active_candidate == target:
            self.active_candidate = None
        return report

    def export_artifacts(
        self,
        format: str,
        path: str | Path,
        *,
        part_label: str | None = None,
    ) -> dict[str, Any]:
        """Export STEP, 3MF, DXF, or SVG inside the workspace via ``cad_export_artifacts``."""
        if not isinstance(format, str) or not format.strip():
            raise ValueError("export format cannot be empty")
        out_path = str(path).strip()
        if not out_path:
            raise ValueError("export path cannot be empty")
        args: dict[str, Any] = {"format": format.strip(), "path": out_path}
        if part_label is not None:
            args["part_label"] = part_label
        return self._invoke_mcp_tool(
            "cad_export_artifacts",
            args,
            "cad-cli mcp cad_export_artifacts",
        )

    def _resolve_preview_branch(self, branch: str | None) -> str:
        if branch is not None:
            return _branch_name(branch, "branch")
        if self.active_candidate is not None:
            return self.active_candidate
        return self.candidate_branch

    def _query_prefix(self) -> list[str]:
        prefix = [
            "query",
            "--project",
            str(self.project),
            "--workspace",
            str(self.workspace),
        ]
        prefix.append("--json")
        return prefix

    def _binary(self) -> str:
        if self._runner is not None:
            if self._cad_cli_bin is not None:
                return str(self._cad_cli_bin)
            found = find_cad_cli(None)
            return str(found) if found is not None else "cad-cli"
        return str(_require_cad_cli(self._cad_cli_bin))

    def _run_subprocess(self, argv: Sequence[str], stdin: str | None, operation: str = "cli") -> Any:
        if self._runner is not None:
            return self._runner(argv, stdin)
        try:
            return subprocess.run(
                argv,
                input=stdin,
                capture_output=True,
                check=False,
                encoding="utf-8",
                timeout=self.timeout,
                env=_sdk_observe.subprocess_env(trace_id=self.trace_id),
            )
        except subprocess.TimeoutExpired as exc:
            _sdk_observe.emit_sdk_event(
                "error",
                operation,
                f"cad-cli subprocess timed out after {self.timeout}s",
                component="cad-sdk.session",
                trace_id=self.trace_id,
                code="R011_IPC_FAILED",
                error_type="TimeoutExpired",
                session_id=self.session_id,
                path=self.project,
                workspace_root=self.workspace,
            )
            raise exc
        except OSError as exc:
            _sdk_observe.emit_sdk_event(
                "error",
                operation,
                f"cad-cli subprocess failed to execute: {exc}",
                component="cad-sdk.session",
                trace_id=self.trace_id,
                code="R016_IO_ERROR",
                error_type=type(exc).__name__,
                session_id=self.session_id,
                path=self.project,
                workspace_root=self.workspace,
            )
            raise

    def _emit_cli_error(self, operation: str, err: CliError) -> None:
        _sdk_observe.emit_sdk_event(
            "error",
            operation,
            str(err),
            component="cad-sdk.session",
            trace_id=self.trace_id,
            diagnostic_code=err.code,
            error_type="CliError",
            exit_code=err.returncode,
            session_id=self.session_id,
            path=self.project,
            workspace_root=self.workspace,
        )

    def _should_use_daemon(self) -> bool:
        return (
            self._runner is None
            and self.use_daemon
            and os.environ.get("AICAD_NO_DAEMON") != "1"
            and os.environ.get("CAD_AGENT_DISABLE_DAEMON") != "1"
            and subprocess.run is _DEFAULT_SUBPROCESS_RUN
            and self.workspace.is_dir()
        )

    def _validate_returned_project_path(
        self,
        payload: Mapping[str, Any],
        argv: Sequence[str],
    ) -> None:
        raw_project = payload.get("project_path")
        if not isinstance(raw_project, str) or not raw_project.strip():
            return
        norm_actual = _normalize_project_compare_path(self.workspace, raw_project)
        norm_expected = _normalize_project_compare_path(self.workspace, self.project)
        if not _same_project(norm_actual, norm_expected):
            err_payload = {
                "status": "error",
                "code": "E_PROJECT_MISMATCH",
                "message": (
                    f"runtime attached to project {raw_project!r} instead of explicit project "
                    f"{str(self.project)!r}"
                ),
                "expected_project": str(norm_expected),
                "actual_project": str(norm_actual),
            }
            err = CliError(
                argv,
                _SdkDaemonCompleted(1, json.dumps(err_payload), err_payload["message"]),
                payload=err_payload,
            )
            self._emit_cli_error("validate_project", err)
            raise err

    def _invoke(
        self,
        args: Sequence[str],
        context: str,
        *,
        rpc: tuple[str, dict[str, Any], bool] | None = None,
        validate_project: bool = False,
    ) -> dict[str, Any]:
        binary = self._binary()
        argv = [binary, *args]
        project, live = self._resolve_session()
        if args[0] == "project":
            # This command takes a positional path relative to the process CWD.
            project = str((self.workspace / project).absolute())
            argv[3] = project
            if live:
                # `project branch` opens SQLite directly. Only list is available over MCP.
                if args[1] == "branch" and args[3] == "list":
                    result = self._invoke_mcp_tool(
                        "cad_branch_control",
                        {"action": "list"},
                        context,
                        resolved_session=(project, live),
                    )
                    branches = result.get("branches")
                    if not isinstance(branches, list):
                        raise RuntimeError(f"{context} returned an invalid branch list")
                    active = next(
                        (
                            branch.get("branch_name")
                            for branch in branches
                            if isinstance(branch, Mapping) and branch.get("is_active") is True
                        ),
                        None,
                    )
                    return {"status": "ok", "active_branch": active, "branches": branches}
                payload = {
                    "status": "error",
                    "code": "E_LIVE_ATTACH_UNSUPPORTED",
                    "message": (
                        "This project command requires RuntimeSession(headless=True) "
                        "while the project is open in the desktop."
                    ),
                }
                err = CliError(
                    argv, _SdkDaemonCompleted(1, json.dumps(payload), payload["message"]), payload=payload
                )
                self._emit_cli_error(context, err)
                raise err
        else:
            argv[argv.index("--project") + 1] = project
            if not live and (self.headless or self.workspace.is_dir()):
                argv.insert(argv.index("--json"), "--headless")
        if rpc is not None and not live and self._should_use_daemon():
            method, params, is_mutating = rpc
            params = {**params, "project_path": project}
            if not _SDK_DAEMON_POOL.is_method_unsupported(binary, self.workspace, method):
                daemon = _SDK_DAEMON_POOL.get_or_create(binary, self.workspace)
                try:
                    result = _call_daemon_with_timeout(daemon, method, params, self.timeout)
                    if validate_project:
                        self._validate_returned_project_path(result, argv)
                    return result
                except _SdkDaemonUnsupported:
                    _SDK_DAEMON_POOL.mark_method_unsupported(binary, self.workspace, method)
                except DaemonTimeoutError as exc:
                    payload = {
                        "status": "error",
                        "code": "E_TIMEOUT",
                        "message": str(exc),
                        "uncertain_outcome": is_mutating and exc.uncertain_outcome,
                    }
                    err = CliError(
                        argv,
                        _SdkDaemonCompleted(1, json.dumps(payload), str(exc)),
                        payload=payload,
                    )
                    self._emit_cli_error(method, err)
                    raise err from exc
                except _SdkDaemonError as exc:
                    transport_error = isinstance(exc, (_SdkDaemonDisconnected, DaemonProtocolError))
                    if is_mutating and (transport_error or exc.uncertain_outcome):
                        payload = {
                            "status": "error",
                            "code": "E_IO",
                            "message": str(exc),
                            "uncertain_outcome": exc.uncertain_outcome,
                        }
                        err = CliError(
                            argv,
                            _SdkDaemonCompleted(1, json.dumps(payload), str(exc)),
                            payload=payload,
                        )
                        self._emit_cli_error(method, err)
                        raise err from exc
                    if transport_error:
                        _sdk_observe.emit_sdk_event(
                            "warn",
                            method,
                            f"daemon transport fallback to subprocess: {exc}",
                            component="cad-sdk.session",
                            trace_id=self.trace_id,
                            code="R011_IPC_FAILED",
                            error_type=type(exc).__name__,
                            session_id=self.session_id,
                            path=self.project,
                            workspace_root=self.workspace,
                        )
                    elif exc.code is not None or exc.data is not None:
                        message = str(exc)
                        if isinstance(exc.data, Mapping):
                            err_payload = dict(exc.data)
                            if "status" not in err_payload:
                                err_payload["status"] = "error"
                            if "message" not in err_payload:
                                err_payload["message"] = message
                        else:
                            match = _SDK_ERR_CODE_RE.search(message)
                            code = match.group(1) if match else (
                                "E400_INVALID_ARGUMENT" if exc.code == -32602 else "E_RUNTIME"
                            )
                            err_payload = {"status": "error", "code": code, "message": message}
                        err = CliError(
                            argv,
                            _SdkDaemonCompleted(1, json.dumps(err_payload), message),
                            payload=err_payload,
                        )
                        self._emit_cli_error(method, err)
                        raise err from exc

        completed = self._run_subprocess(argv, None, operation=context)
        if int(completed.returncode) != 0:
            err = CliError(argv, completed)
            self._emit_cli_error(context, err)
            raise err
        result = _json_object(completed.stdout or "", context)
        if validate_project:
            self._validate_returned_project_path(result, argv)
        return result

    def _invoke_mcp_tool(
        self,
        tool_name: str,
        arguments: Mapping[str, Any],
        context: str,
        *,
        resolved_session: tuple[str, bool] | None = None,
    ) -> dict[str, Any]:
        project, live = self._resolve_session() if resolved_session is None else resolved_session
        argv = [self._binary(), "mcp", "--transport", "stdio"]
        if not live:
            argv.append("--headless")
        argv.extend(["--project", project, "--workspace", str(self.workspace)])
        request = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": tool_name, "arguments": dict(arguments)},
        }
        stdin = json.dumps(request, ensure_ascii=False, allow_nan=False, separators=(",", ":")) + "\n"
        completed = self._run_subprocess(argv, stdin, operation=tool_name)
        if int(completed.returncode) != 0:
            err = CliError(argv, completed)
            self._emit_cli_error(tool_name, err)
            raise err
        lines = [line for line in (completed.stdout or "").splitlines() if line.strip()]
        if not lines:
            raise RuntimeError(f"{context} produced no JSON-RPC response")
        envelope = _json_object(lines[-1], context)
        if "error" in envelope and envelope["error"] is not None:
            err_obj = envelope["error"]
            payload = err_obj if isinstance(err_obj, dict) else {"message": str(err_obj)}
            err = CliError(argv, completed, payload=payload)
            self._emit_cli_error(tool_name, err)
            raise err
        result = envelope.get("result")
        if not isinstance(result, dict):
            raise RuntimeError(f"{context} returned an invalid MCP result envelope")
        content = result.get("content")
        text = ""
        if isinstance(content, list) and content and isinstance(content[0], dict):
            raw_text = content[0].get("text")
            if isinstance(raw_text, str):
                text = raw_text
        payload = _json_object(text, context)
        if result.get("isError") is True:
            err = CliError(argv, completed, payload=payload)
            self._emit_cli_error(tool_name, err)
            raise err
        self._validate_returned_project_path(payload, argv)
        return payload


# Deprecated names. They are RuntimeSession, not a second implementation.
RuntimeClient = RuntimeSession
EngineeringSession = RuntimeSession


def export_cadpack(
    project_path: str | Path,
    out_path: str | Path,
    *,
    cad_cli_bin: str | Path | None = None,
    timeout: float | None = DEFAULT_CLI_TIMEOUT,
) -> dict[str, Any]:
    """Export a project to a CADPack and return the CLI's JSON report."""
    validated_timeout = _validate_timeout(timeout)
    argv = [
        str(_require_cad_cli(cad_cli_bin)),
        "project",
        "export-cadpack",
        str(project_path),
        "--out",
        str(out_path),
        "--json",
    ]
    try:
        completed = subprocess.run(
            argv,
            capture_output=True,
            check=False,
            encoding="utf-8",
            timeout=validated_timeout,
            env=_sdk_observe.subprocess_env(),
        )
    except subprocess.TimeoutExpired:
        _sdk_observe.emit_sdk_event(
            "error",
            "export_cadpack",
            f"cad-cli export-cadpack timed out after {validated_timeout}s",
            component="cad-sdk.session",
            code="R011_IPC_FAILED",
            error_type="TimeoutExpired",
            path=project_path,
        )
        raise
    except OSError as exc:
        _sdk_observe.emit_sdk_event(
            "error",
            "export_cadpack",
            f"cad-cli export-cadpack failed to execute: {exc}",
            component="cad-sdk.session",
            code="R016_IO_ERROR",
            error_type=type(exc).__name__,
            path=project_path,
        )
        raise
    if completed.returncode != 0:
        err = CliError(argv, completed)
        _sdk_observe.emit_sdk_event(
            "error",
            "export_cadpack",
            str(err),
            component="cad-sdk.session",
            diagnostic_code=err.code,
            error_type="CliError",
            exit_code=err.returncode,
            path=project_path,
        )
        raise err
    return _json_object(completed.stdout, "cad-cli project export-cadpack")
