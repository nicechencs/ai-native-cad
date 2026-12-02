#!/usr/bin/env python3
"""Validate locale catalogs and generate their TypeScript, Rust, and Python outputs."""

from __future__ import annotations

import argparse
import json
import re
import sys
import unicodedata
from decimal import Decimal
from pathlib import Path
from typing import NamedTuple

LOCALES = Path("locales")
MANIFEST = LOCALES / "manifest.json"
TERMINOLOGY = LOCALES / "terminology.json"
TS_TARGET = Path("packages/workbench-shared/src/i18n/generatedKeys.ts")
RUST_TARGET = Path("crates/cad-observe/src/i18n_catalog.rs")
PY_TARGET = Path("services/cad-agent/src/cad_agent/_i18n_terminology.py")
_REBUILD = "run `python -X utf8 scripts/codegen/sync_i18n_catalog.py --write`"
_LOCALE_CODE = re.compile(r"[a-z]{2,3}(?:-[A-Z][a-z]{3})?(?:-(?:[A-Z]{2}|[0-9]{3}))?")
_ID = re.compile(r"[a-z][a-z0-9_]*")
_MESSAGE_KEY = re.compile(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)*")
_ARGUMENT_HEAD = re.compile(r"\s*([A-Za-z_][A-Za-z_0-9]*)\s*([,}])")
_FORMATTER = re.compile(r"\s*([a-z]+)\s*([,}])")
_SELECTOR = re.compile(r"\s*([A-Za-z_][A-Za-z_0-9-]*|=-?[0-9]+(?:\.[0-9]+)?)\s*\{")
_OFFSET = re.compile(r"\s*offset\s*:")
_CLDR_PLURAL_KEYWORDS = frozenset({"zero", "one", "two", "few", "many", "other"})
_STANDARDS = {"asme", "gbt", "jis", "din_iso"}
_RUST_NAMESPACES = {"drawing": "DRAWING_LABEL", "diagnostics": "DIAGNOSTIC_MESSAGE"}


class Catalog(NamedTuple):
    source: str
    locales: list[str]
    locale_meta: list[dict[str, object]]
    namespaces: list[str]
    messages: dict[str, dict[str, dict[str, str]]]
    concepts: dict[str, dict]
    aliases: dict[str, dict[str, str]]


def _require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def _unique_object(pairs: list[tuple[str, object]]) -> dict:
    obj = {}
    for key, value in pairs:
        _require(key not in obj, f"duplicate key {key!r}")
        obj[key] = value
    return obj


def _read_object(root: Path, rel: Path) -> dict:
    try:
        obj = json.loads((root / rel).read_text(encoding="utf-8"), object_pairs_hook=_unique_object)
    except OSError as exc:
        raise ValueError(f"{rel.as_posix()}: {exc.strerror}") from exc
    except (ValueError, RecursionError) as exc:
        raise ValueError(f"{rel.as_posix()}: {exc}") from exc
    _require(isinstance(obj, dict), f"{rel.as_posix()}: expected a JSON object")
    return obj


def _text(value: object) -> bool:
    return isinstance(value, str) and bool(value.strip()) and not re.search(r"[\ud800-\udfff]", value)


def _text_list(value: object) -> bool:
    return isinstance(value, list) and all(map(_text, value)) and len(value) == len(set(value))


