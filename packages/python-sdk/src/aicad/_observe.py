"""Zero-dependency runtime observability and redaction parity for ``aicad`` SDK."""

from __future__ import annotations

import json
import math
import os
import secrets
import sys
import tempfile
import threading
from collections.abc import Mapping
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

if sys.platform == "win32":
    import ctypes
    from ctypes import wintypes

    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    _kernel32.OpenProcess.restype = wintypes.HANDLE
    _kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    _kernel32.WaitForSingleObject.restype = wintypes.DWORD
    _kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    _kernel32.CloseHandle.restype = wintypes.BOOL

from aicad._schema_constants import (
    OBSERVE_LIMITS,
    REDACTION_TOKENS,
    RUNTIME_CODE_SET,
    TELEMETRY_ENV_VARS,
)

MAX_MESSAGE_CHARS: int = int(OBSERVE_LIMITS["MAX_LOG_MESSAGE_CHARS"])
MAX_DIAGNOSTIC_CODE_CHARS: int = int(OBSERVE_LIMITS["MAX_DIAGNOSTIC_CODE_CHARS"])
DEFAULT_MAX_LOG_BYTES: int = int(OBSERVE_LIMITS["DEFAULT_LOG_MAX_BYTES"])
DEFAULT_KEEP_FILES: int = int(OBSERVE_LIMITS["DEFAULT_LOG_KEEP_FILES"])
DEFAULT_LOG_DIR_QUOTA_BYTES: int = int(OBSERVE_LIMITS["DEFAULT_LOG_DIR_QUOTA_BYTES"])

REDACT_GENERIC: str = str(REDACTION_TOKENS["GENERIC"])
REDACT_BEARER: str = str(REDACTION_TOKENS["BEARER"])
REDACT_URL: str = str(REDACTION_TOKENS["URL"])
REDACT_PATH: str = str(REDACTION_TOKENS["PATH"])

ENV_LOG: str = str(TELEMETRY_ENV_VARS["AICAD_LOG"])
ENV_LOG_DIR: str = str(TELEMETRY_ENV_VARS["AICAD_LOG_DIR"])
ENV_TRACE_ID: str = str(TELEMETRY_ENV_VARS["AICAD_TRACE_ID"])
ENV_PARENT_SPAN_ID: str = str(TELEMETRY_ENV_VARS["AICAD_PARENT_SPAN_ID"])

LEVELS = ("error", "warn", "info", "debug", "trace")
_LEVEL_RANK = {name: idx for idx, name in enumerate(LEVELS)}
OPTIONAL_FIELDS = frozenset(
    {
        "parent_span_id",
        "duration_ms",
        "code",
        "diagnostic_code",
        "error_type",
        "node_id",
        "session_id",
        "native_status",
        "exit_code",
        "path",
    }
)

_SECRET_SUBSTRINGS = (
    "api_key",
    "apikey",
    "api-key",
    "token",
    "secret",
    "password",
    "passwd",
    "authorization",
    "credential",
)
_POSIX_SENSITIVE_ROOTS = (
    "/Users/",
    "/home/",
    "/etc/",
    "/var/",
    "/tmp/",
    "/opt/",
    "/private/",
)

_lock = threading.Lock()
_process_trace_id: str | None = None


def _is_ascii_alpha(ch: str) -> bool:
    return ("A" <= ch <= "Z") or ("a" <= ch <= "z")


def _is_ascii_digit(ch: str) -> bool:
    return "0" <= ch <= "9"


def _is_ascii_alnum(ch: str) -> bool:
    return _is_ascii_alpha(ch) or _is_ascii_digit(ch)


def _is_ascii_whitespace(ch: str) -> bool:
    return ch in (" ", "\t", "\n", "\r", "\x0c")


def _is_rust_whitespace(ch: str) -> bool:
    if ch in (" ", "\t", "\n", "\r", "\x0b", "\x0c"):
        return True
    if ord(ch) < 0x80:
        return False
    if ch == "\x85" or ch == "\u00a0":
        return True
    return ch.isspace()


def _is_word_char(ch: str) -> bool:
    return _is_ascii_alnum(ch) or ch == "_"


def _is_key_ident_char(ch: str) -> bool:
    return _is_word_char(ch) or ch == "-"


def _is_token_char(ch: str) -> bool:
    return _is_ascii_alnum(ch) or ch in "-_./+="


def _is_jwt_char(ch: str) -> bool:
    return _is_ascii_alnum(ch) or ch in "_-"


