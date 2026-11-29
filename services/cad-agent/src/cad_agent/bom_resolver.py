"""Modular electromechanical BOM table parser and standard/placeholder resolver.

Maps extracted PDF/text BOM rows onto either:
- ``standard_catalog``: off-the-shelf fasteners/fuses/brackets backed by ``cad-stdlib``
- ``custom_sheet_metal``: fabricated copper busbars & sheet-metal brackets
- ``placeholder_envelope``: OEM / molded / electrical components whose detailed
  dimensions are deferred to 3D master data under drawing Note 2
  (``未注尺寸按照三维数据执行``).
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Any, Literal, Mapping, Sequence

ResolutionKind = Literal["standard_catalog", "custom_sheet_metal", "placeholder_envelope"]

# Transcribed canonical electromechanical specs aligned with crates/cad-stdlib/src/electromech.rs.
_ELECTROMECH_CATALOG: dict[str, dict[str, Any]] = {
    "ISO4161-M5": {
        "code": "ISO4161-M5",
        "standard": "ISO 4161 / DIN 6923",
        "category": "flange_nut",
        "envelope_mm": (11.8, 11.8, 5.0),
        "mounting_hole_dia_mm": 5.0,
        "thread_size": "M5",
    },
    "ISO4161-M6": {
        "code": "ISO4161-M6",
        "standard": "ISO 4161 / DIN 6923",
        "category": "flange_nut",
        "envelope_mm": (14.2, 14.2, 6.0),
        "mounting_hole_dia_mm": 6.0,
        "thread_size": "M6",
    },
    "ISO4161-M8": {
        "code": "ISO4161-M8",
        "standard": "ISO 4161 / DIN 6923",
        "category": "flange_nut",
        "envelope_mm": (17.9, 17.9, 8.0),
        "mounting_hole_dia_mm": 8.0,
        "thread_size": "M8",
    },
    "ISO4161-M10": {
        "code": "ISO4161-M10",
        "standard": "ISO 4161 / DIN 6923",
        "category": "flange_nut",
        "envelope_mm": (21.8, 21.8, 10.0),
        "mounting_hole_dia_mm": 10.0,
        "thread_size": "M10",
    },
    "MIDI-30A": {
        "code": "MIDI-30A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (41.0, 12.0, 8.5),
        "mounting_hole_dia_mm": 5.5,
        "mounting_pitch_mm": 30.0,
        "rated_current_a": 30,
    },
    "MIDI-40A": {
        "code": "MIDI-40A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (41.0, 12.0, 8.5),
        "mounting_hole_dia_mm": 5.5,
        "mounting_pitch_mm": 30.0,
        "rated_current_a": 40,
    },
    "MIDI-50A": {
        "code": "MIDI-50A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (41.0, 12.0, 8.5),
        "mounting_hole_dia_mm": 5.5,
        "mounting_pitch_mm": 30.0,
        "rated_current_a": 50,
    },
    "MIDI-60A": {
        "code": "MIDI-60A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (41.0, 12.0, 8.5),
        "mounting_hole_dia_mm": 5.5,
        "mounting_pitch_mm": 30.0,
        "rated_current_a": 60,
    },
    "MIDI-80A": {
        "code": "MIDI-80A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (41.0, 12.0, 8.5),
        "mounting_hole_dia_mm": 5.5,
        "mounting_pitch_mm": 30.0,
        "rated_current_a": 80,
    },
    "MIDI-100A": {
        "code": "MIDI-100A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (41.0, 12.0, 8.5),
        "mounting_hole_dia_mm": 5.5,
        "mounting_pitch_mm": 30.0,
        "rated_current_a": 100,
    },
    "MEGA-125A": {
        "code": "MEGA-125A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (68.6, 19.0, 9.9),
        "mounting_hole_dia_mm": 8.5,
        "mounting_pitch_mm": 50.8,
        "rated_current_a": 125,
    },
    "MEGA-150A": {
        "code": "MEGA-150A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (68.6, 19.0, 9.9),
        "mounting_hole_dia_mm": 8.5,
        "mounting_pitch_mm": 50.8,
        "rated_current_a": 150,
    },
    "MEGA-200A": {
        "code": "MEGA-200A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (68.6, 19.0, 9.9),
        "mounting_hole_dia_mm": 8.5,
        "mounting_pitch_mm": 50.8,
        "rated_current_a": 200,
    },
    "MEGA-250A": {
        "code": "MEGA-250A",
        "standard": "ISO 8820-5",
        "category": "bolt_down_fuse",
        "envelope_mm": (68.6, 19.0, 9.9),
        "mounting_hole_dia_mm": 8.5,
        "mounting_pitch_mm": 50.8,
        "rated_current_a": 250,
    },
    "MINI-15A": {
        "code": "MINI-15A",
        "standard": "ISO 8820-3",
        "category": "blade_fuse",
        "envelope_mm": (10.9, 3.8, 16.3),
        "rated_current_a": 15,
    },
    "MINI-20A": {
        "code": "MINI-20A",
        "standard": "ISO 8820-3",
        "category": "blade_fuse",
        "envelope_mm": (10.9, 3.8, 16.3),
        "rated_current_a": 20,
    },
    "MINI-30A": {
        "code": "MINI-30A",
        "standard": "ISO 8820-3",
        "category": "blade_fuse",
        "envelope_mm": (10.9, 3.8, 16.3),
        "rated_current_a": 30,
    },
    "LP-MINI-15A": {
        "code": "LP-MINI-15A",
        "standard": "ISO 8820-9",
        "category": "blade_fuse",
        "envelope_mm": (10.9, 3.8, 8.7),
        "rated_current_a": 15,
    },
    "LP-MINI-20A": {
        "code": "LP-MINI-20A",
        "standard": "ISO 8820-9",
        "category": "blade_fuse",
        "envelope_mm": (10.9, 3.8, 8.7),
        "rated_current_a": 20,
    },
    "LP-MINI-30A": {
        "code": "LP-MINI-30A",
        "standard": "ISO 8820-9",
        "category": "blade_fuse",
        "envelope_mm": (10.9, 3.8, 8.7),
        "rated_current_a": 30,
    },
    "MINI-FUSE-HOLDER": {
        "code": "MINI-FUSE-HOLDER",
        "standard": "ISO 8820-3",
        "category": "fuse_holder",
        "envelope_mm": (18.0, 10.5, 22.0),
        "rated_current_a": 30,
    },
    "DIN-BRACKET-35": {
        "code": "DIN-BRACKET-35",
        "standard": "EN 60715",
        "category": "mounting_bracket",
        "envelope_mm": (45.0, 35.0, 15.0),
        "mounting_hole_dia_mm": 5.5,
        "mounting_pitch_mm": 25.0,
    },
    "ISO-L-BRACKET-M6": {
        "code": "ISO-L-BRACKET-M6",
        "standard": "Internal Standard",
        "category": "mounting_bracket",
        "envelope_mm": (40.0, 30.0, 35.0),
        "mounting_hole_dia_mm": 6.6,
        "mounting_pitch_mm": 20.0,
    },
}

_NOTE2_RE = re.compile(
    r"(未注尺寸按照三维数据执行|未注尺寸按三维|refer\s+to\s+3d\s+(?:cad|master|model))",
    re.IGNORECASE,
)
_FLANGE_NUT_RE = re.compile(r"(?:ISO\s*4161|DIN\s*6923|法兰面螺母|法兰螺母).*?\b(M(?:5|6|8|10))\b", re.IGNORECASE)
_M_SIZE_NUT_RE = re.compile(r"\b(M(?:5|6|8|10))\b.*?(?:螺母|nut)", re.IGNORECASE)
_MIDI_RE = re.compile(r"\bMIDI\b[^\d]*(\d{2,3})\s*A?", re.IGNORECASE)
_MEGA_RE = re.compile(r"\bMEGA\b[^\d]*(\d{3})\s*A?", re.IGNORECASE)
_LP_MINI_RE = re.compile(r"\b(?:LP[\s_-]*MINI|MINI[\s_-]*LP|小号低矮)\b[^\d]*(\d{2})\s*A?", re.IGNORECASE)
_MINI_RE = re.compile(r"\bMINI\b[^\d]*(\d{2})\s*A?", re.IGNORECASE)
_HOLDER_RE = re.compile(r"(?:保险丝座|熔断器座|fuse\s*holder)", re.IGNORECASE)
_SHEET_BUSBAR_RE = re.compile(r"(?:铜排|汇流排|母排|汇流条|busbar|钣金|支架|bracket)", re.IGNORECASE)
_BOM_LINE_RE = re.compile(
    r"^\s*(\d+)\s+[|]?\s*([A-Za-z0-9._-]+)\s+[|]?\s*(.+?)\s+[|]?\s*(\d+)\s*(?:[|]\s*([^\r\n]+))?$"
)


@dataclass(frozen=True, slots=True)
class BomItemInput:
    """Normalized BOM row parsed from engineering drawing text or metadata."""

    item_no: int
    part_number: str
    description: str
    qty: int = 1
    material: str | None = None
    notes: str = ""


@dataclass(frozen=True, slots=True)
class ResolvedBomItem:
    """Resolved engineering status for a single BOM row."""

    item_no: int
    part_number: str
    description: str
    qty: int
    resolution_kind: ResolutionKind
    placeholder_envelope: bool
    placeholder_note: str | None
    stdlib_code: str | None
    envelope_mm: tuple[float, float, float] | None
    standard_spec: dict[str, Any] | None

    def to_dict(self) -> dict[str, Any]:
        return {
            "item_no": self.item_no,
            "part_number": self.part_number,
            "description": self.description,
            "qty": self.qty,
            "resolution_kind": self.resolution_kind,
            "placeholder_envelope": self.placeholder_envelope,
            "placeholder_note": self.placeholder_note,
            "stdlib_code": self.stdlib_code,
            "envelope_mm": list(self.envelope_mm) if self.envelope_mm is not None else None,
            "standard_spec": self.standard_spec,
        }


@dataclass(frozen=True, slots=True)
class BomResolutionReport:
    """Complete resolution summary across an assembly BOM."""

    requires_3d_master_data: bool
    items: tuple[ResolvedBomItem, ...]
    standard_count: int
    sheet_metal_count: int
    placeholder_count: int

    def to_dict(self) -> dict[str, Any]:
        return {
            "requires_3d_master_data": self.requires_3d_master_data,
            "standard_count": self.standard_count,
            "sheet_metal_count": self.sheet_metal_count,
            "placeholder_count": self.placeholder_count,
            "items": [item.to_dict() for item in self.items],
        }


def lookup_electromech_catalog(code: str) -> dict[str, Any] | None:
    """Look up a canonical electromechanical part specification from the synced stdlib table."""
    key = code.strip().upper().replace("_", "-").replace(" ", "-")
    return dict(_ELECTROMECH_CATALOG[key]) if key in _ELECTROMECH_CATALOG else None


def parse_bom_text(raw_text: str) -> list[BomItemInput]:
    """Parse structured BOM rows from tabular PDF/plain text lines."""
    items: list[BomItemInput] = []
    for line in raw_text.splitlines():
        cleaned = line.strip()
        if not cleaned:
            continue
        m = _BOM_LINE_RE.match(cleaned)
        if not m:
            continue
        item_no = int(m.group(1))
        part_no = m.group(2).strip()
        desc = m.group(3).strip().rstrip("|").strip()
        qty = max(1, int(m.group(4)))
        mat = m.group(5).strip() if m.group(5) else None
        items.append(BomItemInput(item_no=item_no, part_number=part_no, description=desc, qty=qty, material=mat))
    return items


def resolve_bom_items(
    items: Sequence[BomItemInput],
    *,
    drawing_notes: str = "",
) -> BomResolutionReport:
    """Classify each BOM item against ``cad-stdlib::electromech`` or explicit 3D placeholders."""
    note2_active = bool(_NOTE2_RE.search(drawing_notes))
    resolved: list[ResolvedBomItem] = []

    for item in items:
        combined = f"{item.part_number} {item.description} {item.material or ''} {item.notes}".strip()
        stdlib_code = _match_catalog_code(combined)
        if stdlib_code is not None:
            spec = _ELECTROMECH_CATALOG[stdlib_code]
            resolved.append(
                ResolvedBomItem(
                    item_no=item.item_no,
                    part_number=item.part_number,
                    description=item.description,
                    qty=item.qty,
                    resolution_kind="standard_catalog",
                    placeholder_envelope=False,
                    placeholder_note=None,
                    stdlib_code=stdlib_code,
                    envelope_mm=tuple(float(v) for v in spec["envelope_mm"]),
                    standard_spec=dict(spec),
                )
            )
            continue

        if _SHEET_BUSBAR_RE.search(combined) and "塑壳" not in combined and "上盖" not in combined and "下壳" not in combined:
            resolved.append(
                ResolvedBomItem(
                    item_no=item.item_no,
                    part_number=item.part_number,
                    description=item.description,
                    qty=item.qty,
                    resolution_kind="custom_sheet_metal",
                    placeholder_envelope=note2_active,
                    placeholder_note=(
                        "Custom formed busbar/bracket; any undimensioned bends follow 3D master data (Note 2)."
                        if note2_active
                        else None
                    ),
                    stdlib_code=None,
                    envelope_mm=None,
                    standard_spec=None,
                )
            )
            continue

        reason = (
            "Note 2 (`未注尺寸按照三维数据执行`): envelope placeholder deferred to 3D master STEP/IGES data."
            if note2_active
            else "Non-standard OEM sub-component modeled as bounding envelope placeholder."
        )
        resolved.append(
            ResolvedBomItem(
                item_no=item.item_no,
                part_number=item.part_number,
                description=item.description,
                qty=item.qty,
                resolution_kind="placeholder_envelope",
                placeholder_envelope=True,
                placeholder_note=reason,
                stdlib_code=None,
                envelope_mm=None,
                standard_spec=None,
            )
        )

    std_n = sum(1 for r in resolved if r.resolution_kind == "standard_catalog")
    sm_n = sum(1 for r in resolved if r.resolution_kind == "custom_sheet_metal")
    ph_n = sum(1 for r in resolved if r.placeholder_envelope)
    return BomResolutionReport(
        requires_3d_master_data=note2_active or ph_n > 0,
        items=tuple(resolved),
        standard_count=std_n,
        sheet_metal_count=sm_n,
        placeholder_count=ph_n,
    )


def build_insert_component_commands(
    resolved_items: Sequence[ResolvedBomItem],
    node_sources: Mapping[str, str],
    placements: Mapping[str, tuple[tuple[float, float, float], tuple[float, float, float]]] | None = None,
) -> list[dict[str, Any]]:
    """Build valid ``insert_component`` semantic commands with explicit placeholder metadata."""
    commands: list[dict[str, Any]] = []
    pos_map = placements or {}
    for item in resolved_items:
        source_node = node_sources.get(item.part_number)
        if not source_node:
            continue
        for inst_idx in range(item.qty):
            key = f"{item.part_number}_{inst_idx + 1}" if item.qty > 1 else item.part_number
            trans, rot = pos_map.get(key, pos_map.get(item.part_number, ((0.0, 0.0, 0.0), (0.0, 0.0, 0.0))))
            args: dict[str, Any] = {
                "name": f"{item.part_number} #{inst_idx + 1}" if item.qty > 1 else item.part_number,
                "source": {"kind": "local_node", "node_id": source_node},
                "translation_mm": [float(v) for v in trans],
                "rotation_deg": [float(v) for v in rot],
                "grounded": item.item_no == 1 and inst_idx == 0,
            }
            if item.placeholder_envelope:
                args["placeholder_envelope"] = True
                if item.placeholder_note:
                    args["placeholder_note"] = item.placeholder_note
            commands.append({"command": "insert_component", "args": args})
    return commands


def _match_catalog_code(text: str) -> str | None:
    if m := _FLANGE_NUT_RE.search(text):
        code = f"ISO4161-{m.group(1).upper()}"
        if code in _ELECTROMECH_CATALOG:
            return code
    if m := _M_SIZE_NUT_RE.search(text):
        code = f"ISO4161-{m.group(1).upper()}"
        if code in _ELECTROMECH_CATALOG:
            return code
    if m := _MEGA_RE.search(text):
        code = f"MEGA-{m.group(1)}A"
        if code in _ELECTROMECH_CATALOG:
            return code
    if m := _MIDI_RE.search(text):
        code = f"MIDI-{m.group(1)}A"
        if code in _ELECTROMECH_CATALOG:
            return code
    if m := _LP_MINI_RE.search(text):
        code = f"LP-MINI-{m.group(1)}A"
        if code in _ELECTROMECH_CATALOG:
            return code
    if m := _MINI_RE.search(text):
        code = f"MINI-{m.group(1)}A"
        if code in _ELECTROMECH_CATALOG:
            return code
    if _HOLDER_RE.search(text):
        return "MINI-FUSE-HOLDER"
    if "DIN" in text.upper() and ("35" in text or "导轨" in text):
        return "DIN-BRACKET-35"
    return None
