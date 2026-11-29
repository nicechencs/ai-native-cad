#!/usr/bin/env python3
"""Unified cross-platform developer CLI for AI-Native CAD.

Zero-dependency Python 3 entrypoint providing consistent subcommands across
Windows, macOS, and Linux, with `--dry-run` preview support.
"""

from __future__ import annotations

import argparse
import os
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


def execute_clean(
    repo_root: Path,
    *,
    include_all: bool = False,
    dry_run: bool = False,
) -> list[Path]:
    """Remove planned clean targets unless `dry_run` is enabled."""
    targets = plan_clean_targets(repo_root, include_all=include_all)
    if dry_run:
        if not targets:
            print("[dry-run] nothing to clean")
        for target in targets:
            print(f"[dry-run] remove {target.relative_to(repo_root).as_posix()}")
        return targets

    for target in targets:
        _remove_path(target)
        print(f"[clean] removed {target.relative_to(repo_root).as_posix()}")
    if not targets:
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
        execute_clean(repo_root, include_all=bool(args.all), dry_run=dry_run)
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
