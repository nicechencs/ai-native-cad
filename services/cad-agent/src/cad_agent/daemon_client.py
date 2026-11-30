"""Agent configuration and RPC helpers for the shared SDK daemon client."""

from __future__ import annotations

import sys
from collections.abc import Mapping, Sequence
from importlib import import_module
from pathlib import Path
from types import ModuleType
from typing import Any, Never

from . import observe
from .compiler_bridge import discover_cad_cli


def _load_shared_daemon() -> ModuleType | None:
    try:
        return import_module("aicad._daemon")
    except ModuleNotFoundError as exc:
        if exc.name not in {"aicad", "aicad._daemon"}:
            raise
        parents = Path(__file__).resolve().parents
        if len(parents) < 5:
            return None
        sdk_src = parents[4] / "packages" / "python-sdk" / "src"
        if not (sdk_src / "aicad" / "_daemon.py").is_file():
            return None
        if exc.name == "aicad":
            sys.path.insert(0, str(sdk_src))
            try:
                return import_module("aicad._daemon")
            finally:
                sys.path.remove(str(sdk_src))
        # An older installed SDK may own the aicad package name already. Keep
        # the shared module under that name without replacing the installed SDK.
        sdk = sys.modules["aicad"]
        installed_path = sdk.__path__
        sdk.__path__ = [*installed_path, str(sdk_src / "aicad")]
        try:
            return import_module("aicad._daemon")
        finally:
            sdk.__path__ = installed_path


_shared = _load_shared_daemon()
_DEFAULT_DAEMON_TIMEOUT = getattr(_shared, "DEFAULT_DAEMON_TIMEOUT", 120.0)
if _shared is not None:
    _SharedDaemonClient = _shared.CadDaemonClient
    _SharedDaemonPool = _shared.PersistentDaemonPool
    CadDaemonError = _shared.CadDaemonError
    DaemonMethodUnsupported = _shared.DaemonMethodUnsupported
    DaemonProtocolError = _shared.DaemonProtocolError
    DaemonTimeoutError = _shared.DaemonTimeoutError
    _DaemonDisconnected = _shared._DaemonDisconnected
else:
    # The portable Agent can be shipped without the SDK. Retain the legacy
    # one-shot CLI path rather than importing a second daemon implementation.
    class CadDaemonError(RuntimeError):
        def __init__(
            self,
            message: str,
            *,
            code: int | None = None,
            data: Any = None,
            uncertain_outcome: bool = False,
        ) -> None:
            super().__init__(message)
            self.code = code
            self.data = data
            self.uncertain_outcome = uncertain_outcome

    class DaemonMethodUnsupported(CadDaemonError):
        def __init__(
            self, message: str, *, method: str | None = None,
            code: int | None = -32601, data: Any = None,
        ) -> None:
            super().__init__(message, code=code, data=data)
            self.method = method

    class DaemonProtocolError(CadDaemonError):
        pass

    class DaemonTimeoutError(CadDaemonError, TimeoutError):
        pass

    class _DaemonDisconnected(CadDaemonError):
        pass

    class _SharedDaemonClient:
        _proc = None

        def __init__(self, *args: Any, **kwargs: Any) -> None:
            pass

        def __enter__(self) -> _SharedDaemonClient:
            self.start()
            return self

        def __exit__(self, *exc_info: object) -> None:
            self.close()

        def start(self) -> Never:
            raise CadDaemonError("The aicad SDK with daemon support is not available")

        def close(self) -> None:
            pass

        def call(
            self,
            method: str,
            params: dict[str, Any] | None = None,
            *,
            timeout: float | None = None,
        ) -> dict[str, Any]:
            del method, params, timeout
            return self.start()

    class _SharedDaemonPool:
        def __init__(self, *, client_factory: Any) -> None:
            self._factory = client_factory

        def get_or_create(self, cli_bin: str | Path, workspace_root: str | Path) -> CadDaemonClient:
            return self._factory(workspace_root=Path(workspace_root), cad_cli_bin=Path(cli_bin))

        def is_method_unsupported(self, *args: Any) -> bool:
            return False

        def mark_method_unsupported(self, *args: Any) -> None:
            pass

        def size(self) -> int:
            return 0

        def close_all(self) -> None:
            pass


def find_cad_cli(
    explicit_bin: str | Path | None = None, *, workspace_root: Path | None = None
) -> Path | None:
    """Preserve Agent workspace discovery, then use the SDK's standard CLI lookup."""
    found = discover_cad_cli(explicit_bin, workspace_root)
    if found is None and _shared is not None:
        return _shared.find_cad_cli(explicit_bin)
    return found


def _warn_reconnect(method: str, exc: _DaemonDisconnected) -> None:
    observe.warn(
        "daemon_client", "reconnect",
        f"cad-cli daemon disconnected during {method}; restarting and retrying",
        code=observe.CODE_DAEMON_RECONNECT,
        error_type=type(exc).__name__,
    )


