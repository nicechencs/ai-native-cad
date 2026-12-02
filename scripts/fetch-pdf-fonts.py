#!/usr/bin/env python3
"""Fetch, verify, or stage the static TrueType fonts used by PDF export."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import struct
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "manifest.json"
NOTICE = "THIRD_PARTY_FONT_LICENSES.txt"
REQUIRED_TABLES = ("head", "maxp", "hhea", "hmtx", "loca", "glyf", "cmap")
_DEFAULT_URLOPEN = urllib.request.urlopen


def validate_truetype_glyf_bytes(data: bytes) -> None:
    """Check the SFNT directory and core tables of every face for static TrueType outlines."""
    if data.startswith(b"ttcf"):
        if len(data) < 12:
            raise ValueError("Truncated TrueType collection header")
        version, count = struct.unpack_from(">II", data, 4)
        header_end = 12 + 4 * count + (12 if version == 0x00020000 else 0)
        if version not in (0x00010000, 0x00020000) or count == 0 or header_end > len(data):
            raise ValueError("Invalid TrueType collection header")
        offsets = struct.unpack_from(f">{count}I", data, 12)
        if any(offset < header_end for offset in offsets):
            raise ValueError("Invalid face offset in TrueType collection")
    else:
        offsets = (0,)

    for offset in offsets:
        tag = data[offset:offset + 4]
        if tag == b"OTTO":
            raise ValueError("CFF/OpenType (OTTO) outlines are unsupported; expected TrueType glyf")
        if tag not in (b"\x00\x01\x00\x00", b"true"):
            raise ValueError(f"Invalid TrueType SFNT tag: {tag!r}")
        if offset + 12 > len(data):
            raise ValueError("Truncated TrueType SFNT header")
        count, = struct.unpack_from(">H", data, offset + 4)
        start = offset + 12
        end = start + 16 * count
        if end > len(data):
            raise ValueError("Truncated TrueType table directory")
        tables: dict[bytes, tuple[int, int]] = {}
        for table, _, position, length in struct.iter_unpack(">4sIII", memoryview(data)[start:end]):
            if table in tables:
                raise ValueError(f"Duplicate TrueType table: {table!r}")
            if position + length > len(data) or (length and position < end and position + length > offset):
                raise ValueError(f"Invalid TrueType table range: {table!r}")
            tables[table] = (position, length)
        if tables.keys() & {b"CFF ", b"CFF2"}:
            raise ValueError("CFF outlines are unsupported; expected TrueType glyf")
        if b"fvar" in tables:
            raise ValueError("Variable fonts are unsupported; expected a static TrueType font")
        missing = [table for table in REQUIRED_TABLES if table.encode("ascii") not in tables]
        if missing:
            raise ValueError(f"Missing required TrueType tables: {', '.join(missing)}")

        head_pos, head_len = tables[b"head"]
        if head_len < 54:
            raise ValueError("Truncated TrueType head table")
        units_per_em, = struct.unpack_from(">H", data, head_pos + 18)
        if units_per_em == 0:
            raise ValueError("Invalid TrueType head unitsPerEm (0)")
        index_to_loc_format, = struct.unpack_from(">h", data, head_pos + 50)
        if index_to_loc_format not in (0, 1):
            raise ValueError(f"Invalid TrueType indexToLocFormat: {index_to_loc_format}")

        maxp_pos, maxp_len = tables[b"maxp"]
        if maxp_len < 6:
            raise ValueError("Truncated TrueType maxp table")
        num_glyphs, = struct.unpack_from(">H", data, maxp_pos + 4)
        if num_glyphs == 0:
            raise ValueError("Invalid TrueType maxp numGlyphs (0)")

        _, hhea_len = tables[b"hhea"]
        if hhea_len < 36:
            raise ValueError("Truncated TrueType hhea table")

        _, loca_len = tables[b"loca"]
        min_loca = (num_glyphs + 1) * (2 if index_to_loc_format == 0 else 4)
        if loca_len < min_loca:
            raise ValueError(f"Truncated TrueType loca table (expected >= {min_loca} bytes, got {loca_len})")

        cmap_pos, cmap_len = tables[b"cmap"]
        if cmap_len < 4:
            raise ValueError("Truncated TrueType cmap table")
        _, cmap_count = struct.unpack_from(">HH", data, cmap_pos)
        if 4 + 8 * cmap_count > cmap_len:
            raise ValueError("Truncated TrueType cmap directory")
        has_supported_cmap = False
        for idx in range(cmap_count):
            _, _, sub_off = struct.unpack_from(">HHI", data, cmap_pos + 4 + 8 * idx)
            if sub_off + 2 > cmap_len:
                continue
            sub_fmt, = struct.unpack_from(">H", data, cmap_pos + sub_off)
            if sub_fmt == 4:
                if sub_off + 16 > cmap_len:
                    continue
                sub_len, = struct.unpack_from(">H", data, cmap_pos + sub_off + 2)
                if sub_len >= 16 and sub_off + sub_len <= cmap_len:
                    has_supported_cmap = True
                    break
            elif sub_fmt == 12:
                if sub_off + 16 > cmap_len:
                    continue
                sub_len, = struct.unpack_from(">I", data, cmap_pos + sub_off + 4)
                if sub_len >= 16 and sub_off + sub_len <= cmap_len:
                    has_supported_cmap = True
                    break
        if not has_supported_cmap:
            raise ValueError("Missing Format 4 or Format 12 cmap subtable")


def parse_manifest(data: bytes) -> dict:
    manifest = json.loads(data)
    tables = manifest.get("required_tables") if isinstance(manifest, dict) else None
    if (
        not isinstance(tables, list) or len(tables) != len(REQUIRED_TABLES)
        or any(table not in tables for table in REQUIRED_TABLES)
        or manifest.get("license") != "OFL-1.1"
        or manifest.get("format") != "truetype_glyf"
    ):
        raise ValueError("Font manifest must declare OFL-1.1, truetype_glyf, and the required SFNT tables")
    fonts = manifest.get("fonts")
    if not isinstance(fonts, list) or not fonts:
        raise ValueError("Font manifest must list at least one font")
    seen: set[str] = set()
    for font in fonts:
        if not isinstance(font, dict):
            raise ValueError("Font manifest entries must be objects")
        filename = font.get("filename")
        if not isinstance(filename, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*\.[tT][tT][fF]", filename):
            raise ValueError(f"Invalid font filename: {filename!r}")
        if filename.lower() in seen:
            raise ValueError(f"Duplicate font filename: {filename}")
        seen.add(filename.lower())
        locales = font.get("locales")
        if not isinstance(locales, list) or not locales or not all(
            isinstance(locale, str) and locale.strip() for locale in locales
        ):
            raise ValueError(f"{filename}: expected a non-empty list of locales")
        for key in ("upstream_url", "license_url"):
            url = font.get(key)
            if not isinstance(url, str) or not url.startswith("https://") or not urllib.parse.urlsplit(url).hostname:
                raise ValueError(f"{filename}: {key} must be an HTTPS URL")
        digest = font.get("sha256")
        if "sha256" not in font or (digest is not None and (
            not isinstance(digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", digest)
        )):
            raise ValueError(f"{filename}: sha256 must be 64 hexadecimal digits or null")
    return manifest


def check_pin(font: dict, *, allow_unpinned: bool) -> None:
    if font["sha256"] is None and not allow_unpinned:
        raise ValueError(f"{font['filename']}: unpinned SHA-256; use --allow-unpinned or --update-lockfile")


def verify_font(filename: str, data: bytes, expected: str | None) -> str:
    digest = hashlib.sha256(data).hexdigest()
    if expected is not None and digest != expected.lower():
        raise ValueError(f"SHA-256 mismatch for {filename}: expected {expected.lower()}, got {digest}")
    try:
        validate_truetype_glyf_bytes(data)
    except ValueError as exc:
        raise ValueError(f"{filename}: {exc}") from None
    return digest


def read_font_file(path: Path) -> bytes:
    try:
        return path.read_bytes()
    except OSError as exc:
        raise ValueError(f"Cannot read font {path.name}: {exc.strerror}") from None


def _ensure_pack_entry(directory_resolved: Path, path: Path) -> None:
    if path.is_symlink() or not path.resolve().is_relative_to(directory_resolved):
        raise ValueError(f"Refusing symlink or external path in PDF font pack: {path.name}")


def _read_verified_notice(directory_resolved: Path, directory: Path) -> bytes | None:
    notice = directory / NOTICE
    if notice.is_symlink() or notice.exists():
        _ensure_pack_entry(directory_resolved, notice)
    if not notice.is_file():
        return None
    notice_bytes = notice.read_bytes()
    try:
        notice_text = notice_bytes.decode("utf-8-sig").strip()
    except UnicodeDecodeError:
        raise ValueError(f"{NOTICE} must be valid UTF-8") from None
    if not notice_text or "SIL OPEN FONT LICENSE" not in notice_text.upper():
        raise ValueError(f"{NOTICE} must be non-empty and contain SIL OPEN FONT LICENSE")
    return notice_bytes


def read_font_pack(
    directory: Path,
    *,
    required: bool,
    manifest_path: Path | None = REPO_ROOT / "assets" / "fonts" / MANIFEST,
) -> dict[str, bytes]:
    """Load a local pack for staging and verify pins against the trusted manifest when provided."""
    if directory.is_symlink():
        raise ValueError(f"Refusing symlinked PDF font directory: {directory}")
    files: dict[str, bytes] = {}
    directory_resolved = directory.resolve() if directory.exists() else directory
    if directory.is_dir():
        for entry in sorted(directory.iterdir()):
            _ensure_pack_entry(directory_resolved, entry)

    candidates = sorted(
        path for path in directory.iterdir() if path.suffix.lower() == ".ttf" and path.is_file()
    ) if directory.is_dir() else []
    if not candidates:
        if required:
            raise FileNotFoundError(
                "No valid .ttf PDF font pack found. Run scripts/fetch-pdf-fonts.py or set the PDF fonts directory."
            )
        return files

    active_manifest_path = manifest_path
    if active_manifest_path is None:
        local_manifest = directory / MANIFEST
        if local_manifest.is_file():
            _ensure_pack_entry(directory_resolved, local_manifest)
            active_manifest_path = local_manifest

    if active_manifest_path is not None:
        manifest_data = active_manifest_path.read_bytes()
        manifest = parse_manifest(manifest_data)
        for font in manifest["fonts"]:
            check_pin(font, allow_unpinned=False)
            filename = font["filename"]
            font_path = directory / filename
            _ensure_pack_entry(directory_resolved, font_path)
            data = read_font_file(font_path)
            verify_font(filename, data, font["sha256"])
            files[filename] = data
        files[MANIFEST] = manifest_data
        notice_bytes = _read_verified_notice(directory_resolved, directory)
        if notice_bytes is None:
            raise ValueError(f"Missing {NOTICE} in PDF font pack")
        files[NOTICE] = notice_bytes
    else:
        for path in candidates:
            _ensure_pack_entry(directory_resolved, path)
            data = read_font_file(path)
            verify_font(path.name, data, None)
            files[path.name] = data
        notice_bytes = _read_verified_notice(directory_resolved, directory)
        if required and notice_bytes is None:
            raise ValueError(f"Missing {NOTICE} in PDF font pack")
        if notice_bytes is not None:
            files[NOTICE] = notice_bytes
    return files


def write_pack_files(directory: Path, files: dict[str, bytes]) -> None:
    if files:
        directory.mkdir(parents=True, exist_ok=True)
        for name, data in files.items():
            (directory / name).write_bytes(data)


def publish_font_pack(directory: Path, files: dict[str, bytes]) -> None:
    """Replace a generated pack only after every font and license is ready."""
    directory.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".pdf-fonts-", dir=directory.parent) as tmp:
        stage = Path(tmp) / "pack"
        previous = Path(tmp) / "previous"
        write_pack_files(stage, files)
        if directory.is_symlink() or (directory.exists() and not directory.is_dir()):
            raise ValueError("PDF fonts output must be a directory")
        if directory.is_dir():
            managed = set(files)
            old_manifest = directory / MANIFEST
            if old_manifest.is_file():
                managed.update(font["filename"] for font in parse_manifest(old_manifest.read_bytes())["fonts"])
            if any(path.name not in managed or not path.is_file() for path in directory.iterdir()):
                raise ValueError("PDF fonts output contains other files; choose a dedicated --out-dir")
            directory.rename(previous)
        try:
            stage.rename(directory)
        except OSError:
            if previous.exists() and not directory.exists():
                previous.rename(directory)
            raise


class _HttpsOnlyRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        resolved = urllib.parse.urljoin(req.full_url, newurl)
        if not resolved.startswith("https://"):
            raise ValueError(f"Refusing redirect to non-HTTPS URL: {resolved}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def download(url: str, max_bytes: int = 64 * 1024 * 1024) -> bytes:
    if not url.startswith("https://"):
        raise ValueError(f"Refusing non-HTTPS URL: {url}")
    request = urllib.request.Request(url, headers={"User-Agent": "pdf-font-fetcher/1.0"})
    if urllib.request.urlopen is _DEFAULT_URLOPEN:
        opener = urllib.request.build_opener(_HttpsOnlyRedirectHandler())
        stream_ctx = opener.open(request, timeout=120)
    else:
        stream_ctx = urllib.request.urlopen(request, timeout=120)
    with stream_ctx as response:
        geturl = getattr(response, "geturl", None)
        if callable(geturl):
            final_url = geturl()
            if final_url and not final_url.startswith("https://"):
                raise ValueError(f"Refusing redirect to non-HTTPS URL: {final_url}")
        chunks: list[bytes] = []
        total = 0
        while True:
            chunk = response.read(64 * 1024)
            if not chunk:
                break
            total += len(chunk)
            if total > max_bytes:
                raise ValueError(f"Download exceeded {max_bytes} byte limit for {url}")
            chunks.append(chunk)
        return b"".join(chunks)


def manifest_bytes(manifest: dict) -> bytes:
    return (json.dumps(manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")


def write_lockfile(path: Path, manifest: dict) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as handle:
        temporary = Path(handle.name)
    try:
        temporary.write_bytes(manifest_bytes(manifest))
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def fetch_or_verify(args: argparse.Namespace) -> dict:
    manifest = parse_manifest(args.manifest.read_bytes())
    fonts = manifest["fonts"]
    if args.locales is not None:
        requested = {locale.strip().casefold() for locale in args.locales.split(",")}
        known = {locale.casefold() for font in fonts for locale in font["locales"]}
        unknown = requested - known
        if unknown:
            raise ValueError(f"Unknown PDF font locales: {', '.join(repr(locale) for locale in sorted(unknown))}")
        fonts = [font for font in fonts if requested.intersection(locale.casefold() for locale in font["locales"])]

    for font in fonts:
        check_pin(font, allow_unpinned=args.allow_unpinned or args.update_lockfile)
    summary = {"outDir": str(args.out_dir), "fonts": [font["filename"] for font in fonts]}
    if args.dry_run:
        return {"dryRun": True, **summary}
    if args.verify_only:
        for font in fonts:
            filename = font["filename"]
            verify_font(filename, read_font_file(args.out_dir / filename), font["sha256"])
        return {"status": "verified", **summary}
    if args.manifest.resolve().is_relative_to(args.out_dir.resolve()):
        raise ValueError("Place the source manifest outside the PDF fonts output directory")

    files = {}
    resolved_fonts = []
    notices = ["Third-party PDF font licenses (SIL Open Font License 1.1)"]
    licenses: dict[str, str] = {}
    for font in fonts:
        filename = font["filename"]
        data = download(font["upstream_url"])
        digest = verify_font(filename, data, font["sha256"])
        license_url = font["license_url"]
        if license_url not in licenses:
            text = download(license_url).decode("utf-8-sig").strip()
            if "SIL OPEN FONT LICENSE" not in text.upper() or "Version 1.1" not in text:
                raise ValueError(f"{filename}: expected the upstream SIL Open Font License 1.1 text")
            licenses[license_url] = text
        notices.append(
            f"{font.get('name', filename)} [{', '.join(font['locales'])}]\n"
            f"Bundle file: {filename}\nUpstream: {font['upstream_url']}\n"
            f"License: {license_url}\n\n{licenses[license_url]}"
        )
        files[filename] = data
        resolved_fonts.append({**font, "sha256": digest})
        if args.update_lockfile and font["sha256"] is None:
            font["sha256"] = digest

    files[MANIFEST] = manifest_bytes({**manifest, "fonts": resolved_fonts})
    files[NOTICE] = ("\n\n".join(notices) + "\n").encode("utf-8")
    publish_font_pack(args.out_dir, files)
    if args.update_lockfile:
        write_lockfile(args.manifest, manifest)
    return {"status": "downloaded", **summary}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=REPO_ROOT / "assets" / "fonts" / MANIFEST)
    parser.add_argument("--out-dir", type=Path, default=REPO_ROOT / "runtime" / "pdf-fonts",
                        help="Font pack directory (default: runtime/pdf-fonts)")
    parser.add_argument("--locales", help="Comma-separated locales (default: all)")
    parser.add_argument("--dry-run", action="store_true", help="Print the plan without downloading or writing")
    parser.add_argument("--allow-unpinned", action="store_true", help="Allow null SHA-256 entries")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--verify-only", action="store_true", help="Verify local font files without downloading")
    mode.add_argument("--update-lockfile", action="store_true", help="Fill null SHA-256 slots in the source manifest")
    mode.add_argument("--stage-to", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    try:
        if args.stage_to is not None:
            if args.dry_run:
                parser.error("--stage-to cannot be combined with --dry-run")
            write_pack_files(args.stage_to, read_font_pack(args.out_dir, required=True, manifest_path=args.manifest))
        else:
            print(json.dumps(fetch_or_verify(args), indent=2))
    except urllib.error.URLError as exc:
        print(f"Error fetching PDF fonts: {exc}", file=sys.stderr)
        return 1
    except OSError as exc:
        print(f"Error: {exc.strerror or exc}", file=sys.stderr)
        return 1
    except ValueError as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
