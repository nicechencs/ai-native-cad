#!/usr/bin/env python3
"""Unified cross-platform developer CLI for AI-Native CAD.

Zero-dependency Python 3 entrypoint providing consistent subcommands across
Windows, macOS, and Linux, with `--dry-run` preview support.
"""

from __future__ import annotations

import argparse
import os
import re
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Sequence

REPO_ROOT = Path(__file__).resolve().parents[1]

DEFAULT_CLEAN_TARGETS: tuple[str, ...] = (
    ".studio-workspace",
    "tmp_out",
    "artifacts_out",
)
ALL_CLEAN_TARGETS: tuple[str, ...] = (
    *DEFAULT_CLEAN_TARGETS,
    "artifacts",
    "dist",
    "build",
)
PROTECTED_CLEAN_PATHS: frozenset[str] = frozenset(
    {
        "temp",
        "target",
        "node_modules",
    }
)

SUBCOMMAND_ROWS: tuple[tuple[str, str, str], ...] = (
    ("list", "Show available subcommands and examples", "pnpm cad list"),
    ("dev", "Start web, web-hot, or desktop workbench", "pnpm cad dev --target web"),
    ("build", "Build rust, cli, ui, desktop, or all", "pnpm cad build --target all"),
    ("check", "Run cargo check and pnpm typecheck", "pnpm cad check"),
    ("package", "Build release archive via ps1/sh dispatcher", "pnpm cad package --cli-only"),
    ("clean", "Remove rebuildable caches and temporary dirs", "pnpm cad clean --all"),
)


class PlanError(Exception):
    """Raised when a command plan cannot be constructed in the current checkout."""

    def __init__(self, message: str, exit_code: int = 2) -> None:
        super().__init__(message)
        self.exit_code = exit_code


def resolve_pnpm(platform: str = sys.platform) -> str:
    """Resolve the pnpm executable cleanly for the current platform."""
    if platform == "win32":
        return shutil.which("pnpm.cmd") or shutil.which("pnpm") or "pnpm"
    return shutil.which("pnpm") or "pnpm"


def format_command(cmd: Sequence[str]) -> str:
    """Format an argv list into a readable command string for logs and dry-run output."""
    if os.name == "nt":
        return subprocess.list2cmdline(list(cmd))
    return shlex.join(cmd)


def _add_dry_run_option(parser: argparse.ArgumentParser) -> None:
    """Register `--dry-run` on a subparser without overriding the root `--dry-run` flag."""
    parser.add_argument(
        "--dry-run",
        action="store_true",
        default=argparse.SUPPRESS,
        help="Print planned commands without executing them and exit 0.",
    )


