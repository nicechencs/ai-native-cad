"""Persistent NDJSON JSON-RPC client for `cad-cli daemon`."""

from __future__ import annotations

import json
import math
import os
import shutil
import subprocess
import tempfile
import time
from collections.abc import Callable
from contextlib import suppress
from itertools import count
from numbers import Real
from pathlib import Path
from threading import Event, Lock, RLock, Thread
from typing import Any, Self

from aicad._observe import (
    current_trace_id as _sdk_current_trace_id,
    emit_sdk_event as _emit_sdk_event,
    subprocess_env as _sdk_subprocess_env,
)

_RETRYABLE_METHODS = frozenset(
    {
        "ping",
        "check_kcl",
        "eval_project",
        "dfm_check",
        "cadpack_tree",
        "cadpack_digest",
        "session_status",
        "query_slice",
        "query_summary",
        "query_explain",
        "verify_project",
        "batch_verify_branches",
    }
)
_JSONRPC_METHOD_NOT_FOUND = -32601
_SHUTDOWN_TIMEOUT_SECONDS = 1.0
_UNSET = object()


def _validate_timeout(timeout: float | None) -> float | None:
    if timeout is None:
        return None
    if isinstance(timeout, bool) or not isinstance(timeout, Real):
        raise TypeError("timeout must be a positive real number or None")
    value = float(timeout)
    if not math.isfinite(value) or value <= 0.0:
        raise ValueError("timeout must be a positive finite number")
    return value


def find_cad_cli(
    explicit_bin: str | Path | None = None, *, source_file: str | None = None
) -> Path | None:
    """Look for the CLI in the explicit argument, environment, checkout, and PATH."""
    for override in (explicit_bin, os.environ.get("CAD_CLI_BIN")):
        if override:
            path = Path(override)
            if path.is_file() and os.access(path, os.X_OK):
                return path.resolve()
            if found := shutil.which(str(override)):
                return Path(found).resolve()

    source = Path(source_file or __file__).resolve()
    if source.parent.parts[-4:] == ("packages", "python-sdk", "src", "aicad"):
        target = source.parents[4] / "target"
        executable = "cad-cli.exe" if os.name == "nt" else "cad-cli"
        for profile in ("debug", "release"):
            path = target / profile / executable
            if path.is_file() and os.access(path, os.X_OK):
                return path

    found = shutil.which("cad-cli")
    return Path(found).resolve() if found else None


class CadDaemonError(RuntimeError):
    """A daemon transport, protocol, or JSON-RPC error."""

    def __init__(self, message: str, *, code: int | None = None, data: Any = None) -> None:
        super().__init__(message)
        self.code = code
        self.data = data


class DaemonMethodUnsupported(CadDaemonError):
    """Raised when the connected ``cad-cli daemon`` reports ``-32601 Method not found``."""

    def __init__(
        self,
        message: str,
        *,
        method: str | None = None,
        code: int | None = _JSONRPC_METHOD_NOT_FOUND,
        data: Any = None,
    ) -> None:
        super().__init__(message, code=code, data=data)
        self.method = method


class _DaemonDisconnected(CadDaemonError):
    """The transport closed before the request completed."""


class DaemonProtocolError(CadDaemonError):
    """The request was sent, but the daemon returned an invalid reply."""


class DaemonTimeoutError(CadDaemonError, TimeoutError):
    """The request or daemon lock wait exceeded its deadline."""


