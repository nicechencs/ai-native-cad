#!/usr/bin/env python3
"""Synchronize OpenCASCADE + occt_bridge dynamic libraries into CMake, Cargo, and release dirs.

Preserves OCCT's LGPL-2.1 dynamic-linking boundary while eliminating missing-DLL runtime
errors (`0xC0000135` on Windows, RPATH load failures on Linux/macOS) immediately after
compiling `cpp/occt-bridge` or Cargo `--features occt-ffi` targets.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import struct
import sys
from collections import deque
from pathlib import Path
from typing import Iterable, Sequence

_WINDOWS_API_SET_PREFIXES = ("api-ms-win-", "ext-ms-win-")
_LINUX_SYSTEM_LIB_PREFIXES = (
    "libc.so",
    "libm.so",
    "libdl.so",
    "libpthread.so",
    "librt.so",
    "ld-linux",
    "libresolv.so",
    "libutil.so",
    "libanl.so",
    "libcrypt.so",
    "libnss_",
    "libnsl.so",
    "libmvec.so",
)
_MACHO_MAGICS = (
    b"\xcf\xfa\xed\xfe",
    b"\xfe\xed\xfa\xcf",
    b"\xce\xfa\xed\xfe",
    b"\xfe\xed\xfa\xce",
    b"\xca\xfe\xba\xbe",
    b"\xbe\xba\xfe\xca",
)
_EXE_NAMES = {
    "windows": ("cad-cli.exe", "ai-native-cad-desktop.exe"),
    "macos": ("cad-cli", "ai-native-cad-desktop"),
    "linux": ("cad-cli", "ai-native-cad-desktop"),
}


def strip_verbatim_prefix(path: str | Path) -> Path:
    raw = str(path)
    if raw.startswith("\\\\?\\UNC\\"):
        return Path("\\\\" + raw[8:])
    if raw.startswith("\\\\?\\"):
        return Path(raw[4:])
    return Path(raw)


def normalize_target_os(raw: str | None = None) -> str:
    value = (raw or platform.system()).strip().lower()
    if value in {"windows", "win32", "win"}:
        return "windows"
    if value in {"macos", "darwin", "osx"}:
        return "macos"
    if value == "linux":
        return "linux"
    raise ValueError(f"Unsupported target OS: {raw or platform.system()}")


def _bridge_files_present(directory: Path, target_os: str) -> bool:
    if target_os == "windows":
        return (directory / "occt_bridge.dll").is_file()
    if target_os == "macos":
        return (directory / "libocct_bridge.dylib").is_file()
    return (directory / "libocct_bridge.so").is_file()


def discover_bridge_dir(
    repo_root: Path,
    target_os: str,
    explicit_bridge_dir: str | Path | None = None,
) -> Path:
    candidates: list[Path] = []
    if explicit_bridge_dir is not None and str(explicit_bridge_dir).strip():
        candidates.append(strip_verbatim_prefix(explicit_bridge_dir))
    env_dir = os.environ.get("OCCT_BRIDGE_LIB_DIR", "").strip()
    if env_dir:
        candidates.append(strip_verbatim_prefix(env_dir))
    for rel in (
        "build/occt-bridge/Release",
        "build/occt-bridge/RelWithDebInfo",
        "build/occt-bridge/Debug",
        "build/occt-bridge",
        "cpp/occt-bridge/build/Release",
        "cpp/occt-bridge/build/RelWithDebInfo",
        "cpp/occt-bridge/build/Debug",
        "cpp/occt-bridge/build",
    ):
        candidates.append(strip_verbatim_prefix(repo_root / rel))

    for candidate in candidates:
        if candidate.is_dir() and _bridge_files_present(candidate, target_os):
            return candidate
    raise FileNotFoundError(
        "OCCT bridge shared library not found in build/occt-bridge or OCCT_BRIDGE_LIB_DIR."
    )


def candidate_runtime_dirs(
    repo_root: Path,
    bridge_dir: Path,
    explicit_occt_dirs: Sequence[str | Path] = (),
) -> list[Path]:
    raw_dirs: list[Path] = [strip_verbatim_prefix(bridge_dir)]

    def _add_root(root_path: Path) -> None:
        clean = strip_verbatim_prefix(root_path)
        for sub in ("Library/bin", "bin", "lib", "."):
            probe = clean if sub == "." else (clean / sub)
            raw_dirs.append(probe)

    for item in explicit_occt_dirs:
        if str(item).strip():
            _add_root(Path(item))

    env_bin = os.environ.get("OCCT_RUNTIME_BIN_DIR", "").strip()
    if env_bin:
        raw_dirs.append(strip_verbatim_prefix(env_bin))

    env_root = os.environ.get("OCCT_ROOT", "").strip()
    if env_root:
        _add_root(Path(env_root))

    _add_root(repo_root / "cpp" / "occt-prebuilt")

    deduped: list[Path] = []
    seen: set[str] = set()
    for directory in raw_dirs:
        key = str(directory).lower() if os.name == "nt" else str(directory)
        if key not in seen and directory.is_dir():
            seen.add(key)
            deduped.append(directory)
    return deduped


def read_pe_imports(data: bytes) -> list[str]:
    """Parse imported DLL names from a PE / PE32+ image's Import Directory Table."""
    if len(data) < 0x40 or data[:2] != b"MZ":
        return []
    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    if pe_off + 24 > len(data) or data[pe_off : pe_off + 4] != b"PE\x00\x00":
        return []
    num_sections = struct.unpack_from("<H", data, pe_off + 6)[0]
    opt_header_size = struct.unpack_from("<H", data, pe_off + 20)[0]
    opt_off = pe_off + 24
    if opt_off + 2 > len(data):
        return []
    magic = struct.unpack_from("<H", data, opt_off)[0]
    if magic == 0x20B:
        dd_off = opt_off + 112
    elif magic == 0x10B:
        dd_off = opt_off + 96
    else:
        return []
    if dd_off + 12 > len(data):
        return []
    import_rva = struct.unpack_from("<I", data, dd_off + 8)[0]
    if import_rva == 0:
        return []

    sec_table_off = opt_off + opt_header_size
    sections: list[tuple[int, int, int]] = []
    for idx in range(num_sections):
        entry_off = sec_table_off + idx * 40
        if entry_off + 24 > len(data):
            break
        vsize, vaddr, rsize, rptr = struct.unpack_from("<IIII", data, entry_off + 8)
        sections.append((vaddr, max(vsize, rsize), rptr))

    def rva_to_off(rva: int) -> int | None:
        for va, span, raw_ptr in sections:
            if va <= rva < va + span:
                return raw_ptr + (rva - va)
        return None

    desc_off = rva_to_off(import_rva)
    if desc_off is None:
        return []

    names: list[str] = []
    while desc_off + 20 <= len(data):
        orig_first, _ts, _fwd, name_rva, first_thunk = struct.unpack_from("<IIIII", data, desc_off)
        if orig_first == 0 and name_rva == 0 and first_thunk == 0:
            break
        if name_rva != 0:
            name_off = rva_to_off(name_rva)
            if name_off is not None and name_off < len(data):
                nul = data.find(b"\x00", name_off)
                if nul > name_off:
                    names.append(data[name_off:nul].decode("ascii", errors="ignore"))
        desc_off += 20
    return names


