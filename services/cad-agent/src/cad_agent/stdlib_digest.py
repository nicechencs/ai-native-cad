"""On-demand authoritative size digest for the semantic planner.

Numbers are copied from ``crates/cad-stdlib`` (fasteners, bearings, ISO 286)
and from ``schemas/materials.json``. Missing catalog keys are reported as
absent. This module never interpolates a size that is not in those tables.
"""

from __future__ import annotations

import json
import os
import re
import sys
import unicodedata
from collections.abc import Mapping
from pathlib import Path
from typing import Any

DIGEST_LIMIT_BYTES = 1536

_STEP_EDGE_MM: tuple[float, ...] = (3.0, 6.0, 10.0, 18.0, 30.0, 50.0, 80.0, 120.0, 180.0, 250.0)

# size, pitch, tap drill, close, normal, loose, cbore diameter, cbore depth, csink diameter.
# Transcribed from crates/cad-stdlib/src/fasteners.rs. M14 and M16 are not in that table.
_FASTENER_ROWS: tuple[tuple[str, float, float, float, float, float, float, float, float], ...] = (
    ("M2", 0.40, 1.60, 2.2, 2.4, 2.6, 4.4, 2.2, 4.70),
    ("M2.5", 0.45, 2.05, 2.7, 2.9, 3.1, 5.5, 3.0, 5.88),
    ("M3", 0.50, 2.50, 3.2, 3.4, 3.6, 6.5, 3.5, 6.72),
    ("M4", 0.70, 3.30, 4.3, 4.5, 4.8, 8.0, 4.8, 8.96),
    ("M5", 0.80, 4.20, 5.3, 5.5, 5.8, 10.0, 5.8, 11.20),
    ("M6", 1.00, 5.00, 6.4, 6.6, 7.0, 11.0, 6.8, 13.44),
    ("M8", 1.25, 6.80, 8.4, 9.0, 10.0, 15.0, 8.8, 17.92),
    ("M10", 1.50, 8.50, 10.5, 11.0, 12.0, 18.0, 10.8, 22.40),
    ("M12", 1.75, 10.20, 13.0, 13.5, 14.5, 20.0, 12.8, 26.88),
)

# size, pitch, drill, coarse. ISO 262 fine drills are tabulated, not computed here.
_TAP_DRILL_ROWS: tuple[tuple[str, float, float, bool], ...] = (
    ("M2", 0.40, 1.60, True),
    ("M2", 0.25, 1.75, False),
    ("M2.5", 0.45, 2.05, True),
    ("M2.5", 0.35, 2.15, False),
    ("M3", 0.50, 2.50, True),
    ("M3", 0.35, 2.65, False),
    ("M4", 0.70, 3.30, True),
    ("M4", 0.50, 3.50, False),
    ("M5", 0.80, 4.20, True),
    ("M5", 0.50, 4.50, False),
    ("M6", 1.00, 5.00, True),
    ("M6", 0.75, 5.25, False),
    ("M8", 1.25, 6.80, True),
    ("M8", 1.00, 7.00, False),
    ("M8", 0.75, 7.25, False),
    ("M10", 1.50, 8.50, True),
    ("M10", 1.25, 8.75, False),
    ("M10", 1.00, 9.00, False),
    ("M10", 0.75, 9.25, False),
    ("M12", 1.75, 10.20, True),
    ("M12", 1.50, 10.50, False),
    ("M12", 1.25, 10.75, False),
    ("M12", 1.00, 11.00, False),
)

# designation, aliases, bore, outer, width, shaft fit, housing fit, shoulder min, housing shoulder max.
# Transcribed from crates/cad-stdlib/src/bearings.rs.
_BEARING_ROWS: tuple[tuple[str, tuple[str, ...], float, float, float, str, str, float, float], ...] = (
    ("608ZZ", ("608", "608-2Z", "608-ZZ", "6082Z"), 8.0, 22.0, 7.0, "js5", "H7", 10.0, 20.0),
    ("6000", (), 10.0, 26.0, 8.0, "js5", "H7", 12.0, 24.0),
    ("6001", (), 12.0, 28.0, 8.0, "j5", "H7", 14.0, 26.0),
    ("6002", (), 15.0, 32.0, 9.0, "j5", "H7", 17.0, 30.0),
    ("6004", (), 20.0, 42.0, 12.0, "k5", "H7", 25.0, 38.0),
    ("6200", (), 10.0, 30.0, 9.0, "js5", "J7", 14.2, 25.8),
    ("6201", (), 12.0, 32.0, 10.0, "j5", "J7", 16.2, 27.8),
    ("6202", (), 15.0, 35.0, 11.0, "j5", "J7", 19.2, 30.8),
    ("6204", (), 20.0, 47.0, 14.0, "k5", "J7", 25.6, 41.4),
    ("6804", (), 20.0, 32.0, 7.0, "k5", "H7", 22.0, 30.0),
    ("6805", (), 25.0, 37.0, 7.0, "k5", "H7", 27.0, 35.0),
)