def build_parser() -> argparse.ArgumentParser:
    """Build the unified CLI argument parser."""
    parser = argparse.ArgumentParser(
        prog="scripts/dev.py",
        description="Unified cross-platform developer CLI for AI-Native CAD.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        default=False,
        help="Print planned commands without executing them and exit 0.",
    )

    subparsers = parser.add_subparsers(dest="command", required=True)

    list_parser = subparsers.add_parser("list", help="List available subcommands and examples.")
    _add_dry_run_option(list_parser)

    dev_parser = subparsers.add_parser("dev", help="Launch a local development target.")
    dev_parser.add_argument(
        "--target",
        choices=("web", "web-hot", "desktop"),
        default="web",
        help="Development target to launch (default: web).",
    )
    _add_dry_run_option(dev_parser)

    build_parser_cmd = subparsers.add_parser("build", help="Build repository components.")
    build_parser_cmd.add_argument(
        "--target",
        choices=("all", "rust", "cli", "ui", "desktop"),
        default="all",
        help="Build target (default: all).",
    )
    build_parser_cmd.add_argument(
        "--release",
        action="store_true",
        help="Build Rust/desktop targets in release mode.",
    )
    _add_dry_run_option(build_parser_cmd)

    check_parser = subparsers.add_parser("check", help="Run Rust check and TS typecheck.")
    _add_dry_run_option(check_parser)

    package_parser = subparsers.add_parser("package", help="Create a release package.")
    package_parser.add_argument("--cli-only", action="store_true", help="Package CLI only.")
    package_parser.add_argument("--without-occt", action="store_true", help="Exclude OCCT runtime.")
    _add_dry_run_option(package_parser)

    clean_parser = subparsers.add_parser("clean", help="Clean rebuildable caches and temp outputs.")
    clean_parser.add_argument(
        "--all",
        action="store_true",
        help="Also remove artifacts/, dist/, and build/ directories.",
    )
    clean_parser.add_argument(
        "--test-bins",
        action="store_true",
        help="Prune hashed test executables and matching PDBs under target/**/deps without deleting .rlib caches.",
    )
    clean_parser.add_argument(
        "--cargo-cache",
        action="store_true",
        help=(
            "Prune Cargo incremental/ dirs, hashed test/bin executables, orphan deps files, "
            "and superseded .rlib/.rmeta/.dll generations across target dirs."
        ),
    )
    clean_parser.add_argument(
        "--keep-generations",
        type=int,
        default=2,
        help="Number of newest build-hash generations to keep per crate/role under --cargo-cache (default: 2).",
    )
    _add_dry_run_option(clean_parser)

    return parser


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    """Parse CLI arguments into an argparse Namespace."""
    return build_parser().parse_args(list(argv) if argv is not None else None)


def _build_dev_plan(
    target: str,
    *,
    repo_root: Path,
    platform: str,
    pnpm_cmd: str,
) -> list[list[str]]:
    if target == "web":
        return [[pnpm_cmd, "build"], [pnpm_cmd, "dev:server"]]
    if target == "web-hot":
        return [[pnpm_cmd, "dev"]]
    if target == "desktop":
        if platform == "win32" and (repo_root / "start-desktop.cmd").is_file():
            return [["cmd", "/c", "start-desktop.cmd"]]
        return [[pnpm_cmd, "build:desktop"]]
    raise PlanError(f"Unsupported dev target: {target}", exit_code=2)


def _build_build_plan(
    target: str,
    *,
    release: bool,
    pnpm_cmd: str,
) -> list[list[str]]:
    rust_cmd = ["cargo", "build", "--workspace", "--locked"]
    if release:
        rust_cmd.append("--release")

    cli_cmd = ["cargo", "build", "-p", "cad-cli", "--locked"]
    if release:
        cli_cmd.append("--release")

    if target == "rust":
        return [rust_cmd]
    if target == "cli":
        return [cli_cmd]
    if target == "ui":
        return [[pnpm_cmd, "build"]]
    if target == "desktop":
        if release:
            return [[pnpm_cmd, "build:desktop"]]
        return [
            [pnpm_cmd, "build"],
            [
                "cargo",
                "build",
                "--manifest-path",
                "apps/desktop/src-tauri/Cargo.toml",
                "--features",
                "custom-protocol",
                "--locked",
            ],
        ]
    if target == "all":
        return [rust_cmd, [pnpm_cmd, "build"]]
    raise PlanError(f"Unsupported build target: {target}", exit_code=2)


def _build_check_plan(*, pnpm_cmd: str) -> list[list[str]]:
    return [
        ["cargo", "check", "--workspace", "--locked"],
        [pnpm_cmd, "typecheck"],
    ]


def _build_package_plan(
    *,
    cli_only: bool,
    without_occt: bool,
    platform: str,
) -> list[list[str]]:
    if platform == "win32":
        cmd = [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            "scripts/package-release.ps1",
        ]
        if cli_only:
            cmd.append("-CliOnly")
        cmd.append("-WithoutOcct" if without_occt else "-WithOcct")
        return [cmd]

    cmd = ["bash", "scripts/package-release.sh"]
    if cli_only:
        cmd.append("--cli-only")
    cmd.append("--without-occt" if without_occt else "--with-occt")
    return [cmd]


