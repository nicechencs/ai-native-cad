#!/usr/bin/env python3
"""Stage bundled runtime assets and generate a Tauri v2 release config overlay.

This script prepares `apps/desktop/src-tauri/.bundle-stage/` so `tauri build`
produces formal cross-platform installers (Windows NSIS, macOS .app/.dmg/.app.tar.gz,
Linux AppImage) that include:
  - `cad-cli` (CLI + daemon)
  - `services/cad-agent/` (AI multi-agent orchestrator)
  - `fonts/` (static PDF fonts when available)
  - `occt_bridge` + OCCT 7.9+ LGPL-2.1 dynamic libraries (when --with-occt)
  - `plugins.updater` public key & GitHub Releases endpoint configuration

It can also normalize built Tauri installer and `.sig` filenames (removing spaces
and tagging architecture) via `--collect-bundles` before uploading to GitHub Releases.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import math
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Iterable

try:
    import tomllib
except ModuleNotFoundError:
    raise SystemExit("stage-tauri-bundle.py requires Python 3.11 or later") from None

REPO_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_GITHUB_REPO = "nicechencs/ai-native-cad"
SEMVER_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)*$")
TARGET_OS_ARCH_MAP = {
    "windows": "windows-x64",
    "macos": "macos-arm64",
    "linux": "linux-x64",
}


def normalize_platform(raw: str | None) -> str:
    if raw:
        lowered = raw.strip().lower()
        if lowered in {"windows", "win", "win32"}:
            return "windows"
        if lowered in {"macos", "darwin", "osx"}:
            return "macos"
        if lowered in {"linux"}:
            return "linux"
        raise ValueError(f"Unsupported platform: {raw}")
    system = platform.system().lower()
    if system == "windows":
        return "windows"
    if system == "darwin":
        return "macos"
    if system == "linux":
        return "linux"
    raise ValueError(f"Unsupported host platform: {platform.system()}")


def normalize_version(raw: str) -> str:
    cleaned = raw.strip()
    if cleaned.startswith("v"):
        cleaned = cleaned[1:]
    if not SEMVER_RE.match(cleaned):
        raise ValueError(f"Invalid semantic version: {raw!r}")
    return cleaned


def read_repo_version(repo_root: Path) -> str:
    pkg = json.loads((repo_root / "package.json").read_text(encoding="utf-8"))
    return normalize_version(str(pkg["version"]))


def strip_verbatim_prefix(raw: str | Path) -> str:
    text = str(raw).strip()
    if text.startswith("\\\\?\\UNC\\"):
        return "\\\\" + text[len("\\\\?\\UNC\\"):]
    if text.startswith("\\\\?\\"):
        return text[len("\\\\?\\"):]
    return text


def _resolve_env_path(raw: str, repo_root: Path) -> Path:
    path = Path(strip_verbatim_prefix(raw))
    return path if path.is_absolute() else (repo_root / path)


def resolve_cad_cli(
    repo_root: Path,
    profile: str,
    target_os: str,
    explicit: Path | None,
    *,
    with_occt: bool = False,
) -> Path:
    if explicit is not None:
        if not explicit.is_file():
            raise FileNotFoundError(f"cad-cli binary not found: {explicit}")
        return explicit
    exe = ".exe" if target_os == "windows" else ""
    candidates: list[Path] = []
    cargo_target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if cargo_target:
        target_root = _resolve_env_path(cargo_target, repo_root)
        if with_occt:
            candidates.append(target_root / "occt-ffi" / profile / f"cad-cli{exe}")
        candidates.append(target_root / profile / f"cad-cli{exe}")
    if with_occt:
        candidates.append(repo_root / "target" / "occt-ffi" / profile / f"cad-cli{exe}")
    repo_candidate = repo_root / "target" / profile / f"cad-cli{exe}"
    candidates.append(repo_candidate)
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(
        f"Missing cad-cli binary at {candidates[0]}. Build cad-cli before staging Tauri bundle."
    )


_NATIVE_BRIDGE_MAGICS: dict[str, tuple[bytes, ...]] = {
    "windows": (b"MZ",),
    "linux": (b"\x7fELF",),
    "macos": (
        b"\xcf\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xce\xfa\xed\xfe",
        b"\xfe\xed\xfa\xce",
        b"\xca\xfe\xba\xbe",
        b"\xbe\xba\xfe\xca",
    ),
}


def _load_sync_occt_module():
    sync_script = Path(__file__).with_name("sync-occt-runtime.py")
    if not sync_script.is_file():
        return None
    spec = importlib.util.spec_from_file_location("_stage_sync_occt_runtime", sync_script)
    if spec is None or spec.loader is None:
        return None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def resolve_occt_libraries(
    repo_root: Path,
    profile: str,
    target_os: str,
    bridge_lib_dir: Path | None = None,
) -> tuple[Path, list[Path]]:
    env_runtime_bin = os.environ.get("OCCT_RUNTIME_BIN_DIR", "").strip()
    env_occt_root = os.environ.get("OCCT_ROOT", "").strip()
    raw_runtime_dirs: list[Path] = []
    if env_runtime_bin:
        raw_runtime_dirs.append(_resolve_env_path(env_runtime_bin, repo_root))
    if env_occt_root:
        occt_root = _resolve_env_path(env_occt_root, repo_root)
        if target_os == "windows":
            raw_runtime_dirs.extend([occt_root / "Library" / "bin", occt_root / "bin", occt_root])
        else:
            raw_runtime_dirs.extend([occt_root / "lib", occt_root / "bin", occt_root])

    if target_os == "windows":
        bridge_name = "occt_bridge.dll"
        if not raw_runtime_dirs:
            raw_runtime_dirs = [
                repo_root / "cpp" / "occt-prebuilt" / "Library" / "bin",
                repo_root / "cpp" / "occt-prebuilt",
            ]
        lib_matcher = lambda p: p.is_file() and p.name.lower().endswith(".dll")
    elif target_os == "macos":
        bridge_name = "libocct_bridge.dylib"
        if not raw_runtime_dirs:
            raw_runtime_dirs = [repo_root / "cpp" / "occt-prebuilt" / "lib"]
        lib_matcher = lambda p: p.is_file() and p.name.endswith(".dylib")
    else:
        bridge_name = "libocct_bridge.so"
        if not raw_runtime_dirs:
            raw_runtime_dirs = [repo_root / "cpp" / "occt-prebuilt" / "lib"]
        lib_matcher = lambda p: p.is_file() and (p.name.endswith(".so") or ".so." in p.name)

    runtime_dirs: list[Path] = []
    for directory in raw_runtime_dirs:
        if directory not in runtime_dirs:
            runtime_dirs.append(directory)

    profile_title = "Release" if profile == "release" else "Debug"
    candidate_dirs: list[Path] = []
    if bridge_lib_dir is not None:
        candidate_dirs.append(bridge_lib_dir)
    env_dir = os.environ.get("OCCT_BRIDGE_LIB_DIR", "").strip()
    if env_dir:
        candidate_dirs.append(_resolve_env_path(env_dir, repo_root))
    candidate_dirs.extend(
        [
            repo_root / "build" / "occt-bridge" / profile_title,
            repo_root / "build" / "occt-bridge" / profile,
            repo_root / "build" / "occt-bridge" / "Release",
            repo_root / "build" / "occt-bridge" / "RelWithDebInfo",
            repo_root / "build" / "occt-bridge" / "Debug",
            repo_root / "build" / "occt-bridge",
            repo_root / "cpp" / "occt-bridge" / "build" / profile_title,
            repo_root / "cpp" / "occt-bridge" / "build" / "Release",
            repo_root / "cpp" / "occt-bridge" / "build",
            *runtime_dirs,
        ]
    )

    bridge_path: Path | None = None
    for directory in candidate_dirs:
        probe = directory / bridge_name
        if probe.is_file():
            bridge_path = probe
            break
    if bridge_path is None:
        raise FileNotFoundError(
            f"OCCT bridge library {bridge_name} not found. Build cpp/occt-bridge or set OCCT_BRIDGE_LIB_DIR."
        )

    try:
        head = bridge_path.read_bytes()[:4]
    except OSError:
        head = b""
    is_native_binary = any(head.startswith(magic) for magic in _NATIVE_BRIDGE_MAGICS.get(target_os, ()))
    if is_native_binary:
        sync_mod = _load_sync_occt_module()
        if sync_mod is not None:
            closure_dirs: list[Path] = []
            for d in (bridge_path.parent, *runtime_dirs):
                if d not in closure_dirs:
                    closure_dirs.append(d)
            closure = sync_mod.collect_runtime_libraries(bridge_path.parent, closure_dirs, target_os)
            closure_libs = [
                p
                for p in closure
                if (p.name.lower() != bridge_name.lower() if target_os == "windows" else p.name != bridge_name)
            ]
            if closure_libs:
                return bridge_path, closure_libs

    runtime_libs: list[Path] = []
    seen_names: set[str] = {bridge_name.lower()}
    for directory in runtime_dirs:
        if not directory.is_dir():
            continue
        for entry in sorted(directory.iterdir(), key=lambda item: item.name):
            if not lib_matcher(entry):
                continue
            key = entry.name.lower() if target_os == "windows" else entry.name
            if key in seen_names:
                continue
            seen_names.add(key)
            runtime_libs.append(entry)

    if not runtime_libs:
        joined = ", ".join(str(d) for d in runtime_dirs)
        raise FileNotFoundError(f"No OCCT runtime libraries found under: {joined}")
    return bridge_path, runtime_libs


def copy_cad_agent(repo_root: Path, dest_root: Path) -> Path:
    src_pkg = repo_root / "services" / "cad-agent" / "src" / "cad_agent"
    if not (src_pkg / "cli.py").is_file():
        raise FileNotFoundError(f"cad_agent.cli source not found at {src_pkg / 'cli.py'}")
    dest_pkg = dest_root / "services" / "cad-agent" / "src" / "cad_agent"
    shutil.copytree(
        src_pkg,
        dest_pkg,
        ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo", ".pytest_cache"),
        dirs_exist_ok=True,
    )
    pyproject = repo_root / "services" / "cad-agent" / "pyproject.toml"
    if pyproject.is_file():
        shutil.copy2(pyproject, dest_root / "services" / "cad-agent" / "pyproject.toml")
    return dest_pkg


def copy_python_sdk(repo_root: Path, dest_root: Path) -> Path:
    src_pkg = repo_root / "packages" / "python-sdk" / "src" / "aicad"
    if not (src_pkg / "__init__.py").is_file():
        raise FileNotFoundError(f"aicad SDK package not found at {src_pkg / '__init__.py'}")
    dest_pkg = dest_root / "packages" / "python-sdk" / "src" / "aicad"
    shutil.copytree(
        src_pkg,
        dest_pkg,
        ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo", ".pytest_cache"),
        dirs_exist_ok=True,
    )
    pyproject = repo_root / "packages" / "python-sdk" / "pyproject.toml"
    if pyproject.is_file():
        shutil.copy2(pyproject, dest_root / "packages" / "python-sdk" / "pyproject.toml")
    return dest_pkg


def copy_materials_catalog(repo_root: Path, dest_root: Path) -> Path:
    src_materials = repo_root / "schemas" / "materials.json"
    if not src_materials.is_file():
        raise FileNotFoundError(f"Materials catalog not found at {src_materials}")
    dest_materials = dest_root / "schemas" / "materials.json"
    dest_materials.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src_materials, dest_materials)
    return dest_materials


def copy_locales_catalog(repo_root: Path, dest_root: Path) -> int:
    """Copy locales/manifest.json, terminology.json, and locale JSON catalogs into dest_root/locales."""
    src_locales = repo_root / "locales"
    src_manifest = src_locales / "manifest.json"
    if not src_manifest.is_file():
        raise FileNotFoundError(f"Locales manifest not found at {src_manifest}")
    dest_locales = dest_root / "locales"
    dest_locales.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src_manifest, dest_locales / "manifest.json")
    copied = 1
    src_terminology = src_locales / "terminology.json"
    if src_terminology.is_file():
        shutil.copy2(src_terminology, dest_locales / "terminology.json")
        copied += 1
    for entry in sorted(src_locales.iterdir(), key=lambda p: p.name):
        if not entry.is_dir():
            continue
        for json_file in sorted(entry.glob("*.json"), key=lambda p: p.name):
            if json_file.is_file():
                dst = dest_locales / entry.name / json_file.name
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(json_file, dst)
                copied += 1
    return copied


def resolve_pdf_requirements(repo_root: Path) -> list[str]:
    pyproject = Path("services/cad-agent/pyproject.toml")
    try:
        with (repo_root / pyproject).open("rb") as handle:
            data = tomllib.load(handle)
    except OSError as exc:
        raise ValueError(f"Cannot read {pyproject.as_posix()}: {exc.strerror}") from None
    except (tomllib.TOMLDecodeError, UnicodeDecodeError) as exc:
        raise ValueError(f"Invalid TOML in {pyproject.as_posix()}: {exc}") from None

    try:
        pdf_deps = data["project"]["optional-dependencies"]["pdf"]
    except (KeyError, TypeError):
        pdf_deps = None
    if not isinstance(pdf_deps, list) or not pdf_deps or not all(
        isinstance(item, str) and item.strip() and "\n" not in item and "\r" not in item
        for item in pdf_deps
    ):
        raise ValueError(
            f"{pyproject.as_posix()} must define [project.optional-dependencies].pdf "
            "as a non-empty list of single-line requirement strings"
        )
    return pdf_deps


def _detect_bundled_python_version(python_dest: Path, target_os: str) -> tuple[str, bool]:
    if target_os == "windows":
        py_exe = python_dest / "python.exe"
    else:
        py3 = python_dest / "bin" / "python3"
        py_exe = py3 if py3.is_file() else (python_dest / "bin" / "python")
    if py_exe.is_file():
        try:
            if py_exe.stat().st_size >= 4096:
                proc = subprocess.run(
                    [str(py_exe), "-c", "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')"],
                    capture_output=True,
                    text=True,
                    timeout=15,
                    check=False,
                )
                ver = proc.stdout.strip()
                if proc.returncode == 0 and re.fullmatch(r"\d+\.\d+", ver):
                    return ver, True
        except OSError:
            pass
    unix_lib = python_dest / "lib"
    if unix_lib.is_dir():
        for child in sorted(unix_lib.iterdir(), key=lambda p: p.name):
            if child.is_dir() and re.fullmatch(r"python3\.\d+", child.name):
                return child.name[len("python"):], False
    return "3.12", False


def _bundled_site_packages_dir(python_dest: Path, target_os: str, py_version: str) -> Path:
    if target_os == "windows":
        return python_dest / "Lib" / "site-packages"
    return python_dest / "lib" / f"python{py_version}" / "site-packages"


def _has_pdf_deps(site_dir: Path) -> bool:
    has_fitz = (site_dir / "fitz").is_dir() or (site_dir / "fitz.py").is_file()
    has_pil = (site_dir / "PIL").is_dir()
    return has_fitz and has_pil


def _write_bundle_pth(site_dir: Path, dest_root: Path) -> Path:
    site_dir.mkdir(parents=True, exist_ok=True)
    agent_rel = Path(os.path.relpath(dest_root / "services" / "cad-agent" / "src", site_dir)).as_posix()
    sdk_rel = Path(os.path.relpath(dest_root / "packages" / "python-sdk" / "src", site_dir)).as_posix()
    pth_path = site_dir / "aicad_bundle.pth"
    pth_path.write_text(f"{agent_rel}\n{sdk_rel}\n", encoding="utf-8")
    return pth_path


def _pip_platform_for_os(target_os: str) -> str:
    if target_os == "windows":
        return "win_amd64"
    if target_os == "macos":
        return "macosx_14_0_arm64"
    return "manylinux_2_28_x86_64"


def _find_pip_python() -> str:
    raw_candidates: list[str] = [sys.executable]
    py_loc = os.environ.get("pythonLocation", "").strip()
    if py_loc:
        py_loc_dir = Path(py_loc)
        rel_names = ("python.exe", "bin/python3") if os.name == "nt" else ("bin/python3", "python.exe")
        for rel in rel_names:
            cand = py_loc_dir / rel
            if cand.is_file():
                raw_candidates.append(str(cand))
    for name in ("python3", "python"):
        found = shutil.which(name)
        if found:
            raw_candidates.append(found)
    exe_names = ("python.exe", "python3.exe") if os.name == "nt" else ("python3", "python")
    for entry in os.environ.get("PATH", "").split(os.pathsep):
        if not entry:
            continue
        directory = Path(entry)
        for exe_name in exe_names:
            cand = directory / exe_name
            if cand.is_file():
                raw_candidates.append(str(cand))

    candidates: list[str] = []
    seen: set[str] = set()
    for candidate in raw_candidates:
        norm = os.path.normcase(os.path.abspath(candidate)) if os.name == "nt" else os.path.abspath(candidate)
        if norm not in seen:
            seen.add(norm)
            candidates.append(candidate)

    for candidate in candidates:
        try:
            probe = subprocess.run(
                [candidate, "-m", "pip", "--version"],
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )
        except OSError:
            continue
        if probe.returncode == 0:
            return candidate
    raise RuntimeError("No Python interpreter with pip available to stage [pdf] dependencies.")


def stage_python_deps(
    repo_root: Path,
    dest_root: Path,
    *,
    target_os: str,
    bundled_python: bool,
    python_deps_dir: Path | None = None,
    wheelhouse: Path | None = None,
    skip_python_deps: bool = False,
    require_python_deps: bool = False,
) -> tuple[bool, str]:
    if skip_python_deps and require_python_deps:
        raise ValueError("Pass only one of --skip-python-deps or --require-python-deps.")
    env_deps_dir = os.environ.get("CAD_PYTHON_DEPS_DIR", "").strip()
    resolved_deps_dir = python_deps_dir
    if resolved_deps_dir is None and env_deps_dir:
        resolved_deps_dir = _resolve_env_path(env_deps_dir, repo_root)
    elif resolved_deps_dir is not None and not resolved_deps_dir.is_absolute():
        resolved_deps_dir = repo_root / resolved_deps_dir

    env_wheelhouse = os.environ.get("CAD_PYTHON_WHEELHOUSE", "").strip()
    resolved_wheelhouse = wheelhouse
    if resolved_wheelhouse is None and env_wheelhouse:
        resolved_wheelhouse = _resolve_env_path(env_wheelhouse, repo_root)
    elif resolved_wheelhouse is not None and not resolved_wheelhouse.is_absolute():
        resolved_wheelhouse = repo_root / resolved_wheelhouse
    elif resolved_wheelhouse is None:
        default_wh = repo_root / "runtime" / "python-wheelhouse"
        if default_wh.is_dir() and any(default_wh.glob("*.whl")):
            resolved_wheelhouse = default_wh

    py_version = "3.12"
    is_runnable_python = False
    if bundled_python:
        python_dest = dest_root / "python"
        py_version, is_runnable_python = _detect_bundled_python_version(python_dest, target_os)
        target_site = _bundled_site_packages_dir(python_dest, target_os, py_version)
        _write_bundle_pth(target_site, dest_root)
    else:
        if skip_python_deps or (
            resolved_deps_dir is None and resolved_wheelhouse is None and not require_python_deps
        ):
            return False, "skipped_no_python"
        target_site = dest_root / "python-deps"

    if skip_python_deps:
        return False, "skipped_flag"

    if resolved_deps_dir is not None:
        if not resolved_deps_dir.is_dir():
            raise FileNotFoundError(f"Python deps directory not found: {resolved_deps_dir}")
        target_site.mkdir(parents=True, exist_ok=True)
        shutil.copytree(
            resolved_deps_dir,
            target_site,
            ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo", ".pytest_cache"),
            dirs_exist_ok=True,
        )
        if not _has_pdf_deps(target_site):
            raise RuntimeError(
                f"Staged Python deps from {resolved_deps_dir} are missing 'fitz' or 'PIL' in {target_site}"
            )
        return True, "deps_dir"

    if _has_pdf_deps(target_site):
        return True, "already_present"

    if bundled_python and not is_runnable_python and resolved_wheelhouse is None and not require_python_deps:
        return False, "skipped_stub_python"

    reqs = resolve_pdf_requirements(repo_root)
    target_site.mkdir(parents=True, exist_ok=True)
    pip_python = _find_pip_python()
    abi_tag = f"cp{py_version.replace('.', '')}"
    pip_platform = _pip_platform_for_os(target_os)
    pip_cmd = [
        pip_python,
        "-m",
        "pip",
        "install",
        "--disable-pip-version-check",
        "--only-binary",
        ":all:",
        "--python-version",
        py_version,
        "--platform",
        pip_platform,
        "--implementation",
        "cp",
        "--abi",
        abi_tag,
        "--upgrade",
        "--target",
        str(target_site),
    ]
    method = "pip"
    if resolved_wheelhouse is not None:
        if not resolved_wheelhouse.is_dir():
            raise FileNotFoundError(f"Python wheelhouse directory not found: {resolved_wheelhouse}")
        pip_cmd.extend(["--no-index", "--find-links", str(resolved_wheelhouse)])
        method = "wheelhouse"
    pip_cmd.extend(reqs)

    completed = subprocess.run(
        pip_cmd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=300,
        check=False,
    )
    if completed.returncode != 0:
        raise RuntimeError(
            f"Failed to install Python [pdf] dependencies ({method}) into {target_site}:\n"
            f"{completed.stdout}\n{completed.stderr}"
        )
    if not _has_pdf_deps(target_site):
        raise RuntimeError(
            f"Python [pdf] dependency installation completed ({method}) but 'fitz' or 'PIL' is still missing in {target_site}"
        )
    return True, method


def copy_file_dereference(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    # Follow symlinks so bundled shared libraries inside installers are concrete files.
    shutil.copy2(src.resolve(), dst)


def _count_files(directory: Path) -> int:
    if not directory.is_dir():
        return 0
    return sum(1 for item in directory.rglob("*") if item.is_file())


def copy_docs(repo_root: Path, dest_root: Path) -> int:
    """Copy public documentation into dest_root/docs, excluding internal/qa dirs."""
    public_docs = repo_root / "docs" / "public"
    fallback_docs = repo_root / "docs"
    if public_docs.is_dir():
        src_docs = public_docs
    elif fallback_docs.is_dir():
        src_docs = fallback_docs
    else:
        return 0

    dest_docs = dest_root / "docs"
    shutil.copytree(
        src_docs,
        dest_docs,
        ignore=shutil.ignore_patterns("internal", "qa", ".DS_Store", "__pycache__", "*.pyc", "*.pyo"),
        dirs_exist_ok=True,
    )
    return _count_files(dest_docs)


def copy_skills(repo_root: Path, dest_root: Path) -> int:
    """Copy skills/aicad-engineering into dest_root/skills/aicad-engineering when present."""
    src_skills = repo_root / "skills" / "aicad-engineering"
    if not src_skills.is_dir():
        return 0
    dest_skills = dest_root / "skills" / "aicad-engineering"
    shutil.copytree(
        src_skills,
        dest_skills,
        ignore=shutil.ignore_patterns("__pycache__", ".DS_Store", "*.pyc", "*.pyo"),
        dirs_exist_ok=True,
    )
    return _count_files(dest_skills)


def copy_legal_docs(repo_root: Path, dest_root: Path) -> int:
    """Copy LICENSE, CHANGELOG.md, and THIRD_PARTY_NOTICES.md when present."""
    copied = 0
    for rel in ("LICENSE", "CHANGELOG.md", "THIRD_PARTY_NOTICES.md"):
        src = repo_root / rel
        if not src.is_file():
            continue
        dst = dest_root / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
        copied += 1
    return copied


def copy_starter_examples(repo_root: Path, dest_root: Path) -> int:
    """Copy lightweight starter .aicad and .kcl examples into dest_root/examples when present."""
    starter_rel_paths = (
        Path("examples/aicad-projects/01_mounting_plate.aicad"),
        Path("examples/aicad-projects/02_flanged_collar.aicad"),
        Path("examples/aicad-projects/README.md"),
        Path("examples/mvp-tier1-plates/01_mounting_plate.kcl"),
        Path("examples/mvp-tier1-plates/02_circular_flange.kcl"),
    )
    copied_root = dest_root / "examples"
    any_copied = False
    for rel in starter_rel_paths:
        src = repo_root / rel
        dst = dest_root / rel
        if src.is_dir():
            shutil.copytree(
                src,
                dst,
                ignore=shutil.ignore_patterns("__pycache__", ".DS_Store", "*.pyc", "*.pyo"),
                dirs_exist_ok=True,
            )
            any_copied = True
        elif src.is_file():
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
            any_copied = True
    return _count_files(copied_root) if any_copied else 0


def _has_python_executable(candidate: Path, target_os: str) -> bool:
    if target_os == "windows":
        return (candidate / "python.exe").is_file()
    return (candidate / "bin" / "python3").is_file() or (candidate / "bin" / "python").is_file()


def resolve_python_runtime(
    repo_root: Path,
    target_os: str,
    explicit_dir: Path | None,
    with_python: bool | None,
) -> Path | None:
    """Resolve a standalone Python 3.12 runtime directory if enabled or auto-detected."""
    if with_python is False:
        return None

    if explicit_dir is not None:
        candidate = explicit_dir if explicit_dir.is_absolute() else (repo_root / explicit_dir)
        if not candidate.is_dir() or not _has_python_executable(candidate, target_os):
            raise FileNotFoundError(
                f"Standalone Python runtime executable not found under explicit dir: {candidate}"
            )
        return candidate

    platform_arch = TARGET_OS_ARCH_MAP.get(target_os)
    runtime_root = repo_root / "runtime" / "python-standalone"
    candidates: list[Path] = []
    if platform_arch:
        candidates.append(runtime_root / platform_arch)
    if runtime_root.is_dir():
        for entry in sorted(runtime_root.iterdir(), key=lambda p: p.name):
            if entry.is_dir() and entry.name.startswith(f"{target_os}-") and entry not in candidates:
                candidates.append(entry)

    for candidate in candidates:
        if candidate.is_dir() and _has_python_executable(candidate, target_os):
            return candidate

    if with_python is True:
        expected = runtime_root / (platform_arch or target_os)
        raise FileNotFoundError(
            f"Standalone Python runtime not found under {expected}. "
            f"Run scripts/fetch-python-standalone.py --platform {platform_arch or target_os} first."
        )
    return None


def copy_python_runtime(src_dir: Path, dest_root: Path, target_os: str) -> Path:
    """Copy a standalone Python runtime into dest_root/python, dereferencing symlinks."""
    dest_dir = dest_root / "python"
    shutil.copytree(
        src_dir,
        dest_dir,
        symlinks=False,
        ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo", ".pytest_cache", ".DS_Store"),
        dirs_exist_ok=True,
    )
    if target_os != "windows":
        bin_dir = dest_dir / "bin"
        if bin_dir.is_dir():
            for entry in bin_dir.iterdir():
                if entry.is_file() and entry.name.startswith("python"):
                    mode = entry.stat().st_mode
                    entry.chmod(mode | 0o755)
    return dest_dir


def _load_pdf_fonts_module():
    script = Path(__file__).with_name("fetch-pdf-fonts.py")
    spec = importlib.util.spec_from_file_location("_stage_pdf_fonts", script)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def stage_tauri_bundle(
    repo_root: Path,
    *,
    target_os: str,
    profile: str = "release",
    with_occt: bool = True,
    with_python: bool | None = None,
    python_runtime_dir: Path | None = None,
    python_deps_dir: Path | None = None,
    wheelhouse: Path | None = None,
    skip_python_deps: bool = False,
    require_python_deps: bool = False,
    with_pdf_fonts: bool | None = None,
    pdf_fonts_dir: Path | None = None,
    cad_cli_path: Path | None = None,
    bridge_lib_dir: Path | None = None,
    version: str | None = None,
    pubkey: str = "",
    endpoint: str = "",
    github_repo: str = DEFAULT_GITHUB_REPO,
    create_updater_artifacts: bool = False,
    skip_before_build: bool = False,
) -> tuple[Path, dict]:
    pdf_fonts = {}
    if with_pdf_fonts is not False:
        fonts_path = (
            _resolve_env_path(str(pdf_fonts_dir), repo_root)
            if pdf_fonts_dir is not None else repo_root / "runtime" / "pdf-fonts"
        )
        required = with_pdf_fonts is True or pdf_fonts_dir is not None
        if required or fonts_path.is_dir():
            font_tools = _load_pdf_fonts_module()
            repo_manifest = repo_root / "assets" / "fonts" / font_tools.MANIFEST
            manifest_path = repo_manifest if repo_manifest.is_file() else None
            pdf_fonts = font_tools.read_font_pack(fonts_path, required=required, manifest_path=manifest_path)

    tauri_dir = repo_root / "apps" / "desktop" / "src-tauri"
    stage_dir = tauri_dir / ".bundle-stage"
    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    resources_dir = stage_dir / "resources"
    resources_dir.mkdir(parents=True, exist_ok=True)
    if pdf_fonts:
        font_tools.write_pack_files(resources_dir / "fonts", pdf_fonts)

    resolved_version = normalize_version(version) if version else read_repo_version(repo_root)
    cli_src = resolve_cad_cli(repo_root, profile, target_os, cad_cli_path, with_occt=with_occt)
    copy_file_dereference(cli_src, resources_dir / cli_src.name)
    copy_cad_agent(repo_root, resources_dir)
    copy_python_sdk(repo_root, resources_dir)
    copy_materials_catalog(repo_root, resources_dir)
    staged_locales_count = copy_locales_catalog(repo_root, resources_dir)
    staged_docs_count = copy_docs(repo_root, resources_dir)
    staged_skills_count = copy_skills(repo_root, resources_dir)
    staged_legal_docs_count = copy_legal_docs(repo_root, resources_dir)
    staged_examples_count = copy_starter_examples(repo_root, resources_dir)
    python_src = resolve_python_runtime(repo_root, target_os, python_runtime_dir, with_python)
    bundled_python = False
    if python_src is not None:
        copy_python_runtime(python_src, resources_dir, target_os)
        bundled_python = True
    staged_python_deps, python_deps_method = stage_python_deps(
        repo_root,
        resources_dir,
        target_os=target_os,
        bundled_python=bundled_python,
        python_deps_dir=python_deps_dir,
        wheelhouse=wheelhouse,
        skip_python_deps=skip_python_deps,
        require_python_deps=require_python_deps,
    )

    linux_appimage_files: dict[str, str] = {}
    staged_libs: list[str] = []
    if with_occt:
        bridge_src, runtime_libs = resolve_occt_libraries(
            repo_root, profile, target_os, bridge_lib_dir=bridge_lib_dir
        )
        all_libs = [bridge_src, *runtime_libs]
        if target_os == "linux":
            linux_lib_dir = stage_dir / "linux-lib"
            linux_lib_dir.mkdir(parents=True, exist_ok=True)
            for lib in all_libs:
                copy_file_dereference(lib, linux_lib_dir / lib.name)
                linux_appimage_files[f"/usr/lib/{lib.name}"] = f".bundle-stage/linux-lib/{lib.name}"
                staged_libs.append(lib.name)
        else:
            for lib in all_libs:
                copy_file_dereference(lib, resources_dir / lib.name)
                staged_libs.append(lib.name)

    if target_os == "windows":
        targets = ["nsis"]
    elif target_os == "macos":
        targets = ["app", "dmg"]
    else:
        targets = ["appimage"]

    resolved_endpoint = endpoint.strip() or (
        f"https://github.com/{github_repo.strip() or DEFAULT_GITHUB_REPO}"
        "/releases/latest/download/latest.json"
    )
    resolved_pubkey = pubkey.strip()
    if not resolved_pubkey:
        base_tauri_conf = tauri_dir / "tauri.conf.json"
        if base_tauri_conf.is_file():
            try:
                base_cfg = json.loads(base_tauri_conf.read_text(encoding="utf-8"))
                resolved_pubkey = str(
                    base_cfg.get("plugins", {}).get("updater", {}).get("pubkey", "")
                ).strip()
            except Exception:
                resolved_pubkey = ""

    bundle_cfg: dict = {
        "active": True,
        "targets": targets,
        "createUpdaterArtifacts": bool(create_updater_artifacts),
        "resources": {
            ".bundle-stage/resources/": "",
        },
    }
    if target_os == "linux" and linux_appimage_files:
        bundle_cfg["linux"] = {
            "appimage": {
                "files": linux_appimage_files,
            }
        }

    overlay: dict = {
        "version": resolved_version,
        "bundle": bundle_cfg,
        "plugins": {
            "updater": {
                "pubkey": resolved_pubkey,
                "endpoints": [resolved_endpoint],
                "windows": {
                    "installMode": "passive",
                },
            }
        },
    }
    if skip_before_build:
        overlay["build"] = {"beforeBuildCommand": ""}

    config_path = stage_dir / "tauri.release.conf.json"
    config_path.write_text(json.dumps(overlay, indent=2) + "\n", encoding="utf-8")

    summary = {
        "platform": target_os,
        "version": resolved_version,
        "withOcct": with_occt,
        "createUpdaterArtifacts": bool(create_updater_artifacts),
        "pubkeyConfigured": bool(resolved_pubkey),
        "endpoint": resolved_endpoint,
        "targets": targets,
        "stagedLibraryCount": len(staged_libs),
        "stagedDocsCount": staged_docs_count,
        "stagedSkillsCount": staged_skills_count,
        "stagedLegalDocsCount": staged_legal_docs_count,
        "stagedExamplesCount": staged_examples_count,
        "stagedSdk": True,
        "stagedMaterials": True,
        "stagedLocalesCount": staged_locales_count,
        "stagedPythonDeps": staged_python_deps,
        "pythonDepsMethod": python_deps_method,
        "bundledPython": bundled_python,
        "bundledPdfFonts": bool(pdf_fonts),
        "configPath": str(config_path),
    }
    (stage_dir / "stage-summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    return config_path, summary


_BUNDLE_SMOKE_CODE = """
import json
import sys
from pathlib import Path