def _load_manifest(root: Path) -> tuple[str, list[str], list[dict[str, object]], list[str]]:
    manifest = _read_object(root, MANIFEST)
    prefix = MANIFEST.as_posix()
    entries = manifest.get("supported_locales")
    _require(isinstance(entries, list) and bool(entries), f"{prefix}: supported_locales must be a non-empty list")
    locales = []
    locale_meta: list[dict[str, object]] = []
    for index, entry in enumerate(entries):
        where = f"{prefix}: supported_locales[{index}]"
        _require(isinstance(entry, dict), f"{where} must be an object")
        code = entry.get("code")
        _require(_text(code) and bool(_LOCALE_CODE.fullmatch(code)), f"{where}.code must be a canonical locale tag")
        _require(code not in locales, f"{where}: duplicate locale {code!r}")
        locales.append(code)
        for field in ("native_name", "english_name"):
            _require(_text(entry.get(field)), f"{where}.{field} must be a non-empty string")
        _require(entry.get("dir") in ("ltr", "rtl"), f"{where}.dir must be ltr or rtl")
        standard = entry.get("default_drawing_standard")
        _require(_text(standard) and standard in _STANDARDS, f"{where}.default_drawing_standard is unknown")
        _require(entry.get("default_decimal_separator") == "dot", f"{where}.default_decimal_separator must be dot")
        _require(entry.get("locale_decimal_separator") in (".", ","), f"{where}.locale_decimal_separator must be . or ,")
        fonts = entry.get("font_stack_hint")
        _require(_text_list(fonts) and bool(fonts), f"{where}.font_stack_hint must list unique font names")
        locale_meta.append({
            "code": code,
            "nativeName": entry["native_name"],
            "englishName": entry["english_name"],
            "dir": entry["dir"],
            "defaultDrawingStandard": standard,
            "defaultDecimalSeparator": entry["default_decimal_separator"],
            "localeDecimalSeparator": entry["locale_decimal_separator"],
            "fontStackHint": list(fonts),
        })

    source = manifest.get("source_locale")
    _require(source in locales, f"{prefix}: source_locale must be a supported locale")
    namespaces = manifest.get("namespaces")
    _require(
        _text_list(namespaces) and all(_ID.fullmatch(name) for name in namespaces)
        and _RUST_NAMESPACES.keys() <= set(namespaces),
        f"{prefix}: namespaces must be unique identifiers and include drawing and diagnostics",
    )
    return source, locales, locale_meta, namespaces


def _load_terminology(root: Path, locales: list[str]) -> tuple[dict, dict[str, dict[str, str]]]:
    concepts = _read_object(root, TERMINOLOGY).get("concepts")
    prefix = TERMINOLOGY.as_posix()
    _require(isinstance(concepts, dict) and bool(concepts), f"{prefix}: concepts must be a non-empty object")
    aliases: dict[str, dict[str, str]] = {locale: {} for locale in locales}
    for concept, entry in sorted(concepts.items()):
        where = f"{prefix}: {concept}"
        _require(
            bool(_ID.fullmatch(concept)) and isinstance(entry, dict) and entry.keys() <= {"terms", "standards"},
            f"{where}: expected a concept identifier with terms and optional standards",
        )
        terms = entry.get("terms")
        _require(isinstance(terms, dict) and terms.keys() == aliases.keys(), f"{where}.terms must cover the supported locales")
        if "standards" in entry:
            standards = entry["standards"]
            _require(_text_list(standards) and set(standards) <= _STANDARDS, f"{where}.standards contains invalid tags")
        for locale, by_locale in sorted(terms.items()):
            label = f"{where}.terms.{locale}"
            _require(isinstance(by_locale, dict) and by_locale.keys() == {"preferred", "aliases"},
                     f"{label} must contain preferred and aliases")
            preferred, alternates = by_locale["preferred"], by_locale["aliases"]
            _require(_text(preferred) and _text_list(alternates), f"{label} must define valid preferred and alias terms")
            for term in [preferred, *alternates]:
                normalized = " ".join(unicodedata.normalize("NFKC", term).casefold().split())
                _require(bool(normalized), f"{label}: empty normalized term")
                previous = aliases[locale].get(normalized)
                _require(previous is None, f"{label}: term {term!r} duplicates a term for {previous}")
                aliases[locale][normalized] = concept
    return concepts, aliases


def _normalize_numeric_selector(branch: str) -> str:
    text = format(Decimal(branch[1:]), "f")
    if "." in text:
        text = text.rstrip("0").rstrip(".")
    if text == "-0":
        text = "0"
    return f"={text}"