def build_command_plan(
    args: argparse.Namespace,
    *,
    repo_root: Path = REPO_ROOT,
    platform: str = sys.platform,
    pnpm_executable: str | None = None,
) -> list[list[str]]:
    """Build the ordered list of argv commands for a parsed CLI invocation."""
    pnpm_cmd = pnpm_executable or resolve_pnpm(platform)

    if args.command in ("list", "clean"):
        return []
    if args.command == "dev":
        return _build_dev_plan(
            args.target,
            repo_root=repo_root,
            platform=platform,
            pnpm_cmd=pnpm_cmd,
        )
    if args.command == "build":
        return _build_build_plan(
            args.target,
            release=bool(args.release),
            pnpm_cmd=pnpm_cmd,
        )
    if args.command == "check":
        return _build_check_plan(pnpm_cmd=pnpm_cmd)
    if args.command == "package":
        return _build_package_plan(
            cli_only=bool(args.cli_only),
            without_occt=bool(args.without_occt),
            platform=platform,
        )
    raise PlanError(f"Unsupported command: {args.command}", exit_code=2)


def _has_git_tracked_files(repo_root: Path, rel_path: str) -> bool:
    if not (repo_root / ".git").exists():
        return False
    try:
        proc = subprocess.run(
            ["git", "ls-files", "--", rel_path],
            cwd=repo_root,
            capture_output=True,
            text=True,
            check=False,
        )
    except FileNotFoundError:
        return False
    return proc.returncode == 0 and bool(proc.stdout.strip())


def _remove_path(path: Path) -> None:
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink()


def plan_clean_targets(repo_root: Path, *, include_all: bool = False) -> list[Path]:
    """Identify safe rebuildable paths eligible for cleanup."""
    candidates = ALL_CLEAN_TARGETS if include_all else DEFAULT_CLEAN_TARGETS
    planned: list[Path] = []

    for rel in candidates:
        if rel in PROTECTED_CLEAN_PATHS:
            continue
        target = repo_root / rel
        if not target.exists() and not target.is_symlink():
            continue
        if _has_git_tracked_files(repo_root, rel):
            continue
        planned.append(target)

    return planned


CARGO_PROFILE_DIR_CANDIDATES: tuple[tuple[str, ...], ...] = (
    ("target", "debug"),
    ("target", "release"),
    ("target", "occt-ffi", "debug"),
    ("target", "occt-ffi", "release"),
    ("target", "desktop", "debug"),
    ("target", "desktop", "release"),
    ("apps", "desktop", "src-tauri", "target", "debug"),
    ("apps", "desktop", "src-tauri", "target", "release"),
)
CARGO_DEPS_DIR_CANDIDATES: tuple[tuple[str, ...], ...] = tuple(
    (*parts, "deps") for parts in CARGO_PROFILE_DIR_CANDIDATES
)

_CARGO_HASHED_ARTIFACT_RE = re.compile(
    r"^(?P<stem>.+)-(?P<hash>[0-9a-f]{16})(?P<tail>(?:\.[A-Za-z0-9_-]+)*)$"
)
_CARGO_FINGERPRINT_HASH_RE = re.compile(r"^.+-(?P<hash>[0-9a-f]{16})$")
_LIB_PREFIX_TAILS: frozenset[str] = frozenset({".rlib", ".rmeta", ".so", ".dylib", ".a"})
_DLL_TAILS: frozenset[str] = frozenset({".dll", ".so", ".dylib"})