root = Path(sys.argv[1]).resolve()
cli = Path(sys.argv[2])
bundled_python = sys.argv[3] == "bundled"
deps = root / "python-deps"
if not bundled_python:
    sys.path[:0] = [str(path) for path in (
        root / "services/cad-agent/src", root / "packages/python-sdk/src", deps,
    )]

def require_bundled_module(module, directory):
    origin = getattr(module, "__file__", None)
    assert origin and Path(origin).resolve().is_relative_to(directory), (
        f"{module.__name__} was imported from outside the relocated bundle"
    )


import aicad
import cad_agent

for mod in (aicad, cad_agent):
    require_bundled_module(mod, root)

from aicad import EngineeringDocument, RuntimeSession, mm
from cad_agent import drawing_pdf, stdlib_digest

for mod in (drawing_pdf, stdlib_digest):
    require_bundled_module(mod, root)
assert stdlib_digest.default_materials_path().resolve() == root / "schemas/materials.json", "Wrong material catalog"
material_id = "Al-6061-T6"
materials = json.loads(stdlib_digest.build_stdlib_digest(material_id))["materials"]
assert any(row["id"] == material_id for row in materials), "Bundled material lookup failed"

if bundled_python or deps.is_dir():
    import fitz
    import PIL

    site_root = root / "python" if bundled_python else deps
    for mod in (fitz, PIL):
        require_bundled_module(mod, site_root)
    if bundled_python:
        with fitz.open() as pdf:
            pdf.new_page(width=72, height=72).insert_text((10, 20), "aicad-smoke")
            rendered, = drawing_pdf.rasterize_pdf_drawing(pdf.tobytes(), dpi=72)
        assert rendered.png_bytes.startswith(b"\\x89PNG")
        assert "aicad-smoke" in rendered.analysis.extracted_text