def _icu_signature(
    text: str,
) -> tuple[frozenset[str], frozenset[str], dict[str, frozenset[str]], dict[str, frozenset[frozenset[str]]]]:
    """Return top-level args, all args, argument formatter kinds, and select option sets."""
    top_level: set[str] = set()
    all_args: set[str] = set()
    arg_kinds: dict[str, set[str]] = {}
    select_options: dict[str, set[frozenset[str]]] = {}
    length = len(text)

    def message(pos: int, depth: int, in_plural: bool = False) -> int:
        while pos < length:
            char = text[pos]
            if char == "}":
                _require(depth > 0, "unbalanced ICU braces: unexpected '}'")
                return pos + 1
            if char == "{":
                pos = argument(pos + 1, depth, in_plural)
            elif char == "'" and pos + 1 < length and text[pos + 1] in ("'{}#" if in_plural else "'{}"):
                if text[pos + 1] == "'":
                    pos += 2
                else:
                    # Apostrophes quote ICU syntax. A doubled apostrophe is literal.
                    pos += 2
                    while (pos := text.find("'", pos)) != -1:
                        pos += 1
                        if pos == length or text[pos] != "'":
                            break
                        pos += 1
                    if pos == -1:
                        pos = length  # ICU closes an unmatched quote at end of input.
            else:
                pos += 1
        _require(depth == 0, "unbalanced ICU braces: missing '}'")
        return pos

    def argument(pos: int, depth: int, in_plural: bool) -> int:
        head = _ARGUMENT_HEAD.match(text, pos)
        _require(head is not None, "invalid ICU argument or unbalanced braces")
        name, separator = head.groups()
        all_args.add(name)
        if depth == 0:
            top_level.add(name)
        if separator == "}":
            arg_kinds.setdefault(name, set()).add("plain")
            return head.end()

        formatter = _FORMATTER.match(text, head.end())
        _require(formatter is not None, f"invalid ICU formatter for {name!r}")
        kind, separator = formatter.groups()
        pos = formatter.end()
        _require(kind in ("plural", "select"), f"unsupported ICU formatter {kind!r} for {name!r}")
        _require(separator == ",", f"invalid ICU choice formatter for {name!r}")
        arg_kinds.setdefault(name, set()).add(kind)

        is_plural = kind == "plural"
        if is_plural:
            _require(_OFFSET.match(text, pos) is None, f"ICU plural offset is not supported for {name!r}")
        branches: set[str] = set()
        while (selector := _SELECTOR.match(text, pos)) is not None:
            branch = selector[1]
            if is_plural:
                if branch.startswith("="):
                    branch = _normalize_numeric_selector(branch)
                else:
                    _require(branch in _CLDR_PLURAL_KEYWORDS, f"invalid ICU plural selector {branch!r} for {name!r}")
            else:
                _require(not branch.startswith("="), f"invalid ICU select selector {branch!r} for {name!r}")
            _require(branch not in branches, f"duplicate ICU selector {branch!r} for {name!r}")
            branches.add(branch)
            pos = message(selector.end(), depth + 1, in_plural or is_plural)
        while pos < length and text[pos].isspace():
            pos += 1
        _require(pos < length and text[pos] == "}", f"invalid ICU {kind} selector or unbalanced braces for {name!r}")
        _require("other" in branches, f"ICU {kind} for {name!r} requires an other branch")
        if kind == "select":
            select_options.setdefault(name, set()).add(frozenset(branches))
        return pos + 1

    try:
        message(0, 0)
    except RecursionError as exc:
        raise ValueError("ICU choices are nested too deeply") from exc
    return (
        frozenset(top_level),
        frozenset(all_args),
        {arg: frozenset(kinds) for arg, kinds in arg_kinds.items()},
        {arg: frozenset(options) for arg, options in select_options.items()},
    )