def _remove_dir_tree_counting(dir_path: Path, *, dry_run: bool) -> tuple[int, int]:
    """Count (and optionally delete) files inside `dir_path`, tolerating locked files."""
    removed_count = 0
    reclaimed_bytes = 0
    for root, dirs, files in os.walk(dir_path, topdown=False, followlinks=False):
        root_path = Path(root)
        for name in files:
            file_path = root_path / name
            try:
                size = file_path.lstat().st_size
            except OSError:
                size = 0
            if not dry_run:
                try:
                    file_path.unlink()
                except OSError:
                    continue
            removed_count += 1
            reclaimed_bytes += size
        if not dry_run:
            for dname in dirs:
                try:
                    (root_path / dname).rmdir()
                except OSError:
                    pass
    if not dry_run:
        try:
            dir_path.rmdir()
        except OSError:
            pass
    return removed_count, reclaimed_bytes


def _classify_hashed_group_role(tails: set[str]) -> str:
    if ".exe" in tails or "" in tails:
        return "exe"
    if tails & _DLL_TAILS:
        return "dll"
    if ".rlib" in tails:
        return "rlib"
    if ".rmeta" in tails:
        return "rmeta"
    return "orphan"


def prune_cargo_cache(
    repo_root: Path,
    *,
    keep_generations: int = 2,
    dry_run: bool = False,
) -> tuple[int, int]:
    """Prune Cargo `incremental/` dirs, hashed executables, orphan files, and old crate generations.

    Preserves `build/`, top-level `target/<profile>/*.exe`, non-hashed files in `deps/`,
    and the newest `keep_generations` build-hash generations per `(role, crate_key)` for
    `rlib`, `rmeta`, and `dll` groups.
    """
    if keep_generations < 1:
        raise PlanError("--keep-generations must be >= 1", exit_code=2)

    removed_count = 0
    reclaimed_bytes = 0

    for rel_parts in CARGO_PROFILE_DIR_CANDIDATES:
        profile_dir = repo_root.joinpath(*rel_parts)
        if not profile_dir.is_dir():
            continue

        inc_dir = profile_dir / "incremental"
        if inc_dir.is_dir() and not inc_dir.is_symlink():
            inc_count, inc_bytes = _remove_dir_tree_counting(inc_dir, dry_run=dry_run)
            if dry_run:
                rel_inc = inc_dir.relative_to(repo_root).as_posix()
                print(
                    f"[dry-run] prune {rel_inc} "
                    f"({inc_count} file(s), {inc_bytes / (1024 * 1024):.1f} MiB)"
                )
            removed_count += inc_count
            reclaimed_bytes += inc_bytes

        kept_hashes: set[str] = set()
        pruned_hashes: set[str] = set()

        deps_dir = profile_dir / "deps"
        if deps_dir.is_dir():
            groups: dict[tuple[str, str], list[tuple[Path, str, int, int]]] = {}
            for entry in deps_dir.iterdir():
                if entry.is_symlink() or not entry.is_file():
                    continue
                match = _CARGO_HASHED_ARTIFACT_RE.match(entry.name)
                if not match:
                    continue
                stem = match.group("stem")
                hash_hex = match.group("hash")
                tail_lower = match.group("tail").lower()
                if tail_lower in _LIB_PREFIX_TAILS and stem.lower().startswith("lib") and len(stem) > 3:
                    norm_stem = stem[3:]
                else:
                    norm_stem = stem
                crate_key = norm_stem.replace("-", "_").lower()
                try:
                    st = entry.stat()
                    mtime_ns = st.st_mtime_ns
                    size = st.st_size
                except OSError:
                    mtime_ns = 0
                    size = 0
                groups.setdefault((crate_key, hash_hex), []).append((entry, tail_lower, mtime_ns, size))

            retained_buckets: dict[tuple[str, str], list[tuple[int, str, list[tuple[Path, int]]]]] = {}
            files_to_prune: list[tuple[Path, int]] = []

            for (crate_key, hash_hex), items in groups.items():
                role = _classify_hashed_group_role({item[1] for item in items})
                file_entries = [(item[0], item[3]) for item in items]
                if role in ("exe", "orphan"):
                    pruned_hashes.add(hash_hex)
                    files_to_prune.extend(file_entries)
                else:
                    max_mtime_ns = max(item[2] for item in items)
                    retained_buckets.setdefault((role, crate_key), []).append(
                        (max_mtime_ns, hash_hex, file_entries)
                    )

            for bucket_entries in retained_buckets.values():
                bucket_entries.sort(key=lambda row: (row[0], row[1]), reverse=True)
                for _, hash_hex, _ in bucket_entries[:keep_generations]:
                    kept_hashes.add(hash_hex)
                for _, hash_hex, file_entries in bucket_entries[keep_generations:]:
                    pruned_hashes.add(hash_hex)
                    files_to_prune.extend(file_entries)

            files_to_prune.sort(key=lambda row: row[0].as_posix())
            for file_path, size in files_to_prune:
                if dry_run:
                    print(f"[dry-run] prune {file_path.relative_to(repo_root).as_posix()}")
                else:
                    try:
                        file_path.unlink()
                    except OSError:
                        continue
                removed_count += 1
                reclaimed_bytes += size

        dead_hashes = pruned_hashes - kept_hashes
        fp_dir = profile_dir / ".fingerprint"
        if dead_hashes and fp_dir.is_dir():
            for entry in sorted(fp_dir.iterdir(), key=lambda p: p.name):
                if entry.is_symlink() or not entry.is_dir():
                    continue
                fp_match = _CARGO_FINGERPRINT_HASH_RE.match(entry.name)
                if not fp_match or fp_match.group("hash") not in dead_hashes:
                    continue
                fp_count, fp_bytes = _remove_dir_tree_counting(entry, dry_run=dry_run)
                if dry_run:
                    rel_fp = entry.relative_to(repo_root).as_posix()
                    print(
                        f"[dry-run] prune {rel_fp} "
                        f"({fp_count} file(s), {fp_bytes / (1024 * 1024):.1f} MiB)"
                    )
                removed_count += fp_count
                reclaimed_bytes += fp_bytes

    return removed_count, reclaimed_bytes