def _collect_windows_closure(entry_dll: Path, runtime_dirs: Sequence[Path]) -> list[Path]:
    available: dict[str, Path] = {}
    for directory in runtime_dirs:
        if not directory.is_dir():
            continue
        for entry in sorted(directory.iterdir(), key=lambda p: p.name.lower()):
            if entry.is_file() and entry.name.lower().endswith(".dll"):
                available.setdefault(entry.name.lower(), entry)

    visited: set[str] = {entry_dll.name.lower()}
    resolved: list[Path] = [strip_verbatim_prefix(entry_dll)]
    queue: deque[Path] = deque([entry_dll])

    while queue:
        cur = queue.popleft()
        try:
            raw = cur.read_bytes()
        except OSError:
            continue
        for imp in read_pe_imports(raw):
            lower = imp.lower()
            if lower.startswith(_WINDOWS_API_SET_PREFIXES) or lower in visited:
                continue
            found = available.get(lower)
            if found is not None:
                visited.add(lower)
                clean = strip_verbatim_prefix(found)
                resolved.append(clean)
                queue.append(clean)
    return resolved


def read_elf_needed(data: bytes) -> list[str]:
    """Parse `DT_NEEDED` shared library names from an ELF32/ELF64 image."""
    if len(data) < 52 or data[:4] != b"\x7fELF":
        return []
    ei_class = data[4]
    ei_data = data[5]
    if ei_data == 1:
        endian = "<"
    elif ei_data == 2:
        endian = ">"
    else:
        return []

    sections: list[tuple[int, int, int, int, int]] = []
    if ei_class == 2:
        if len(data) < 64:
            return []
        e_shoff = struct.unpack_from(f"{endian}Q", data, 40)[0]
        e_shentsize, e_shnum = struct.unpack_from(f"{endian}HH", data, 58)
        if e_shoff == 0 or e_shentsize < 64 or e_shnum == 0:
            return []
        for idx in range(e_shnum):
            off = e_shoff + idx * e_shentsize
            if off + 64 > len(data):
                break
            sh_type = struct.unpack_from(f"{endian}I", data, off + 4)[0]
            sh_offset, sh_size = struct.unpack_from(f"{endian}QQ", data, off + 24)
            sh_link = struct.unpack_from(f"{endian}I", data, off + 40)[0]
            sh_entsize = struct.unpack_from(f"{endian}Q", data, off + 56)[0]
            sections.append((sh_type, sh_offset, sh_size, sh_link, sh_entsize))
        dyn_fmt = f"{endian}qQ"
        default_dyn_entsize = 16
    elif ei_class == 1:
        e_shoff = struct.unpack_from(f"{endian}I", data, 32)[0]
        e_shentsize, e_shnum = struct.unpack_from(f"{endian}HH", data, 46)
        if e_shoff == 0 or e_shentsize < 40 or e_shnum == 0:
            return []
        for idx in range(e_shnum):
            off = e_shoff + idx * e_shentsize
            if off + 40 > len(data):
                break
            sh_type = struct.unpack_from(f"{endian}I", data, off + 4)[0]
            sh_offset, sh_size, sh_link = struct.unpack_from(f"{endian}III", data, off + 16)
            sh_entsize = struct.unpack_from(f"{endian}I", data, off + 36)[0]
            sections.append((sh_type, sh_offset, sh_size, sh_link, sh_entsize))
        dyn_fmt = f"{endian}iI"
        default_dyn_entsize = 8
    else:
        return []

    needed: list[str] = []
    for sh_type, sh_offset, sh_size, sh_link, sh_entsize in sections:
        if sh_type != 6 or sh_link >= len(sections):
            continue
        str_type, str_off, str_size, _, _ = sections[sh_link]
        if str_type != 3 or str_off + str_size > len(data):
            continue
        strtab = data[str_off : str_off + str_size]
        entsize = sh_entsize if sh_entsize >= default_dyn_entsize else default_dyn_entsize
        dyn_end = min(len(data), sh_offset + sh_size)
        pos = sh_offset
        while pos + default_dyn_entsize <= dyn_end:
            d_tag, d_val = struct.unpack_from(dyn_fmt, data, pos)
            if d_tag == 0:
                break
            if d_tag == 1 and d_val < len(strtab):
                nul = strtab.find(b"\x00", d_val)
                raw = strtab[d_val : (nul if nul != -1 else len(strtab))]
                name = raw.decode("utf-8", errors="ignore").strip().rsplit("/", 1)[-1]
                if name and name not in needed:
                    needed.append(name)
            pos += entsize
    return needed


