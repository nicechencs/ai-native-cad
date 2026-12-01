"""Subprocess bridge to the unified ``cad-cli`` V2 document runtime.

The client shells out to ``cad-cli``. It does not open the project container.
Unit tests inject a ``CliTransport`` so no live binary or model key is required.
"""

from __future__ import annotations

import atexit
import inspect
import json
import os
import re
import shutil
import subprocess
import tempfile
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Protocol

from . import observe
from .daemon_client import (
    CadDaemonClient,
    CadDaemonError,
    DaemonMethodUnsupported,
    DaemonProtocolError,
    DaemonTimeoutError,
    _DaemonDisconnected,
    _SharedDaemonPool,
    find_cad_cli,
)

_DEFAULT_TIMEOUT_S = 120.0
_MAX_INLINE_COMMANDS_BYTES = 8192
_REVISION_CONFLICT = "E409_REVISION_CONFLICT"
_LIVE_BRANCH_ERROR = "E_LIVE_ATTACH_UNSUPPORTED"
_LIVE_BRANCH_MESSAGE = (
    "This project branch command requires headless mode while the project is open in the desktop."
)
_RUNTIME_VALUE_FLAGS = frozenset(
    {"--project", "--workspace", "--commands", "--branch", "--expected-revision", "--target", "--profile"}
)
_REVISION_RE = re.compile(
    r"expected revision\s+(\d+)\s*,\s*actual\s+(\d+)",
    re.IGNORECASE,
)


class RuntimeToolError(RuntimeError):
    """``cad-cli`` failed, timed out, or was asked to leave the workspace."""

    def __init__(
        self,
        message: str,
        *,
        code: str,
        payload: Mapping[str, Any] | None = None,
        expected_revision: int | None = None,
        actual_revision: int | None = None,
    ) -> None:
        super().__init__(message)
        self.code = code
        self.payload = dict(payload or {})
        self.expected_revision = expected_revision
        self.actual_revision = actual_revision

    def to_dict(self) -> dict[str, Any]:
        body: dict[str, Any] = {
            "code": self.code,
            "message": str(self),
        }
        if self.expected_revision is not None:
            body["expected_revision"] = self.expected_revision
        if self.actual_revision is not None:
            body["actual_revision"] = self.actual_revision
        if self.payload:
            body["payload"] = dict(self.payload)
        return body


class CliTransport(Protocol):
    """Runs one ``cad-cli`` argv list and returns the completed process."""

    def run(
        self,
        argv: Sequence[str],
        *,
        cwd: Path,
        timeout_s: float,
    ) -> subprocess.CompletedProcess[str]:
        """Execute ``argv`` in ``cwd`` and stop after ``timeout_s`` seconds."""


class SubprocessCliTransport:
    """Real process runner. Tests substitute their own ``CliTransport``."""

    def run(
        self,
        argv: Sequence[str],
        *,
        cwd: Path,
        timeout_s: float,
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            list(argv),
            cwd=str(cwd),
            timeout=timeout_s,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
            env=observe.subprocess_env(),
        )


_DEFAULT_SUBPROCESS_TRANSPORT = SubprocessCliTransport
_RUNTIME_ERR_CODE_RE = re.compile(r"\b(E(?:\d+)?_[A-Z0-9_]+)\b")


class PersistentDaemonPool(_SharedDaemonPool):
    """Configure the shared pool to create Agent clients by default."""

    def __init__(self, *, client_factory: Callable[..., CadDaemonClient] | None = None) -> None:
        super().__init__(client_factory=client_factory or CadDaemonClient)


DEFAULT_DAEMON_POOL = PersistentDaemonPool()
atexit.register(DEFAULT_DAEMON_POOL.close_all)


def close_all_daemons() -> None:
    """Close every warm ``cad-cli daemon`` managed by ``DEFAULT_DAEMON_POOL``."""
    DEFAULT_DAEMON_POOL.close_all()


def _call_daemon_with_timeout(
    client: Any,
    method: str,
    params: dict[str, Any],
    timeout_s: float,
) -> dict[str, Any]:
    try:
        sig = inspect.signature(client.call)
        accepts_timeout = "timeout" in sig.parameters or any(
            param.kind == inspect.Parameter.VAR_KEYWORD
            for param in sig.parameters.values()
        )
    except (TypeError, ValueError):
        accepts_timeout = False
    if accepts_timeout:
        return client.call(method, params, timeout=timeout_s)
    return client.call(method, params)