def is_valid_id(value: str | None) -> bool:
    if not isinstance(value, str):
        return False
    if not (8 <= len(value) <= 64):
        return False
    return all(_is_ascii_alnum(ch) or ch in "-_" for ch in value)


def new_trace_id() -> str:
    return secrets.token_hex(16)


def new_span_id() -> str:
    return secrets.token_hex(8)


def resolve_trace_id(candidate: str | None = None) -> str:
    if isinstance(candidate, str):
        trimmed = candidate.strip()
        if is_valid_id(trimmed):
            return trimmed
    return new_trace_id()


def current_trace_id() -> str:
    global _process_trace_id
    env_val = os.environ.get(ENV_TRACE_ID, "").strip()
    if is_valid_id(env_val):
        return env_val
    if _process_trace_id is None:
        _process_trace_id = new_trace_id()
    return _process_trace_id


def subprocess_env(
    base: Mapping[str, str] | None = None,
    *,
    trace_id: str | None = None,
    parent_span_id: str | None = None,
) -> dict[str, str]:
    env = dict(os.environ if base is None else base)
    env[ENV_TRACE_ID] = resolve_trace_id(trace_id) if trace_id is not None else current_trace_id()
    if is_valid_id(parent_span_id):
        env[ENV_PARENT_SPAN_ID] = str(parent_span_id).strip()
    return env


def truncate_message(message: str, max_chars: int = MAX_MESSAGE_CHARS) -> str:
    if len(message) <= max_chars:
        return message
    if max_chars <= 0:
        return "…"
    return message[: max_chars - 1] + "…"


def _strip_windows_verbatim_prefix(text: str) -> str:
    if text.startswith("\\\\?\\"):
        rest = text[4:]
        if len(rest) >= 4 and rest[:4].lower() == "unc\\":
            return "\\\\" + rest[4:]
        return rest
    return text


def _is_windows_drive_prefix(text: str) -> bool:
    return len(text) >= 2 and _is_ascii_alpha(text[0]) and text[1] == ":"


def _is_windows_drive_rooted(text: str) -> bool:
    return (
        len(text) >= 3
        and _is_ascii_alpha(text[0])
        and text[1] == ":"
        and text[2] in ("/", "\\")
    )


def _is_windows_rooted(text: str) -> bool:
    return _is_windows_drive_prefix(text) or text.startswith("\\\\")


def _has_windows_parent_traversal(text: str) -> bool:
    if "\\" not in text:
        return False
    for part in text.replace("\\", "/").split("/"):
        if part in (".", ".."):
            return True
    return False


def _has_url_scheme_prefix(text: str) -> bool:
    pos = text.find("://")
    if pos <= 0:
        return False
    if not _is_ascii_alpha(text[0]):
        return False
    return all(_is_ascii_alnum(ch) or ch in "+.-" for ch in text[1:pos])


def _split_nonempty_parts(text: str) -> list[str]:
    return [part for part in text.replace("\\", "/").split("/") if part]


def _strip_windows_workspace_prefix(path: str, root: str) -> str | None:
    if not _is_windows_rooted(path) or not _is_windows_rooted(root):
        return None
    path_parts = _split_nonempty_parts(path)
    root_parts = _split_nonempty_parts(root)
    if not root_parts or len(path_parts) <= len(root_parts):
        return None
    if [p.lower() for p in path_parts[: len(root_parts)]] != [r.lower() for r in root_parts]:
        return None
    rel = path_parts[len(root_parts) :]
    if any(part in (".", "..") for part in rel):
        return None
    return "/".join(rel)


def _strip_posix_workspace_prefix(path: str, root: str) -> str | None:
    if not path.startswith("/") or not root.startswith("/"):
        return None
    path_parts = [part for part in path.split("/") if part]
    root_parts = [part for part in root.split("/") if part]
    if len(path_parts) <= len(root_parts):
        return None
    if path_parts[: len(root_parts)] != root_parts:
        return None
    rel = path_parts[len(root_parts) :]
    if any(part in (".", "..") for part in rel):
        return None
    return "/".join(rel)


def _external_basename(text: str) -> str:
    parts = _split_nonempty_parts(text)
    base = parts[-1] if parts else "unknown"
    return f"<external>/{base}"