def _load_messages(root: Path, source: str, locales: list[str], namespaces: list[str]) -> dict:
    messages: dict[str, dict[str, dict[str, str]]] = {}
    for namespace in namespaces:
        signatures = {}
        by_locale = messages[namespace] = {}
        for locale in [source, *(code for code in locales if code != source)]:
            rel = LOCALES / locale / f"{namespace}.json"
            prefix = rel.as_posix()
            entries = by_locale[locale] = _read_object(root, rel)
            if locale != source:
                expected = by_locale[source].keys()
                missing = sorted(expected - entries.keys())
                extra = sorted(entries.keys() - expected)
                _require(not (missing or extra),
                         f"{prefix}: key parity with {source}: missing keys {missing}, extra keys {extra}")
            _require(bool(entries), f"{prefix}: expected at least one message")
            for key, value in sorted(entries.items()):
                where = f"{prefix}: {key}"
                _require(bool(_MESSAGE_KEY.fullmatch(key)) and _text(value),
                         f"{where}: expected a valid key and non-empty message string")
                try:
                    signature = _icu_signature(value)
                except ValueError as exc:
                    raise ValueError(f"{where}: {exc}") from exc
                if locale == source:
                    signatures[key] = signature
                else:
                    expected_top, expected_all, expected_kinds, expected_selects = signatures[key]
                    top, all_args, kinds, selects = signature
                    _require(
                        (top, all_args) == (expected_top, expected_all),
                        f"{where}: ICU placeholder mismatch with {source}: "
                        f"expected {sorted(expected_top)} at top level and {sorted(expected_all)} overall, "
                        f"found {sorted(top)} and {sorted(all_args)}",
                    )
                    _require(
                        kinds == expected_kinds,
                        f"{where}: ICU formatter mismatch with {source}: "
                        f"expected {sorted((k, sorted(v)) for k, v in expected_kinds.items())}, "
                        f"found {sorted((k, sorted(v)) for k, v in kinds.items())}",
                    )
                    _require(
                        selects == expected_selects,
                        f"{where}: ICU select option mismatch with {source}",
                    )
    return messages


def _render_typescript(catalog: Catalog) -> str:
    keys = sorted(
        f"{namespace}.{key}"
        for namespace in catalog.namespaces
        for key in catalog.messages[namespace][catalog.source]
    )
    meta_json = json.dumps(catalog.locale_meta, indent=2, ensure_ascii=False)
    return "\n".join([
        "// Generated from locales/ by scripts/codegen/sync_i18n_catalog.py --write.",
        "// Each key is the namespace, a dot, and the exact key in that namespace's JSON.",
        "",
        f"export const SUPPORTED_LOCALE_CODES = {json.dumps(catalog.locales)} as const;",
        f"export const LOCALE_MANIFEST_META = {meta_json} as const;",
        f"export const I18N_NAMESPACES = {json.dumps(catalog.namespaces)} as const;",
        f"export const I18N_DEFAULT_LOCALE = {json.dumps(catalog.source)} as const;",
        f"export const I18N_KEY_COUNT = {len(keys)} as const;",
        "",
        "export type I18nMessageKey =",
        *[f"  | {json.dumps(key)}" for key in keys[:-1]],
        f"  | {json.dumps(keys[-1])};",
        "",
    ])


_RUST_ESCAPES = {code: rf"\u{{{code:x}}}" for code in [*range(32), 127]} | str.maketrans(
    {"\\": "\\\\", '"': '\\"', "\n": r"\n", "\r": r"\r", "\t": r"\t"}
)


def _rust_string(text: str) -> str:
    return '"' + text.translate(_RUST_ESCAPES) + '"'