# ISO 286-2 limit deviations in micrometres, one value per step in _STEP_EDGE_MM.
# Transcribed from crates/cad-stdlib/src/tolerances.rs. Bands are case-sensitive.
_ISO_BANDS: dict[str, tuple[tuple[float, ...], tuple[float, ...]]] = {
    "H6": ((6, 8, 9, 11, 13, 16, 19, 22, 25, 29), (0, 0, 0, 0, 0, 0, 0, 0, 0, 0)),
    "H7": ((10, 12, 15, 18, 21, 25, 30, 35, 40, 46), (0, 0, 0, 0, 0, 0, 0, 0, 0, 0)),
    "H8": ((14, 18, 22, 27, 33, 39, 46, 54, 63, 72), (0, 0, 0, 0, 0, 0, 0, 0, 0, 0)),
    "H9": ((25, 30, 36, 43, 52, 62, 74, 87, 100, 115), (0, 0, 0, 0, 0, 0, 0, 0, 0, 0)),
    "H11": ((60, 75, 90, 110, 130, 160, 190, 220, 250, 290), (0, 0, 0, 0, 0, 0, 0, 0, 0, 0)),
    "J7": ((4, 6, 8, 10, 12, 14, 18, 22, 26, 30), (-6, -6, -7, -8, -9, -11, -12, -13, -14, -16)),
    "JS7": ((5, 6, 7.5, 9, 10.5, 12.5, 15, 17.5, 20, 23), (-5, -6, -7.5, -9, -10.5, -12.5, -15, -17.5, -20, -23)),
    "g6": ((-2, -4, -5, -6, -7, -9, -10, -12, -14, -15), (-8, -12, -14, -17, -20, -25, -29, -34, -39, -44)),
    "f7": ((-6, -10, -13, -16, -20, -25, -30, -36, -43, -50), (-16, -22, -28, -34, -41, -50, -60, -71, -83, -96)),
    "h6": ((0, 0, 0, 0, 0, 0, 0, 0, 0, 0), (-6, -8, -9, -11, -13, -16, -19, -22, -25, -29)),
    "h7": ((0, 0, 0, 0, 0, 0, 0, 0, 0, 0), (-10, -12, -15, -18, -21, -25, -30, -35, -40, -46)),
    "js5": ((2, 2.5, 3, 4, 4.5, 5.5, 6.5, 7.5, 9, 10), (-2, -2.5, -3, -4, -4.5, -5.5, -6.5, -7.5, -9, -10)),
    "k5": ((4, 6, 7, 9, 11, 13, 15, 18, 21, 24), (0, 1, 1, 1, 2, 2, 2, 3, 3, 4)),
    "m6": ((8, 12, 15, 18, 21, 25, 30, 35, 40, 46), (2, 4, 6, 7, 8, 9, 11, 13, 15, 17)),
    "p6": ((12, 20, 24, 29, 35, 42, 51, 59, 68, 79), (6, 12, 15, 18, 22, 26, 32, 37, 43, 50)),
}

# Extrusion profiles transcribed from crates/cad-stdlib/src/profiles.rs.
# code, aliases, series, width_mm, height_mm, slot_width_mm, slot_inner_width_mm, slot_depth_mm, bore_d_mm, corner_r_mm, wall_t_mm, material
_PROFILE_ROWS: tuple[tuple[str, tuple[str, ...], str, float, float, float, float, float, float, float, float, str], ...] = (
    ("1020", ("10x20", "20x10", "EU-1020", "GB-1020", "T-1020", "AOB05-1020", "AOB05-1020M"), "metric_t_slot", 20.0, 10.0, 4.3, 7.6, 4.5, 3.3, 0.8, 1.5, "Al-6063-T5"),
    ("1530", ("15x30", "30x15", "EU-1530", "GB-1530", "T-1530", "FL-1530", "FL-1530D", "1530D", "AOB05-1530"), "metric_t_slot", 30.0, 15.0, 6.5, 10.6, 10.3, 5.0, 1.0, 2.2, "Al-6063-T5"),
    ("2020", ("20x20", "EU-2020", "GB-2020", "T-2020", "FL-2020", "AOB05-2020"), "metric_t_slot", 20.0, 20.0, 6.2, 11.0, 5.8, 4.2, 1.0, 1.8, "Al-6063-T5"),
    ("2040", ("20x40", "40x20", "EU-2040", "GB-2040", "T-2040", "FL-2040", "AOB05-2040"), "metric_t_slot", 20.0, 40.0, 6.2, 11.0, 5.8, 4.2, 1.0, 1.8, "Al-6063-T5"),
    ("2080", ("20x80", "80x20", "EU-2080", "GB-2080", "T-2080", "FL-2080", "AOB05-2080", "H2080", "AOB02-H2080"), "metric_t_slot", 80.0, 20.0, 6.2, 11.0, 5.8, 5.0, 1.5, 2.0, "Al-6063-T5"),
    ("3030", ("30x30", "EU-3030", "GB-3030", "T-3030", "FL-3030", "FL-3030E", "FL-3030G", "J3030"), "metric_t_slot", 30.0, 30.0, 8.2, 16.0, 9.0, 6.8, 2.0, 2.2, "Al-6063-T5"),
    ("3060", ("30x60", "60x30", "EU-3060", "GB-3060", "T-3060", "FL-3060", "AOB05-3060"), "metric_t_slot", 30.0, 60.0, 8.2, 16.0, 9.0, 6.8, 2.0, 2.2, "Al-6063-T5"),
    ("4040", ("40x40", "EU-4040", "GB-4040", "T-4040", "FL-4040", "FL-4040R", "FL-4040RE", "FL-4040GE", "H4040"), "metric_t_slot", 40.0, 40.0, 8.2, 18.6, 12.0, 10.2, 2.5, 2.8, "Al-6063-T5"),
    ("4060", ("40x60", "60x40", "EU-4060", "GB-4060", "T-4060", "FL-4060", "AOB05-4060", "H4060", "AOB02-H4060"), "metric_t_slot", 60.0, 40.0, 8.2, 18.6, 11.0, 10.2, 2.0, 2.6, "Al-6063-T5"),
    ("4080", ("40x80", "80x40", "EU-4080", "GB-4080", "T-4080", "FL-4080", "FL-4080E", "H4080"), "metric_t_slot", 40.0, 80.0, 8.2, 18.6, 12.0, 10.2, 2.5, 2.8, "Al-6063-T5"),
    ("40120", ("40x120", "120x40", "EU-40120", "GB-40120", "T-40120", "FL-40120", "AOB05-40120", "AGB06-40120YA"), "metric_t_slot", 120.0, 40.0, 8.2, 18.6, 11.5, 6.8, 1.5, 2.8, "Al-6063-T5"),
    ("4545", ("45x45", "EU-4545", "GB-4545", "T-4545", "FL-4545"), "metric_t_slot", 45.0, 45.0, 10.2, 22.0, 13.5, 10.2, 2.5, 3.0, "Al-6063-T5"),
    ("4590", ("45x90", "90x45", "EU-4590", "GB-4590", "T-4590", "FL-4590", "H4590Y", "AOB02-H4590Y"), "metric_t_slot", 90.0, 45.0, 10.2, 22.0, 13.5, 10.2, 2.5, 3.0, "Al-6063-T5"),
    ("6060", ("60x60", "EU-6060", "GB-6060", "T-6060", "FL-6060"), "metric_t_slot", 60.0, 60.0, 8.2, 16.0, 9.0, 6.8, 2.0, 2.5, "Al-6063-T5"),
    ("8080", ("80x80", "EU-8080", "GB-8080", "T-8080", "FL-8080", "8840", "8840R", "8840RY", "8840REE"), "metric_t_slot", 80.0, 80.0, 8.2, 18.6, 12.0, 10.2, 2.5, 3.0, "Al-6063-T5"),
    ("9090", ("90x90", "EU-9090", "GB-9090", "T-9090", "FL-9090", "AOB05-9090", "H9090Y", "AOB02-H9090Y"), "metric_t_slot", 90.0, 90.0, 10.2, 22.0, 13.5, 10.2, 2.0, 3.0, "Al-6063-T5"),
    ("2020-V", ("V-2020", "V2020", "2020V", "2020-V-SLOT"), "v_slot", 20.0, 20.0, 6.2, 11.0, 6.0, 4.2, 1.0, 1.8, "Al-6063-T5"),
    ("2040-V", ("V-2040", "V2040", "2040V", "2040-V-SLOT"), "v_slot", 20.0, 40.0, 6.2, 11.0, 6.0, 4.2, 1.0, 1.8, "Al-6063-T5"),
)