def sanitize_path(
    path: str | os.PathLike[str] | None,
    workspace_root: str | os.PathLike[str] | None = None,
) -> str | None:
    if path is None:
        return None
    rendered = os.fspath(path)
    trimmed = _strip_windows_verbatim_prefix(rendered.strip())
    if _has_url_scheme_prefix(trimmed):
        return f"<external>/{REDACT_URL}"
    if workspace_root is not None:
        root_trimmed = _strip_windows_verbatim_prefix(os.fspath(workspace_root).strip())
        rel = _strip_posix_workspace_prefix(trimmed, root_trimmed)
        if rel is not None:
            return rel
        rel = _strip_windows_workspace_prefix(trimmed, root_trimmed)
        if rel is not None:
            return rel
    if _is_windows_rooted(trimmed) or _has_windows_parent_traversal(trimmed):
        return _external_basename(trimmed)
    if not trimmed.startswith("/"):
        parts = _split_nonempty_parts(trimmed)
        if parts and not any(part in (".", "..") for part in parts):
            return "/".join(parts)
    return _external_basename(trimmed)


def _starts_with_posix_sensitive_root(text: str, idx: int) -> bool:
    for prefix in _POSIX_SENSITIVE_ROOTS:
        if text.startswith(prefix, idx):
            return True
    return False


def _is_secret_key_ident(ident: str) -> bool:
    low = ident.lower()
    return any(sub in low for sub in _SECRET_SUBSTRINGS)


def _is_unescaped_at(text: str, content_start: int, k: int) -> bool:
    backslashes = 0
    p = k
    while p > content_start and text[p - 1] == "\\":
        backslashes += 1
        p -= 1
    return (backslashes % 2) == 0


def _preceding_kv_assignment(
    text: str, content_start: int, quote_idx: int
) -> tuple[int, int, int, bool] | None:
    p = quote_idx
    while p > content_start and text[p - 1] in (" ", "\t"):
        p -= 1
    if p <= content_start or text[p - 1] not in ("=", ":"):
        return None
    p -= 1
    while p > content_start and text[p - 1] in (" ", "\t"):
        p -= 1
    key_quote: str | None = None
    if p > content_start and text[p - 1] in ('"', "'"):
        p -= 1
        key_quote = text[p]
    ident_end = p
    while p > content_start and _is_key_ident_char(text[p - 1]):
        p -= 1
    ident_start = p
    if ident_start == ident_end or not any(_is_ascii_alpha(c) for c in text[ident_start:ident_end]):
        return None
    if key_quote is not None:
        if p <= content_start or text[p - 1] != key_quote:
            return None
        p -= 1
    opener_start = p
    if p == content_start:
        strong_sep = False
    elif text[p - 1] in (",", ";", "{", "[", "}", "]", "("):
        strong_sep = True
    elif text[p - 1] in (" ", "\t"):
        s = p
        while s > content_start and text[s - 1] in (" ", "\t"):
            s -= 1
        strong_sep = s > content_start and text[s - 1] in (",", ";", "{", "[", "}", "]", "(")
    else:
        strong_sep = False
    return (ident_start, ident_end, opener_start, strong_sep)


def _preceding_bearer_opener(text: str, content_start: int, quote_idx: int) -> tuple[int, bool] | None:
    p = quote_idx
    if p <= content_start or text[p - 1] not in (" ", "\t"):
        return None
    while p > content_start and text[p - 1] in (" ", "\t"):
        p -= 1
    if p < content_start + 6 or text[p - 6 : p].lower() != "bearer":
        return None
    opener_start = p - 6
    if opener_start > content_start and _is_word_char(text[opener_start - 1]):
        return None
    if opener_start == content_start:
        strong_sep = False
    elif text[opener_start - 1] in (",", ";", "{", "[", "}", "]", "("):
        strong_sep = True
    elif text[opener_start - 1] in (" ", "\t"):
        s = opener_start
        while s > content_start and text[s - 1] in (" ", "\t"):
            s -= 1
        strong_sep = s > content_start and text[s - 1] in (",", ";", "{", "[", "}", "]", "(")
    else:
        strong_sep = False
    return (opener_start, strong_sep)


def _is_valid_closing_boundary(text: str, close_idx: int) -> bool:
    if close_idx + 1 >= len(text):
        return True
    nxt = text[close_idx + 1]
    return _is_ascii_whitespace(nxt) or nxt in (",", ";", "}", "]", ")", ".")