def _parse_macho_slice(slice_data: bytes) -> list[str]:
    if len(slice_data) < 28:
        return []
    magic = slice_data[:4]
    if magic == b"\xcf\xfa\xed\xfe":
        endian, hdr_size = "<", 32
    elif magic == b"\xfe\xed\xfa\xcf":
        endian, hdr_size = ">", 32
    elif magic == b"\xce\xfa\xed\xfe":
        endian, hdr_size = "<", 28
    elif magic == b"\xfe\xed\xfa\xce":
        endian, hdr_size = ">", 28
    else:
        return []
    if len(slice_data) < hdr_size:
        return []
    ncmds, sizeofcmds = struct.unpack_from(f"{endian}II", slice_data, 16)
    off = hdr_size
    end = min(len(slice_data), hdr_size + sizeofcmds)
    dylib_cmds = {0xC, 0x80000018, 0x8000001F, 0x20}
    libs: list[str] = []
    for _ in range(ncmds):
        if off + 8 > end:
            break
        cmd, cmdsize = struct.unpack_from(f"{endian}II", slice_data, off)
        if cmdsize < 8 or off + cmdsize > end:
            break
        if cmd in dylib_cmds and cmdsize >= 24:
            name_off = struct.unpack_from(f"{endian}I", slice_data, off + 8)[0]
            if name_off < cmdsize:
                nul = slice_data.find(b"\x00", off + name_off, off + cmdsize)
                raw = slice_data[off + name_off : (nul if nul != -1 else off + cmdsize)]
                lib_path = raw.decode("utf-8", errors="ignore").strip()
                if lib_path and not lib_path.startswith(("/usr/lib/", "/System/Library/")):
                    name = lib_path.rsplit("/", 1)[-1]
                    if name and name not in libs:
                        libs.append(name)
        off += cmdsize
    return libs


