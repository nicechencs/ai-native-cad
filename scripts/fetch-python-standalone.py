#!/usr/bin/env python3
"""Fetch and prune an Astral python-build-standalone Python 3.12 runtime.

Uses only the Python standard library (zero external dependencies) so CI and
local developers can stage a relocatable Python runtime under
`runtime/python-standalone/<platform>/` before bundling desktop installers or
portable archives.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import stat
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
from pathlib import Path, PurePosixPath

GITHUB_API_BASE = "https://api.github.com/repos/astral-sh/python-build-standalone/releases"

PLATFORM_TRIPLES: dict[str, str] = {
    "windows-x64": "x86_64-pc-windows-msvc",
    "macos-arm64": "aarch64-apple-darwin",
    "linux-x64": "x86_64-unknown-linux-gnu",
}

PRUNE_STDLIB_DIRS: tuple[str, ...] = (
    "test",
    "idlelib",
    "tkinter",
    "turtledemo",
    "ensurepip",
)


def detect_host_platform() -> str:
    """Map the current host OS and architecture to a supported target name."""
    system = platform.system().lower()
    machine = platform.machine().lower()
    if system == "windows" and machine in {"amd64", "x86_64", "x64"}:
        return "windows-x64"
    if system == "darwin" and machine in {"arm64", "aarch64"}:
        return "macos-arm64"
    if system == "linux" and machine in {"x86_64", "amd64"}:
        return "linux-x64"
    raise ValueError(f"Unsupported host platform/architecture: {platform.system()} / {platform.machine()}")


def resolve_bundled_python_exe(out_dir: Path, platform_name: str) -> Path:
    """Return the expected Python executable path inside a staged runtime directory."""
    if platform_name == "windows-x64":
        return out_dir / "python.exe"
    return out_dir / "bin" / "python3"


def _parse_version_tuple(name: str) -> tuple[int, ...]:
    match = re.match(r"^cpython-(\d+(?:\.\d+)*)", name)
    if not match:
        return (0,)
    return tuple(int(part) for part in match.group(1).split("."))


def select_release_asset(
    release_json: dict,
    python_version: str,
    platform_name: str,
) -> tuple[dict, dict]:
    """Select the install_only_stripped archive and SHA256SUMS asset from release JSON."""
    if platform_name not in PLATFORM_TRIPLES:
        raise ValueError(f"Unsupported platform: {platform_name}")
    triple = PLATFORM_TRIPLES[platform_name]
    pattern = re.compile(
        rf"^cpython-{re.escape(python_version)}(?:\.\d+)?(?:\+[^-]+)?-{re.escape(triple)}-install_only_stripped\.tar\.gz$"
    )

    assets = release_json.get("assets") or []
    matching: list[dict] = []
    sha256sums_asset: dict | None = None
    for asset in assets:
        name = str(asset.get("name", ""))
        if name == "SHA256SUMS":
            sha256sums_asset = asset
        elif pattern.match(name):
            matching.append(asset)

    if not matching:
        raise LookupError(
            f"No release asset matching Python {python_version} for {platform_name} ({triple})"
        )
    if sha256sums_asset is None:
        raise LookupError("Release does not contain a SHA256SUMS asset")

    matching.sort(key=lambda a: (_parse_version_tuple(str(a.get("name", ""))), str(a.get("name", ""))), reverse=True)
    return matching[0], sha256sums_asset


def parse_sha256sums(text: str) -> dict[str, str]:
    """Parse a SHA256SUMS file into a mapping of filename -> lowercase hex digest."""
    checksums: dict[str, str] = {}
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        match = re.match(r"^([0-9a-fA-F]{64})\s+\*?(.+)$", line)
        if not match:
            continue
        digest = match.group(1).lower()
        filename = match.group(2).strip()
        if filename.startswith("./"):
            filename = filename[2:]
        checksums[filename] = digest
    return checksums


def verify_sha256(file_path: Path, expected_sha256: str) -> str:
    """Verify the SHA-256 digest of a file and return the computed hex digest."""
    expected = expected_sha256.strip().lower()
    if not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise ValueError(f"Invalid expected SHA-256 digest: {expected_sha256!r}")
    hasher = hashlib.sha256()
    with file_path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            hasher.update(chunk)
    actual = hasher.hexdigest().lower()
    if actual != expected:
        raise ValueError(f"SHA-256 mismatch for {file_path.name}: expected {expected}, got {actual}")
    return actual


def _normalize_tar_relpath(raw_name: str, *, strip_python_prefix: bool) -> PurePosixPath | None:
    if "\\" in raw_name:
        raise ValueError(f"Unsafe backslash in archive member path: {raw_name!r}")
    if raw_name.startswith("/") or re.match(r"^[A-Za-z]:", raw_name):
        raise ValueError(f"Unsafe absolute archive member path: {raw_name!r}")

    cleaned = raw_name
    while cleaned.startswith("./"):
        cleaned = cleaned[2:]
    cleaned = cleaned.rstrip("/")
    if not cleaned or cleaned == ".":
        return None

    posix = PurePosixPath(cleaned)
    if posix.is_absolute() or ".." in posix.parts:
        raise ValueError(f"Unsafe path traversal in archive member: {raw_name!r}")

    if strip_python_prefix:
        if posix.parts[0] != "python":
            raise ValueError(f"Unexpected top-level entry outside python/: {raw_name!r}")
        if len(posix.parts) == 1:
            return None
        posix = PurePosixPath(*posix.parts[1:])
    return posix


def _validate_link_target(
    member: tarfile.TarInfo,
    dest_path: Path,
    root_resolved: Path,
    *,
    strip_python_prefix: bool,
) -> str:
    linkname = member.linkname
    if not linkname:
        raise ValueError(f"Empty link target for archive member: {member.name!r}")
    if "\\" in linkname or linkname.startswith("/") or re.match(r"^[A-Za-z]:", linkname):
        raise ValueError(f"Unsafe absolute link target {linkname!r} in {member.name!r}")

    if member.issym():
        # Evaluate symlink resolution purely lexically relative to dest_path.parent
        rel_parent = dest_path.parent.relative_to(root_resolved)
        combined = PurePosixPath(*rel_parent.parts, *PurePosixPath(linkname).parts)
        normalized_parts: list[str] = []
        for part in combined.parts:
            if part in ("", "."):
                continue
            if part == "..":
                if not normalized_parts:
                    raise ValueError(f"Symlink escapes extraction root: {member.name!r} -> {linkname!r}")
                normalized_parts.pop()
            else:
                normalized_parts.append(part)
        return linkname

    # Hardlink: linkname in tar is relative to archive root.
    rel_target = _normalize_tar_relpath(linkname, strip_python_prefix=strip_python_prefix)
    if rel_target is None:
        raise ValueError(f"Invalid hardlink target {linkname!r} in {member.name!r}")
    resolved_target = (root_resolved / Path(*rel_target.parts)).resolve()
    if resolved_target != root_resolved and root_resolved not in resolved_target.parents:
        raise ValueError(f"Hardlink escapes extraction root: {member.name!r} -> {linkname!r}")
    return str(resolved_target)


def safe_extract_tar_gz(archive_path: Path, out_dir: Path) -> Path:
    """Safely extract an archive into out_dir, flattening the top-level python/ folder."""
    out_dir.mkdir(parents=True, exist_ok=True)
    root_resolved = out_dir.resolve()

    with tarfile.open(archive_path, mode="r:gz") as tf:
        members = tf.getmembers()
        # Validate all members before writing anything to disk.
        non_empty_names = [m.name.lstrip("./") for m in members if m.name.strip("./")]
        strip_prefix = bool(non_empty_names) and all(
            name == "python" or name.startswith("python/") for name in non_empty_names
        )

        validated: list[tuple[tarfile.TarInfo, Path, str | None]] = []
        for member in members:
            if not (member.isreg() or member.isdir() or member.issym() or member.islnk()):
                raise ValueError(f"Unsupported archive member type for {member.name!r}")
            rel = _normalize_tar_relpath(member.name, strip_python_prefix=strip_prefix)
            if rel is None:
                continue
            dest_path = (root_resolved / Path(*rel.parts)).resolve()
            if dest_path != root_resolved and root_resolved not in dest_path.parents:
                raise ValueError(f"Archive member escapes extraction root: {member.name!r}")
            link_target: str | None = None
            if member.issym() or member.islnk():
                link_target = _validate_link_target(
                    member, dest_path, root_resolved, strip_python_prefix=strip_prefix
                )
            validated.append((member, dest_path, link_target))

        for member, dest_path, link_target in validated:
            if member.isdir():
                dest_path.mkdir(parents=True, exist_ok=True)
            elif member.isreg():
                dest_path.parent.mkdir(parents=True, exist_ok=True)
                extracted = tf.extractfile(member)
                if extracted is None:
                    raise ValueError(f"Failed to read regular file {member.name!r} from archive")
                with extracted, dest_path.open("wb") as out_file:
                    shutil.copyfileobj(extracted, out_file)
                if os.name != "nt" and member.mode:
                    os.chmod(dest_path, stat.S_IMODE(member.mode))
            elif member.issym():
                assert link_target is not None
                dest_path.parent.mkdir(parents=True, exist_ok=True)
                if dest_path.exists() or dest_path.is_symlink():
                    dest_path.unlink()
                os.symlink(link_target, dest_path)
            elif member.islnk():
                assert link_target is not None
                dest_path.parent.mkdir(parents=True, exist_ok=True)
                if dest_path.exists() or dest_path.is_symlink():
                    dest_path.unlink()
                os.link(link_target, dest_path)

    return out_dir


def prune_python_runtime(runtime_dir: Path) -> dict[str, int]:
    """Remove bloated test, GUI, and bytecode caches while keeping the full stdlib."""
    removed_dirs = 0
    removed_files = 0

    stdlib_roots: list[Path] = []
    win_lib = runtime_dir / "Lib"
    if win_lib.is_dir():
        stdlib_roots.append(win_lib)
    unix_lib = runtime_dir / "lib"
    if unix_lib.is_dir():
        for child in unix_lib.iterdir():
            if child.is_dir() and child.name.startswith("python3."):
                stdlib_roots.append(child)

    for stdlib_root in stdlib_roots:
        for dirname in PRUNE_STDLIB_DIRS:
            target = stdlib_root / dirname
            if target.is_dir():
                shutil.rmtree(target)
                removed_dirs += 1

    # Remove __pycache__ directories and stray .pyc/.pyo files.
    for dirpath, dirnames, filenames in os.walk(runtime_dir, topdown=True):
        current = Path(dirpath)
        for dirname in list(dirnames):
            if dirname == "__pycache__":
                shutil.rmtree(current / dirname)
                dirnames.remove(dirname)
                removed_dirs += 1
        for filename in filenames:
            if filename.endswith((".pyc", ".pyo")):
                (current / filename).unlink()
                removed_files += 1

    return {"removedDirs": removed_dirs, "removedFiles": removed_files}


def _github_headers() -> dict[str, str]:
    headers = {
        "Accept": "application/vnd.github+json",
        "User-Agent": "ai-native-cad-fetch-python/1.0",
    }
    token = os.environ.get("GITHUB_TOKEN", "").strip()
    if token:
        headers["Authorization"] = f"Bearer {token}"
    return headers


def _http_get_bytes(url: str, headers: dict[str, str] | None = None) -> bytes:
    req = urllib.request.Request(url, headers=headers or {"User-Agent": "ai-native-cad-fetch-python/1.0"})
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            return resp.read()
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")[:400]
        raise RuntimeError(f"HTTP {exc.code} fetching {url}: {body}") from exc


def _download_file(url: str, dest: Path) -> None:
    req = urllib.request.Request(url, headers={"User-Agent": "ai-native-cad-fetch-python/1.0"})
    try:
        with urllib.request.urlopen(req, timeout=300) as resp, dest.open("wb") as handle:
            shutil.copyfileobj(resp, handle)
    except urllib.error.HTTPError as exc:
        raise RuntimeError(f"HTTP {exc.code} downloading {url}") from exc


def fetch_python_standalone(
    *,
    platform_name: str,
    python_version: str = "3.12",
    release_tag: str = "latest",
    out_dir: Path,
    dry_run: bool = False,
    force: bool = False,
) -> dict:
    """Plan or execute downloading, verifying, extracting, and pruning Python standalone."""
    if platform_name not in PLATFORM_TRIPLES:
        raise ValueError(f"Unsupported platform: {platform_name}")
    triple = PLATFORM_TRIPLES[platform_name]
    exe_path = resolve_bundled_python_exe(out_dir, platform_name)

    if dry_run:
        return {
            "dryRun": True,
            "platform": platform_name,
            "triple": triple,
            "pythonVersion": python_version,
            "releaseTag": release_tag,
            "assetPattern": f"cpython-{python_version}.*-{triple}-install_only_stripped.tar.gz",
            "outDir": str(out_dir),
            "executablePath": str(exe_path),
        }

    if exe_path.is_file() and not force:
        return {
            "status": "cached",
            "platform": platform_name,
            "triple": triple,
            "pythonVersion": python_version,
            "outDir": str(out_dir),
            "executablePath": str(exe_path),
        }

    api_url = (
        f"{GITHUB_API_BASE}/latest"
        if release_tag == "latest"
        else f"{GITHUB_API_BASE}/tags/{release_tag}"
    )
    release_json = json.loads(_http_get_bytes(api_url, headers=_github_headers()).decode("utf-8"))
    py_asset, sums_asset = select_release_asset(release_json, python_version, platform_name)

    sums_text = _http_get_bytes(sums_asset["browser_download_url"]).decode("utf-8")
    checksums = parse_sha256sums(sums_text)
    asset_name = py_asset["name"]
    expected_sha = checksums.get(asset_name)
    if not expected_sha:
        raise LookupError(f"SHA256SUMS does not contain an entry for {asset_name}")

    out_dir.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="py-standalone-", dir=str(out_dir.parent)) as tmp_root:
        tmp_dir = Path(tmp_root)
        archive_path = tmp_dir / asset_name
        _download_file(py_asset["browser_download_url"], archive_path)
        actual_sha = verify_sha256(archive_path, expected_sha)

        stage_dir = tmp_dir / "extracted"
        safe_extract_tar_gz(archive_path, stage_dir)
        prune_stats = prune_python_runtime(stage_dir)

        staged_exe = resolve_bundled_python_exe(stage_dir, platform_name)
        if not staged_exe.is_file():
            raise FileNotFoundError(f"Expected Python executable missing after extraction: {staged_exe}")

        if out_dir.exists():
            shutil.rmtree(out_dir)
        shutil.move(str(stage_dir), str(out_dir))

    return {
        "status": "downloaded",
        "platform": platform_name,
        "triple": triple,
        "releaseTag": release_json.get("tag_name", release_tag),
        "asset": asset_name,
        "sha256": actual_sha,
        "outDir": str(out_dir),
        "executablePath": str(exe_path),
        "prune": prune_stats,
    }


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Fetch and prune Astral python-build-standalone Python 3.12 runtime."
    )
    parser.add_argument(
        "--platform",
        choices=tuple(PLATFORM_TRIPLES.keys()),
        default=None,
        help="Target platform (default: auto-detect host)",
    )
    parser.add_argument("--python-version", default="3.12", help="Python minor or patch version (default: 3.12)")
    parser.add_argument("--release-tag", default="latest", help="GitHub release tag or 'latest' (default: latest)")
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=None,
        help="Output directory (default: runtime/python-standalone/<platform>)",
    )
    parser.add_argument("--dry-run", action="store_true", help="Print planned target and exit without network/disk I/O")
    parser.add_argument("--force", action="store_true", help="Re-download and overwrite an existing runtime directory")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    target_platform = args.platform or detect_host_platform()
    repo_root = Path(__file__).resolve().parent.parent
    out_dir = args.out_dir if args.out_dir is not None else (repo_root / "runtime" / "python-standalone" / target_platform)
    summary = fetch_python_standalone(
        platform_name=target_platform,
        python_version=args.python_version,
        release_tag=args.release_tag,
        out_dir=out_dir,
        dry_run=args.dry_run,
        force=args.force,
    )
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
