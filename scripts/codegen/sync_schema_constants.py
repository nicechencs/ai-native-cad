#!/usr/bin/env python3
"""Synchronize and verify cross-language constants generated from ``schemas/contracts-ssot.json``.

Targets:
- ``apps/studio-ui/src/types/schemaConstants.ts``
- ``packages/python-sdk/src/aicad/_schema_constants.py``
- ``crates/cad-observe/src/schema_constants.rs``
- Enum definitions in ``schemas/graph-ir.schema.json`` and ``schemas/graph-patch.schema.json``
"""

from __future__ import annotations

import argparse
import difflib
import json
import re
import sys
from pathlib import Path
from typing import Any

SSOT_REL_PATH = Path("schemas") / "contracts-ssot.json"
TS_TARGET_REL_PATH = Path("apps") / "studio-ui" / "src" / "types" / "schemaConstants.ts"
PY_TARGET_REL_PATH = Path("packages") / "python-sdk" / "src" / "aicad" / "_schema_constants.py"
RUST_TARGET_REL_PATH = Path("crates") / "cad-observe" / "src" / "schema_constants.rs"

GRAPH_SCHEMA_REL_PATH = Path("schemas") / "graph-ir.schema.json"
PATCH_SCHEMA_REL_PATH = Path("schemas") / "graph-patch.schema.json"

_GRAPH_ENUMS = {
    "ir_types": ("ir_type", "enum"),
    "unit_node_kinds": ("unit_node_kind", "properties", "kind", "enum"),
    "length_units": ("length_unit", "enum"),
}
_PATCH_ENUMS = {**_GRAPH_ENUMS, "semantic_command_names": ("semantic_command_name", "enum")}

_REQUIRED_VERSIONS = (
    "IR_SCHEMA_VERSION",
    "CONTAINER_FORMAT_VERSION",
    "VERIFICATION_REPORT_SCHEMA_VERSION",
    "TELEMETRY_ENVELOPE_SCHEMA_VERSION",
)
_REQUIRED_RUN_MODES = ("online", "intranet-relay", "airgapped")
_REQUIRED_ENV_VARS = (
    "AICAD_TELEMETRY",
    "DO_NOT_TRACK",
    "AICAD_OFFLINE",
    "AICAD_TELEMETRY_ENDPOINT",
    "AICAD_LOG",
    "AICAD_LOG_DIR",
    "AICAD_TRACE_ID",
    "AICAD_PARENT_SPAN_ID",
)
_REQUIRED_OBSERVE_LIMITS = (
    "MAX_LOG_MESSAGE_CHARS",
    "MAX_DIAGNOSTIC_CODE_CHARS",
    "DEFAULT_LOG_MAX_BYTES",
    "DEFAULT_LOG_KEEP_FILES",
    "DEFAULT_LOG_DIR_QUOTA_BYTES",
    "DEFAULT_LOG_CHANNEL_CAPACITY",
    "SPOOL_MAX_BYTES_DEFAULT",
    "SPOOL_TTL_SECONDS_DEFAULT",
    "CIRCUIT_BREAKER_FAILURE_THRESHOLD",
    "CIRCUIT_BREAKER_COOLDOWN_SECONDS",
)
_REQUIRED_REDACTION_TOKENS = ("GENERIC", "BEARER", "URL", "PATH")
_VALID_LAYERS = frozenset({"L0", "L1", "L2", "L3", "L4"})
_VALID_EXIT_STATUSES = frozenset({"ok", "error"})
_VALID_FAILURE_CLASSES = frozenset(
    {"env_blocked", "product_defect", "cancelled", "input_rejected", "degraded"}
)
_KEY_RE = re.compile(r"^[A-Z][A-Z0-9_]*$")
_RUN_MODE_RE = re.compile(r"^[a-z0-9-]+$")
_DIAG_CODE_RE = re.compile(r"^E(?:[0-9]{3})?_[A-Z0-9_]+$")
_RUNTIME_CODE_RE = re.compile(r"^R[0-9]{3}_[A-Z0-9_]+$")


def _is_non_bool_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _is_non_empty_str(value: Any) -> bool:
    return isinstance(value, str) and bool(value.strip())