def _render_rust(catalog: Catalog) -> str:
    lines = [
        "//! Generated from locales/ by scripts/codegen/sync_i18n_catalog.py --write.",
        "//! Keys are the exact keys in drawing.json and diagnostics.json.",
        "",
        f"pub const SUPPORTED_LOCALES: &[&str] = &[{', '.join(map(_rust_string, catalog.locales))}];",
        "pub const I18N_NAMESPACES: &[&str] = &[",
        *[f"    {_rust_string(namespace)}," for namespace in catalog.namespaces],
        "];",
        f"const DEFAULT_LOCALE_INDEX: usize = {catalog.locales.index(catalog.source)};",
    ]
    for namespace, name in _RUST_NAMESPACES.items():
        messages = catalog.messages[namespace]
        keys = sorted(
            key for key in messages[catalog.source]
            if namespace != "drawing" or key.startswith("drawing.")
        )
        _require(bool(keys), f"{namespace}: expected at least one Rust catalog key")
        lines.extend(["", f"pub const {name}_KEYS: &[&str] = &["])
        lines.extend(f"    {_rust_string(key)}," for key in keys)
        lines.extend(["];", "", f"static {name}_TEMPLATES: &[[&str; {len(keys)}]] = &["])
        for locale in catalog.locales:
            lines.append("    [")
            lines.extend(f"        {_rust_string(messages[locale][key])}," for key in keys)
            lines.append("    ],")
        lines.append("];")

    lines.append('''
fn tags_match(input: &str, canonical: &str) -> bool {
    input.len() == canonical.len()
        && input.bytes().zip(canonical.bytes()).all(|(left, right)| {
            left.eq_ignore_ascii_case(&right) || (left == b'_' && right == b'-')
        })
}

fn locale_index(locale: &str) -> usize {
    let base_tag = locale.trim().split(['.', '@']).next().unwrap_or("");
    if !base_tag.split(['-', '_']).all(|part| {
        !part.is_empty() && part.len() <= 8 && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) {
        return DEFAULT_LOCALE_INDEX;
    }

    let mut tag = base_tag;
    loop {
        if let Some(index) = SUPPORTED_LOCALES
            .iter()
            .position(|canonical| tags_match(tag, canonical))
        {
            return index;
        }
        match tag.rsplit_once(['-', '_']) {
            Some((base, _)) => tag = base,
            None => break,
        }
    }

    // Match `<lang>-<script>-<region>` (for example `zh-Hans-CN`) to `<lang>-<region>` before language-only fallback.
    let mut parts = base_tag.split(['-', '_']);
    if let (Some(lang), Some(script), Some(region)) = (parts.next(), parts.next(), parts.next())
        && script.len() == 4
        && script.bytes().all(|byte| byte.is_ascii_alphabetic())
        && let Some(index) = SUPPORTED_LOCALES.iter().position(|canonical| {
            canonical
                .split_once('-')
                .is_some_and(|(c_lang, c_region)| {
                    c_lang.eq_ignore_ascii_case(lang) && c_region.eq_ignore_ascii_case(region)
                })
        })
    {
        return index;
    }

    // A language with only regional catalogs uses the first one in manifest order.
    SUPPORTED_LOCALES
        .iter()
        .position(|canonical| {
            canonical
                .split_once('-')
                .is_some_and(|(language, _)| language.eq_ignore_ascii_case(tag))
        })
        .unwrap_or(DEFAULT_LOCALE_INDEX)
}

/// Resolve a locale tag to its supported catalog, falling back to the source locale.
pub fn normalize_locale(locale: &str) -> &'static str {
    SUPPORTED_LOCALES[locale_index(locale)]
}

/// Look up a drawing label or ICU template by its catalog key.
pub fn lookup_drawing_label(locale: &str, key: &str) -> Option<&'static str> {
    let index = DRAWING_LABEL_KEYS.binary_search(&key).ok()?;
    Some(DRAWING_LABEL_TEMPLATES[locale_index(locale)][index])
}

/// Look up an ICU diagnostic template by its catalog key.
pub fn lookup_diagnostic_template(locale: &str, key: &str) -> Option<&'static str> {
    let index = DIAGNOSTIC_MESSAGE_KEYS.binary_search(&key).ok()?;
    Some(DIAGNOSTIC_MESSAGE_TEMPLATES[locale_index(locale)][index])
}

/// Look up the unformatted diagnostic message by its catalog key.
pub fn lookup_diagnostic_message(locale: &str, key: &str) -> Option<&'static str> {
    lookup_diagnostic_template(locale, key)
}

/// Replace simple `{arg}` tokens once. Missing arguments and unmatched braces are preserved.
/// Inserted values are treated as literal text.
pub fn format_diagnostic_message(
    locale: &str,
    key: &str,
    args: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let template = lookup_diagnostic_message(locale, key)?;
    let mut message = String::with_capacity(template.len());
    for segment in template.split_inclusive('}') {
        if let Some((prefix, token)) = segment.rsplit_once('{')
            && let Some(name) = token.strip_suffix('}')
            && let Some(value) = args.get(name)
        {
            message.push_str(prefix);
            message.push_str(value);
        } else {
            message.push_str(segment);
        }
    }
    Some(message)
}
''')
    return "\n".join(lines)