def prune_cargo_test_binaries(
    repo_root: Path,
    *,
    dry_run: bool = False,
) -> tuple[int, int]:
    """Prune hashed executables and matching PDBs under `target/**/deps`."""
    removed_count = 0
    reclaimed_bytes = 0

    for rel_parts in CARGO_DEPS_DIR_CANDIDATES:
        deps_dir = repo_root.joinpath(*rel_parts)
        if not deps_dir.is_dir():
            continue

        dll_stems: set[str] = set()
        for dll in deps_dir.glob("*.dll"):
            dll_stems.add(dll.stem.lower())
            dll_stems.add(dll.stem.replace("-", "_").lower())

        targets: list[Path] = []
        seen_paths: set[Path] = set()
        for exe in sorted(deps_dir.glob("*.exe")):
            if exe not in seen_paths:
                seen_paths.add(exe)
                targets.append(exe)
            for pdb_stem in (exe.stem, exe.stem.replace("-", "_")):
                if pdb_stem.lower() in dll_stems:
                    continue
                pdb = deps_dir / f"{pdb_stem}.pdb"
                if pdb.is_file() and pdb not in seen_paths:
                    seen_paths.add(pdb)
                    targets.append(pdb)

        for path in targets:
            try:
                size = path.stat().st_size
            except OSError:
                size = 0
            if dry_run:
                print(f"[dry-run] prune {path.relative_to(repo_root).as_posix()}")
            else:
                try:
                    path.unlink()
                except OSError:
                    continue
            removed_count += 1
            reclaimed_bytes += size

    return removed_count, reclaimed_bytes


