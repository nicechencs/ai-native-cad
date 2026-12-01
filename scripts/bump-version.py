#!/usr/bin/env python3
"""Single-source-of-truth SemVer version bumper & consistency checker for AI-Native CAD.

Keeps all Rust, Node/pnpm, Tauri, and Python manifests synchronized:
  - Cargo.toml ([workspace.package].version)
  - package.json (version)
  - apps/studio-ui/package.json (version)
  - apps/desktop/package.json (version)
  - apps/desktop/src-tauri/Cargo.toml ([package].version)
  - apps/desktop/src-tauri/tauri.conf.json (version)
  - packages/python-sdk/pyproject.toml ([project].version)
  - services/cad-agent/pyproject.toml ([project].version)

Also refreshes workspace and desktop Cargo.lock files offline when bumping versions.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

SEMVER_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?$")


@dataclass(frozen=True)
class VersionTarget:
    rel_path: str
    kind: str  # "json" | "toml"
    section: tuple[str, ...] = ()


VERSION_TARGETS: tuple[VersionTarget, ...] = (
    VersionTarget("Cargo.toml", "toml", ("workspace", "package")),
    VersionTarget("package.json", "json"),
    VersionTarget("apps/studio-ui/package.json", "json"),
    VersionTarget("apps/desktop/package.json", "json"),
    VersionTarget("apps/desktop/src-tauri/Cargo.toml", "toml", ("package",)),
    VersionTarget("apps/desktop/src-tauri/tauri.conf.json", "json"),
    VersionTarget("packages/python-sdk/pyproject.toml", "toml", ("project",)),
    VersionTarget("services/cad-agent/pyproject.toml", "toml", ("project",)),
)


def parse_semver(raw: str) -> tuple[int, int, int]:
    cleaned = raw.strip()
    if cleaned.startswith("v"):
        cleaned = cleaned[1:]
    match = SEMVER_RE.fullmatch(cleaned)
    if not match:
        raise ValueError(f"Invalid SemVer string: {raw!r} (expected MAJOR.MINOR.PATCH)")
    return int(match.group(1)), int(match.group(2)), int(match.group(3))


def bump_semver(current: str, part: str) -> str:
    major, minor, patch = parse_semver(current)
    if part == "major":
        return f"{major + 1}.0.0"
    if part == "minor":
        return f"{major}.{minor + 1}.0"
    if part == "patch":
        return f"{major}.{minor}.{patch + 1}"
    raise ValueError(f"Unsupported bump part: {part!r}")


def read_target_version(repo_root: Path, target: VersionTarget) -> str:
    path = repo_root / target.rel_path
    if not path.is_file():
        raise FileNotFoundError(f"Missing version manifest: {target.rel_path}")
    text = path.read_text(encoding="utf-8")
    if target.kind == "json":
        data = json.loads(text)
        value = data.get("version")
    else:
        data = tomllib.loads(text)
        cursor: object = data
        for key in target.section:
            if not isinstance(cursor, dict) or key not in cursor:
                raise KeyError(f"{target.rel_path}: missing TOML table [{'.'.join(target.section)}]")
            cursor = cursor[key]
        value = cursor.get("version") if isinstance(cursor, dict) else None
    if not isinstance(value, str) or not SEMVER_RE.fullmatch(value):
        raise ValueError(f"{target.rel_path}: invalid version {value!r}")
    return value


def collect_versions(repo_root: Path) -> dict[str, str]:
    return {target.rel_path: read_target_version(repo_root, target) for target in VERSION_TARGETS}


def check_version_consistency(
    repo_root: Path,
    expect_tag: str | None = None,
) -> tuple[str | None, list[str]]:
    errors: list[str] = []
    versions: dict[str, str] = {}
    for target in VERSION_TARGETS:
        try:
            versions[target.rel_path] = read_target_version(repo_root, target)
        except Exception as exc:
            errors.append(str(exc))

    unique = sorted(set(versions.values()))
    if len(unique) > 1:
        summary = ", ".join(f"{path}={ver}" for path, ver in versions.items())
        errors.append(f"Version drift detected across manifests: {summary}")

    canonical = unique[0] if len(unique) == 1 else None
    if expect_tag:
        tag_ver = expect_tag.strip()
        if tag_ver.startswith("v"):
            tag_ver = tag_ver[1:]
        try:
            parse_semver(tag_ver)
        except ValueError as exc:
            errors.append(str(exc))
        else:
            if canonical is not None and canonical != tag_ver:
                errors.append(
                    f"Manifest version {canonical} does not match expected tag {expect_tag!r} ({tag_ver}). "
                    f"Run `python -X utf8 scripts/bump-version.py --set {tag_ver}` before tagging."
                )
    return canonical, errors


def _replace_toml_section_version(text: str, section: tuple[str, ...], new_version: str) -> str:
    header = f"[{'.'.join(section)}]"
    lines = text.splitlines(keepends=True)
    in_section = False
    replaced = False
    version_line_re = re.compile(r'^(\s*version\s*=\s*")([^"]+)(".*)$')
    out: list[str] = []
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            in_section = stripped == header
            out.append(line)
            continue
        if in_section and not replaced:
            m = version_line_re.match(line.rstrip("\r\n"))
            if m:
                eol = "\r\n" if line.endswith("\r\n") else ("\n" if line.endswith("\n") else "")
                out.append(f"{m.group(1)}{new_version}{m.group(3)}{eol}")
                replaced = True
                continue
        out.append(line)
    if not replaced:
        raise RuntimeError(f"Failed to locate `version = ...` inside TOML section {header}")
    return "".join(out)


def _replace_json_top_version(text: str, new_version: str) -> str:
    pattern = re.compile(r'^(\s*"version"\s*:\s*")([^"]+)(")', re.MULTILINE)
    updated, count = pattern.subn(rf"\g<1>{new_version}\g<3>", text, count=1)
    if count != 1:
        raise RuntimeError('Failed to locate top-level `"version": "..."` in JSON manifest')
    return updated


def write_target_version(repo_root: Path, target: VersionTarget, new_version: str) -> bool:
    path = repo_root / target.rel_path
    old_text = path.read_text(encoding="utf-8")
    if target.kind == "json":
        new_text = _replace_json_top_version(old_text, new_version)
    else:
        new_text = _replace_toml_section_version(old_text, target.section, new_version)
    if new_text == old_text:
        return False
    path.write_text(new_text, encoding="utf-8")
    return True


def refresh_cargo_lockfiles(repo_root: Path) -> list[str]:
    updated: list[str] = []
    commands = [
        ("Cargo.lock", ["cargo", "update", "--workspace", "--offline"]),
        (
            "apps/desktop/src-tauri/Cargo.lock",
            [
                "cargo",
                "update",
                "--workspace",
                "--offline",
                "--manifest-path",
                "apps/desktop/src-tauri/Cargo.toml",
            ],
        ),
    ]
    for label, cmd in commands:
        lock_path = repo_root / label
        before = lock_path.read_bytes() if lock_path.is_file() else b""
        proc = subprocess.run(cmd, cwd=repo_root, capture_output=True, text=True)
        if proc.returncode != 0:
            raise RuntimeError(
                f"Failed to refresh {label} via `{' '.join(cmd)}`:\n{proc.stdout}{proc.stderr}"
            )
        after = lock_path.read_bytes() if lock_path.is_file() else b""
        if after != before:
            updated.append(label)
    return updated


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Check or bump the synchronized SemVer version across all AI-Native CAD manifests."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--current", action="store_true", help="Print the current synchronized version.")
    mode.add_argument(
        "--check",
        action="store_true",
        help="Verify all manifests share one valid SemVer version.",
    )
    mode.add_argument(
        "--bump",
        choices=("patch", "minor", "major"),
        help="Increment patch, minor, or major version across all manifests.",
    )
    mode.add_argument("--set", dest="set_version", help="Set an explicit SemVer version (e.g. 0.2.0).")
    parser.add_argument(
        "--expect-tag",
        default=None,
        help="With --check, assert manifests match this Git tag (e.g. v0.1.1).",
    )
    parser.add_argument("--dry-run", action="store_true", help="Preview changes without modifying files.")
    parser.add_argument(
        "--no-lockfile",
        action="store_true",
        help="Skip refreshing Cargo.lock files after updating manifests.",
    )
    parser.add_argument("--json", action="store_true", help="Emit machine-readable JSON output.")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    repo_root = Path(__file__).resolve().parents[1]

    if args.expect_tag and not args.check:
        print("Error: --expect-tag can only be used with --check.", file=sys.stderr)
        return 2

    current, errors = check_version_consistency(repo_root, expect_tag=args.expect_tag if args.check else None)

    if args.current:
        if errors or current is None:
            for err in errors:
                print(err, file=sys.stderr)
            return 1
        print(json.dumps({"version": current}) if args.json else current)
        return 0

    if args.check:
        if args.json:
            print(json.dumps({"ok": not errors, "version": current, "errors": errors}, indent=2))
        elif errors:
            print("Version check failed:", file=sys.stderr)
            for err in errors:
                print(f"  - {err}", file=sys.stderr)
        else:
            print(f"Version check passed ({current}, {len(VERSION_TARGETS)} manifests synchronized).")
        return 1 if errors else 0

    if args.bump:
        if errors or current is None:
            print("Cannot bump while manifests are inconsistent; fix drift or use --set:", file=sys.stderr)
            for err in errors:
                print(f"  - {err}", file=sys.stderr)
            return 1
        new_version = bump_semver(current, args.bump)
    else:
        raw_target = args.set_version.strip()
        if raw_target.startswith("v"):
            raw_target = raw_target[1:]
        parse_semver(raw_target)
        new_version = raw_target

    changed_manifests: list[str] = []
    if args.dry_run:
        versions = collect_versions(repo_root)
        changed_manifests = [path for path, ver in versions.items() if ver != new_version]
        updated_locks: list[str] = []
    else:
        for target in VERSION_TARGETS:
            if write_target_version(repo_root, target, new_version):
                changed_manifests.append(target.rel_path)
        updated_locks = [] if args.no_lockfile else refresh_cargo_lockfiles(repo_root)
        _, post_errors = check_version_consistency(repo_root)
        if post_errors:
            for err in post_errors:
                print(err, file=sys.stderr)
            return 1

    payload = {
        "previousVersion": current,
        "version": new_version,
        "dryRun": bool(args.dry_run),
        "changedManifests": changed_manifests,
        "updatedLockfiles": updated_locks,
        "suggestedTag": f"v{new_version}",
    }
    if args.json:
        print(json.dumps(payload, indent=2))
    else:
        prefix = "[DRY-RUN] " if args.dry_run else ""
        print(f"{prefix}Version: {current or '<mixed>'} -> {new_version}")
        for rel in changed_manifests:
            print(f"  {prefix}UPDATE {rel}")
        for rel in updated_locks:
            print(f"  {prefix}LOCK   {rel}")
        print(f"Suggested release tag: v{new_version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