def _starts_kv_assignment_after(text: str, sep_idx: int, policy: str) -> bool:
    n = len(text)
    p = sep_idx + 1
    while p < n and text[p] in (" ", "\t", "(", "{", "[", ")", "}", "]"):
        p += 1
    if p + 6 < n and text[p : p + 6].lower() == "bearer" and text[p + 6] in (" ", "\t"):
        v = p + 6
        while v < n and text[v] in (" ", "\t"):
            v += 1
        if v < n and (text[v] in ('"', "'") or (text[v] != "=" and _is_token_char(text[v]))):
            return True
    key_quote: str | None = None
    if p < n and text[p] in ('"', "'"):
        key_quote = text[p]
        p += 1
    ident_start = p
    while p < n and _is_key_ident_char(text[p]):
        p += 1
    ident_end = p
    if ident_start == ident_end or not any(_is_ascii_alpha(c) for c in text[ident_start:ident_end]):
        return False
    if key_quote is not None:
        if p >= n or text[p] != key_quote:
            return False
        p += 1
    while p < n and text[p] in (" ", "\t"):
        p += 1
    if p >= n or text[p] not in ("=", ":"):
        return False
    p += 1
    while p < n and text[p] in (" ", "\t"):
        p += 1
    if p >= n:
        return False
    if policy == "PathStrongSep":
        return not _is_ascii_whitespace(text[p])
    return text[p] in ('"', "'") or (
        not _is_ascii_whitespace(text[p]) and _is_secret_key_ident(text[ident_start:ident_end])
    )


def _find_unclosed_fallback_end(
    text: str, content_start: int, crossed_secret_opener: bool
) -> int:
    n = len(text)
    if crossed_secret_opener:
        for idx in range(content_start, n):
            if text[idx] in ("\r", "\n"):
                return idx
        return n
    p = content_start
    while p < n:
        ch = text[p]
        if ch in ("\r", "\n"):
            return p
        if ch in (",", ";"):
            nxt = text[p + 1] if p + 1 < n else None
            if (nxt is None or nxt in (" ", "\t", "\r", "\n", "}", "]")) or _starts_kv_assignment_after(
                text, p, "PathStrongSep"
            ):
                return p
        elif ch in ("}", "]"):
            nxt = text[p + 1] if p + 1 < n else None
            if (
                nxt is None or nxt in (" ", "\t", "\r", "\n", ",", ";", "}", "]")
            ) or _starts_kv_assignment_after(text, p, "PathStrongSep"):
                return p
        p += 1
    return n


def _rfind_any(text: str, start: int, end: int, chars: str) -> int | None:
    for idx in range(end - 1, start - 1, -1):
        if text[idx] in chars:
            return idx - start
    return None


def _scan_quoted_span(text: str, open_idx: int, quote: str, policy: str) -> tuple[str, int]:
    n = len(text)
    content_start = open_idx + 1
    crossed_secret_opener = False
    k = content_start
    while k < n and text[k] not in ("\r", "\n"):
        if text[k] in ('"', "'") and _is_unescaped_at(text, content_start, k):
            kv = _preceding_kv_assignment(text, content_start, k)
            if kv is not None:
                ident_start, ident_end, opener_start, strong_sep = kv
                is_secret = _is_secret_key_ident(text[ident_start:ident_end])
                applies = (strong_sep or is_secret) if policy == "Path" else is_secret
                if applies:
                    if strong_sep:
                        d = _rfind_any(text, content_start, opener_start, "\r\n,;{[()}]")
                        if d is not None:
                            return ("unclosed", content_start + d)
                    if is_secret:
                        crossed_secret_opener = True
                    k += 1
                    continue
                if strong_sep or (
                    opener_start > content_start
                    and k + 1 < n
                    and _is_ascii_whitespace(text[k + 1])
                ):
                    k += 1
                    continue
            else:
                bearer = _preceding_bearer_opener(text, content_start, k)
                if bearer is not None:
                    opener_start, strong_sep = bearer
                    if strong_sep:
                        d = _rfind_any(text, content_start, opener_start, "\r\n,;{[()}]")
                        if d is not None:
                            return ("unclosed", content_start + d)
                    crossed_secret_opener = True
                    k += 1
                    continue
            if text[k] == quote and _is_valid_closing_boundary(text, k):
                return ("closed", k)
        k += 1
    return ("unclosed", _find_unclosed_fallback_end(text, content_start, crossed_secret_opener))


def redact_urls(message: str) -> str:
    n = len(message)
    out: list[str] = []
    i = 0
    while i < n:
        ch = message[i]
        if (i == 0 or not _is_word_char(message[i - 1])) and _is_ascii_alpha(ch):
            s = i + 1
            while s < n and (_is_ascii_alnum(message[s]) or message[s] in "+.-"):
                s += 1
            if s + 3 <= n and message[s : s + 3] == "://":
                body_start = s + 3
                end = body_start
                while end < n:
                    c = message[end]
                    if _is_rust_whitespace(c) or c in "<>\"'":
                        break
                    if (
                        c in (",", ";", "(", "{", "[", ")", "}", "]")
                        or (c == ":" and end > body_start)
                    ) and _starts_kv_assignment_after(message, end, "UrlQuotedAssignment"):
                        break
                    end += 1
                if end > body_start:
                    out.append(REDACT_URL)
                    i = end
                    continue
        out.append(ch)
        i += 1
    return "".join(out)