def execute_clean(
    repo_root: Path,
    *,
    include_all: bool = False,
    prune_test_bins: bool = False,
    cargo_cache: bool = False,
    keep_generations: int = 2,
    dry_run: bool = False,
) -> list[Path]:
    """Remove planned clean targets unless `dry_run` is enabled."""
    if cargo_cache and keep_generations < 1:
        raise PlanError("--keep-generations must be >= 1", exit_code=2)

    targets = plan_clean_targets(repo_root, include_all=include_all)
    if dry_run:
        if not targets and not prune_test_bins and not cargo_cache:
            print("[dry-run] nothing to clean")
        for target in targets:
            print(f"[dry-run] remove {target.relative_to(repo_root).as_posix()}")
        if cargo_cache:
            count, total_bytes = prune_cargo_cache(
                repo_root,
                keep_generations=keep_generations,
                dry_run=True,
            )
            print(
                f"[dry-run] prune {count} Cargo cache file(s) "
                f"({total_bytes / (1024 * 1024):.1f} MiB)"
            )
        elif prune_test_bins:
            count, total_bytes = prune_cargo_test_binaries(repo_root, dry_run=True)
            print(
                f"[dry-run] prune {count} test binary/PDB file(s) "
                f"({total_bytes / (1024 * 1024):.1f} MiB)"
            )
        return targets

    for target in targets:
        _remove_path(target)
        print(f"[clean] removed {target.relative_to(repo_root).as_posix()}")
    if cargo_cache:
        count, total_bytes = prune_cargo_cache(
            repo_root,
            keep_generations=keep_generations,
            dry_run=False,
        )
        print(
            f"[clean] pruned {count} Cargo cache file(s) "
            f"({total_bytes / (1024 * 1024):.1f} MiB)"
        )
    elif prune_test_bins:
        count, total_bytes = prune_cargo_test_binaries(repo_root, dry_run=False)
        print(
            f"[clean] pruned {count} test binary/PDB file(s) "
            f"({total_bytes / (1024 * 1024):.1f} MiB)"
        )
    elif not targets:
        print("[clean] workspace already clean")
    return targets


def format_subcommand_table() -> str:
    """Format the subcommand overview table for `scripts/dev.py list`."""
    col1 = max(len("Command"), *(len(row[0]) for row in SUBCOMMAND_ROWS))
    col2 = max(len("Description"), *(len(row[1]) for row in SUBCOMMAND_ROWS))
    lines = [
        f"{'Command':<{col1}}  {'Description':<{col2}}  Example",
        f"{'-' * col1}  {'-' * col2}  {'-' * 32}",
    ]
    for name, desc, example in SUBCOMMAND_ROWS:
        lines.append(f"{name:<{col1}}  {desc:<{col2}}  {example}")
    return "\n".join(lines)


def main(
    argv: Sequence[str] | None = None,
    *,
    repo_root: Path = REPO_ROOT,
    platform: str = sys.platform,
) -> int:
    """CLI entrypoint returning a process exit code."""
    args = parse_args(argv)
    dry_run = bool(getattr(args, "dry_run", False))

    if args.command == "list":
        print(format_subcommand_table())
        return 0

    if args.command == "clean":
        try:
            execute_clean(
                repo_root,
                include_all=bool(args.all),
                prune_test_bins=bool(args.test_bins),
                cargo_cache=bool(args.cargo_cache),
                keep_generations=int(args.keep_generations),
                dry_run=dry_run,
            )
        except PlanError as exc:
            print(f"Error: {exc}", file=sys.stderr)
            return exc.exit_code
        return 0

    try:
        plan = build_command_plan(args, repo_root=repo_root, platform=platform)
    except PlanError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return exc.exit_code

    if dry_run:
        for cmd in plan:
            print(f"[dry-run] {format_command(cmd)}")
        return 0

    env = dict(os.environ)
    env["PYTHONUTF8"] = "1"
    for cmd in plan:
        print(f"[run] {format_command(cmd)}")
        try:
            proc = subprocess.run(cmd, cwd=repo_root, env=env, check=False)
        except FileNotFoundError as exc:
            print(f"Error: failed to start `{cmd[0]}`: {exc}", file=sys.stderr)
            return 127
        if proc.returncode != 0:
            return proc.returncode
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