_VENDOR_PROFILE_PREFIXES = (
    "ATY05-F-",
    "TXCL-H6-",
    "AOB05-",
    "AOB02-",
    "AGB06-",
    "ATS05-",
    "ATS02-",
    "FL-",
    "FL_",
    "EU-",
    "GB-",
    "T-",
)

_PROFILE_TOKEN_RE = re.compile(
    r"(?<![A-Za-z0-9])"
    r"(?:(?:ATY05-F-|TXCL-H6-|AOB0[25]-|AGB06-|ATS0[25]-|FL[-_]|EU-|GB-|T-)[JH]?|[JH])?"
    r"(1020|1530|2020|2040|2080|3030|3060|4040|4060|4080|40120|4545|4590|6060|8080|9090|8840)"
    r"(?:[-_]?(?:V[-_]?SLOT|V|GEE|REE|EE|GE|RE|RY|YA|HY|FE|AE|E|G|D|R|M|Y|H|L))*"
    r"(?![A-Za-z0-9])",
    re.IGNORECASE,
)

_PROFILE_FAMILY_RE = re.compile(r"(?:铝型材|extrusion\s*profile|t[-\s]?slot|v[-\s]?slot)", re.IGNORECASE)

# Search keys only. Property values still come from schemas/materials.json.
_MATERIAL_SEARCH_EXTRAS: dict[str, tuple[str, ...]] = {
    "Al-6061-T6": ("6061-T6", "6061"),
    "Al-6063-T5": ("6063-T5", "6063", "Al6063", "AA6063-T5", "铝型材"),
    "Al-7075-T651": ("7075-T651", "7075"),
    "SUS304": ("SUS304",),
    "Ti-6Al-4V": ("Ti-6Al-4V", "TC4"),
    "45# Steel": ("45#", "45号", "Steel-45"),
}

_CITED_SIZES: frozenset[str] = frozenset(
    {"M2", "M2.5", "M3", "M4", "M5", "M6", "M8", "M10", "M12", "M14", "M16"}
)
_FASTENER_BY_SIZE: dict[str, tuple[str, float, float, float, float, float, float, float, float]] = {
    row[0]: row for row in _FASTENER_ROWS
}
_MATERIAL_CACHE: dict[str, list[dict[str, Any]]] = {}

_THREAD_RE = re.compile(
    r"(?<![A-Za-z0-9.])M\s*(?:(2\.5)|(16|14|12|10|8|6|5|4|3|2)(?!\.\d))(?!\d)"
    r"(?:\s*[x×*]\s*(\d+(?:\.\d+)?))?",
    re.IGNORECASE,
)
_BAND_RE = re.compile(
    r"(?<![A-Za-z0-9])(H11|JS7|H6|H7|H8|H9|J7|g6|f7|h6|h7|js5|k5|m6|p6)(?![A-Za-z0-9])"
)
_NUMBER_RE = re.compile(
    r"(?<![A-Za-z0-9.,])((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)(?:\s*mm)?(?![A-Za-z0-9.,])",
    re.IGNORECASE,
)
_CSINK_RE = re.compile(
    r"锥(?:形|面)?沉头(?:孔)?|锥(?:形|面)?沉孔|埋头(?:孔)?|countersink|csink|iso\s*10642",
    re.IGNORECASE,
)
_CBORE_RE = re.compile(
    r"(?<!锥)(?<!锥形)(?<!锥面)沉头(?:孔)?|(?:圆柱|柱形|平底)沉孔|锪平|counterbore|cbore|iso\s*4762",
    re.IGNORECASE,
)
_SHORT_UPPER_CODE_RE = re.compile(r"^[A-Z]\d$")
_COPPER_CONTEXT_RE = re.compile(r"铜|copper|kupfer|銅")
_MECHANICAL_CONCEPTS = {
    "gears": {"gear", "spur_gear", "helical_gear"},
    "keyways": {"keyway"},
    "springs": {"spring", "helical_spring"},
}
_DIGEST_CONCEPTS = {"counterbore", "countersink", "extrusion_profile"}.union(*_MECHANICAL_CONCEPTS.values())
_MECHANICAL_GUIDANCE = (
    (
        re.compile(
            r'\b(?:gears?|involute|teeth|normal\s+module|iso[\s_-]*53|din[\s_-]*867)\b'
            r'|\bmodule\b(?="?\s*[:=]?\s*\d)|(?:spur|helical)_gear\b|齿轮|渐开线|齿数|模数',
            re.IGNORECASE | re.ASCII,
        ),
        "gears",
        {
            "standard": "ISO 53 / DIN 867",
            "commands": ["create_spur_gear", "create_helical_gear"],
            "inputs": "normal module, teeth, face_width, plus helix_angle for helical gears",
            "default_pressure_angle_deg": 20,
        },
    ),
    (
        re.compile(r"\bkeyed\s+bore\b|keyways?(?:_bore)?\b|\bdin[\s_-]*6885\b|键槽", re.IGNORECASE | re.ASCII),
        "keyways",
        {
            "standard": "DIN 6885-A",
            "command": "create_keyway_bore",
            "lookup": "cad-stdlib lookup_din6885_keyway(shaft_diameter_mm)",
            "guidance": "Set standard_din6885=true to resolve key width and hub depth from shaft_diameter.",
        },
    ),
    (
        re.compile(r"\bsprings?\b|helical_spring\b|\bdin[\s_-]*2095\b|弹簧", re.IGNORECASE | re.ASCII),
        "springs",
        {
            "standard": "DIN 2095",
            "command": "create_helical_spring",
            "inputs": "wire_diameter, mean_diameter, active_coils, free_length",
            "end_styles": ["open", "closed", "closed_ground"],
        },
    ),
)