work = Path.cwd()
doc = EngineeringDocument("SmokeBox", graph_id="smoke-box")
doc.create_box("SmokeBoxBody", mm(10), mm(20), mm(5), node_id="box_1")
with RuntimeSession(work / "smoke.aicad", workspace=work, cad_cli_bin=cli,
                    headless=True, use_daemon=False) as session:
    assert session.apply(doc.to_commands())["created_nodes"] == ["box_1"]
    report = session.verify()["report"]
l2_status = report["layers"].get("L2_interfaces_constraints")
assert l2_status == "PASS", f"Expected L2 PASS, got {l2_status}"
assert report["overall_status"] in ("PASS", "UNKNOWN"), report
"""


def _smoke_environment(work: Path, libraries: Path, source_roots: tuple[Path, ...]) -> dict[str, str]:
    env = os.environ.copy()
    tool_roots = tuple(
        Path(strip_verbatim_prefix(env[key])).resolve()
        for key in ("VIRTUAL_ENV", "CONDA_PREFIX", "CARGO_HOME", "RUSTUP_HOME")
        if env.get(key, "").strip()
    )
    if sys.prefix != sys.base_prefix:
        tool_roots += (Path(sys.prefix).resolve(),)
    for key in (
        "PYTHONPATH", "PYTHONHOME", "VIRTUAL_ENV", "CONDA_PREFIX", "CARGO", "CARGO_HOME",
        "CARGO_TARGET_DIR", "RUSTUP_HOME", "CAD_CLI_BIN", "AICAD_MATERIALS_PATH", "AICAD_REPO_ROOT",
        "CAD_PDF_FONT_DIR", "CAD_PDF_FONT_PATH", "CAD_PDF_CJK_FONT",
        "OCCT_BRIDGE_LIB_DIR", "OCCT_ROOT", "OCCT_RUNTIME_BIN_DIR", "LD_LIBRARY_PATH", "LD_PRELOAD",
        "DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH", "DYLD_INSERT_LIBRARIES",
    ):
        env.pop(key, None)

    if os.name == "nt":
        # Keep Windows DLL lookup limited to the staged libraries and system directory.
        system_dir = Path(os.environ["SystemRoot"]) / "System32"
        env["PATH"] = os.pathsep.join((str(libraries), str(system_dir)))
    else:
        clean_path = []
        for entry in env.get("PATH", "").split(os.pathsep):
            path = Path(entry)
            if not path.is_absolute():
                continue
            resolved = path.resolve()
            if any(path.is_relative_to(root) or resolved.is_relative_to(root)
                   for root in (*source_roots, *tool_roots)):
                continue
            if (path.parent / "pyvenv.cfg").is_file() or (path.parent / "conda-meta").is_dir():
                continue
            clean_path.append(entry)
        env["PATH"] = os.pathsep.join(clean_path)
        loader_path = "DYLD_LIBRARY_PATH" if sys.platform == "darwin" else "LD_LIBRARY_PATH"
        env[loader_path] = str(libraries)

    env.update(TEMP=str(work), TMP=str(work), TMPDIR=str(work), AICAD_LOG_DIR=str(work / "logs"))
    return env


def smoke_bundle(
    bundle: Path,
    *,
    with_occt: bool,
    with_python: bool | None,
    with_pdf_fonts: bool | None = None,
    library_dir: Path | None = None,
    kcl_examples: Iterable[Path] = (),
    repo_root: Path = REPO_ROOT,
) -> None:
    """Exercise a relocated copy of the staged runtime outside the checkout."""
    repo_root = repo_root.resolve()
    bundle = bundle.resolve()
    library_dir = library_dir.resolve() if library_dir is not None else bundle
    windows = os.name == "nt"
    cli_name = "cad-cli.exe" if windows else "cad-cli"
    if not (bundle / cli_name).is_file():
        raise FileNotFoundError(f"Missing staged {cli_name}")
    if not (bundle / "locales" / "manifest.json").is_file():
        raise FileNotFoundError("Missing staged locales/manifest.json")
    python_path = Path("python/python.exe" if windows else "python/bin/python3")
    if not windows and not (bundle / python_path).is_file():
        python_path = Path("python/bin/python")
    bundled_python = with_python if with_python is not None else (bundle / python_path).is_file()
    if bundled_python and not (bundle / python_path).is_file():
        raise FileNotFoundError("Missing staged standalone Python executable")

    source_roots = (repo_root, REPO_ROOT, bundle, library_dir)
    temp_base = next(
        (base for base in (Path(tempfile.gettempdir()).resolve(), repo_root.parent)
         if not any(base.is_relative_to(root) for root in source_roots)),
        None,
    )
    if temp_base is None:
        raise RuntimeError("No temporary directory available outside the repository and staged bundle")

    with tempfile.TemporaryDirectory(prefix="aicad-bundle-smoke-", dir=temp_base) as neutral_dir:
        work = Path(neutral_dir).resolve()
        relocated = work / "bundle"
        shutil.copytree(bundle, relocated)
        if library_dir.is_relative_to(bundle):
            libraries = relocated / library_dir.relative_to(bundle)
        else:
            libraries = work / "lib"
            shutil.copytree(library_dir, libraries)
        cli = relocated / cli_name
        python = relocated / python_path if bundled_python else Path(sys.executable)
        env = _smoke_environment(work, libraries, source_roots)

        if with_pdf_fonts:
            fonts_dir = relocated / "fonts"
            font_manifest = fonts_dir / "manifest.json"
            font_license = fonts_dir / "THIRD_PARTY_FONT_LICENSES.txt"
            if not font_manifest.is_file() or font_manifest.stat().st_size == 0:
                raise FileNotFoundError(f"Missing or empty PDF font manifest: {bundle / 'fonts' / 'manifest.json'}")
            if not font_license.is_file() or font_license.stat().st_size == 0:
                raise FileNotFoundError(
                    f"Missing or empty PDF font license notice: {bundle / 'fonts' / 'THIRD_PARTY_FONT_LICENSES.txt'}"
                )
            license_text = font_license.read_text(encoding="utf-8")
            if "SIL OPEN FONT LICENSE" not in license_text.upper():
                raise ValueError(
                    f"PDF font license notice must contain SIL OPEN FONT LICENSE: {font_license}"
                )
            font_tools = _load_pdf_fonts_module()
            font_tools.read_font_pack(
                fonts_dir,
                required=True,
                manifest_path=repo_root / "assets" / "fonts" / font_tools.MANIFEST,
            )

        def run(*argv: str, extra_env: dict[str, str] | None = None) -> str:
            run_env = env if extra_env is None else {**env, **extra_env}
            result = subprocess.run(
                argv, cwd=work, env=run_env, capture_output=True, text=True,
                encoding="utf-8", errors="replace", timeout=60,
            )
            if result.returncode != 0:
                raise RuntimeError(
                    f"{Path(argv[0]).name} {argv[1]} exited with {result.returncode}:\n"
                    f"{result.stdout}{result.stderr}"
                )
            return result.stdout

        doctor = json.loads(run(str(cli), "doctor-agent", "--json"))
        if doctor.get("status") != "ok" or (with_occt and not doctor["kernel"]["authoritative"]):
            raise RuntimeError(f"Staged cad-cli doctor-agent failed: {doctor}")
        python_flags = ("-I",) if bundled_python else ("-I", "-S")
        run(str(python), *python_flags, "-B", "-X", "utf8", "-c", _BUNDLE_SMOKE_CODE,
            str(relocated), str(cli), "bundled" if bundled_python else "host")
        run(str(cli), "project", "emit-kcl", "smoke.aicad", "--out", "smoke.kcl", "--json")
        result = json.loads(run(str(cli), "check", "smoke.kcl", "--json"))
        metrics = result["metrics"]
        if (result["status"] != "ok" or metrics["eval_path"] != "graph_evaluator"
                or not metrics["watertight"] or not math.isclose(metrics["volume_mm3"], 1000.0)):
            raise RuntimeError(f"Staged V2 KCL evaluation failed: {result}")
        if with_pdf_fonts:
            run(
                str(cli),
                "drawing",
                "auto-draft",
                "smoke.kcl",
                "--standard",
                "gbt",
                "--pdf-font-mode",
                "embed-subset",
                "--title",
                "Smoke 测试",
                "--out",
                "smoke.drawing.json",
                "--out-pdf",
                "smoke.pdf",
                "--json",
                extra_env={"CAD_PDF_FONT_DIR": str(relocated / "fonts")},
            )
            pdf_path = work / "smoke.pdf"
            if not pdf_path.is_file() or pdf_path.stat().st_size == 0:
                raise RuntimeError("Staged cad-cli drawing auto-draft did not produce smoke.pdf")
            pdf_bytes = pdf_path.read_bytes()
            if not pdf_bytes.startswith(b"%PDF-"):
                raise RuntimeError("Staged cad-cli drawing auto-draft output is not a valid PDF")
            if b"/Subtype /CIDFontType0" in pdf_bytes or (
                b"/FontFile2" not in pdf_bytes and b"/Subtype /Type3" not in pdf_bytes
            ):
                raise RuntimeError("Staged cad-cli drawing auto-draft PDF did not embed bundled font glyphs")
        for example in kcl_examples:
            shutil.copy2(example, work / example.name)
            result = json.loads(run(str(cli), "check", example.name, "--json"))
            if result["status"] != "ok":
                raise RuntimeError(f"Staged cad-cli check failed for {example.name}: {result}")


def sanitize_release_filename(name: str, target_name: str, version: str) -> str:
    """Produce a space-free GitHub Release filename with clear platform tag."""
    safe = re.sub(r"\s+", "-", name.strip())
    lower = safe.lower()
    if lower.endswith(".app.tar.gz.sig"):
        stem = safe[: -len(".app.tar.gz.sig")]
        if target_name.lower() not in lower:
            return f"{stem}_{version}_{target_name}.app.tar.gz.sig"
        return safe
    if lower.endswith(".app.tar.gz"):
        stem = safe[: -len(".app.tar.gz")]
        if target_name.lower() not in lower:
            return f"{stem}_{version}_{target_name}.app.tar.gz"
        return safe
    return safe


def collect_tauri_bundles(
    bundle_root: Path,
    out_dir: Path,
    *,
    target_name: str,
    version: str,
) -> list[Path]:
    """Copy built installers and updater `.sig` files with GitHub-safe filenames."""
    resolved_version = normalize_version(version)
    out_dir.mkdir(parents=True, exist_ok=True)
    patterns: Iterable[str] = (
        "nsis/*-setup.exe",
        "nsis/*-setup.exe.sig",
        "msi/*.msi",
        "msi/*.msi.sig",
        "dmg/*.dmg",
        "macos/*.app.tar.gz",
        "macos/*.app.tar.gz.sig",
        "appimage/*.AppImage",
        "appimage/*.AppImage.sig",
    )
    copied: list[Path] = []
    seen: set[Path] = set()
    for pattern in patterns:
        for src in sorted(bundle_root.glob(pattern)):
            if not src.is_file() or src in seen:
                continue
            seen.add(src)
            dst_name = sanitize_release_filename(src.name, target_name, resolved_version)
            dst = out_dir / dst_name
            shutil.copy2(src, dst)
            copied.append(dst)
    if not copied:
        raise FileNotFoundError(f"No Tauri installer bundles found under {bundle_root}")
    return copied


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Stage assets and config for Tauri v2 release installers.")
    parser.add_argument("--repo-root", type=Path, default=REPO_ROOT)
    parser.add_argument("--platform", default=None, help="Target OS: windows, macos, linux (default: host)")
    parser.add_argument("--profile", choices=("release", "debug"), default="release")
    parser.add_argument("--with-occt", dest="with_occt", action="store_true", default=True)
    parser.add_argument("--without-occt", dest="with_occt", action="store_false")
    parser.add_argument("--with-python", dest="with_python", action="store_true", default=None)
    parser.add_argument("--without-python", dest="with_python", action="store_false")
    parser.add_argument(
        "--python-runtime-dir",
        type=Path,
        default=None,
        help="Explicit standalone Python runtime directory",
    )
    parser.add_argument(
        "--python-deps-dir",
        type=Path,
        default=None,
        help="Pre-staged Python [pdf] dependency directory (default: CAD_PYTHON_DEPS_DIR)",
    )
    parser.add_argument(
        "--wheelhouse",
        type=Path,
        default=None,
        help="Offline wheelhouse directory for [pdf] dependencies (default: CAD_PYTHON_WHEELHOUSE)",
    )
    parser.add_argument(
        "--skip-python-deps",
        action="store_true",
        default=False,
        help="Skip staging [pdf] Python dependencies",
    )
    parser.add_argument(
        "--require-python-deps",
        action="store_true",
        default=False,
        help="Fail if [pdf] Python dependencies cannot be staged",
    )
    font_flags = parser.add_mutually_exclusive_group()
    font_flags.add_argument("--with-pdf-fonts", dest="with_pdf_fonts", action="store_true", default=None,
                            help="Require a local PDF font pack")
    font_flags.add_argument("--without-pdf-fonts", dest="with_pdf_fonts", action="store_false",
                            help="Skip PDF font staging")
    parser.add_argument("--pdf-fonts-dir", type=Path, help="PDF font pack directory (default: runtime/pdf-fonts)")
    parser.add_argument("--cad-cli", type=Path, default=None, help="Explicit path to cad-cli binary")
    parser.add_argument("--bridge-lib-dir", type=Path, default=None, help="Explicit occt_bridge library directory")
    parser.add_argument("--version", default=None, help="Override bundle semver (e.g. 0.2.0 or v0.2.0)")
    parser.add_argument(
        "--pubkey",
        default=os.environ.get("TAURI_SIGNING_PUBLIC_KEY", ""),
        help="Updater minisign public key (default: TAURI_SIGNING_PUBLIC_KEY env)",
    )
    parser.add_argument("--endpoint", default="", help="Explicit updater latest.json URL")
    parser.add_argument(
        "--github-repo",
        default=os.environ.get("GITHUB_REPOSITORY", DEFAULT_GITHUB_REPO),
        help="owner/repo used to derive default GitHub Releases latest.json endpoint",
    )
    parser.add_argument(
        "--create-updater-artifacts",
        action="store_true",
        default=False,
        help="Enable Tauri updater artifact + .sig generation",
    )
    parser.add_argument(
        "--skip-before-build",
        action="store_true",
        default=False,
        help="Clear build.beforeBuildCommand in the overlay when frontend dist is already built",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--print-pdf-requirements",
        action="store_true",
        help="Print cad-agent's [pdf] requirements, one per line",
    )
    parser.add_argument("--json", action="store_true", help="Print PDF requirements as a JSON array")
    mode.add_argument("--smoke-bundle", type=Path, help="Run an isolated staged-bundle smoke check")
    parser.add_argument("--smoke-library-dir", type=Path, help="Override the staged native library directory")
    parser.add_argument(
        "--smoke-kcl", type=Path, action="append", default=[], help="Check an additional standalone KCL file",
    )
    mode.add_argument(
        "--collect-from",
        type=Path,
        default=None,
        help="Collect and normalize built Tauri bundles from this bundle directory instead of staging",
    )
    parser.add_argument("--collect-to", type=Path, default=None, help="Destination directory for --collect-from")
    parser.add_argument("--target-name", default="", help="Target identifier (e.g. macos-arm64) for --collect-from")
    args = parser.parse_args(argv)
    if args.skip_python_deps and args.require_python_deps:
        parser.error("Pass only one of --skip-python-deps or --require-python-deps.")
    if args.json and not args.print_pdf_requirements:
        parser.error("--json requires --print-pdf-requirements.")
    if (args.smoke_library_dir or args.smoke_kcl) and args.smoke_bundle is None:
        parser.error("--smoke-library-dir and --smoke-kcl require --smoke-bundle.")
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.print_pdf_requirements:
        try:
            requirements = resolve_pdf_requirements(args.repo_root)
        except ValueError as exc:
            raise SystemExit(str(exc)) from None
        output = json.dumps(requirements) if args.json else "\n".join(requirements)
        sys.stdout.buffer.write((output + "\n").encode("utf-8"))
        return 0
    if args.smoke_bundle is not None:
        smoke_bundle(
            args.smoke_bundle,
            with_occt=args.with_occt,
            with_python=args.with_python,
            with_pdf_fonts=args.with_pdf_fonts,
            library_dir=args.smoke_library_dir,
            kcl_examples=args.smoke_kcl,
            repo_root=args.repo_root,
        )
        print(f"Verified staged runtime: {args.smoke_bundle.name}")
        return 0
    if args.collect_from is not None:
        if args.collect_to is None:
            raise SystemExit("--collect-to is required when --collect-from is set")
        version = args.version or read_repo_version(args.repo_root.resolve())
        copied = collect_tauri_bundles(
            args.collect_from,
            args.collect_to,
            target_name=args.target_name or normalize_platform(args.platform),
            version=version,
        )
        print(json.dumps({"collected": [str(p) for p in copied]}, indent=2))
        return 0

    target_os = normalize_platform(args.platform)
    _, summary = stage_tauri_bundle(
        args.repo_root.resolve(),
        target_os=target_os,
        profile=args.profile,
        with_occt=args.with_occt,
        with_python=args.with_python,
        python_runtime_dir=args.python_runtime_dir,
        python_deps_dir=args.python_deps_dir,
        wheelhouse=args.wheelhouse,
        skip_python_deps=args.skip_python_deps,
        require_python_deps=args.require_python_deps,
        with_pdf_fonts=args.with_pdf_fonts,
        pdf_fonts_dir=args.pdf_fonts_dir,
        cad_cli_path=args.cad_cli,
        bridge_lib_dir=args.bridge_lib_dir,
        version=args.version,
        pubkey=args.pubkey,
        endpoint=args.endpoint,
        github_repo=args.github_repo,
        create_updater_artifacts=args.create_updater_artifacts,
        skip_before_build=args.skip_before_build,
    )
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