def redact_inline_paths(message: str) -> str:
    n = len(message)
    out: list[str] = []
    i = 0
    while i < n:
        ch = message[i]
        if ch in ('"', "'"):
            after = message[i + 1 :]
            if (
                after.startswith("\\\\")
                or _is_windows_drive_rooted(after)
                or _starts_with_posix_sensitive_root(message, i + 1)
            ):
                kind, idx = _scan_quoted_span(message, i, ch, "Path")
                if kind == "closed":
                    out.append(ch)
                    out.append(REDACT_PATH)
                    out.append(ch)
                    i = idx + 1
                    continue
                out.append(ch)
                out.append(REDACT_PATH)
                i = idx
                continue
        if (i == 0 or not _is_word_char(message[i - 1])) and (
            message.startswith("\\\\", i) or _is_windows_drive_rooted(message[i:])
        ):
            end = i
            while end < n:
                c = message[end]
                if c in ("\r", "\n", '"', "'", "<", ">", "|"):
                    break
                if c in (",", ";") and _starts_kv_assignment_after(message, end, "PathStrongSep"):
                    break
                if (
                    c in (" ", "\t", "(", "{", "[", ")", "}", "]") or (c == ":" and end > i + 2)
                ) and _starts_kv_assignment_after(message, end, "PathWhitespaceSep"):
                    break
                end += 1
            out.append(REDACT_PATH)
            i = end
            continue
        if (
            (i == 0 or (not _is_word_char(message[i - 1]) and message[i - 1] != "/"))
            and not message[:i].endswith("<external>")
            and _starts_with_posix_sensitive_root(message, i)
        ):
            end = i
            while end < n:
                c = message[end]
                if _is_rust_whitespace(c) or c in "\"'<>|":
                    break
                if c in (",", ";") and _starts_kv_assignment_after(message, end, "PathStrongSep"):
                    break
                if c in ("(", "{", "[", ")", "}", "]", ":") and _starts_kv_assignment_after(
                    message, end, "PathWhitespaceSep"
                ):
                    break
                end += 1
            out.append(REDACT_PATH)
            i = end
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _match_key_value_secret(message: str, lower: str, i: int) -> tuple[int, int] | None:
    n = len(message)
    if not _is_key_ident_char(message[i]) or (i > 0 and _is_word_char(message[i - 1])):
        return None
    k_end = i
    while k_end < n and _is_key_ident_char(message[k_end]):
        k_end += 1
    key_slice = lower[i:k_end]
    if not any(sub in key_slice for sub in _SECRET_SUBSTRINGS):
        return None
    j = k_end
    if j < n and message[j] in ('"', "'"):
        j += 1
    while j < n and message[j] in (" ", "\t"):
        j += 1
    if j >= n or message[j] not in ("=", ":"):
        return None
    j += 1
    while j < n and message[j] in (" ", "\t"):
        j += 1
    if j >= n:
        return None
    value_start = j
    if message[j] in ('"', "'"):
        kind, idx = _scan_quoted_span(message, j, message[j], "Secret")
        end = idx + 1 if kind == "closed" else idx
        return (value_start, end)
    scan = value_start
    for prefix in ("bearer", "basic"):
        if lower.startswith(prefix, value_start):
            after_prefix = value_start + len(prefix)
            if after_prefix < n and message[after_prefix] in (" ", "\t"):
                v = after_prefix
                while v < n and message[v] in (" ", "\t"):
                    v += 1
                scan = v
                break
    if scan < n and message[scan] in ('"', "'"):
        kind, idx = _scan_quoted_span(message, scan, message[scan], "Secret")
        end = idx + 1 if kind == "closed" else idx
        return (value_start, end)
    end = scan
    while end < n:
        c = message[end]
        if _is_rust_whitespace(c) or c in (",", ";", "}", "]"):
            break
        if c in ('"', "'"):
            kv = _preceding_kv_assignment(message, scan, end)
            if kv is not None:
                if _is_secret_key_ident(message[kv[0] : kv[1]]):
                    end = kv[2]
                    break
            elif _is_valid_closing_boundary(message, end):
                break
        end += 1
    return (value_start, end) if end > scan else None