class CadDaemonClient(_SharedDaemonClient):
    """Configure the shared transport with Agent CLI discovery and tracing."""

    def __init__(
        self,
        *,
        workspace_root: Path | None = None,
        cad_cli_bin: Path | None = None,
        auto_restart: bool = True,
        timeout: float | None = _DEFAULT_DAEMON_TIMEOUT,
    ) -> None:
        super().__init__(
            cad_cli_bin,
            workspace_root,
            auto_restart=auto_restart,
            on_reconnect=_warn_reconnect,
            subprocess_env=observe.subprocess_env,
            trace_id=observe.current_trace_id,
            timeout=timeout,
        )
        self._cad_cli_bin = cad_cli_bin

    def _resolve_cli(self) -> Path | None:
        return find_cad_cli(self._cad_cli_bin)

    def call(
        self,
        method: str,
        params: dict[str, Any] | None = None,
        *,
        timeout: float | None = None,
    ) -> dict[str, Any]:
        if timeout is None:
            return super().call(method, params)
        return super().call(method, params, timeout=timeout)

    def ping(self) -> dict[str, Any]:
        return self.call("ping")

    def check_kcl(self, source: str, filename: str = "inline.kcl") -> dict[str, Any]:
        return self.call("check_kcl", {"source": source, "filename": filename})

    def eval_project(self, project_path: str | Path) -> dict[str, Any]:
        return self.call("eval_project", {"project_path": str(project_path)})

    def dfm_check(
        self,
        project_path: str | Path,
        *,
        min_wall_mm: float = 1.5,
        min_draft_deg: float = 1.0,
        pull_dir: Sequence[float] = (0.0, 0.0, 1.0),
    ) -> dict[str, Any]:
        return self.call(
            "dfm_check",
            {
                "project_path": str(project_path),
                "min_wall_mm": min_wall_mm,
                "min_draft_deg": min_draft_deg,
                "pull_dir": list(pull_dir),
            },
        )

    def cadpack_tree(
        self,
        cadpack_path: str | Path,
        *,
        offset: int = 0,
        limit: int = 50,
        query: str | None = None,
    ) -> dict[str, Any]:
        return self.call(
            "cadpack_tree",
            {"cadpack_path": str(cadpack_path), "offset": offset, "limit": limit, "query": query},
        )

    def cadpack_digest(
        self,
        cadpack_path: str | Path,
        roi_min_mm: Sequence[float],
        roi_max_mm: Sequence[float],
    ) -> dict[str, Any]:
        return self.call(
            "cadpack_digest",
            {
                "cadpack_path": str(cadpack_path),
                "roi_min_mm": list(roi_min_mm),
                "roi_max_mm": list(roi_max_mm),
            },
        )

    def session_status(self, project_path: str | Path) -> dict[str, Any]:
        """Return V2 session status for ``project_path`` via the persistent daemon."""
        return self.call("session_status", {"project_path": str(project_path)})

    def api_apply(
        self,
        project_path: str | Path,
        commands: Sequence[Mapping[str, Any]],
        *,
        expected_revision: int | None = None,
        branch: str | None = None,
        timeout: float | None = None,
    ) -> dict[str, Any]:
        """Apply a ``SemanticCommand`` batch atomically via the persistent daemon."""
        params: dict[str, Any] = {
            "project_path": str(project_path),
            "commands": [dict(cmd) for cmd in commands],
        }
        if expected_revision is not None:
            params["expected_revision"] = int(expected_revision)
        if branch is not None and branch.strip():
            params["branch"] = branch.strip()
        return self.call("api_apply", params, timeout=timeout)

    def query_summary(self, project_path: str | Path) -> dict[str, Any]:
        """Return ``query summary`` for ``project_path`` via the persistent daemon."""
        return self.call("query_summary", {"project_path": str(project_path)})

    def query_slice(
        self,
        project_path: str | Path,
        focus_nodes: Sequence[str],
        *,
        upstream_depth: int = 1,
        downstream_depth: int = 1,
    ) -> dict[str, Any]:
        """Return a closed neighborhood context slice via the persistent daemon."""
        return self.call(
            "query_slice",
            {
                "project_path": str(project_path),
                "focus_nodes": [str(node) for node in focus_nodes],
                "upstream_depth": int(upstream_depth),
                "downstream_depth": int(downstream_depth),
            },
        )

    def query_explain(self, project_path: str | Path, target: str) -> dict[str, Any]:
        """Return ``query explain`` for ``target`` via the persistent daemon."""
        return self.call(
            "query_explain",
            {"project_path": str(project_path), "target": str(target)},
        )

    def verify_project(
        self,
        project_path: str | Path,
        *,
        profile: str | None = None,
        branch: str | None = None,
    ) -> dict[str, Any]:
        """Run L0-L4 verification on ``project_path`` via the persistent daemon."""
        params: dict[str, Any] = {"project_path": str(project_path)}
        if profile is not None and profile.strip():
            params["profile"] = profile.strip()
        if branch is not None and branch.strip():
            params["branch"] = branch.strip()
        return self.call("verify_project", params)

    def branch_op(
        self,
        project_path: str | Path,
        action: str,
        *,
        branch_name: str | None = None,
        from_branch: str | None = None,
        purpose: str | None = None,
        to_seq: int | None = None,
        timeout: float | None = None,
    ) -> dict[str, Any]:
        """Execute a lightweight SQLite container branch op via the persistent daemon."""
        params: dict[str, Any] = {
            "project_path": str(project_path),
            "action": str(action),
        }
        if branch_name is not None:
            params["branch_name"] = str(branch_name)
        if from_branch is not None:
            params["from_branch"] = str(from_branch)
        if purpose is not None:
            params["purpose"] = str(purpose)
        if to_seq is not None:
            params["to_seq"] = int(to_seq)
        return self.call("branch_op", params, timeout=timeout)

    def batch_verify_branches(
        self,
        project_path: str | Path,
        branches: Sequence[str],
        *,
        profile: str | None = None,
        timeout: float | None = None,
    ) -> dict[str, Any]:
        """Verify multiple candidate branches in parallel inside the persistent daemon."""
        params: dict[str, Any] = {
            "project_path": str(project_path),
            "branches": [str(branch) for branch in branches],
        }
        if profile is not None and profile.strip():
            params["profile"] = profile.strip()
        return self.call("batch_verify_branches", params, timeout=timeout)