def load_contracts_ssot(repo_root: Path) -> tuple[dict[str, Any] | None, list[str]]:
    """Load and validate ``schemas/contracts-ssot.json``."""
    ssot_path = repo_root / SSOT_REL_PATH
    if not ssot_path.is_file():
        return None, [f"missing {SSOT_REL_PATH.as_posix()}"]

    try:
        data = json.loads(ssot_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        return None, [f"{SSOT_REL_PATH.as_posix()} is invalid JSON: {exc}"]

    errors = validate_contracts_ssot(data)
    if errors:
        return None, errors
    return data, []


def validate_contracts_ssot(data: object) -> list[str]:
    """Validate structure and uniqueness of ``schemas/contracts-ssot.json``."""
    prefix = SSOT_REL_PATH.as_posix()
    if not isinstance(data, dict):
        return [f"{prefix}: top-level value must be a JSON object"]

    errors: list[str] = []

    versions = data.get("versions")
    if not isinstance(versions, dict):
        errors.append(f"{prefix}: `versions` must be an object")
    else:
        for key in _REQUIRED_VERSIONS:
            val = versions.get(key)
            if not _is_non_bool_int(val) or val < 1:
                errors.append(f"{prefix}: `versions.{key}` must be an integer >= 1")
        for key, val in versions.items():
            if not isinstance(key, str) or not _KEY_RE.match(key):
                errors.append(f"{prefix}: invalid version key `{key}`")
            elif not _is_non_bool_int(val) or val < 1:
                errors.append(f"{prefix}: `versions.{key}` must be an integer >= 1")

    for section in _PATCH_ENUMS:
        entries = data.get(section)
        if not isinstance(entries, list) or not entries or not all(map(_is_non_empty_str, entries)):
            errors.append(f"{prefix}: `{section}` must be a non-empty list of non-empty strings")
        elif len(entries) != len(set(entries)):
            errors.append(f"{prefix}: `{section}` must contain unique strings")

    errors.extend(_validate_cli_exit_codes(data.get("cli_exit_codes"), prefix))
    errors.extend(
        _validate_code_entries(
            data.get("diagnostic_codes"),
            prefix=prefix,
            section="diagnostic_codes",
            code_re=_DIAG_CODE_RE,
            require_layer=True,
        )
    )
    errors.extend(
        _validate_code_entries(
            data.get("runtime_codes"),
            prefix=prefix,
            section="runtime_codes",
            code_re=_RUNTIME_CODE_RE,
            require_layer=False,
        )
    )
    errors.extend(_validate_telemetry_run_modes(data.get("telemetry_run_modes"), prefix))
    errors.extend(_validate_telemetry_env_vars(data.get("telemetry_env_vars"), prefix))
    errors.extend(_validate_observe_limits(data.get("observe_limits"), prefix))
    errors.extend(_validate_redaction_tokens(data.get("redaction_tokens"), prefix))
    return errors


def _validate_telemetry_run_modes(entry: object, prefix: str) -> list[str]:
    if not isinstance(entry, dict):
        return [f"{prefix}: `telemetry_run_modes` must be an object"]
    errors: list[str] = []
    modes = entry.get("modes")
    default = entry.get("default")
    if (
        not isinstance(modes, list)
        or not modes
        or not all(isinstance(m, str) and bool(_RUN_MODE_RE.match(m)) for m in modes)
    ):
        errors.append(f"{prefix}: `telemetry_run_modes.modes` must be a non-empty list of mode identifiers")
        return errors
    if len(modes) != len(set(modes)):
        errors.append(f"{prefix}: `telemetry_run_modes.modes` must contain unique values")
    for required in _REQUIRED_RUN_MODES:
        if required not in modes:
            errors.append(f"{prefix}: `telemetry_run_modes.modes` missing `{required}`")
    if not isinstance(default, str) or default not in modes:
        errors.append(f"{prefix}: `telemetry_run_modes.default` must be one of `telemetry_run_modes.modes`")
    return errors


def _validate_telemetry_env_vars(entry: object, prefix: str) -> list[str]:
    if not isinstance(entry, dict) or not entry:
        return [f"{prefix}: `telemetry_env_vars` must be a non-empty object"]
    errors: list[str] = []
    seen_vals: set[str] = set()
    for key, val in entry.items():
        if not isinstance(key, str) or not _KEY_RE.match(key):
            errors.append(f"{prefix}: `telemetry_env_vars` invalid key `{key}`")
        if not isinstance(val, str) or not _KEY_RE.match(val):
            errors.append(f"{prefix}: `telemetry_env_vars.{key}` must match ^[A-Z][A-Z0-9_]*$")
        elif val in seen_vals:
            errors.append(f"{prefix}: duplicate `telemetry_env_vars` value `{val}`")
        else:
            seen_vals.add(val)
    for required in _REQUIRED_ENV_VARS:
        if required not in entry:
            errors.append(f"{prefix}: `telemetry_env_vars` missing `{required}`")
    return errors


def _validate_observe_limits(entry: object, prefix: str) -> list[str]:
    if not isinstance(entry, dict) or not entry:
        return [f"{prefix}: `observe_limits` must be a non-empty object"]
    errors: list[str] = []
    for key, val in entry.items():
        if not isinstance(key, str) or not _KEY_RE.match(key):
            errors.append(f"{prefix}: `observe_limits` invalid key `{key}`")
        if not _is_non_bool_int(val) or val < 1:
            errors.append(f"{prefix}: `observe_limits.{key}` must be a positive integer")
    for required in _REQUIRED_OBSERVE_LIMITS:
        if required not in entry:
            errors.append(f"{prefix}: `observe_limits` missing `{required}`")
    spool_bytes = entry.get("SPOOL_MAX_BYTES_DEFAULT")
    if _is_non_bool_int(spool_bytes) and not (2 * 1024 * 1024 <= spool_bytes <= 5 * 1024 * 1024):
        errors.append(f"{prefix}: `observe_limits.SPOOL_MAX_BYTES_DEFAULT` must be within 2..5 MiB")
    spool_ttl = entry.get("SPOOL_TTL_SECONDS_DEFAULT")
    if _is_non_bool_int(spool_ttl) and not (86400 <= spool_ttl <= 259200):
        errors.append(f"{prefix}: `observe_limits.SPOOL_TTL_SECONDS_DEFAULT` must be within 24..72h")
    return errors


def _validate_redaction_tokens(entry: object, prefix: str) -> list[str]:
    if not isinstance(entry, dict) or not entry:
        return [f"{prefix}: `redaction_tokens` must be a non-empty object"]
    errors: list[str] = []
    for key, val in entry.items():
        if not isinstance(key, str) or not _KEY_RE.match(key):
            errors.append(f"{prefix}: `redaction_tokens` invalid key `{key}`")
        if not _is_non_empty_str(val):
            errors.append(f"{prefix}: `redaction_tokens.{key}` must be a non-empty string")
    for required in _REQUIRED_REDACTION_TOKENS:
        if required not in entry:
            errors.append(f"{prefix}: `redaction_tokens` missing `{required}`")
    return errors


def _validate_cli_exit_codes(entries: object, prefix: str) -> list[str]:
    if not isinstance(entries, list) or not entries:
        return [f"{prefix}: `cli_exit_codes` must be a non-empty list"]

    errors: list[str] = []
    seen_keys: set[str] = set()
    seen_codes: set[int] = set()

    for idx, entry in enumerate(entries):
        if not isinstance(entry, dict):
            errors.append(f"{prefix}: cli_exit_codes[{idx}] must be an object")
            continue
        key = entry.get("key")
        code = entry.get("code")
        status = entry.get("status")
        description = entry.get("description")

        if not isinstance(key, str) or not _KEY_RE.match(key):
            errors.append(f"{prefix}: cli_exit_codes[{idx}].key `{key}` is invalid")
        elif key in seen_keys:
            errors.append(f"{prefix}: duplicate cli_exit_codes key `{key}`")
        else:
            seen_keys.add(key)

        if not _is_non_bool_int(code) or code < 0 or code > 255:
            errors.append(f"{prefix}: cli_exit_codes[{idx}].code must be an integer in 0..255")
        elif code in seen_codes:
            errors.append(f"{prefix}: duplicate cli_exit_codes code `{code}`")
        else:
            seen_codes.add(code)

        if status not in _VALID_EXIT_STATUSES:
            errors.append(f"{prefix}: cli_exit_codes[{idx}].status must be 'ok' or 'error'")

        if not _is_non_empty_str(description):
            errors.append(f"{prefix}: cli_exit_codes[{idx}].description must be a non-empty string")

    return errors


def _validate_code_entries(
    entries: object,
    *,
    prefix: str,
    section: str,
    code_re: re.Pattern[str],
    require_layer: bool,
) -> list[str]:
    if not isinstance(entries, list) or not entries:
        return [f"{prefix}: `{section}` must be a non-empty list"]

    errors: list[str] = []
    seen_codes: set[str] = set()

    for idx, entry in enumerate(entries):
        if not isinstance(entry, dict):
            errors.append(f"{prefix}: {section}[{idx}] must be an object")
            continue

        code = entry.get("code")
        if not isinstance(code, str) or not code_re.match(code):
            errors.append(f"{prefix}: {section}[{idx}].code `{code}` is invalid")
        elif code in seen_codes:
            errors.append(f"{prefix}: duplicate {section} code `{code}`")
        else:
            seen_codes.add(code)

        if require_layer:
            if not _is_non_empty_str(entry.get("category")):
                errors.append(f"{prefix}: {section}[{idx}].category must be a non-empty string")
            if entry.get("layer") not in _VALID_LAYERS:
                errors.append(f"{prefix}: {section}[{idx}].layer must be one of {sorted(_VALID_LAYERS)}")

        if not _is_non_empty_str(entry.get("description")):
            errors.append(f"{prefix}: {section}[{idx}].description must be a non-empty string")

        if "failure_class" in entry:
            failure_class = entry["failure_class"]
            if not isinstance(failure_class, str) or failure_class not in _VALID_FAILURE_CLASSES:
                errors.append(
                    f"{prefix}: {section}[{idx}].failure_class must be one of "
                    f"{sorted(_VALID_FAILURE_CLASSES)}"
                )

    return errors


def render_typescript(data: dict[str, Any]) -> str:
    """Render ``apps/studio-ui/src/types/schemaConstants.ts`` from validated SSOT data."""
    versions: dict[str, int] = data["versions"]
    exit_codes: list[dict[str, Any]] = data["cli_exit_codes"]
    diag_codes: list[dict[str, Any]] = data["diagnostic_codes"]
    runtime_codes: list[dict[str, Any]] = data["runtime_codes"]

    lines: list[str] = [
        "// AUTO-GENERATED from schemas/contracts-ssot.json by scripts/codegen/sync_schema_constants.py --write.",
        "// Do not edit manually.",
        "",
    ]

    for key, val in versions.items():
        lines.append(f"export const {key} = {val} as const;")

    lines.extend(
        [
            "",
            "export const CLI_EXIT_CODES = {",
        ]
    )
    for item in exit_codes:
        lines.append(f"  {item['key']}: {item['code']},")
    lines.extend(
        [
            "} as const;",
            "",
            "export type CliExitCode = (typeof CLI_EXIT_CODES)[keyof typeof CLI_EXIT_CODES];",
            "",
            "export const DIAGNOSTIC_CODES = {",
        ]
    )
    for item in diag_codes:
        code = item["code"]
        lines.append(f'  {code}: "{code}",')
    lines.extend(
        [
            "} as const;",
            "",
            "export type DiagnosticCode = (typeof DIAGNOSTIC_CODES)[keyof typeof DIAGNOSTIC_CODES];",
            "",
            "export const ALL_DIAGNOSTIC_CODES: readonly DiagnosticCode[] = [",
        ]
    )
    for item in diag_codes:
        lines.append(f"  DIAGNOSTIC_CODES.{item['code']},")
    lines.extend(
        [
            "] as const;",
            "",
            "export const RUNTIME_CODES = {",
        ]
    )
    for item in runtime_codes:
        code = item["code"]
        lines.append(f'  {code}: "{code}",')
    lines.extend(
        [
            "} as const;",
            "",
            "export type RuntimeCode = (typeof RUNTIME_CODES)[keyof typeof RUNTIME_CODES];",
            "",
            "export const ALL_RUNTIME_CODES: readonly RuntimeCode[] = [",
        ]
    )
    for item in runtime_codes:
        lines.append(f"  RUNTIME_CODES.{item['code']},")
    lines.append("] as const;")
    for section in _GRAPH_ENUMS:
        lines.extend(["", f"export const {section.upper()} = ["])
        lines.extend(f"  {json.dumps(value)}," for value in data[section])
        lines.append("] as const;")

    run_modes: dict[str, Any] = data["telemetry_run_modes"]
    lines.extend(["", "export const TELEMETRY_RUN_MODES = ["])
    lines.extend(f"  {json.dumps(mode)}," for mode in run_modes["modes"])
    lines.extend(
        [
            "] as const;",
            "",
            "export type TelemetryRunMode = (typeof TELEMETRY_RUN_MODES)[number];",
            "",
            f"export const DEFAULT_TELEMETRY_RUN_MODE: TelemetryRunMode = {json.dumps(run_modes['default'])};",
            "",
            "export const TELEMETRY_ENV_VARS = {",
        ]
    )
    for key, val in data["telemetry_env_vars"].items():
        lines.append(f"  {key}: {json.dumps(val)},")
    lines.extend(
        [
            "} as const;",
            "",
            "export const OBSERVE_LIMITS = {",
        ]
    )
    for key, val in data["observe_limits"].items():
        lines.append(f"  {key}: {val},")
    lines.extend(
        [
            "} as const;",
            "",
            "export const REDACTION_TOKENS = {",
        ]
    )
    for key, val in data["redaction_tokens"].items():
        lines.append(f"  {key}: {json.dumps(val)},")
    lines.extend(["} as const;", ""])

    return "\n".join(lines)


def render_python(data: dict[str, Any]) -> str:
    """Render ``packages/python-sdk/src/aicad/_schema_constants.py`` from validated SSOT data."""
    versions: dict[str, int] = data["versions"]
    exit_codes: list[dict[str, Any]] = data["cli_exit_codes"]
    diag_codes: list[dict[str, Any]] = data["diagnostic_codes"]
    runtime_codes: list[dict[str, Any]] = data["runtime_codes"]

    lines: list[str] = [
        '"""Auto-generated cross-language schema constants from ``schemas/contracts-ssot.json``.',
        "",
        "Generated by ``scripts/codegen/sync_schema_constants.py --write``. Do not edit manually.",
        '"""',
        "",
        "from __future__ import annotations",
        "",
        "from types import MappingProxyType",
        "from typing import Final",
        "",
    ]

    for key, val in versions.items():
        lines.append(f"{key}: Final[int] = {val}")

    lines.extend(
        [
            "",
            "CLI_EXIT_CODES: Final[MappingProxyType[str, int]] = MappingProxyType(",
            "    {",
        ]
    )
    for item in exit_codes:
        lines.append(f'        "{item["key"]}": {item["code"]},')
    lines.extend(
        [
            "    }",
            ")",
            "",
            "DIAGNOSTIC_CODES: Final[tuple[str, ...]] = (",
        ]
    )
    for item in diag_codes:
        lines.append(f'    "{item["code"]}",')
    lines.extend(
        [
            ")",
            "DIAGNOSTIC_CODE_SET: Final[frozenset[str]] = frozenset(DIAGNOSTIC_CODES)",
            "",
            "RUNTIME_CODES: Final[tuple[str, ...]] = (",
        ]
    )
    for item in runtime_codes:
        lines.append(f'    "{item["code"]}",')
    lines.extend(
        [
            ")",
            "RUNTIME_CODE_SET: Final[frozenset[str]] = frozenset(RUNTIME_CODES)",
        ]
    )

    for section in _PATCH_ENUMS:
        lines.extend(["", f"{section.upper()}: Final[frozenset[str]] = frozenset(("])
        lines.extend(f"    {value!r}," for value in data[section])
        lines.append("))")

    run_modes: dict[str, Any] = data["telemetry_run_modes"]
    lines.extend(["", "TELEMETRY_RUN_MODES: Final[tuple[str, ...]] = ("])
    lines.extend(f"    {json.dumps(mode)}," for mode in run_modes["modes"])
    lines.extend(
        [
            ")",
            f"DEFAULT_TELEMETRY_RUN_MODE: Final[str] = {json.dumps(run_modes['default'])}",
            "",
            "TELEMETRY_ENV_VARS: Final[MappingProxyType[str, str]] = MappingProxyType(",
            "    {",
        ]
    )
    for key, val in data["telemetry_env_vars"].items():
        lines.append(f'        "{key}": {json.dumps(val)},')
    lines.extend(
        [
            "    }",
            ")",
            "",
            "OBSERVE_LIMITS: Final[MappingProxyType[str, int]] = MappingProxyType(",
            "    {",
        ]
    )
    for key, val in data["observe_limits"].items():
        lines.append(f'        "{key}": {val},')
    lines.extend(
        [
            "    }",
            ")",
            "",
            "REDACTION_TOKENS: Final[MappingProxyType[str, str]] = MappingProxyType(",
            "    {",
        ]
    )
    for key, val in data["redaction_tokens"].items():
        lines.append(f'        "{key}": {json.dumps(val)},')
    lines.extend(["    }", ")", ""])
    return "\n".join(lines)


def _rust_limit_type(key: str) -> str:
    if key.endswith(("_BYTES", "_SECONDS")):
        return "u64"
    if key.endswith(("_CHARS", "_FILES", "_CAPACITY")):
        return "usize"
    if key.endswith("_THRESHOLD"):
        return "u32"
    return "u64"


def render_rust(data: dict[str, Any]) -> str:
    """Render ``crates/cad-observe/src/schema_constants.rs`` from validated SSOT data."""
    versions: dict[str, int] = data["versions"]
    exit_codes: list[dict[str, Any]] = data["cli_exit_codes"]
    runtime_codes: list[dict[str, Any]] = data["runtime_codes"]
    run_modes: dict[str, Any] = data["telemetry_run_modes"]
    env_vars: dict[str, str] = data["telemetry_env_vars"]
    observe_limits: dict[str, int] = data["observe_limits"]
    redaction_tokens: dict[str, str] = data["redaction_tokens"]

    lines: list[str] = [
        "//! Auto-generated cross-language schema constants from `schemas/contracts-ssot.json`.",
        "//!",
        "//! Generated by `scripts/codegen/sync_schema_constants.py --write`. Do not edit manually.",
        "",
        "#![allow(dead_code)]",
        "",
    ]

    for key, val in versions.items():
        lines.append(f"pub const {key}: u32 = {val};")

    lines.extend(["", "pub mod cli_exit_codes {"])
    for item in exit_codes:
        lines.append(f"    pub const {item['key']}: i32 = {item['code']};")
    lines.extend(["}", "", "pub mod runtime_codes {"])
    for item in runtime_codes:
        code = item["code"]
        lines.append(f'    pub const {code}: &str = "{code}";')
    lines.append(f"    pub const ALL: [&str; {len(runtime_codes)}] = [")
    for item in runtime_codes:
        lines.append(f"        {item['code']},")
    lines.extend(
        [
            "    ];",
            "}",
            "",
            f'pub const DEFAULT_TELEMETRY_RUN_MODE: &str = {json.dumps(run_modes["default"])};',
            f'pub const TELEMETRY_RUN_MODES: [&str; {len(run_modes["modes"])}] = [',
        ]
    )
    for mode in run_modes["modes"]:
        lines.append(f"    {json.dumps(mode)},")
    lines.extend(["];", "", "pub mod telemetry_env_vars {"])
    for key, val in env_vars.items():
        lines.append(f"    pub const {key}: &str = {json.dumps(val)};")
    lines.append(f"    pub const ALL: [&str; {len(env_vars)}] = [")
    for key in env_vars:
        lines.append(f"        {key},")
    lines.extend(["    ];", "}", "", "pub mod observe_limits {"])
    for key, val in observe_limits.items():
        lines.append(f"    pub const {key}: {_rust_limit_type(key)} = {val};")
    lines.extend(["}", "", "pub mod redaction_tokens {"])
    for key, val in redaction_tokens.items():
        lines.append(f"    pub const {key}: &str = {json.dumps(val)};")
    lines.extend(["}", ""])

    return "\n".join(lines)


def _render_schema(text: str, enums: dict[str, tuple[str, ...]], data: dict[str, Any]) -> str:
    """Update the owned enum arrays while preserving surrounding schema formatting."""
    definitions = json.loads(text)["$defs"]
    for section, path in enums.items():
        existing = definitions
        for key in path:
            existing = existing[key]
        values = data[section]
        if existing == values:
            continue

        definition = re.search(rf'^    "{path[0]}": \{{.*?^    \}}', text, re.M | re.S)
        if definition is None:
            raise ValueError(f"cannot locate definition {path[0]!r}")
        enum = re.search(r'"enum"\s*:\s*', definition[0])
        if enum is None:
            raise ValueError(f"cannot locate enum in definition {path[0]!r}")
        start = definition.start() + enum.end()
        current, length = json.JSONDecoder().raw_decode(text[start:])
        if current != existing:
            raise ValueError(f"unexpected enum in definition {path[0]!r}")
        end = start + length
        closing_indent = re.search(r"\n( *)\]$", text[start:end])
        indent = closing_indent[1] if closing_indent else " " * (2 * (len(path) + 1))
        rendered = json.dumps(values, indent=2).replace("\n", "\n" + indent)
        text = text[:start] + rendered + text[end:]
    return text


def render_outputs(repo_root: Path) -> tuple[dict[Path, str] | None, list[str]]:
    """Load SSOT and return expected target file contents keyed by relative Path."""
    data, errors = load_contracts_ssot(repo_root)
    if errors or data is None:
        return None, errors
    targets = {
        TS_TARGET_REL_PATH: render_typescript(data),
        PY_TARGET_REL_PATH: render_python(data),
        RUST_TARGET_REL_PATH: render_rust(data),
    }
    for rel_path, enums in ((GRAPH_SCHEMA_REL_PATH, _GRAPH_ENUMS), (PATCH_SCHEMA_REL_PATH, _PATCH_ENUMS)):
        try:
            schema_path = repo_root / rel_path
            if not schema_path.exists():
                # A fresh output root can be bootstrapped from the checked-in schema.
                schema_path = Path(__file__).resolve().parents[2] / rel_path
            text = schema_path.read_text(encoding="utf-8")
            targets[rel_path] = _render_schema(text, enums, data)
        except (OSError, ValueError, KeyError, TypeError) as exc:
            errors.append(f"{rel_path.as_posix()}: {exc}")
    return (None, errors) if errors else (targets, [])


def check_synced(repo_root: Path) -> list[str]:
    """Verify generated constants and schema enums match ``schemas/contracts-ssot.json``."""
    targets, errors = render_outputs(repo_root)
    if errors or targets is None:
        return errors

    drift: list[str] = []
    for rel_path, expected in targets.items():
        full_path = repo_root / rel_path
        rel_posix = rel_path.as_posix()
        if not full_path.is_file():
            drift.append(
                f"missing generated file `{rel_posix}` "
                "(run `python scripts/codegen/sync_schema_constants.py --write`)"
            )
            continue

        actual = full_path.read_text(encoding="utf-8")
        if actual != expected:
            diff_lines = list(
                difflib.unified_diff(
                    actual.splitlines(),
                    expected.splitlines(),
                    fromfile=f"{rel_posix} (actual)",
                    tofile=f"{rel_posix} (expected)",
                    lineterm="",
                )
            )
            preview = "\n".join(diff_lines[:20])
            drift.append(
                f"generated file `{rel_posix}` is out of sync with {SSOT_REL_PATH.as_posix()} "
                f"(run `python scripts/codegen/sync_schema_constants.py --write`):\n{preview}"
            )
    return drift


def write_synced(repo_root: Path) -> list[str]:
    """Write generated constants and schema enums from ``schemas/contracts-ssot.json``."""
    targets, errors = render_outputs(repo_root)
    if errors or targets is None:
        return errors

    for rel_path, content in targets.items():
        full_path = repo_root / rel_path
        full_path.parent.mkdir(parents=True, exist_ok=True)
        full_path.write_text(content, encoding="utf-8", newline="\n")
    return []


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Synchronize or check cross-language schema constants from schemas/contracts-ssot.json."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--check",
        action="store_true",
        help="Verify generated files match schemas/contracts-ssot.json without writing.",
    )
    mode.add_argument(
        "--write",
        action="store_true",
        help="Regenerate constants and synchronize schema enums from schemas/contracts-ssot.json.",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[2],
        help="Repository root directory (defaults to checkout root).",
    )
    args = parser.parse_args(argv)
    repo_root = args.root.resolve()

    if args.write:
        errors = write_synced(repo_root)
        if errors:
            for err in errors:
                print(err, file=sys.stderr)
            return 1
        print("Synchronized generated constants and graph schema enums.")
        return 0

    errors = check_synced(repo_root)
    if errors:
        print("Schema constants sync check failed:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1
    print("Schema constants are in sync with schemas/contracts-ssot.json.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