def _match_standalone_token(message: str, i: int) -> int | None:
    n = len(message)
    if i > 0 and _is_word_char(message[i - 1]):
        return None
    if message.startswith("sk-", i):
        end = i + 3
        while end < n and _is_jwt_char(message[end]):
            end += 1
        if end - (i + 3) >= 9 and (end == n or not _is_word_char(message[end])):
            return end
    for prefix in ("ghp_", "gho_", "ghu_", "ghs_", "ghr_"):
        if message.startswith(prefix, i):
            end = i + len(prefix)
            while end < n and _is_word_char(message[end]):
                end += 1
            if end - (i + len(prefix)) >= 10 and (end == n or not _is_word_char(message[end])):
                return end
    if message.startswith("eyJ", i):
        p = i
        for seg in range(3):
            seg_start = p
            while p < n and _is_jwt_char(message[p]):
                p += 1
            if p == seg_start:
                return None
            if seg < 2:
                if p >= n or message[p] != ".":
                    return None
                p += 1
        if p == n or not _is_word_char(message[p]):
            return p
    return None


def redact_secrets(message: str) -> str:
    lower = message.lower()
    if len(lower) != len(message):
        lower = "".join(
            chr(ord(c) + 32) if "A" <= c <= "Z" else c for c in message
        )
    n = len(message)
    out: list[str] = []
    i = 0
    while i < n:
        kv = _match_key_value_secret(message, lower, i)
        if kv is not None:
            value_start, end = kv
            out.append(message[i:value_start])
            out.append(REDACT_GENERIC)
            i = end
            continue
        if (i == 0 or not _is_word_char(message[i - 1])) and lower.startswith("bearer", i):
            after = i + 6
            if after < n and message[after] in (" ", "\t"):
                token_start = after
                while token_start < n and message[token_start] in (" ", "\t"):
                    token_start += 1
                if token_start < n and message[token_start] in ('"', "'"):
                    kind, idx = _scan_quoted_span(message, token_start, message[token_start], "Secret")
                    end = idx + 1 if kind == "closed" else idx
                    out.append(REDACT_BEARER)
                    i = end
                    continue
                end = token_start
                while end < n and _is_token_char(message[end]):
                    end += 1
                if end > token_start:
                    out.append(REDACT_BEARER)
                    i = end
                    continue
        tok_end = _match_standalone_token(message, i)
        if tok_end is not None:
            out.append(REDACT_GENERIC)
            i = tok_end
            continue
        out.append(message[i])
        i += 1
    return "".join(out)


def sanitize_message(message: str) -> str:
    urls = redact_urls(message)
    paths = redact_inline_paths(urls)
    secrets_redacted = redact_secrets(paths)
    flat = secrets_redacted.replace("\r", " ").replace("\n", " ").replace("\t", " ")
    return truncate_message(flat, MAX_MESSAGE_CHARS)


def _is_compact_utc_timestamp(ts: str) -> bool:
    return (
        len(ts) == 19
        and ts[8] == "T"
        and ts[18] == "Z"
        and all(_is_ascii_digit(c) for c in ts[:8])
        and all(_is_ascii_digit(c) for c in ts[9:18])
    )


def _classify_component_artifact(file_name: str, component: str) -> int | None:
    if not component:
        return None
    if file_name.startswith(component):
        rest = file_name[len(component) :]
        if rest == ".jsonl":
            return 0
        if rest.startswith(".jsonl."):
            idx_str = rest[len(".jsonl.") :]
            if idx_str and all(_is_ascii_digit(c) for c in idx_str):
                return int(idx_str)
            return None
        if rest.startswith("-"):
            after_dash = rest[1:]
            if after_dash.endswith(".jsonl"):
                pid_str = after_dash[: -len(".jsonl")]
                if pid_str and all(_is_ascii_digit(c) for c in pid_str):
                    return 0
                return None
            if ".jsonl." in after_dash:
                pid_str, idx_str = after_dash.split(".jsonl.", 1)
                if (
                    pid_str
                    and all(_is_ascii_digit(c) for c in pid_str)
                    and idx_str
                    and all(_is_ascii_digit(c) for c in idx_str)
                ):
                    return int(idx_str)
                return None
    if file_name.startswith("crash-"):
        after_crash = file_name[len("crash-") :]
        if after_crash.startswith(component + "-"):
            rest = after_crash[len(component) + 1 :]
            if rest.endswith(".json"):
                stem = rest[: -len(".json")]
                if "-" in stem:
                    ts, pid = stem.rsplit("-", 1)
                    if (
                        _is_compact_utc_timestamp(ts)
                        and pid
                        and all(_is_ascii_digit(c) for c in pid)
                    ):
                        return 0
    return None