class StdlibDigestError(ValueError):
    """A catalog lookup missed, or the material table could not be read."""


def default_materials_path() -> Path:
    """Locate ``schemas/materials.json`` via env override, bundled resources, or parent search."""
    raw_env = os.environ.get("AICAD_MATERIALS_PATH")
    if raw_env is not None:
        stripped = raw_env.strip()
        if stripped:
            candidate = Path(stripped)
            if candidate.is_file():
                return candidate.resolve()
            raise StdlibDigestError(
                f"AICAD_MATERIALS_PATH does not point to an existing file: {candidate}"
            )

    raw_repo = os.environ.get("AICAD_REPO_ROOT")
    if raw_repo is not None and raw_repo.strip():
        repo_candidate = Path(raw_repo.strip()) / "schemas" / "materials.json"
        if repo_candidate.is_file():
            return repo_candidate.resolve()

    here = Path(__file__).resolve()
    local_candidate = here.parent / "materials.json"
    if local_candidate.is_file():
        return local_candidate.resolve()

    search_roots: list[Path] = []
    seen_roots: set[Path] = set()
    for base in (here, Path(sys.executable).resolve(), Path(sys.prefix).resolve()):
        for parent in (base, *base.parents):
            if parent not in seen_roots:
                seen_roots.add(parent)
                search_roots.append(parent)

    for root in search_roots:
        for rel in (
            Path("schemas") / "materials.json",
            Path("resources") / "schemas" / "materials.json",
        ):
            candidate = root / rel
            if candidate.is_file():
                return candidate.resolve()

    raise StdlibDigestError(
        "schemas/materials.json was not found; material numbers cannot be invented"
    )