class CadDaemonClient:
    """Run sequential requests over a persistent CAD daemon subprocess.

    ``on_reconnect`` is called with the method and disconnect error before
    starting a replacement process for a retry.
    """

    def __init__(
        self,
        cad_cli_bin: str | Path | None = None,
        workspace_root: Path | None = None,
        *,
        auto_restart: bool = True,
        on_reconnect: Callable[[str, _DaemonDisconnected], None] | None = None,
        subprocess_env: Callable[[], dict[str, str]] | None = None,
        trace_id: Callable[[], str] | None = None,
        timeout: float | None = None,
    ) -> None:
        self.cli_bin = str(cad_cli_bin) if cad_cli_bin is not None else None
        self.workspace_root = workspace_root
        self._auto_restart = auto_restart
        self._on_reconnect = on_reconnect
        self._subprocess_env = (
            subprocess_env if subprocess_env is not None else _sdk_subprocess_env
        )
        self._trace_id = trace_id if trace_id is not None else _sdk_current_trace_id
        self._timeout = _validate_timeout(timeout)
        self._proc: subprocess.Popen[bytes] | None = None
        self._request_ids = count(1)
        self._lock = RLock()

    def __enter__(self) -> Self:
        self.start()
        return self

    def __exit__(self, *exc_info: object) -> None:
        self.close()

    def _resolve_cli(self) -> str | Path | None:
        return self.cli_bin

    def start(self) -> None:
        """Start the daemon if there is no live process."""
        with self._lock:
            if self._proc is not None:
                if self._proc.poll() is None:
                    return
                self._stop_process(self._proc)

            binary = self._resolve_cli()
            if binary is None:
                raise CadDaemonError(
                    "Could not locate `cad-cli`. Build it with `cargo build -p cad-cli` "
                    "or set CAD_CLI_BIN."
                )
            command = [str(binary), "daemon"]
            daemon_cwd: str | None = None
            if self.workspace_root is not None:
                command.extend(["--workspace-root", str(self.workspace_root)])
                binary_path = Path(binary)
                daemon_cwd = (
                    str(binary_path.resolve().parent)
                    if binary_path.exists()
                    else tempfile.gettempdir()
                )
            try:
                self._proc = subprocess.Popen(
                    command,
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    cwd=daemon_cwd,
                    env=self._subprocess_env() if self._subprocess_env is not None else None,
                )
            except OSError as exc:
                _emit_sdk_event(
                    "error",
                    "daemon_start",
                    f"Failed to launch cad-cli daemon: {exc}",
                    component="cad-sdk.daemon",
                    code="R011_IPC_FAILED",
                    error_type="SpawnFailed",
                    path=binary,
                    workspace_root=self.workspace_root,
                )
                raise CadDaemonError(f"Failed to launch cad-cli daemon ({binary}): {exc}") from exc

    def close(self) -> None:
        """Request shutdown, then terminate the process if it does not exit promptly."""
        with self._lock:
            proc = self._proc
            if proc is None:
                return
            try:
                if proc.poll() is None:
                    # The shutdown reply fits in the pipe. Wait on the process so a
                    # daemon that never replies cannot block us reading stdout.
                    with suppress(_DaemonDisconnected, subprocess.TimeoutExpired):
                        self._send_request(proc, "shutdown", None)
                        proc.wait(timeout=_SHUTDOWN_TIMEOUT_SECONDS)
            finally:
                self._stop_process(proc)

    def call(
        self,
        method: str,
        params: dict[str, Any] | None = None,
        *,
        timeout: float | None | object = _UNSET,
    ) -> dict[str, Any]:
        """Call a daemon method, retrying known idempotent methods once on disconnect."""
        effective_timeout = (
            self._timeout if timeout is _UNSET else _validate_timeout(timeout)  # type: ignore[arg-type]
        )
        deadline = None if effective_timeout is None else time.monotonic() + effective_timeout
        is_idempotent_branch_list = (
            method == "branch_op" and isinstance(params, dict) and params.get("action") == "list"
        )
        can_retry = self._auto_restart and (method in _RETRYABLE_METHODS or is_idempotent_branch_list)
        if effective_timeout is None:
            self._lock.acquire()
        elif not self._lock.acquire(timeout=effective_timeout):
            msg = f"Timed out after {effective_timeout:.3f}s waiting for daemon lock before {method}"
            _emit_sdk_event(
                "error",
                method,
                msg,
                component="cad-sdk.daemon",
                trace_id=self._trace_id() if self._trace_id is not None else None,
                code="R011_IPC_FAILED",
                error_type="DaemonTimeoutError",
                path=self.workspace_root,
                workspace_root=self.workspace_root,
            )
            raise DaemonTimeoutError(msg)
        try:
            while True:
                if deadline is not None and deadline - time.monotonic() <= 0.0:
                    msg = f"Timed out after {effective_timeout:.3f}s before {method}"
                    _emit_sdk_event(
                        "error",
                        method,
                        msg,
                        component="cad-sdk.daemon",
                        trace_id=self._trace_id() if self._trace_id is not None else None,
                        code="R011_IPC_FAILED",
                        error_type="DaemonTimeoutError",
                        path=self.workspace_root,
                        workspace_root=self.workspace_root,
                    )
                    raise DaemonTimeoutError(msg)
                if self._proc is None:
                    self.start()
                proc = self._proc
                assert proc is not None
                try:
                    if deadline is None:
                        return self._exchange(proc, method, params)
                    return self._exchange(proc, method, params, deadline=deadline)
                except DaemonTimeoutError as exc:
                    self._stop_process(proc, force_kill=True)
                    _emit_sdk_event(
                        "error",
                        method,
                        str(exc),
                        component="cad-sdk.daemon",
                        code="R011_IPC_FAILED",
                        error_type="DaemonTimeoutError",
                        path=self.workspace_root,
                        workspace_root=self.workspace_root,
                    )
                    raise
                except _DaemonDisconnected as exc:
                    self._stop_process(proc)
                    if not can_retry:
                        _emit_sdk_event(
                            "error",
                            method,
                            str(exc),
                            component="cad-sdk.daemon",
                            code="R011_IPC_FAILED",
                            error_type=type(exc).__name__,
                            path=self.workspace_root,
                            workspace_root=self.workspace_root,
                        )
                        raise
                    can_retry = False
                    _emit_sdk_event(
                        "warn",
                        method,
                        f"reconnecting cad-cli daemon before {method}: {exc}",
                        component="cad-sdk.daemon",
                        code="R015_DAEMON_RECONNECT",
                        error_type=type(exc).__name__,
                        path=self.workspace_root,
                        workspace_root=self.workspace_root,
                    )
                    if self._on_reconnect is not None:
                        self._on_reconnect(method, exc)
        finally:
            self._lock.release()

    def _stop_process(self, proc: subprocess.Popen[bytes], *, force_kill: bool = False) -> None:
        self._proc = None
        try:
            if proc.poll() is None:
                if force_kill:
                    with suppress(ProcessLookupError):
                        proc.kill()
                    with suppress(subprocess.TimeoutExpired):
                        proc.wait(timeout=_SHUTDOWN_TIMEOUT_SECONDS)
                else:
                    with suppress(ProcessLookupError):
                        proc.terminate()
                    try:
                        proc.wait(timeout=_SHUTDOWN_TIMEOUT_SECONDS)
                    except subprocess.TimeoutExpired:
                        with suppress(ProcessLookupError):
                            proc.kill()
                        with suppress(subprocess.TimeoutExpired):
                            proc.wait(timeout=_SHUTDOWN_TIMEOUT_SECONDS)
        finally:
            if proc.stdin is not None:
                with suppress(OSError, ValueError, RuntimeError):
                    proc.stdin.close()
            if proc.stdout is not None:
                with suppress(OSError, ValueError, RuntimeError):
                    proc.stdout.close()

    def _send_request(
        self, proc: subprocess.Popen[bytes], method: str, params: dict[str, Any] | None
    ) -> int:
        if proc.poll() is not None:
            raise _DaemonDisconnected(
                f"cad-cli daemon exited with code {proc.returncode} before {method}"
            )

        request_id = next(self._request_ids)
        request = {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params or {}}
        if self._trace_id is not None:
            request["trace_id"] = self._trace_id()
        line = json.dumps(request, ensure_ascii=False, allow_nan=False).encode("utf-8") + b"\n"
        assert proc.stdin is not None
        try:
            proc.stdin.write(line)
            proc.stdin.flush()
        except OSError as exc:
            raise _DaemonDisconnected(f"Could not send {method} to cad-cli daemon: {exc}") from exc
        return request_id

    def _readline_with_timeout(
        self,
        stdout: Any,
        method: str,
        deadline: float | None,
    ) -> bytes:
        if deadline is None:
            return stdout.readline()
        remaining = deadline - time.monotonic()
        if remaining <= 0.0:
            raise DaemonTimeoutError(f"cad-cli daemon timed out before reading {method} reply")
        done = Event()
        result_box: list[bytes] = []
        err_box: list[BaseException] = []

        def _read() -> None:
            try:
                result_box.append(stdout.readline())
            except BaseException as exc:  # pragma: no cover - surfaced on caller thread
                err_box.append(exc)
            finally:
                done.set()

        reader = Thread(target=_read, name=f"aicad-daemon-read-{method}", daemon=True)
        reader.start()
        if not done.wait(timeout=remaining):
            raise DaemonTimeoutError(f"cad-cli daemon timed out waiting for {method} reply")
        if err_box:
            raise err_box[0]
        return result_box[0]

    def _exchange(
        self,
        proc: subprocess.Popen[bytes],
        method: str,
        params: dict[str, Any] | None,
        *,
        deadline: float | None = None,
    ) -> dict[str, Any]:
        request_id = self._send_request(proc, method, params)
        assert proc.stdout is not None
        try:
            line = self._readline_with_timeout(proc.stdout, method, deadline)
        except DaemonTimeoutError:
            raise
        except (OSError, ValueError) as exc:
            raise _DaemonDisconnected(
                f"Could not read {method} reply from cad-cli daemon: {exc}"
            ) from exc
        if not line.endswith(b"\n"):
            raise _DaemonDisconnected(f"cad-cli daemon closed stdout before completing {method}")
        try:
            response = json.loads(line.decode("utf-8"))
        except (UnicodeError, json.JSONDecodeError) as exc:
            self._stop_process(proc)
            _emit_sdk_event(
                "error",
                method,
                f"Invalid JSON from cad-cli daemon for {method}: {exc}",
                component="cad-sdk.daemon",
                code="R011_IPC_FAILED",
                error_type="DaemonProtocolError",
                workspace_root=self.workspace_root,
            )
            raise DaemonProtocolError(f"Invalid JSON from cad-cli daemon for {method}") from exc
        if (
            not isinstance(response, dict)
            or response.get("jsonrpc") != "2.0"
            or type(response.get("id")) is not int
            or response["id"] != request_id
            or ("result" in response) == ("error" in response)
        ):
            self._stop_process(proc)
            raise DaemonProtocolError(f"Invalid JSON-RPC response from cad-cli daemon for {method}")

        if "error" in response:
            error = response["error"]
            if (
                not isinstance(error, dict)
                or not isinstance(error.get("message"), str)
                or type(error.get("code")) is not int
            ):
                self._stop_process(proc)
                raise DaemonProtocolError(f"Invalid JSON-RPC error from cad-cli daemon for {method}")
            code = error["code"]
            if code == _JSONRPC_METHOD_NOT_FOUND:
                raise DaemonMethodUnsupported(
                    error["message"],
                    method=method,
                    code=code,
                    data=error.get("data"),
                )
            raise CadDaemonError(error["message"], code=code, data=error.get("data"))

        result = response["result"]
        if not isinstance(result, dict):
            self._stop_process(proc)
            raise DaemonProtocolError(f"Expected an object from cad-cli daemon for {method}")
        return result