def _active_shard_pid(file_name: str, component: str) -> int | None:
    prefix = f"{component}-"
    if not file_name.startswith(prefix) or not file_name.endswith(".jsonl"):
        return None
    pid_str = file_name[len(prefix) : -len(".jsonl")]
    if not pid_str or not all(_is_ascii_digit(c) for c in pid_str):
        return None
    return int(pid_str)


def _is_pid_alive(pid: int) -> bool:
    if pid <= 0 or pid > 0xFFFFFFFF:
        return False
    if pid == os.getpid():
        return True
    if sys.platform == "win32":
        synchronize = 0x00100000
        query_limited = 0x1000
        wait_timeout = 0x00000102
        error_access_denied = 5
        handle = _kernel32.OpenProcess(synchronize | query_limited, False, pid)
        if not handle:
            return ctypes.get_last_error() == error_access_denied
        try:
            return _kernel32.WaitForSingleObject(handle, 0) == wait_timeout
        finally:
            _kernel32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except (OverflowError, OSError):
        return False
    return True


def sweep_component_quota(
    log_dir: Path,
    component: str,
    max_total_bytes: int,
    *,
    protected: Path | None = None,
) -> int:
    if not component or not log_dir.is_dir():
        return 0
    protected_name = protected.name if protected is not None else None
    total = 0
    candidates: list[tuple[int, int, int, str, Path, int]] = []
    try:
        entries = list(log_dir.iterdir())
    except OSError:
        return 0
    for entry in entries:
        try:
            if not entry.is_file():
                continue
            rank = _classify_component_artifact(entry.name, component)
            if rank is None:
                continue
            st = entry.stat()
        except OSError:
            continue
        size = st.st_size
        total += size
        if protected_name is not None and entry.name == protected_name:
            continue
        if rank == 0:
            active_pid = _active_shard_pid(entry.name, component)
            if active_pid is not None and _is_pid_alive(active_pid):
                continue
        priority = 0 if rank > 0 else 1
        candidates.append((priority, st.st_mtime_ns, -rank, entry.name, entry, size))
    if total <= max_total_bytes:
        return 0
    candidates.sort(key=lambda item: (item[0], item[1], item[2], item[3]))
    removed = 0
    for _, _, _, _, cand_path, size in candidates:
        if total <= max_total_bytes:
            break
        try:
            cand_path.unlink()
            total -= size
            removed += size
        except OSError:
            continue
    return removed


def _rotate_file(path: Path, max_bytes: int, keep: int) -> None:
    try:
        if not path.exists() or path.stat().st_size < max_bytes:
            return
    except OSError:
        return
    try:
        if keep <= 0:
            path.unlink(missing_ok=True)
            return
        oldest = path.with_name(f"{path.name}.{keep}")
        oldest.unlink(missing_ok=True)
        for idx in range(keep - 1, 0, -1):
            src = path.with_name(f"{path.name}.{idx}")
            if src.exists():
                try:
                    src.replace(path.with_name(f"{path.name}.{idx + 1}"))
                except OSError:
                    pass
        if path.exists():
            try:
                path.replace(path.with_name(f"{path.name}.1"))
            except OSError:
                path.write_bytes(b"")
    except OSError:
        return


def _configured_level() -> str:
    raw = os.environ.get(ENV_LOG, "info").strip().lower()
    return raw if raw in _LEVEL_RANK else "info"