def _strip_windows_verbatim(raw: str) -> str:
    if raw.startswith("\\\\?\\UNC\\"):
        return "\\\\" + raw[len("\\\\?\\UNC\\") :]
    if raw.startswith("\\\\?\\"):
        return raw[len("\\\\?\\") :]
    return raw


def _normalize_path_for_compare(workspace_root: Path, candidate: str | Path) -> Path | None:
    text = _strip_windows_verbatim(str(candidate).strip())
    if not text:
        return None
    raw = Path(text)
    base = Path(_strip_windows_verbatim(str(workspace_root)))
    path = raw if raw.is_absolute() else base / raw
    try:
        resolved = path.resolve()
    except (OSError, ValueError, RuntimeError):
        resolved = path.absolute()
    return Path(_strip_windows_verbatim(str(resolved)))


def _same_project(left: Path, right: Path) -> bool:
    try:
        return left.samefile(right)
    except (OSError, ValueError):
        return left == right


def _discovery_matches_project(workspace_root: Path, project_path: str | Path) -> bool | None:
    """Return None when there is no readable discovery object."""
    discovery = workspace_root / ".aicad-runtime.json"
    try:
        payload = json.loads(discovery.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(payload, Mapping):
        return None
    active = payload.get("active_project")
    if not isinstance(active, str) or not active.strip():
        return False
    norm_active = _normalize_path_for_compare(workspace_root, active)
    norm_target = _normalize_path_for_compare(workspace_root, project_path)
    return norm_active is not None and norm_target is not None and _same_project(norm_active, norm_target)


def _discovery_mismatches_project(workspace_root: Path, project_path: Path) -> bool:
    return _discovery_matches_project(workspace_root, project_path) is False


class DaemonBackedCliTransport:
    """``CliTransport`` that routes V2 runtime commands through a persistent ``cad-cli daemon``.

    Uses the CLI for matching Live-Attach sessions and when daemon RPC is unavailable.
    The ``headless`` option applies to raw project commands, which have no CLI headless flag.
    """

    def __init__(
        self,
        *,
        workspace_root: Path,
        cli_bin: str | Path,
        pool: PersistentDaemonPool | None = None,
        fallback: CliTransport | None = None,
        headless: bool = False,
    ) -> None:
        self.workspace_root = Path(workspace_root).resolve()
        self.cli_bin = str(cli_bin)
        self._headless_project_commands = headless
        self.pool = pool if pool is not None else DEFAULT_DAEMON_POOL
        self.fallback: CliTransport = fallback if fallback is not None else _DEFAULT_SUBPROCESS_TRANSPORT()

    def run(
        self,
        argv: Sequence[str],
        *,
        cwd: Path,
        timeout_s: float,
    ) -> subprocess.CompletedProcess[str]:
        mapped = _map_cli_argv_to_rpc(argv)
        if mapped is None:
            return self.fallback.run(argv, cwd=cwd, timeout_s=timeout_s)
        method, params, is_mutating = mapped
        if argv[1] == "project":
            workspace = cwd
            headless = self._headless_project_commands
        else:
            runtime_args = argv[2:]
            workspace = cwd / (_flag_value(runtime_args, "--workspace") or ".")
            flags = _positional_tokens(runtime_args, value_flags=_RUNTIME_VALUE_FLAGS, bool_flags=frozenset())
            headless = "--headless" in flags
        if not headless and _discovery_matches_project(workspace, params["project_path"]):
            # The raw project branch command has no Live-Attach support.
            if method == "branch_op":
                payload = {"status": "error", "code": _LIVE_BRANCH_ERROR, "message": _LIVE_BRANCH_MESSAGE}
                return subprocess.CompletedProcess(list(argv), 1, json.dumps(payload), _LIVE_BRANCH_MESSAGE)
            return self.fallback.run(argv, cwd=cwd, timeout_s=timeout_s)
        cli_path = Path(self.cli_bin)
        if not cli_path.is_file() and shutil.which(self.cli_bin) is None:
            return self.fallback.run(argv, cwd=cwd, timeout_s=timeout_s)

        if self.pool.is_method_unsupported(self.cli_bin, self.workspace_root, method):
            return self.fallback.run(argv, cwd=cwd, timeout_s=timeout_s)

        client = self.pool.get_or_create(self.cli_bin, self.workspace_root)
        try:
            result = _call_daemon_with_timeout(client, method, params, timeout_s)
        except DaemonMethodUnsupported:
            self.pool.mark_method_unsupported(self.cli_bin, self.workspace_root, method)
            return self.fallback.run(argv, cwd=cwd, timeout_s=timeout_s)
        except DaemonTimeoutError as exc:
            # Never fall back or replay after a deadline expires, especially for mutating RPCs.
            payload = json.dumps(
                {
                    "status": "error",
                    "code": "E_TIMEOUT",
                    "message": str(exc),
                    "uncertain_outcome": bool(is_mutating and getattr(exc, "uncertain_outcome", True)),
                },
                ensure_ascii=False,
            )
            raise subprocess.TimeoutExpired(list(argv), timeout_s, output=payload) from exc
        except (_DaemonDisconnected, DaemonProtocolError) as exc:
            if not is_mutating:
                return self.fallback.run(argv, cwd=cwd, timeout_s=timeout_s)
            return subprocess.CompletedProcess(
                list(argv),
                1,
                json.dumps(
                    {
                        "status": "error",
                        "code": "E_IO",
                        "message": str(exc),
                        "uncertain_outcome": bool(getattr(exc, "uncertain_outcome", True)),
                    }
                ),
                str(exc),
            )
        except CadDaemonError as exc:
            if exc.code is None and exc.data is None:
                # Daemon could not be located or failed to spawn; fall back to subprocess.
                return self.fallback.run(argv, cwd=cwd, timeout_s=timeout_s)
            return _completed_from_daemon_error(argv, exc)

        return subprocess.CompletedProcess(
            list(argv),
            0,
            json.dumps(result, ensure_ascii=False),
            "",
        )


@dataclass(slots=True)
class SessionStatus:
    """``cad-cli session status --json`` payload."""

    mode: str
    project_path: str
    revision: int
    active_branch: str
    design_contract: dict[str, Any] | None
    selected_topo_refs: list[str] = field(default_factory=list)
    selected_node_ids: list[str] = field(default_factory=list)
    viewport: dict[str, Any] = field(default_factory=dict)
    raw: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {
            "mode": self.mode,
            "project_path": self.project_path,
            "revision": self.revision,
            "active_branch": self.active_branch,
            "design_contract": self.design_contract,
            "selected_topo_refs": list(self.selected_topo_refs),
            "selected_node_ids": list(self.selected_node_ids),
            "viewport": dict(self.viewport),
        }


@dataclass(slots=True)
class ApplyOutcome:
    """Successful ``cad-cli api apply --json`` body (``ExecOutcome``)."""

    revision: int
    branch: str
    summary: dict[str, Any]
    created_nodes: list[str]
    modified_nodes: list[str]
    deleted_nodes: list[str]
    solids: dict[str, Any]
    raw: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {
            "revision": self.revision,
            "branch": self.branch,
            "summary": self.summary,
            "created_nodes": list(self.created_nodes),
            "modified_nodes": list(self.modified_nodes),
            "deleted_nodes": list(self.deleted_nodes),
            "solids": self.solids,
        }


def _as_str_list(value: Any) -> list[str]:
    if not isinstance(value, list):
        return []
    return [str(item) for item in value if isinstance(item, str)]


def _parse_json_document(text: str) -> Any:
    stripped = text.strip()
    if not stripped:
        return None
    try:
        return json.loads(stripped)
    except json.JSONDecodeError:
        return None


def _conflict_revisions(message: str) -> tuple[int | None, int | None]:
    match = _REVISION_RE.search(message)
    if match is None:
        return None, None
    return int(match.group(1)), int(match.group(2))


def _error_from_payload(payload: Mapping[str, Any], fallback: str) -> RuntimeToolError:
    code = str(payload.get("code") or "E_RUNTIME")
    message = payload.get("message")
    text = message.strip() if isinstance(message, str) and message.strip() else fallback
    expected, actual = _conflict_revisions(text)
    if code == _REVISION_CONFLICT and expected is None:
        expected, actual = _conflict_revisions(json.dumps(payload, ensure_ascii=False))
    return RuntimeToolError(
        text,
        code=code,
        payload=payload,
        expected_revision=expected,
        actual_revision=actual,
    )


class RuntimeToolClient:
    """One workspace-scoped handle for the V2 ``cad-cli`` tool surface.

    ``session status``, ``query``, and ``verify`` read the container's active
    branch. After ``api apply --branch``, call ``checkout_branch`` before those
    reads so they observe the preview instead of ``main``.
    """

    def __init__(
        self,
        workspace_root: str | Path,
        project: str | Path,
        *,
        cli_bin: str | Path | None = None,
        transport: CliTransport | None = None,
        timeout_s: float = _DEFAULT_TIMEOUT_S,
        use_daemon: bool = True,
        headless: bool = False,
    ) -> None:
        root = Path(workspace_root)
        if not root.is_dir():
            raise RuntimeToolError(
                f"workspace root does not exist or is not a directory: {root}",
                code="E_PATH_ESCAPE",
            )
        self.workspace_root = root.resolve()
        self.project_path = self._confine_project(project)
        self.headless = bool(headless)
        if timeout_s <= 0:
            raise ValueError("timeout_s must be > 0")
        self.timeout_s = float(timeout_s)
        if cli_bin is not None:
            self.cli_bin = str(cli_bin)
        elif transport is not None:
            self.cli_bin = "cad-cli"
        else:
            discovered = find_cad_cli(workspace_root=self.workspace_root)
            self.cli_bin = str(discovered) if discovered is not None else "cad-cli"

        if transport is not None:
            self.transport: CliTransport = transport
        elif SubprocessCliTransport is not _DEFAULT_SUBPROCESS_TRANSPORT:
            # Respect tests that monkeypatch cad_agent.runtime_client.SubprocessCliTransport.
            self.transport = SubprocessCliTransport()
        elif (
            use_daemon
            and os.environ.get("AICAD_NO_DAEMON") != "1"
            and os.environ.get("CAD_AGENT_DISABLE_DAEMON") != "1"
        ):
            self.transport = DaemonBackedCliTransport(
                workspace_root=self.workspace_root,
                cli_bin=self.cli_bin,
                fallback=SubprocessCliTransport(),
                headless=self.headless,
            )
        else:
            self.transport = SubprocessCliTransport()

    def _use_headless_flag(self) -> bool:
        return self.headless or _discovery_mismatches_project(self.workspace_root, self.project_path)

    def _validate_returned_project_path(self, payload: Mapping[str, Any]) -> None:
        raw_project = payload.get("project_path")
        if not isinstance(raw_project, str) or not raw_project.strip():
            return
        norm_actual = _normalize_path_for_compare(self.workspace_root, raw_project)
        norm_expected = _normalize_path_for_compare(self.workspace_root, self.project_path)
        if norm_actual is not None and norm_expected is not None and not _same_project(norm_actual, norm_expected):
            raise RuntimeToolError(
                f"runtime attached to {raw_project!r} instead of explicit project {str(self.project_path)!r}",
                code="E_PROJECT_MISMATCH",
                payload={
                    "expected_project": str(norm_expected),
                    "actual_project": str(norm_actual),
                },
            )

    def session_status(self) -> SessionStatus:
        argv = [
            self.cli_bin,
            "session",
            "status",
            "--project",
            self._project_arg(),
            "--workspace",
            str(self.workspace_root),
        ]
        if self._use_headless_flag():
            argv.append("--headless")
        argv.append("--json")
        payload = self._invoke(
            argv,
            operation="session_status",
        )
        if not isinstance(payload, dict):
            raise RuntimeToolError("session status did not return a JSON object", code="E_IO")
        self._validate_returned_project_path(payload)
        viewport = payload.get("viewport")
        viewport_dict = dict(viewport) if isinstance(viewport, dict) else {}
        contract = payload.get("design_contract")
        revision = payload.get("revision")
        if isinstance(revision, bool) or not isinstance(revision, int):
            raise RuntimeToolError("session status is missing an integer revision", code="E_IO")
        return SessionStatus(
            mode=str(payload.get("mode") or ""),
            project_path=str(payload.get("project_path") or self.project_path),
            revision=revision,
            active_branch=str(payload.get("active_branch") or "main"),
            design_contract=dict(contract) if isinstance(contract, dict) else None,
            selected_topo_refs=_as_str_list(viewport_dict.get("selected_topo_refs")),
            selected_node_ids=_as_str_list(viewport_dict.get("selected_node_ids")),
            viewport=viewport_dict,
            raw=dict(payload),
        )

    def apply_commands(
        self,
        commands: Sequence[Mapping[str, Any]],
        *,
        expected_revision: int | None,
        branch: str | None,
    ) -> ApplyOutcome:
        if isinstance(expected_revision, bool) or (
            expected_revision is not None and not isinstance(expected_revision, int)
        ):
            raise RuntimeToolError(
                "expected_revision must be an integer",
                code="E400_INVALID_ARGUMENT",
            )
        if expected_revision is not None and expected_revision < 0:
            raise RuntimeToolError(
                "expected_revision must be >= 0",
                code="E400_INVALID_ARGUMENT",
            )
        encoded = json.dumps(list(commands), ensure_ascii=False, separators=(",", ":"))
        temp_path: Path | None = None
        commands_arg = encoded
        if len(encoded.encode("utf-8")) > _MAX_INLINE_COMMANDS_BYTES:
            fd, raw_path = tempfile.mkstemp(prefix="aicad-v2-commands-", suffix=".json")
            temp_path = Path(raw_path)
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as handle:
                    handle.write(encoded)
            except Exception:
                temp_path.unlink(missing_ok=True)
                raise
            commands_arg = f"@{temp_path}"
        argv = [
            self.cli_bin,
            "api",
            "apply",
            "--project",
            self._project_arg(),
            "--workspace",
            str(self.workspace_root),
            "--commands",
            commands_arg,
        ]
        if expected_revision is not None:
            argv.extend(["--expected-revision", str(expected_revision)])
        if branch is not None and branch.strip():
            argv.extend(["--branch", branch.strip()])
        if self._use_headless_flag():
            argv.append("--headless")
        argv.append("--json")
        try:
            payload = self._invoke(argv, operation="api_apply")
        finally:
            if temp_path is not None:
                temp_path.unlink(missing_ok=True)
        if not isinstance(payload, dict):
            raise RuntimeToolError("api apply did not return a JSON object", code="E_IO")
        revision = payload.get("revision")
        if isinstance(revision, bool) or not isinstance(revision, int):
            raise RuntimeToolError("api apply is missing an integer revision", code="E_IO")
        summary = payload.get("summary")
        solids = payload.get("solids")
        return ApplyOutcome(
            revision=revision,
            branch=str(payload.get("branch") or branch or ""),
            summary=dict(summary) if isinstance(summary, dict) else {},
            created_nodes=_node_id_list(payload.get("created_nodes")),
            modified_nodes=_node_id_list(payload.get("modified_nodes")),
            deleted_nodes=_node_id_list(payload.get("deleted_nodes")),
            solids=dict(solids) if isinstance(solids, dict) else {},
            raw=dict(payload),
        )

    def query_summary(self) -> dict[str, Any]:
        payload = self._invoke(self._query_argv("summary"), operation="query_summary")
        if not isinstance(payload, dict):
            raise RuntimeToolError("query summary did not return a JSON object", code="E_IO")
        self._validate_returned_project_path(payload)
        return payload

    def query_explain(self, target: str) -> dict[str, Any]:
        text = target.strip()
        if not text:
            raise RuntimeToolError("query explain requires a target id", code="E400_INVALID_ARGUMENT")
        argv = self._query_argv("explain")
        argv.extend(["--target", text])
        payload = self._invoke(argv, operation="query_explain")
        if not isinstance(payload, dict):
            raise RuntimeToolError("query explain did not return a JSON object", code="E_IO")
        return payload

    def verify(self) -> dict[str, Any]:
        argv = [
            self.cli_bin,
            "verify",
            "--project",
            self._project_arg(),
            "--workspace",
            str(self.workspace_root),
        ]
        if self._use_headless_flag():
            argv.append("--headless")
        argv.append("--json")
        payload = self._invoke(
            argv,
            operation="verify",
        )
        if not isinstance(payload, dict):
            raise RuntimeToolError("verify did not return a JSON object", code="E_IO")
        return payload

    def export_openai_tool_schema(self) -> list[Any]:
        payload = self._invoke(
            [
                self.cli_bin,
                "mcp",
                "--workspace",
                str(self.workspace_root),
                "--export-tool-schema",
                "openai",
            ],
            operation="export_tool_schema",
        )
        if not isinstance(payload, list):
            raise RuntimeToolError(
                "mcp --export-tool-schema openai did not return a JSON array",
                code="E_IO",
            )
        return payload

    def checkout_branch(self, branch: str) -> dict[str, Any]:
        """Point the active branch at ``branch`` so later reads see the preview.

        ``cad-cli query`` and ``cad-cli verify`` have no branch flag. They read
        whichever branch is checked out.
        """
        name = branch.strip()
        if not name or ".." in name or "\\" in name:
            raise RuntimeToolError(
                f"refusing branch name {branch!r}",
                code="E400_INVALID_ARGUMENT",
            )
        payload = self._invoke(
            [
                self.cli_bin,
                "project",
                "--json",
                "branch",
                self._project_arg(),
                "checkout",
                name,
            ],
            operation="checkout_branch",
        )
        if not isinstance(payload, dict):
            raise RuntimeToolError("branch checkout did not return a JSON object", code="E_IO")
        return payload

    def rollback_branch(self, branch: str, *, to_seq: int) -> dict[str, Any]:
        """Reset an agent branch back to a prior sequence number (`to_seq`)."""
        name = branch.strip()
        if not name:
            raise ValueError("branch name must not be empty")
        payload = self._invoke(
            [
                self.cli_bin,
                "project",
                "--json",
                "branch",
                self._project_arg(),
                "rollback",
                "--to-seq",
                str(int(to_seq)),
                "--branch",
                name,
            ],
            operation="rollback_branch",
        )
        if not isinstance(payload, dict):
            raise RuntimeToolError("branch rollback did not return a JSON object", code="E_IO")
        return payload

    def emit_kcl(self, out_path: str | Path) -> dict[str, Any]:
        """Emit the active branch's canonical `.kcl 2.0` view to ``out_path``."""
        target = Path(out_path)
        payload = self._invoke(
            [
                self.cli_bin,
                "project",
                "--json",
                "emit-kcl",
                self._project_arg(),
                "--out",
                str(target),
            ],
            operation="emit_kcl",
        )
        if not isinstance(payload, dict):
            raise RuntimeToolError("emit-kcl did not return a JSON object", code="E_IO")
        return payload

    def slice_context(
        self,
        focus_nodes: Sequence[str],
        *,
        upstream_depth: int = 1,
        downstream_depth: int = 1,
    ) -> dict[str, Any]:
        """Run ``cad-cli project slice-context`` for a focus neighborhood."""
        focus = [str(node).strip() for node in focus_nodes if str(node).strip()]
        if not focus:
            raise RuntimeToolError(
                "slice-context requires at least one focus node",
                code="E400_INVALID_ARGUMENT",
            )
        if upstream_depth < 0 or downstream_depth < 0:
            raise RuntimeToolError(
                "slice depths must be >= 0",
                code="E400_INVALID_ARGUMENT",
            )
        payload = self._invoke(
            [
                self.cli_bin,
                "project",
                "--json",
                "slice-context",
                self._project_arg(),
                "--focus",
                ",".join(focus),
                "--up",
                str(int(upstream_depth)),
                "--down",
                str(int(downstream_depth)),
            ],
            operation="slice_context",
        )
        if not isinstance(payload, dict):
            raise RuntimeToolError("slice-context did not return a JSON object", code="E_IO")
        return payload

    def _query_argv(self, subcommand: str) -> list[str]:
        # ``--project`` and ``--workspace`` must precede the query subcommand.
        argv = [
            self.cli_bin,
            "query",
            "--project",
            self._project_arg(),
            "--workspace",
            str(self.workspace_root),
        ]
        if self._use_headless_flag():
            argv.append("--headless")
        argv.extend(["--json", subcommand])
        return argv

    def _invoke(self, argv: Sequence[str], *, operation: str) -> Any:
        if (
            operation in {"checkout_branch", "rollback_branch"}
            and not self.headless
            and _discovery_matches_project(self.workspace_root, self.project_path)
        ):
            raise RuntimeToolError(_LIVE_BRANCH_MESSAGE, code=_LIVE_BRANCH_ERROR)
        try:
            completed = self.transport.run(
                list(argv),
                cwd=self.workspace_root,
                timeout_s=self.timeout_s,
            )
        except subprocess.TimeoutExpired as exc:
            timeout_payload: dict[str, Any] = {}
            raw_output = getattr(exc, "output", None)
            if isinstance(raw_output, bytes):
                raw_output = raw_output.decode("utf-8", errors="replace")
            if isinstance(raw_output, str):
                parsed = _parse_json_document(raw_output)
                if isinstance(parsed, dict):
                    timeout_payload = parsed
            observe.log(
                "error",
                "cad-agent",
                f"runtime.{operation}",
                f"cad-cli timed out after {self.timeout_s:.0f}s",
                code="E_TIMEOUT",
            )
            raise RuntimeToolError(
                str(timeout_payload.get("message") or f"cad-cli timed out after {self.timeout_s:.0f}s during {operation}"),
                code="E_TIMEOUT",
                payload=timeout_payload or None,
            ) from exc
        except OSError as exc:
            observe.log(
                "error",
                "cad-agent",
                f"runtime.{operation}",
                f"cad-cli could not be started: {exc}",
                code="E_IO",
            )
            raise RuntimeToolError(
                f"cad-cli could not be started: {exc}",
                code="E_IO",
            ) from exc
        return self._decode(completed, operation)

    def _decode(self, completed: subprocess.CompletedProcess[str], operation: str) -> Any:
        stdout = completed.stdout or ""
        payload = _parse_json_document(stdout)
        if completed.returncode != 0:
            if (
                operation == "verify"
                and isinstance(payload, dict)
                and isinstance(payload.get("report"), dict)
            ):
                return payload
            if isinstance(payload, dict):
                error = _error_from_payload(
                    payload,
                    fallback=f"cad-cli {operation} exited {completed.returncode}",
                )
            else:
                detail = (completed.stderr or stdout).strip()
                message = detail or f"cad-cli {operation} exited {completed.returncode}"
                expected, actual = _conflict_revisions(message)
                code = _REVISION_CONFLICT if actual is not None else "E_RUNTIME"
                error = RuntimeToolError(
                    message,
                    code=code,
                    expected_revision=expected,
                    actual_revision=actual,
                )
            observe.log(
                "error",
                "cad-agent",
                f"runtime.{operation}",
                error.code,
                code=error.code,
            )
            raise error
        if payload is None:
            raise RuntimeToolError(
                f"cad-cli {operation} returned no JSON",
                code="E_IO",
            )
        if isinstance(payload, dict) and payload.get("status") == "error":
            raise _error_from_payload(payload, fallback=f"cad-cli {operation} failed")
        return payload

    def _project_arg(self) -> str:
        return str(self.project_path)

    def _confine_project(self, project: str | Path) -> Path:
        raw = Path(project)
        if any(part == ".." for part in raw.parts):
            raise RuntimeToolError(
                f"project path {project!r} escapes the workspace",
                code="E_PATH_ESCAPE",
            )
        candidate = raw if raw.is_absolute() else self.workspace_root / raw
        if any(part == ".." for part in candidate.parts):
            raise RuntimeToolError(
                f"project path {project!r} escapes the workspace",
                code="E_PATH_ESCAPE",
            )
        resolved = candidate.resolve()
        try:
            resolved.relative_to(self.workspace_root)
        except ValueError as exc:
            raise RuntimeToolError(
                f"project path {project!r} is outside workspace {self.workspace_root}",
                code="E_PATH_ESCAPE",
            ) from exc
        if resolved == self.workspace_root:
            raise RuntimeToolError(
                "project path must name a file inside the workspace",
                code="E_PATH_ESCAPE",
            )
        return resolved


def _node_id_list(value: Any) -> list[str]:
    if not isinstance(value, list):
        return []
    found: list[str] = []
    for item in value:
        if isinstance(item, str) and item.strip():
            found.append(item)
        elif isinstance(item, dict):
            node_id = item.get("node_id") or item.get("id")
            if isinstance(node_id, str) and node_id.strip():
                found.append(node_id)
    return found


def _flag_value(tokens: Sequence[str], flag: str) -> str | None:
    for idx, token in enumerate(tokens):
        if token == flag and idx + 1 < len(tokens):
            return str(tokens[idx + 1])
    return None


def _positional_tokens(
    tokens: Sequence[str],
    *,
    value_flags: frozenset[str],
    bool_flags: frozenset[str],
) -> list[str]:
    positional: list[str] = []
    idx = 0
    while idx < len(tokens):
        tok = str(tokens[idx])
        if tok in value_flags:
            idx += 2
            continue
        if tok in bool_flags:
            idx += 1
            continue
        positional.append(tok)
        idx += 1
    return positional


def _load_commands_arg(commands_arg: str) -> list[dict[str, Any]] | None:
    text = commands_arg
    if commands_arg.startswith("@"):
        path_str = commands_arg[1:]
        if not path_str:
            return None
        try:
            text = Path(path_str).read_text(encoding="utf-8")
        except OSError:
            return None
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError:
        return None
    if isinstance(parsed, dict):
        return [parsed]
    if isinstance(parsed, list):
        return [dict(item) for item in parsed if isinstance(item, dict)]
    return None


def _map_cli_argv_to_rpc(argv: Sequence[str]) -> tuple[str, dict[str, Any], bool] | None:
    if len(argv) < 2:
        return None
    tokens = [str(item) for item in argv[1:]]
    head = tokens[0]

    if head == "session" and len(tokens) >= 2 and tokens[1] == "status":
        project = _flag_value(tokens[2:], "--project")
        if project is None:
            return None
        return ("session_status", {"project_path": project}, False)

    if head == "api" and len(tokens) >= 2 and tokens[1] == "apply":
        project = _flag_value(tokens[2:], "--project")
        commands_arg = _flag_value(tokens[2:], "--commands")
        if project is None or commands_arg is None:
            return None
        commands = _load_commands_arg(commands_arg)
        if commands is None:
            return None
        params: dict[str, Any] = {"project_path": project, "commands": commands}
        expected_raw = _flag_value(tokens[2:], "--expected-revision")
        if expected_raw is not None:
            try:
                params["expected_revision"] = int(expected_raw)
            except ValueError:
                return None
        branch = _flag_value(tokens[2:], "--branch")
        if branch is not None and branch.strip():
            params["branch"] = branch.strip()
        return ("api_apply", params, True)

    if head == "query":
        project = _flag_value(tokens[1:], "--project")
        if project is None:
            return None
        pos = _positional_tokens(
            tokens[1:],
            value_flags=frozenset({"--project", "--workspace", "--target"}),
            bool_flags=frozenset({"--json", "--headless"}),
        )
        if pos == ["summary"]:
            return ("query_summary", {"project_path": project}, False)
        if pos == ["explain"]:
            target = _flag_value(tokens[1:], "--target")
            if target is None:
                return None
            return ("query_explain", {"project_path": project, "target": target}, False)
        return None

    if head == "verify":
        project = _flag_value(tokens[1:], "--project")
        if project is None:
            return None
        params = {"project_path": project}
        profile = _flag_value(tokens[1:], "--profile")
        if profile is not None and profile.strip():
            params["profile"] = profile.strip()
        return ("verify_project", params, False)

    if head == "project":
        pos = _positional_tokens(
            tokens[1:],
            value_flags=frozenset(
                {
                    "--from",
                    "--purpose",
                    "--to-seq",
                    "--branch",
                    "--focus",
                    "--up",
                    "--upstream-depth",
                    "--down",
                    "--downstream-depth",
                    "--out-graph",
                    "--out-kcl",
                }
            ),
            bool_flags=frozenset({"--json", "--no-closure"}),
        )
        if len(pos) >= 3 and pos[0] == "branch":
            project = pos[1]
            action = pos[2]
            if action == "list" and len(pos) == 3:
                return ("branch_op", {"project_path": project, "action": "list"}, False)
            if action == "create" and len(pos) >= 4:
                params = {
                    "project_path": project,
                    "action": "create",
                    "branch_name": pos[3],
                }
                from_branch = _flag_value(tokens[1:], "--from")
                if from_branch is not None:
                    params["from_branch"] = from_branch
                purpose = _flag_value(tokens[1:], "--purpose")
                if purpose is not None:
                    params["purpose"] = purpose
                return ("branch_op", params, True)
            if action == "checkout" and len(pos) >= 4:
                return (
                    "branch_op",
                    {"project_path": project, "action": "checkout", "branch_name": pos[3]},
                    True,
                )
            if action == "rollback" and len(pos) == 3:
                to_seq_raw = _flag_value(tokens[1:], "--to-seq")
                if to_seq_raw is None:
                    return None
                try:
                    to_seq = int(to_seq_raw)
                except ValueError:
                    return None
                params = {
                    "project_path": project,
                    "action": "rollback",
                    "to_seq": to_seq,
                }
                branch_name = _flag_value(tokens[1:], "--branch")
                if branch_name is not None:
                    params["branch_name"] = branch_name
                return ("branch_op", params, True)
            return None

        if len(pos) == 2 and pos[0] == "slice-context":
            if "--no-closure" in tokens or "--out-graph" in tokens or "--out-kcl" in tokens:
                return None
            focus_raw = _flag_value(tokens[1:], "--focus")
            if not focus_raw:
                return None
            focus_nodes = [item.strip() for item in focus_raw.split(",") if item.strip()]
            if not focus_nodes:
                return None
            up_raw = _flag_value(tokens[1:], "--up") or _flag_value(tokens[1:], "--upstream-depth") or "1"
            down_raw = _flag_value(tokens[1:], "--down") or _flag_value(tokens[1:], "--downstream-depth") or "1"
            try:
                up = int(up_raw)
                down = int(down_raw)
            except ValueError:
                return None
            return (
                "query_slice",
                {
                    "project_path": pos[1],
                    "focus_nodes": focus_nodes,
                    "upstream_depth": up,
                    "downstream_depth": down,
                },
                False,
            )

    return None


def _completed_from_daemon_error(
    argv: Sequence[str],
    exc: CadDaemonError,
) -> subprocess.CompletedProcess[str]:
    message = str(exc)
    if isinstance(exc.data, Mapping):
        payload = dict(exc.data)
        if "report" not in payload and "status" not in payload:
            payload["status"] = "error"
        if "message" not in payload:
            payload["message"] = message
    else:
        match = _RUNTIME_ERR_CODE_RE.search(message)
        code = match.group(1) if match else (
            "E400_INVALID_ARGUMENT" if exc.code == -32602 else "E_RUNTIME"
        )
        payload = {
            "status": "error",
            "code": code,
            "message": message,
        }
    return subprocess.CompletedProcess(
        list(argv),
        1,
        json.dumps(payload, ensure_ascii=False),
        message,
    )