def _py_literal(value: object, indent: int = 0) -> str:
    pad = "    " * indent
    inner = "    " * (indent + 1)
    if isinstance(value, dict):
        if not value:
            return "{}"
        items = [f"{inner}{key!r}: {_py_literal(item, indent + 1)}," for key, item in value.items()]
        return "{\n" + "\n".join(items) + f"\n{pad}}}"
    if isinstance(value, list):
        if not value:
            return "[]"
        if all(isinstance(item, str) for item in value) and sum(len(item) + 4 for item in value) <= 88:
            return "[" + ", ".join(repr(item) for item in value) + "]"
        items = [f"{inner}{_py_literal(item, indent + 1)}," for item in value]
        return "[\n" + "\n".join(items) + f"\n{pad}]"
    return repr(value)


def _render_python(catalog: Catalog) -> str:
    return (
        '"""Generated from locales/ by scripts/codegen/sync_i18n_catalog.py --write.\n\n'
        "Alias keys include preferred terms and use NFKC, casefolding, and collapsed whitespace.\n"
        '"""\n\n'
        f"SUPPORTED_LOCALES = {tuple(catalog.locales)!r}\n\n"
        f"TERMINOLOGY_CONCEPTS = {_py_literal(catalog.concepts)}\n\n"
        f"CONCEPT_ALIASES_BY_LOCALE = {_py_literal(catalog.aliases)}\n"
    )


def _render_outputs(repo_root: Path) -> dict[Path, str]:
    source, locales, locale_meta, namespaces = _load_manifest(repo_root)
    concepts, aliases = _load_terminology(repo_root, locales)
    messages = _load_messages(repo_root, source, locales, namespaces)
    catalog = Catalog(source, locales, locale_meta, namespaces, messages, concepts, aliases)
    return {TS_TARGET: _render_typescript(catalog), RUST_TARGET: _render_rust(catalog), PY_TARGET: _render_python(catalog)}


def check_synced(repo_root: Path) -> list[str]:
    """Validate inputs and report missing or outdated generated files."""
    try:
        outputs = _render_outputs(repo_root)
    except ValueError as exc:
        return [str(exc)]

    errors = []
    for rel, expected in outputs.items():
        try:
            actual = (repo_root / rel).read_text(encoding="utf-8")
        except FileNotFoundError:
            errors.append(f"missing generated file {rel.as_posix()} ({_REBUILD})")
        except (OSError, UnicodeError) as exc:
            detail = exc.strerror if isinstance(exc, OSError) else str(exc)
            errors.append(f"{rel.as_posix()}: {detail} ({_REBUILD})")
        else:
            if actual != expected:
                errors.append(f"generated file {rel.as_posix()} is out of sync ({_REBUILD})")
    return errors


def write_synced(repo_root: Path) -> list[str]:
    """Validate all sources before writing any generated file."""
    try:
        outputs = _render_outputs(repo_root)
    except ValueError as exc:
        return [str(exc)]
    for rel, content in outputs.items():
        try:
            path = repo_root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8", newline="\n")
        except OSError as exc:
            return [f"{rel.as_posix()}: {exc.strerror}"]
    return []


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="Validate catalogs and check generated files for drift.")
    mode.add_argument("--write", action="store_true", help="Regenerate the TypeScript, Rust, and Python catalogs.")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2], help="Repository root.")
    args = parser.parse_args(argv)
    errors = write_synced(args.root) if args.write else check_synced(args.root)
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1
    print("Generated localization catalogs synchronized." if args.write else "Localization catalogs are in sync.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