def read_macho_dylibs(data: bytes) -> list[str]:
    """Parse loaded non-system dylib basenames from a Mach-O or universal binary."""
    if len(data) < 8:
        return []
    magic = data[:4]
    if magic in (b"\xca\xfe\xba\xbe", b"\xbe\xba\xfe\xca"):
        endian = ">" if magic == b"\xca\xfe\xba\xbe" else "<"
        nfat = struct.unpack_from(f"{endian}I", data, 4)[0]
        libs: list[str] = []
        for idx in range(nfat):
            entry_off = 8 + idx * 20
            if entry_off + 20 > len(data):
                break
            slice_off, slice_size = struct.unpack_from(f"{endian}II", data, entry_off + 8)
            if slice_off + slice_size <= len(data):
                for name in _parse_macho_slice(data[slice_off : slice_off + slice_size]):
                    if name not in libs:
                        libs.append(name)
        return libs
    return _parse_macho_slice(data)


def _collect_linux_closure(entry_so: Path, runtime_dirs: Sequence[Path]) -> list[Path]:
    available: dict[str, Path] = {}
    for directory in runtime_dirs:
        if not directory.is_dir():
            continue
        for entry in sorted(directory.iterdir(), key=lambda p: p.name):
            if entry.is_file() and (entry.name.endswith(".so") or ".so." in entry.name):
                available.setdefault(entry.name, entry)

    try:
        entry_head = entry_so.read_bytes()[:4]
    except OSError:
        entry_head = b""
    if entry_head != b"\x7fELF":
        return _collect_posix_libs(entry_so.parent, runtime_dirs, "linux")

    visited: set[str] = {entry_so.name}
    resolved: list[Path] = [strip_verbatim_prefix(entry_so)]
    queue: deque[Path] = deque([entry_so])
    found_dep = False

    while queue:
        cur = queue.popleft()
        try:
            raw = cur.read_bytes()
        except OSError:
            continue
        for needed in read_elf_needed(raw):
            name = needed.rsplit("/", 1)[-1]
            if any(name.startswith(prefix) for prefix in _LINUX_SYSTEM_LIB_PREFIXES) or name in visited:
                continue
            found = available.get(name)
            if found is not None:
                visited.add(name)
                clean = strip_verbatim_prefix(found)
                resolved.append(clean)
                queue.append(clean)
                found_dep = True

    if not found_dep:
        return _collect_posix_libs(entry_so.parent, runtime_dirs, "linux")
    return resolved


def _collect_macos_closure(entry_dylib: Path, runtime_dirs: Sequence[Path]) -> list[Path]:
    available: dict[str, Path] = {}
    for directory in runtime_dirs:
        if not directory.is_dir():
            continue
        for entry in sorted(directory.iterdir(), key=lambda p: p.name):
            if entry.is_file() and entry.name.endswith(".dylib"):
                available.setdefault(entry.name, entry)

    try:
        entry_head = entry_dylib.read_bytes()[:4]
    except OSError:
        entry_head = b""
    if entry_head not in _MACHO_MAGICS:
        return _collect_posix_libs(entry_dylib.parent, runtime_dirs, "macos")

    visited: set[str] = {entry_dylib.name}
    resolved: list[Path] = [strip_verbatim_prefix(entry_dylib)]
    queue: deque[Path] = deque([entry_dylib])
    found_dep = False

    while queue:
        cur = queue.popleft()
        try:
            raw = cur.read_bytes()
        except OSError:
            continue
        for dep_name in read_macho_dylibs(raw):
            if dep_name in visited:
                continue
            found = available.get(dep_name)
            if found is not None:
                visited.add(dep_name)
                clean = strip_verbatim_prefix(found)
                resolved.append(clean)
                queue.append(clean)
                found_dep = True

    if not found_dep:
        return _collect_posix_libs(entry_dylib.parent, runtime_dirs, "macos")
    return resolved