def build_sanitized_event(
    *,
    level: str,
    component: str,
    operation: str,
    message: str,
    trace_id: str | None = None,
    span_id: str | None = None,
    workspace_root: str | os.PathLike[str] | None = None,
    extra: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    norm_level = level if level in _LEVEL_RANK else "info"
    now = datetime.now(timezone.utc)
    safe_comp = sanitize_message(str(component)) or "unknown"
    safe_op = sanitize_message(str(operation)) or "unknown"
    event: dict[str, Any] = {
        "ts": now.strftime("%Y-%m-%dT%H:%M:%S.") + f"{now.microsecond // 1000:03d}Z",
        "level": norm_level,
        "trace_id": resolve_trace_id(trace_id) if trace_id is not None else current_trace_id(),
        "span_id": span_id if is_valid_id(span_id) else new_span_id(),
        "component": safe_comp,
        "operation": safe_op,
        "message": sanitize_message(str(message)),
    }
    if not extra:
        return event

    error_type: str | None = None
    raw_error_type = extra.get("error_type")
    if raw_error_type is not None:
        cleaned_err = sanitize_message(str(raw_error_type))
        if cleaned_err:
            error_type = cleaned_err

    raw_code = extra.get("code")
    if raw_code is not None:
        cleaned_code = sanitize_message(str(raw_code))
        if cleaned_code in RUNTIME_CODE_SET:
            event["code"] = cleaned_code
        elif cleaned_code:
            if error_type and error_type != cleaned_code:
                error_type = sanitize_message(f"{error_type}:{cleaned_code}")
            else:
                error_type = cleaned_code

    if error_type:
        event["error_type"] = error_type

    for key, value in extra.items():
        if key not in OPTIONAL_FIELDS or value is None or key in ("code", "error_type"):
            continue
        if key == "parent_span_id":
            if isinstance(value, str) and is_valid_id(value.strip()):
                event["parent_span_id"] = value.strip()
        elif key == "duration_ms":
            if isinstance(value, bool):
                continue
            if isinstance(value, int) and value >= 0:
                event["duration_ms"] = value
            elif isinstance(value, float) and math.isfinite(value) and value >= 0.0:
                event["duration_ms"] = round(value, 3)
        elif key == "exit_code":
            if isinstance(value, int) and not isinstance(value, bool):
                event["exit_code"] = value
        elif key == "diagnostic_code":
            cleaned = truncate_message(sanitize_message(str(value)), MAX_DIAGNOSTIC_CODE_CHARS)
            if cleaned:
                event["diagnostic_code"] = cleaned
        elif key in ("node_id", "session_id", "native_status"):
            event[key] = sanitize_message(str(value))
        elif key == "path":
            sanitized = sanitize_path(value, workspace_root)
            if sanitized is not None:
                event["path"] = sanitized
    return event


def emit_sdk_event(
    level: str,
    operation: str,
    message: str,
    *,
    component: str = "cad-sdk",
    trace_id: str | None = None,
    workspace_root: str | os.PathLike[str] | None = None,
    **extra: Any,
) -> dict[str, Any] | None:
    """Write a sanitized JSONL diagnostic event to ``<AICAD_LOG_DIR>/cad-sdk-<pid>.jsonl``.

    No-ops when ``AICAD_LOG_DIR`` is unset/empty or ``AICAD_LOG`` filters out ``level``.
    """
    raw_dir = os.environ.get(ENV_LOG_DIR, "").strip()
    if not raw_dir:
        return None
    norm_level = level if level in _LEVEL_RANK else "info"
    threshold = _configured_level()
    if _LEVEL_RANK.get(norm_level, 2) > _LEVEL_RANK.get(threshold, 2):
        return None
    event = build_sanitized_event(
        level=norm_level,
        component=component,
        operation=operation,
        message=message,
        trace_id=trace_id,
        workspace_root=workspace_root,
        extra=extra,
    )
    line = json.dumps(event, ensure_ascii=False, separators=(",", ":")) + "\n"
    target = Path(raw_dir) / f"cad-sdk-{os.getpid()}.jsonl"
    try:
        with _lock:
            target.parent.mkdir(parents=True, exist_ok=True)
            _rotate_file(target, DEFAULT_MAX_LOG_BYTES, DEFAULT_KEEP_FILES)
            with target.open("a", encoding="utf-8") as fh:
                fh.write(line)
            sweep_component_quota(
                target.parent,
                "cad-sdk",
                DEFAULT_LOG_DIR_QUOTA_BYTES,
                protected=target,
            )
    except OSError:
        return None
    return event


def resolve_log_dir(env: Mapping[str, str], platform: str, temp_dir: Path) -> Path:
    override = env.get(ENV_LOG_DIR, "").strip()
    if override:
        return Path(override)
    if platform == "win32":
        base = env.get("LOCALAPPDATA", "").strip() or env.get("APPDATA", "").strip()
        root = Path(base) if base else temp_dir
    elif platform == "darwin":
        home = env.get("HOME", "").strip()
        root = Path(home) / "Library" / "Application Support" if home else temp_dir
    else:
        xdg = env.get("XDG_DATA_HOME", "").strip()
        home = env.get("HOME", "").strip()
        if xdg:
            root = Path(xdg)
        elif home:
            root = Path(home) / ".local" / "share"
        else:
            root = temp_dir
    return root / "aicad" / "logs"


def default_log_dir() -> Path:
    return resolve_log_dir(os.environ, sys.platform, Path(tempfile.gettempdir()))