class PersistentDaemonPool:
    """Pool of warm clients keyed by binary and workspace, with an RPC capability cache."""

    def __init__(
        self,
        *,
        client_factory: Callable[..., CadDaemonClient] | None = None,
    ) -> None:
        self._lock = Lock()
        self._clients: dict[tuple[str, str], CadDaemonClient] = {}
        self._unsupported: dict[tuple[str, str], set[str]] = {}
        self._factory = client_factory or CadDaemonClient

    @staticmethod
    def normalize_key(cli_bin: str | Path, workspace_root: str | Path) -> tuple[str, str]:
        raw_bin = str(cli_bin)
        bin_path = Path(raw_bin)
        norm_bin = str(bin_path.resolve()) if bin_path.exists() else raw_bin
        norm_ws = str(Path(workspace_root).resolve())
        return (norm_bin, norm_ws)

    def get_or_create(
        self,
        cli_bin: str | Path,
        workspace_root: str | Path,
    ) -> CadDaemonClient:
        key = self.normalize_key(cli_bin, workspace_root)
        with self._lock:
            client = self._clients.get(key)
            if client is None:
                client = self._factory(
                    workspace_root=Path(key[1]),
                    cad_cli_bin=Path(key[0]),
                )
                self._clients[key] = client
                self._unsupported.setdefault(key, set())
            return client

    def is_method_unsupported(
        self,
        cli_bin: str | Path,
        workspace_root: str | Path,
        method: str,
    ) -> bool:
        key = self.normalize_key(cli_bin, workspace_root)
        with self._lock:
            return method in self._unsupported.get(key, ())

    def mark_method_unsupported(
        self,
        cli_bin: str | Path,
        workspace_root: str | Path,
        method: str,
    ) -> None:
        key = self.normalize_key(cli_bin, workspace_root)
        with self._lock:
            self._unsupported.setdefault(key, set()).add(method)

    def size(self) -> int:
        with self._lock:
            return len(self._clients)

    def close_all(self) -> None:
        with self._lock:
            clients = list(self._clients.values())
            self._clients.clear()
            self._unsupported.clear()
        for client in clients:
            with suppress(Exception):
                client.close()