def _collect_posix_libs(
    bridge_dir: Path,
    runtime_dirs: Sequence[Path],
    target_os: str,
) -> list[Path]:
    def is_shared(name: str) -> bool:
        if target_os == "macos":
            return name.endswith(".dylib")
        return name.endswith(".so") or ".so." in name

    libs: list[Path] = []
    seen: set[str] = set()
    for directory in (bridge_dir, *runtime_dirs):
        if not directory.is_dir():
            continue
        for entry in sorted(directory.iterdir(), key=lambda p: p.name):
            if entry.is_file() and is_shared(entry.name) and entry.name not in seen:
                seen.add(entry.name)
                libs.append(strip_verbatim_prefix(entry))
    return libs


def collect_runtime_libraries(
    bridge_dir: Path,
    runtime_dirs: Sequence[Path],
    target_os: str,
) -> list[Path]:
    if target_os == "windows":
        entry_dll = bridge_dir / "occt_bridge.dll"
        if not entry_dll.is_file():
            return []
        return _collect_windows_closure(entry_dll, runtime_dirs)
    if target_os == "linux":
        entry_so = bridge_dir / "libocct_bridge.so"
        if not entry_so.is_file():
            return []
        return _collect_linux_closure(entry_so, runtime_dirs)
    if target_os == "macos":
        entry_dylib = bridge_dir / "libocct_bridge.dylib"
        if not entry_dylib.is_file():
            return []
        return _collect_macos_closure(entry_dylib, runtime_dirs)
    return _collect_posix_libs(bridge_dir, runtime_dirs, target_os)


def binary_links_occt_bridge(exe_path: Path, target_os: str) -> bool:
    if not exe_path.is_file():
        return False
    try:
        data = exe_path.read_bytes()
    except OSError:
        return False
    if target_os == "windows":
        return any(name.lower() == "occt_bridge.dll" for name in read_pe_imports(data))
    needle = b"libocct_bridge.dylib" if target_os == "macos" else b"libocct_bridge.so"
    return needle in data


def discover_existing_exe_dirs(repo_root: Path, target_os: str) -> list[Path]:
    """Return existing Cargo exe and release bundle directories that link against `occt_bridge`."""
    candidates: list[Path] = [
        repo_root / "target" / "occt-ffi" / "debug",
        repo_root / "target" / "occt-ffi" / "release",
        repo_root / "target" / "debug",
        repo_root / "target" / "release",
        repo_root / "apps" / "desktop" / "src-tauri" / "target" / "debug",
        repo_root / "apps" / "desktop" / "src-tauri" / "target" / "release",
    ]
    dist_release = repo_root / "dist" / "release"
    if dist_release.is_dir():
        for entry in sorted(dist_release.iterdir()):
            if entry.is_dir():
                candidates.append(entry)

    exe_names = _EXE_NAMES[target_os]
    matched: list[Path] = []
    seen: set[str] = set()
    for directory in candidates:
        clean = strip_verbatim_prefix(directory)
        if not clean.is_dir():
            continue
        if any(binary_links_occt_bridge(clean / exe_name, target_os) for exe_name in exe_names):
            key = str(clean).lower() if os.name == "nt" else str(clean)
            if key not in seen:
                seen.add(key)
                matched.append(clean)
    return matched


def _is_up_to_date(src: Path, dst: Path) -> bool:
    try:
        s_stat = src.stat()
        d_stat = dst.stat()
    except OSError:
        return False
    return s_stat.st_size == d_stat.st_size and d_stat.st_mtime_ns >= s_stat.st_mtime_ns


def _same_file(src: Path, dst: Path) -> bool:
    try:
        return src.resolve() == dst.resolve()
    except OSError:
        return False