def load_material_records(path: str | Path | None = None) -> list[dict[str, Any]]:
    """Load material presets from ``schemas/materials.json``."""
    catalog = Path(path) if path is not None else default_materials_path()
    key = str(catalog.resolve())
    cached = _MATERIAL_CACHE.get(key)
    if cached is not None:
        return cached
    try:
        payload = json.loads(catalog.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise StdlibDigestError(f"unable to read material catalog {catalog}: {exc}") from exc
    rows = payload.get("materials") if isinstance(payload, dict) else None
    if not isinstance(rows, list):
        raise StdlibDigestError(f"{catalog} does not contain a materials array")
    copied = [dict(row) for row in rows if isinstance(row, dict) and row.get("id")]
    _MATERIAL_CACHE[key] = copied
    return copied


def lookup_fastener(spec: str) -> dict[str, Any]:
    """Return one fastener row. Unknown sizes and pitches raise ``StdlibDigestError``."""
    size, pitch = _parse_thread_spec(spec)
    row = _FASTENER_BY_SIZE.get(size)
    if row is None:
        raise StdlibDigestError(f"unknown fastener specification {spec.strip()!r}")
    payload = _fastener_payload(row)
    if pitch is None:
        return payload
    drill = _tap_drill(size, pitch)
    if drill is None:
        raise StdlibDigestError(f"unknown fastener specification {spec.strip()!r}")
    payload["requested_pitch_mm"] = pitch
    payload["requested_tap_drill_mm"] = drill
    return payload


def lookup_bearing(designation: str) -> dict[str, Any]:
    """Return one bearing seat. Unknown designations raise ``StdlibDigestError``."""
    row = _bearing_row(designation)
    if row is None:
        raise StdlibDigestError(f"unknown bearing designation {designation.strip()!r}")
    return _bearing_payload(row, with_fit_limits=True)


def lookup_iso286(nominal_mm: float, band: str) -> dict[str, Any]:
    """Return ISO 286 deviations. Out-of-range sizes and unknown bands raise."""
    if isinstance(nominal_mm, bool) or not isinstance(nominal_mm, (int, float)):
        raise StdlibDigestError(f"nominal size {nominal_mm!r} is not a number")
    nominal = float(nominal_mm)
    if nominal != nominal or nominal < 1.0 or nominal > _STEP_EDGE_MM[-1]:
        raise StdlibDigestError(
            f"nominal size {nominal} mm is outside the ISO 286 table (1 mm through 250 mm)"
        )
    canonical = band.strip()
    limits = _ISO_BANDS.get(canonical)
    if limits is None:
        raise StdlibDigestError(f"unknown ISO 286 tolerance band {canonical!r}")
    index = _step_index(nominal)
    upper_um = float(limits[0][index])
    lower_um = float(limits[1][index])
    upper_mm = upper_um * 1.0e-3
    lower_mm = lower_um * 1.0e-3
    return {
        "nominal_mm": nominal,
        "band": canonical,
        "upper_um": upper_um,
        "lower_um": lower_um,
        "upper_mm": upper_mm,
        "lower_mm": lower_mm,
        "max_limit_mm": nominal + upper_mm,
        "min_limit_mm": nominal + lower_mm,
    }


def build_stdlib_digest(
    text: str,
    contract: Any | None = None,
    *,
    materials_path: str | Path | None = None,
    locale: str | None = None,
) -> str:
    """Build a JSON digest of only the standards cited by ``text`` and ``contract``.

    The UTF-8 encoding is at most ``DIGEST_LIMIT_BYTES`` (1.5 KiB). Cited sizes
    that are not in the catalog are listed under ``absent_*`` with no dimensions.
    """
    # The digest can also be staged as a standalone module with the material table.
    concepts: set[str] = set()
    try:
        from .i18n_lexicon import canonicalize_terminology, normalize_user_prompt
    except ModuleNotFoundError as exc:
        if exc.name != f"{__package__}.i18n_lexicon":
            raise
        haystack = _haystack(text, contract)
    else:
        normalized_text = normalize_user_prompt(text or "", locale)
        haystack = unicodedata.normalize("NFKC", _haystack(normalized_text, contract))
        lexicon = canonicalize_terminology(haystack, locale)
        concepts = set(lexicon["concepts"]) & _DIGEST_CONCEPTS
    materials = load_material_records(materials_path)
    threads, absent_threads = _cited_threads(haystack)
    bearings = _cited_bearings(haystack)
    iso_rows = _cited_fits(haystack, contract, bearings)
    material_rows = _cited_materials(haystack, materials)
    profile_rows = _cited_profiles(haystack, family_mentioned="extrusion_profile" in concepts)
    standards = _cited_standards(haystack, concepts)
    payload: dict[str, Any] = {
        "source": "cad-stdlib+schemas/materials.json",
        "rule": "use these values verbatim; do not calculate missing sizes",
        "threads": threads,
        "bearings": bearings,
        "iso286": iso_rows,
        "materials": material_rows,
    }
    if profile_rows:
        payload["profiles"] = profile_rows
    if absent_threads:
        payload["absent_threads"] = absent_threads
    if standards:
        payload["standards"] = standards
        if standards and not threads:
            payload["standards_note"] = "standard cited without a catalog thread size; diameters withheld"
    mechanical = {
        key: guidance for pattern, key, guidance in _MECHANICAL_GUIDANCE
        if pattern.search(haystack) or concepts & _MECHANICAL_CONCEPTS[key]
    }
    payload.update(mechanical)
    if not any((threads, bearings, iso_rows, material_rows, profile_rows, absent_threads, mechanical)):
        payload["note"] = "no catalog citation in the request"
    return _fit_digest(payload)


def _haystack(text: str, contract: Any | None) -> str:
    parts = [text or ""]
    if contract is None:
        return parts[0]
    to_dict = getattr(contract, "to_dict", None)
    if callable(to_dict):
        dumped = to_dict()
        if isinstance(dumped, Mapping):
            parts.append(json.dumps(dumped, ensure_ascii=False, default=str))
            return "\n".join(parts)
    if isinstance(contract, Mapping):
        parts.append(json.dumps(contract, ensure_ascii=False, default=str))
    else:
        parts.append(str(contract))
    return "\n".join(parts)


def _cited_standards(text: str, concepts: set[str]) -> list[str]:
    found: list[str] = []
    if "counterbore" in concepts or _CBORE_RE.search(text):
        found.append("iso4762_counterbore")
    if "countersink" in concepts or _CSINK_RE.search(text):
        found.append("iso10642_countersink")
    return found


def _cited_threads(text: str) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    grouped: dict[str, dict[str, Any]] = {}
    absent: dict[str, dict[str, Any]] = {}
    for match in _THREAD_RE.finditer(text):
        size_text = match.group(1) or match.group(2)
        if size_text is None:
            continue
        size = "M2.5" if size_text == "2.5" else f"M{size_text}"
        if size not in _CITED_SIZES:
            continue
        pitch = float(match.group(3)) if match.group(3) else None
        spec = size if pitch is None else f"{size}x{pitch}"
        row = _FASTENER_BY_SIZE.get(size)
        if row is None:
            absent.setdefault(
                size,
                {"spec": size, "status": "not_in_cad_stdlib_catalog"},
            )
            continue
        entry = grouped.get(size)
        if entry is None:
            entry = _fastener_payload(row)
            entry["requested"] = []
            grouped[size] = entry
        if pitch is None:
            continue
        drill = _tap_drill(size, pitch)
        request: dict[str, Any] = {"spec": spec, "pitch_mm": pitch}
        if drill is None:
            request["status"] = "pitch_not_in_catalog"
        else:
            request["tap_drill_mm"] = drill
        if request not in entry["requested"]:
            entry["requested"].append(request)
    threads = []
    for entry in grouped.values():
        if not entry["requested"]:
            entry.pop("requested")
        threads.append(entry)
    return threads, list(absent.values())


def _cited_bearings(text: str) -> list[dict[str, Any]]:
    hits: list[tuple[int, int, str]] = []
    for row in _BEARING_ROWS:
        designation = row[0]
        tokens = (designation, *row[1])
        for token in tokens:
            for match in _token_pattern(token).finditer(text):
                hits.append((match.start(), match.end(), designation))
    chosen: list[str] = []
    occupied: list[tuple[int, int]] = []
    for start, end, designation in sorted(hits, key=lambda item: (-(item[1] - item[0]), item[0])):
        if any(not (end <= left or start >= right) for left, right in occupied):
            continue
        occupied.append((start, end))
        if designation not in chosen:
            chosen.append(designation)
    payloads = []
    for designation in chosen:
        row = _bearing_row(designation)
        if row is not None:
            payloads.append(_bearing_payload(row, with_fit_limits=True))
    return payloads


def _cited_fits(
    text: str,
    contract: Any | None,
    bearings: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    found: list[dict[str, Any]] = []
    seen: set[tuple[float, str]] = set()

    def add(nominal: float | None, band: str) -> None:
        if band not in _ISO_BANDS:
            return
        key = (-1.0 if nominal is None else round(float(nominal), 6), band)
        if key in seen:
            return
        seen.add(key)
        if nominal is None:
            found.append({"band": band, "status": "nominal_required"})
            return
        try:
            found.append(lookup_iso286(nominal, band))
        except StdlibDigestError as exc:
            found.append(
                {
                    "nominal_mm": float(nominal),
                    "band": band,
                    "status": "not_in_catalog",
                    "reason": str(exc),
                }
            )

    numbers = [(match.start(), match.end(), float(match.group(1).replace(",", ""))) for match in _NUMBER_RE.finditer(text)]
    for match in _BAND_RE.finditer(text):
        band = match.group(1)
        nominal = _nearest_nominal(numbers, match.start(), match.end())
        if nominal is None:
            nominal = _nominal_from_bearings(band, bearings)
        add(nominal, band)
    for nominal, band in _interface_fits(contract):
        add(nominal, band)
    return found


def _cited_materials(text: str, materials: list[dict[str, Any]]) -> list[dict[str, Any]]:
    return [_material_payload(row) for row in match_material_records(text, materials, include_search_extras=True)]


def match_material_records(
    text: str, materials: list[dict[str, Any]], *, include_search_extras: bool = False,
) -> list[dict[str, Any]]:
    """Find catalog records by localized display name, grade, or alias."""
    nfkc = " ".join(unicodedata.normalize("NFKC", text).split())
    normalized = nfkc.casefold()
    has_copper_context = _COPPER_CONTEXT_RE.search(normalized) is not None
    found: list[dict[str, Any]] = []
    seen: set[str] = set()
    for row in materials:
        material_id = str(row.get("id") or "")
        if not material_id or material_id in seen:
            continue
        tokens = [material_id, row.get("name"), row.get("english_name")]
        aliases = row.get("aliases")
        if isinstance(aliases, list):
            tokens.extend(aliases)
        for key in ("standard_equivalents", "display_names"):
            values = row.get(key)
            if isinstance(values, Mapping):
                tokens.extend(values.values())
        if include_search_extras:
            tokens.extend(_MATERIAL_SEARCH_EXTRAS.get(material_id, ()))
        matched = False
        for token in tokens:
            if not isinstance(token, str):
                continue
            stripped = unicodedata.normalize("NFKC", token).strip()
            if _SHORT_UPPER_CODE_RE.fullmatch(stripped) and not has_copper_context:
                if _token_in(nfkc, stripped, case_sensitive=True):
                    matched = True
                    break
            elif _token_in(normalized, token):
                matched = True
                break
        if matched:
            seen.add(material_id)
            found.append(row)
    return found


def _strip_profile_token(code: str) -> str:
    raw = code.strip().upper()
    for prefix in _VENDOR_PROFILE_PREFIXES:
        if raw.startswith(prefix):
            raw = raw[len(prefix):]
    if raw.startswith("T-") and len(raw) > 2 and raw[2].isdigit():
        raw = raw[2:]
    if len(raw) > 1 and raw[0] in ("J", "H") and raw[1].isdigit():
        raw = raw[1:]
    return raw


def _extract_duty_tier(tail: str) -> tuple[str, str, float]:
    if tail in {"-V", "V", "-V-SLOT", "VSLOT"}:
        return tail, "standard", 1.0
    geom = tail
    tier, scale = "standard", 1.0
    for suffix, t_name, s_val in (
        ("-HY", "heavy", 1.15),
        ("_HY", "heavy", 1.15),
        ("HY", "heavy", 1.15),
        ("-H", "heavy", 1.15),
        ("_H", "heavy", 1.15),
        ("H", "heavy", 1.15),
        ("-L", "light", 0.86),
        ("_L", "light", 0.86),
        ("L", "light", 0.86),
    ):
        if suffix == "L" and "SLOT" in geom:
            continue
        if geom.endswith(suffix):
            geom = geom[: -len(suffix)]
            tier, scale = t_name, s_val
            break
    if scale == 1.0:
        for prefix, t_name, s_val in (
            ("-HY", "heavy", 1.15),
            ("_HY", "heavy", 1.15),
            ("HY", "heavy", 1.15),
            ("-H", "heavy", 1.15),
            ("_H", "heavy", 1.15),
            ("H", "heavy", 1.15),
            ("-L", "light", 0.86),
            ("_L", "light", 0.86),
            ("L", "light", 0.86),
        ):
            if geom.startswith(prefix):
                geom = geom[len(prefix) :]
                tier, scale = t_name, s_val
                break
    cleaned = geom if geom in {"-V", "V", "-V-SLOT", "VSLOT"} else geom.strip("-_")
    return cleaned, tier, scale


def _resolve_profile_and_variant(code: str) -> tuple[str, str, float]:
    raw = code.strip()
    folded = raw.casefold()
    for row in _PROFILE_ROWS:
        if row[0].casefold() == folded or any(tok.casefold() == folded for tok in row[1]):
            return row[0], "standard", 1.0
    stripped = _strip_profile_token(raw)
    norm_stripped = _normalize_designation(stripped)
    for row in _PROFILE_ROWS:
        if any(_normalize_designation(_strip_profile_token(tok)) == norm_stripped for tok in (row[0], *row[1])):
            return row[0], "standard", 1.0
    m = re.match(r"^(\d{4,5})(.*)$", stripped)
    if m:
        head_raw, tail = m.group(1), m.group(2)
        mapped = "8080" if head_raw == "8840" else head_raw
        if any(row[0] == mapped for row in _PROFILE_ROWS):
            geom_tail, tier, scale = _extract_duty_tier(tail)
            if geom_tail in {"-V", "V", "-V-SLOT", "VSLOT"} and any(row[0] == f"{mapped}-V" for row in _PROFILE_ROWS):
                return f"{mapped}-V", tier, scale
            return mapped, tier, scale
    return stripped, "standard", 1.0


def _resolve_base_profile_code(code: str) -> str:
    return _resolve_profile_and_variant(code)[0]


def lookup_extrusion_profile(code: str) -> dict[str, Any]:
    """Return one metric T-slot or V-slot extrusion profile specification."""
    normalized = _normalize_designation(code)
    base_code, duty_tier, wall_scale = _resolve_profile_and_variant(code)
    for row in _PROFILE_ROWS:
        if row[0] == base_code or any(_normalize_designation(tok) == normalized for tok in (row[0], *row[1])):
            payload: dict[str, Any] = {
                "code": row[0],
                "series": row[2],
                "width_mm": row[3],
                "height_mm": row[4],
                "slot_width_mm": row[5],
                "slot_inner_width_mm": row[6],
                "slot_depth_mm": row[7],
                "center_bore_diameter_mm": row[8],
                "outer_fillet_radius_mm": row[9],
                "wall_thickness_mm": round(row[10] * wall_scale, 4),
                "recommended_material": row[11],
            }
            if duty_tier != "standard":
                payload["duty_tier"] = duty_tier
            return payload
    raise StdlibDigestError(f"unknown extrusion profile {code.strip()!r}")


def _cited_profiles(text: str, *, family_mentioned: bool = False) -> list[dict[str, Any]]:
    hits: list[tuple[int, int, str, dict[str, Any]]] = []
    for row in _PROFILE_ROWS:
        code = row[0]
        base_spec = lookup_extrusion_profile(code)
        for token in (code, *row[1]):
            for match in _token_pattern(token).finditer(text):
                hits.append((match.start(), match.end(), code, base_spec))
    for match in _PROFILE_TOKEN_RE.finditer(text):
        try:
            spec = lookup_extrusion_profile(match.group(0))
            hits.append((match.start(), match.end(), spec["code"], spec))
        except StdlibDigestError:
            continue
    chosen: list[dict[str, Any]] = []
    seen_keys: set[tuple[str, str | None]] = set()
    occupied: list[tuple[int, int]] = []
    for start, end, code, spec in sorted(hits, key=lambda item: (-(item[1] - item[0]), item[0])):
        if any(not (end <= left or start >= right) for left, right in occupied):
            continue
        occupied.append((start, end))
        key = (code, spec.get("duty_tier"))
        if key not in seen_keys:
            seen_keys.add(key)
            chosen.append(spec)
    if not chosen and (family_mentioned or _PROFILE_FAMILY_RE.search(text)):
        chosen.append(lookup_extrusion_profile("2020"))
    return chosen


def _interface_fits(contract: Any | None) -> list[tuple[float, str]]:
    interfaces: list[Any] = []
    if contract is None:
        return []
    raw_interfaces = getattr(contract, "interfaces", None)
    if isinstance(raw_interfaces, list):
        interfaces = raw_interfaces
    elif isinstance(contract, Mapping) and isinstance(contract.get("interfaces"), list):
        interfaces = list(contract["interfaces"])
    fits: list[tuple[float, str]] = []
    for iface in interfaces:
        if isinstance(iface, Mapping):
            tolerance = iface.get("tolerance")
            nominal = iface.get("nominal_mm")
            diameter = iface.get("diameter_mm")
        else:
            tolerance = getattr(iface, "tolerance", None)
            nominal = getattr(iface, "nominal_mm", None)
            diameter = getattr(iface, "diameter_mm", None)
        if not isinstance(tolerance, str) or tolerance.strip() not in _ISO_BANDS:
            continue
        size = diameter if _is_positive_number(diameter) else nominal
        if not _is_positive_number(size):
            continue
        fits.append((float(size), tolerance.strip()))
    return fits


def _nearest_nominal(
    numbers: list[tuple[int, int, float]],
    start: int,
    end: int,
) -> float | None:
    best: tuple[int, float] | None = None
    for num_start, num_end, value in numbers:
        if value < 1.0 or value > _STEP_EDGE_MM[-1]:
            continue
        if num_end < start:
            distance = start - num_end
        elif num_start > end:
            distance = num_start - end
        else:
            distance = 0
        if distance > 32:
            continue
        if best is None or distance < best[0]:
            best = (distance, value)
    return None if best is None else best[1]


def _nominal_from_bearings(band: str, bearings: list[dict[str, Any]]) -> float | None:
    for bearing in bearings:
        if bearing.get("shaft_fit") == band and _is_positive_number(bearing.get("bore_d_mm")):
            return float(bearing["bore_d_mm"])
        if bearing.get("housing_fit") == band and _is_positive_number(bearing.get("outer_d_mm")):
            return float(bearing["outer_d_mm"])
    return None


def _fastener_payload(
    row: tuple[str, float, float, float, float, float, float, float, float],
) -> dict[str, Any]:
    size, pitch, tap, close, normal, loose, cbore_d, cbore_depth, csink_d = row
    return {
        "size": size,
        "pitch_mm": pitch,
        "tap_drill_mm": tap,
        "clearance_close_mm": close,
        "clearance_normal_mm": normal,
        "clearance_loose_mm": loose,
        "cbore_diameter_mm": cbore_d,
        "cbore_depth_mm": cbore_depth,
        "csink_diameter_mm": csink_d,
        "csink_angle_deg": 90.0,
    }


def _bearing_payload(
    row: tuple[str, tuple[str, ...], float, float, float, str, str, float, float],
    *,
    with_fit_limits: bool,
) -> dict[str, Any]:
    designation, _aliases, bore, outer, width, shaft_fit, housing_fit, shoulder, housing_shoulder = row
    payload: dict[str, Any] = {
        "designation": designation,
        "bore_d_mm": bore,
        "outer_d_mm": outer,
        "width_mm": width,
        "shaft_fit": shaft_fit,
        "housing_fit": housing_fit,
        "shoulder_d_min_mm": shoulder,
        "housing_shoulder_d_max_mm": housing_shoulder,
    }
    if with_fit_limits:
        payload["shaft_limits"] = _fit_limits(bore, shaft_fit)
        payload["housing_limits"] = _fit_limits(outer, housing_fit)
    return payload


def _fit_limits(nominal_mm: float, band: str) -> dict[str, Any]:
    try:
        limits = lookup_iso286(nominal_mm, band)
    except StdlibDigestError as exc:
        return {"band": band, "status": "not_in_catalog", "reason": str(exc)}
    return {
        "band": limits["band"],
        "upper_um": limits["upper_um"],
        "lower_um": limits["lower_um"],
        "max_limit_mm": limits["max_limit_mm"],
        "min_limit_mm": limits["min_limit_mm"],
    }


def _material_payload(row: Mapping[str, Any]) -> dict[str, Any]:
    payload: dict[str, Any] = {"id": str(row.get("id"))}
    for key in ("name", "density_g_cm3", "yield_strength_mpa", "machinability_index"):
        if key in row and row.get(key) is not None:
            payload[key] = row[key]
    return payload


def _parse_thread_spec(spec: str) -> tuple[str, float | None]:
    match = _THREAD_RE.fullmatch(spec.strip())
    if match is None:
        raise StdlibDigestError(f"unknown fastener specification {spec.strip()!r}")
    size_text = match.group(1) or match.group(2)
    size = "M2.5" if size_text == "2.5" else f"M{size_text}"
    pitch = float(match.group(3)) if match.group(3) else None
    return size, pitch


def _tap_drill(size: str, pitch_mm: float) -> float | None:
    for row_size, pitch, drill, _coarse in _TAP_DRILL_ROWS:
        if row_size == size and abs(pitch - pitch_mm) <= 1e-6:
            return drill
    return None


def _step_index(nominal_mm: float) -> int:
    for index, edge in enumerate(_STEP_EDGE_MM):
        if nominal_mm <= edge:
            return index
    raise StdlibDigestError(
        f"nominal size {nominal_mm} mm is outside the ISO 286 table (1 mm through 250 mm)"
    )


def _bearing_row(
    designation: str,
) -> tuple[str, tuple[str, ...], float, float, float, str, str, float, float] | None:
    normalized = _normalize_designation(designation)
    if not normalized:
        return None
    for row in _BEARING_ROWS:
        tokens = (row[0], *row[1])
        if any(_normalize_designation(token) == normalized for token in tokens):
            return row
    return None


def _normalize_designation(designation: str) -> str:
    return "".join(
        ch.upper()
        for ch in designation
        if not ch.isspace() and ch not in "-_"
    )


def _token_pattern(token: str) -> re.Pattern[str]:
    body = re.escape(token).replace(r"\-", r"[\s_-]*").replace(r"\_", r"[\s_-]*")
    return re.compile(rf"(?<![A-Za-z0-9]){body}(?![A-Za-z0-9])", re.IGNORECASE)


def _normalize_material_text(text: str) -> str:
    return " ".join(unicodedata.normalize("NFKC", text).casefold().split())


def _token_in(haystack: str, token: str, *, case_sensitive: bool = False) -> bool:
    needle = " ".join(unicodedata.normalize("NFKC", token).split()) if case_sensitive else _normalize_material_text(token)
    if not needle:
        return False
    start = 0
    while True:
        index = haystack.find(needle, start)
        if index < 0:
            return False
        end = index + len(needle)
        if _is_material_boundary(haystack, index - 1, -1) and _is_material_boundary(haystack, end, 1):
            return True
        start = index + 1


def _is_material_boundary(text: str, index: int, direction: int) -> bool:
    if not 0 <= index < len(text):
        return True
    char = text[index]
    if char == ".":
        # A sentence-ending period is a boundary, but a dot inside a grade is not.
        adjacent = index + direction
        return not (0 <= adjacent < len(text) and text[adjacent].isalnum())
    # Kana and Han characters can run directly into a grade or material name.
    codepoint = ord(char)
    return (
        (not char.isalnum() and char not in "_-")
        or 0x3040 <= codepoint <= 0x30FF
        or 0x3400 <= codepoint <= 0x9FFF
    )


def _is_positive_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and float(value) > 0.0


def _encode(payload: Mapping[str, Any]) -> str:
    return json.dumps(payload, ensure_ascii=False, separators=(",", ":"), sort_keys=True)


def _encoded_size(payload: Mapping[str, Any]) -> int:
    return len(_encode(payload).encode("utf-8"))


def _fit_digest(payload: dict[str, Any]) -> str:
    """Drop lower-priority detail until the digest fits. Never invent replacements."""
    if _encoded_size(payload) <= DIGEST_LIMIT_BYTES:
        return _encode(payload)

    for bearing in payload.get("bearings") or []:
        if isinstance(bearing, dict):
            bearing.pop("shaft_limits", None)
            bearing.pop("housing_limits", None)
    payload["truncated"] = True
    if _encoded_size(payload) <= DIGEST_LIMIT_BYTES:
        return _encode(payload)

    for key in ("iso286", "materials", "profiles", "bearings", "threads"):
        rows = payload.get(key)
        if not isinstance(rows, list):
            continue
        while rows and _encoded_size(payload) > DIGEST_LIMIT_BYTES:
            rows.pop()
        if _encoded_size(payload) <= DIGEST_LIMIT_BYTES:
            return _encode(payload)

    payload.pop("standards_note", None)
    payload.pop("note", None)
    if _encoded_size(payload) <= DIGEST_LIMIT_BYTES:
        return _encode(payload)

    minimal = {
        "source": payload.get("source"),
        "rule": payload.get("rule"),
        "truncated": True,
        "absent_threads": payload.get("absent_threads", []),
    }
    text = _encode(minimal)
    if len(text.encode("utf-8")) <= DIGEST_LIMIT_BYTES:
        return text
    return _encode({"source": "cad-stdlib+schemas/materials.json", "truncated": True})


def lookup_electromech_part(code: str) -> dict[str, Any]:
    """Look up an ISO 4161 / ISO 8820 electromechanical catalog item via ``bom_resolver``."""
    from .bom_resolver import lookup_electromech_catalog

    spec = lookup_electromech_catalog(code)
    if spec is None:
        raise StdlibDigestError(f"unknown electromechanical catalog part {code.strip()!r}")
    return spec