def sync_libraries_to_dir(
    libs: Sequence[Path],
    dest_dir: Path,
    *,
    also_deps: bool = False,
    dry_run: bool = False,
) -> dict[str, object]:
    clean_dest = strip_verbatim_prefix(dest_dir)
    copied = 0
    skipped = 0
    deps_synced = 0

    if not dry_run:
        clean_dest.mkdir(parents=True, exist_ok=True)
    deps_dir = clean_dest / "deps"
    stage_deps = also_deps and (deps_dir.is_dir() or clean_dest.name in {"debug", "release"})
    if stage_deps and not dry_run:
        deps_dir.mkdir(parents=True, exist_ok=True)

    for src in libs:
        resolved_src = strip_verbatim_prefix(src.resolve())
        dst = clean_dest / src.name
        if _same_file(resolved_src, dst) or _is_up_to_date(resolved_src, dst):
            skipped += 1
        else:
            if not dry_run:
                shutil.copy2(resolved_src, dst)
            copied += 1

        if stage_deps:
            deps_dst = deps_dir / src.name
            src_for_deps = dst if dst.is_file() else resolved_src
            if not _is_up_to_date(src_for_deps, deps_dst):
                if not dry_run:
                    if deps_dst.exists():
                        deps_dst.unlink()
                    try:
                        os.link(src_for_deps, deps_dst)
                    except OSError:
                        shutil.copy2(src_for_deps, deps_dst)
                deps_synced += 1

    return {
        "dest": str(clean_dest),
        "total_libs": len(libs),
        "copied": copied,
        "skipped": skipped,
        "deps_synced": deps_synced,
    }


def _parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Sync OpenCASCADE + occt_bridge dynamic libraries into exe/release directories."
    )
    parser.add_argument("--bridge-dir", type=str, default=None, help="Directory containing occt_bridge DLL/SO/DYLIB.")
    parser.add_argument(
        "--occt-dir",
        action="append",
        default=[],
        help="Additional OpenCASCADE root or bin/lib directory to scan (repeatable).",
    )
    parser.add_argument(
        "--dest",
        action="append",
        default=[],
        help="Destination exe/release directory to receive runtime libraries (repeatable).",
    )
    parser.add_argument(
        "--sync-existing-targets",
        action="store_true",
        help="Auto-discover existing OCCT-linked Cargo exe/release directories in the repo and sync them.",
    )
    parser.add_argument(
        "--also-deps",
        action="store_true",
        help="Also link/copy runtime libraries into `<dest>/deps` for Cargo test binaries.",
    )
    parser.add_argument(
        "--target-os",
        choices=["windows", "linux", "macos"],
        default=None,
        help="Override target OS detection.",
    )
    parser.add_argument("--dry-run", action="store_true", help="Compute closure and destinations without copying files.")
    parser.add_argument("--print-paths", action="store_true", help="Print resolved runtime library paths one per line and exit.")
    parser.add_argument("--json", action="store_true", help="Emit JSON summary to stdout.")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = _parse_args(argv)
    repo_root = strip_verbatim_prefix(Path(__file__).resolve().parents[1])
    target_os = normalize_target_os(args.target_os)

    bridge_dir = discover_bridge_dir(repo_root, target_os, explicit_bridge_dir=args.bridge_dir)
    runtime_dirs = candidate_runtime_dirs(repo_root, bridge_dir, explicit_occt_dirs=args.occt_dir)
    libs = collect_runtime_libraries(bridge_dir, runtime_dirs, target_os)
    if not libs:
        raise FileNotFoundError(f"No runtime libraries collected from {bridge_dir}")
    if args.print_paths:
        for item in libs:
            print(strip_verbatim_prefix(item))
        return 0

    destinations: list[tuple[Path, bool]] = []
    seen_dests: set[str] = set()

    def _add_dest(path_obj: Path, use_deps: bool) -> None:
        clean = strip_verbatim_prefix(path_obj)
        key = str(clean).lower() if os.name == "nt" else str(clean)
        if key not in seen_dests:
            seen_dests.add(key)
            destinations.append((clean, use_deps))

    for raw_dest in args.dest:
        if str(raw_dest).strip():
            _add_dest(Path(raw_dest), bool(args.also_deps))

    if args.sync_existing_targets:
        for exe_dir in discover_existing_exe_dirs(repo_root, target_os):
            _add_dest(exe_dir, (exe_dir / "deps").is_dir() or bool(args.also_deps))

    if not destinations:
        _add_dest(bridge_dir, False)

    results = [
        sync_libraries_to_dir(libs, dest_path, also_deps=use_deps, dry_run=bool(args.dry_run))
        for dest_path, use_deps in destinations
    ]
    summary = {
        "status": "ok",
        "target_os": target_os,
        "bridge_dir": str(bridge_dir),
        "library_count": len(libs),
        "dry_run": bool(args.dry_run),
        "destinations": results,
    }
    if args.json:
        print(json.dumps(summary, indent=2, ensure_ascii=False))
    else:
        for item in results:
            print(
                f"[OCCT-SYNC] {item['dest']}: total={item['total_libs']} "
                f"copied={item['copied']} skipped={item['skipped']} deps={item['deps_synced']}"
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
