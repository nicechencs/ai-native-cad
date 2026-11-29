"""Standard aluminum extrusion profiles and 2D DXF/SVG sketch importers."""

from __future__ import annotations

import copy
import math
import re
import xml.etree.ElementTree as ET
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from numbers import Real
from pathlib import Path
from typing import Any

from aicad.semantic import circle_entity, line_entity, polyline_entities, profile_loop
from aicad.units import mm


@dataclass(frozen=True)
class ExtrusionProfileSpec:
    """Metric T-slot / V-slot extrusion profile specification."""

    code: str
    aliases: tuple[str, ...]
    standard: str
    series: str
    pitch_mm: float
    cols: int
    rows: int
    width_mm: float
    height_mm: float
    slot_width_mm: float
    slot_mouth_width_mm: float
    slot_inner_width_mm: float
    slot_depth_mm: float
    slot_lip_thickness_mm: float
    center_bore_diameter_mm: float
    wall_thickness_mm: float
    outer_fillet_radius_mm: float
    recommended_material: str


_PROFILES: tuple[ExtrusionProfileSpec, ...] = (
    ExtrusionProfileSpec("1020", ("10x20", "20x10", "EU-1020", "AOB05-1020M"), "GB/T 5237 / Mini 10x20 Slot-4", "metric_t_slot", 10.0, 2, 1, 20.0, 10.0, 4.3, 4.3, 7.6, 4.5, 1.5, 3.3, 1.5, 0.8, "Al-6063-T5"),
    ExtrusionProfileSpec("1530", ("15x30", "30x15", "EU-1530", "GB-1530", "FL-1530", "AOB05-1530"), "GB/T 5237 / EU 15x30 Slot-6", "metric_t_slot", 15.0, 1, 1, 30.0, 15.0, 6.5, 6.5, 10.6, 10.3, 2.4, 5.0, 2.2, 1.0, "Al-6063-T5"),
    ExtrusionProfileSpec("2020", ("20x20", "EU-2020", "GB-2020", "T-2020"), "GB/T 5237 / EU 20 Slot-6", "metric_t_slot", 20.0, 1, 1, 20.0, 20.0, 6.2, 6.2, 11.0, 5.8, 1.8, 4.2, 1.8, 1.0, "Al-6063-T5"),
    ExtrusionProfileSpec("2040", ("20x40", "EU-2040", "GB-2040", "T-2040"), "GB/T 5237 / EU 20 Slot-6", "metric_t_slot", 20.0, 1, 2, 20.0, 40.0, 6.2, 6.2, 11.0, 5.8, 1.8, 4.2, 1.8, 1.0, "Al-6063-T5"),
    ExtrusionProfileSpec("2080", ("20x80", "80x20", "EU-2080", "GB-2080", "H2080", "AOB02-H2080"), "GB/T 5237 / EU 20x80 Slot-6", "metric_t_slot", 20.0, 4, 1, 80.0, 20.0, 6.2, 6.2, 11.0, 5.8, 1.8, 5.0, 2.0, 1.5, "Al-6063-T5"),
    ExtrusionProfileSpec("3030", ("30x30", "EU-3030", "GB-3030", "T-3030"), "GB/T 5237 / EU 30 Slot-8", "metric_t_slot", 30.0, 1, 1, 30.0, 30.0, 8.2, 8.2, 16.0, 9.0, 2.5, 6.8, 2.2, 2.0, "Al-6063-T5"),
    ExtrusionProfileSpec("3060", ("30x60", "EU-3060", "GB-3060", "T-3060"), "GB/T 5237 / EU 30 Slot-8", "metric_t_slot", 30.0, 1, 2, 30.0, 60.0, 8.2, 8.2, 16.0, 9.0, 2.5, 6.8, 2.2, 2.0, "Al-6063-T5"),
    ExtrusionProfileSpec("4040", ("40x40", "EU-4040", "GB-4040", "T-4040"), "GB/T 5237 / EU 40 Slot-8", "metric_t_slot", 40.0, 1, 1, 40.0, 40.0, 8.2, 8.2, 18.6, 12.0, 3.2, 10.2, 2.8, 2.5, "Al-6063-T5"),
    ExtrusionProfileSpec("4060", ("40x60", "60x40", "EU-4060", "GB-4060", "H4060", "AOB02-H4060"), "GB/T 5237 / EU 40x60 Slot-8", "metric_t_slot", 40.0, 1, 1, 60.0, 40.0, 8.2, 8.2, 18.6, 11.0, 3.0, 10.2, 2.6, 2.0, "Al-6063-T5"),
    ExtrusionProfileSpec("4080", ("40x80", "EU-4080", "GB-4080", "T-4080"), "GB/T 5237 / EU 40 Slot-8", "metric_t_slot", 40.0, 1, 2, 40.0, 80.0, 8.2, 8.2, 18.6, 12.0, 3.2, 10.2, 2.8, 2.5, "Al-6063-T5"),
    ExtrusionProfileSpec("40120", ("40x120", "120x40", "EU-40120", "GB-40120", "AGB06-40120YA"), "GB/T 5237 / EU 40x120 Slot-8", "metric_t_slot", 40.0, 3, 1, 120.0, 40.0, 8.2, 8.2, 18.6, 11.5, 3.2, 6.8, 2.8, 1.5, "Al-6063-T5"),
    ExtrusionProfileSpec("4545", ("45x45", "EU-4545", "GB-4545", "T-4545"), "Bosch Rexroth 45 Slot-10", "metric_t_slot", 45.0, 1, 1, 45.0, 45.0, 10.2, 10.2, 22.0, 13.5, 3.5, 10.2, 3.0, 2.5, "Al-6063-T5"),
    ExtrusionProfileSpec("4590", ("45x90", "90x45", "EU-4590", "GB-4590", "H4590Y", "AOB02-H4590Y"), "Bosch Rexroth 45x90 Slot-10", "metric_t_slot", 45.0, 2, 1, 90.0, 45.0, 10.2, 10.2, 22.0, 13.5, 3.5, 10.2, 3.0, 2.5, "Al-6063-T5"),
    ExtrusionProfileSpec("6060", ("60x60", "EU-6060", "GB-6060", "T-6060"), "GB/T 5237 / EU 30-grid 60x60 Slot-8", "metric_t_slot", 30.0, 2, 2, 60.0, 60.0, 8.2, 8.2, 16.0, 9.0, 2.5, 6.8, 2.5, 2.0, "Al-6063-T5"),
    ExtrusionProfileSpec("8080", ("80x80", "EU-8080", "GB-8080", "T-8080", "8840"), "GB/T 5237 / EU 40-grid 80x80 Slot-8", "metric_t_slot", 40.0, 2, 2, 80.0, 80.0, 8.2, 8.2, 18.6, 12.0, 3.2, 10.2, 3.0, 2.5, "Al-6063-T5"),
    ExtrusionProfileSpec("9090", ("90x90", "EU-9090", "GB-9090", "H9090Y", "AOB02-H9090Y"), "Bosch Rexroth 90x90 Slot-10", "metric_t_slot", 45.0, 2, 2, 90.0, 90.0, 10.2, 10.2, 22.0, 13.5, 3.5, 10.2, 3.0, 2.0, "Al-6063-T5"),
    ExtrusionProfileSpec("2020-V", ("V-2020", "V2020", "2020V", "2020-V-SLOT"), "OpenBuilds V-Slot 2020", "v_slot", 20.0, 1, 1, 20.0, 20.0, 6.2, 9.2, 11.0, 6.0, 1.8, 4.2, 1.8, 1.0, "Al-6063-T5"),
    ExtrusionProfileSpec("2040-V", ("V-2040", "V2040", "2040V", "2040-V-SLOT"), "OpenBuilds V-Slot 2040", "v_slot", 20.0, 1, 2, 20.0, 40.0, 6.2, 9.2, 11.0, 6.0, 1.8, 4.2, 1.8, 1.0, "Al-6063-T5"),
)


def list_extrusion_profiles() -> list[ExtrusionProfileSpec]:
    """Return every standard extrusion profile in the catalog."""
    return list(_PROFILES)


def _strip_vendor_prefixes(raw: str) -> str:
    s = raw.strip().upper()
    for prefix in (
        "TXCL-H6-",
        "ATY05-F-",
        "ATY05-",
        "AOB05-",
        "AOB02-",
        "AGB06-",
        "ATS05-",
        "ATS02-",
        "FL-",
        "FL_",
        "EU-",
        "GB-",
    ):
        if s.startswith(prefix):
            s = s[len(prefix) :]
    if s.startswith("T-") and len(s) > 2 and s[2].isdigit():
        s = s[2:]
    if len(s) > 1 and s[0] in {"J", "H"} and s[1].isdigit():
        s = s[1:]
    return s


def _extract_duty_tier(tail: str) -> tuple[str, float]:
    if tail in {"-V", "V", "-V-SLOT"}:
        return tail, 1.0
    geom = tail
    scale = 1.0
    for suffix, s_val in (
        ("-HY", 1.15),
        ("_HY", 1.15),
        ("HY", 1.15),
        ("-H", 1.15),
        ("_H", 1.15),
        ("H", 1.15),
        ("-L", 0.86),
        ("_L", 0.86),
        ("L", 0.86),
    ):
        if suffix == "L" and "SLOT" in geom:
            continue
        if geom.endswith(suffix):
            geom = geom[: -len(suffix)]
            scale = s_val
            break
    if scale == 1.0:
        for prefix, s_val in (
            ("-HY", 1.15),
            ("_HY", 1.15),
            ("HY", 1.15),
            ("-H", 1.15),
            ("_H", 1.15),
            ("H", 1.15),
            ("-L", 0.86),
            ("_L", 0.86),
            ("L", 0.86),
        ):
            if geom.startswith(prefix):
                geom = geom[len(prefix) :]
                scale = s_val
                break
    cleaned = geom if geom in {"-V", "V", "-V-SLOT"} else geom.strip("-_")
    return cleaned, scale


def _apply_duty_tier(spec: ExtrusionProfileSpec, wall_scale: float) -> ExtrusionProfileSpec:
    if abs(wall_scale - 1.0) <= 1e-9:
        return spec
    max_lip = max(0.8, spec.slot_depth_mm - 1.5)
    new_wall = round(spec.wall_thickness_mm * wall_scale, 6)
    new_lip = round(min(max_lip, max(0.8, spec.slot_lip_thickness_mm * wall_scale)), 6)
    return ExtrusionProfileSpec(
        spec.code,
        spec.aliases,
        spec.standard,
        spec.series,
        spec.pitch_mm,
        spec.cols,
        spec.rows,
        spec.width_mm,
        spec.height_mm,
        spec.slot_width_mm,
        spec.slot_mouth_width_mm,
        spec.slot_inner_width_mm,
        spec.slot_depth_mm,
        new_lip,
        spec.center_bore_diameter_mm,
        new_wall,
        spec.outer_fillet_radius_mm,
        spec.recommended_material,
    )


def _resolve_profile_and_variant(code: str) -> tuple[ExtrusionProfileSpec, dict[str, Any]]:
    raw = code.strip()
    key = raw.casefold()
    for spec in _PROFILES:
        if spec.code.casefold() == key or any(a.casefold() == key for a in spec.aliases):
            return spec, {
                "sealed_sides": [False, False, False, False],
                "quarter_round": False,
                "only_top_slot": spec.code == "1020",
                "only_lr_slots": spec.code == "1530",
                "duty_scale": 1.0,
            }
    norm = _strip_vendor_prefixes(raw)
    for spec in _PROFILES:
        if spec.code.upper() == norm or any(a.upper() == norm for a in spec.aliases):
            return spec, {
                "sealed_sides": [False, False, False, False],
                "quarter_round": False,
                "only_top_slot": spec.code == "1020",
                "only_lr_slots": spec.code == "1530",
                "duty_scale": 1.0,
            }
    m = re.match(r"^(\d{4,5})(.*)$", norm)
    if m:
        head_raw, tail = m.group(1), m.group(2)
        mapped = "8080" if head_raw == "8840" else head_raw
        for spec in _PROFILES:
            if spec.code == mapped:
                geom_tail, wall_scale = _extract_duty_tier(tail)
                if geom_tail in {"-V", "V", "-V-SLOT"}:
                    for vspec in _PROFILES:
                        if vspec.code == f"{mapped}-V":
                            return _apply_duty_tier(vspec, wall_scale), {
                                "sealed_sides": [False, False, False, False],
                                "quarter_round": False,
                                "only_top_slot": False,
                                "only_lr_slots": False,
                                "duty_scale": wall_scale,
                            }
                has_r = head_raw == "8840" or ("R" in geom_tail and not geom_tail.endswith("JR"))
                if mapped == "1530" and "D" in geom_tail:
                    sealed = [False, True, False, False]
                elif geom_tail.endswith(("GEE", "GE")) or "AE" in geom_tail:
                    sealed = [True, True, False, True]
                elif geom_tail.endswith("EE"):
                    sealed = [True, True, False, False]
                elif geom_tail.endswith("G"):
                    sealed = [False, True, False, True]
                elif geom_tail.endswith(("E", "FE", "RE")):
                    sealed = [True, False, False, False]
                else:
                    sealed = [False, False, False, False]
                return _apply_duty_tier(spec, wall_scale), {
                    "sealed_sides": sealed,
                    "quarter_round": has_r,
                    "only_top_slot": mapped == "1020",
                    "only_lr_slots": mapped == "1530",
                    "duty_scale": wall_scale,
                }
    raise KeyError(f"unknown extrusion profile: {code!r}")


def lookup_extrusion_profile(code: str) -> ExtrusionProfileSpec:
    """Resolve an extrusion profile by canonical code, alias, or vendor variant."""
    return _resolve_profile_and_variant(code)[0]


def _arc_entity(
    entity_id: str,
    center_mm: list[float],
    start_mm: list[float],
    end_mm: list[float],
    *,
    ccw: bool = True,
) -> dict[str, Any]:
    return {
        "kind": "arc",
        "id": entity_id,
        "center_mm": [round(center_mm[0], 6), round(center_mm[1], 6)],
        "start_mm": [round(start_mm[0], 6), round(start_mm[1], 6)],
        "end_mm": [round(end_mm[0], 6), round(end_mm[1], 6)],
        "ccw": bool(ccw),
        "construction": False,
    }


def _pt(x: float, y: float) -> list[float]:
    return [round(x, 6), round(y, 6)]


def _map_side(side: str, hx: float, hy: float, s: float, n: float) -> list[float]:
    if side == "bottom":
        return _pt(s, -hy + n)
    if side == "right":
        return _pt(hx - n, s)
    if side == "top":
        return _pt(-s, hy - n)
    return _pt(-hx + n, -s)


def _extrusion_sketch_payload(
    spec: ExtrusionProfileSpec,
    *,
    plane: str = "xy",
    variant: dict[str, Any] | None = None,
) -> dict[str, Any]:
    variant = variant or {
        "sealed_sides": [False, False, False, False],
        "quarter_round": False,
        "only_top_slot": spec.code == "1020",
        "only_lr_slots": spec.code == "1530",
    }
    hx = 0.5 * spec.width_mm
    hy = 0.5 * spec.height_mm
    r = spec.outer_fillet_radius_mm

    def centers(count: int, total_len: float, pitch_val: float | None = None) -> list[float]:
        p = spec.pitch_mm if pitch_val is None else pitch_val
        start = -0.5 * total_len + 0.5 * p
        return [start + idx * p for idx in range(count)]

    pitch_x = float(variant.get("pitch_x_mm", spec.pitch_mm))
    pitch_y = float(variant.get("pitch_y_mm", spec.pitch_mm))

    entities: list[dict[str, Any]] = []
    outer_ids: list[str] = []
    loops: list[dict[str, Any]] = []
    seg_idx = 0
    pocket_idx = 0

    mouth_h = 0.5 * spec.slot_mouth_width_mm
    throat_h = 0.5 * spec.slot_width_mm
    inner_h = 0.5 * spec.slot_inner_width_mm
    bevel_d = max(0.0, mouth_h - throat_h) if spec.series == "v_slot" else 0.0
    lip_d = max(spec.slot_lip_thickness_mm, bevel_d + 0.4)
    shoulder_d = min(spec.slot_depth_mm - 1.0, lip_d + 1.2)
    depth = spec.slot_depth_mm

    diag_margin = max(0.55 * spec.wall_thickness_mm, 1.0)
    diag_limit = 0.5 * spec.pitch_mm - diag_margin
    bevel_corner_web = not (variant["only_top_slot"] or variant["only_lr_slots"])

    def append_slot(side: str, cs: float, pts: list[list[float]]) -> None:
        pts.append(_map_side(side, hx, hy, cs - mouth_h, 0.0))
        if bevel_d > 1e-6:
            pts.append(_map_side(side, hx, hy, cs - throat_h, bevel_d))
        pts.append(_map_side(side, hx, hy, cs - throat_h, lip_d))
        pts.append(_map_side(side, hx, hy, cs - inner_h, shoulder_d))
        if bevel_corner_web and inner_h + depth > diag_limit:
            chamfer_d = min(depth - 0.3, max(shoulder_d, diag_limit - inner_h))
            bottom_h = min(inner_h - 0.3, max(0.35 * spec.slot_width_mm, diag_limit - depth))
            if chamfer_d > shoulder_d + 1e-6:
                pts.append(_map_side(side, hx, hy, cs - inner_h, chamfer_d))
            pts.append(_map_side(side, hx, hy, cs - bottom_h, depth))
            pts.append(_map_side(side, hx, hy, cs + bottom_h, depth))
            if chamfer_d > shoulder_d + 1e-6:
                pts.append(_map_side(side, hx, hy, cs + inner_h, chamfer_d))
        else:
            pts.append(_map_side(side, hx, hy, cs - inner_h, depth))
            pts.append(_map_side(side, hx, hy, cs + inner_h, depth))
        pts.append(_map_side(side, hx, hy, cs + inner_h, shoulder_d))
        pts.append(_map_side(side, hx, hy, cs + throat_h, lip_d))
        if bevel_d > 1e-6:
            pts.append(_map_side(side, hx, hy, cs + throat_h, bevel_d))
        pts.append(_map_side(side, hx, hy, cs + mouth_h, 0.0))

    def add_pocket(side: str, cs: float) -> None:
        nonlocal pocket_idx
        p_inner_h = min(inner_h, 0.45 * spec.pitch_mm)
        span = hy if side in {"bottom", "top"} else hx
        n_outer = max(spec.wall_thickness_mm, 1.8)
        n_inner = min(spec.slot_depth_mm, span - 0.5 * spec.center_bore_diameter_mm - 1.6)
        if n_inner - n_outer < 1.5 or p_inner_h < 1.5:
            return
        p_diag = diag_limit - 0.35
        if bevel_corner_web and p_inner_h + n_inner > p_diag:
            chamfer_d = min(n_inner - 0.3, max(n_outer, p_diag - p_inner_h))
            bottom_h = min(p_inner_h - 0.3, max(0.30 * spec.slot_width_mm, p_diag - n_inner))
            c_pts = [_map_side(side, hx, hy, cs - p_inner_h, n_outer)]
            if chamfer_d > n_outer + 1e-6:
                c_pts.append(_map_side(side, hx, hy, cs - p_inner_h, chamfer_d))
            c_pts.append(_map_side(side, hx, hy, cs - bottom_h, n_inner))
            c_pts.append(_map_side(side, hx, hy, cs + bottom_h, n_inner))
            if chamfer_d > n_outer + 1e-6:
                c_pts.append(_map_side(side, hx, hy, cs + p_inner_h, chamfer_d))
            c_pts.append(_map_side(side, hx, hy, cs + p_inner_h, n_outer))
        else:
            c_pts = [
                _map_side(side, hx, hy, cs - p_inner_h, n_outer),
                _map_side(side, hx, hy, cs - p_inner_h, n_inner),
                _map_side(side, hx, hy, cs + p_inner_h, n_inner),
                _map_side(side, hx, hy, cs + p_inner_h, n_outer),
            ]
        n_pts = len(c_pts)
        s_ids: list[str] = []
        for i in range(n_pts):
            eid = f"pocket_{pocket_idx}_l_{i}"
            entities.append(line_entity(eid, c_pts[i], c_pts[(i + 1) % n_pts]))
            s_ids.append(eid)
        loops.append(profile_loop(f"pocket_loop_{pocket_idx}", s_ids, is_outer=False))
        pocket_idx += 1

    def push_line(cursor: list[float], p: list[float]) -> list[float]:
        nonlocal seg_idx
        if math.hypot(p[0] - cursor[0], p[1] - cursor[1]) > 1e-7:
            eid = f"outer_l_{seg_idx}"
            seg_idx += 1
            outer_ids.append(eid)
            entities.append(line_entity(eid, cursor, p))
            return p
        return cursor

    def push_arc(c: list[float], s: list[float], e: list[float]) -> list[float]:
        nonlocal seg_idx
        eid = f"outer_arc_{seg_idx}"
        seg_idx += 1
        outer_ids.append(eid)
        entities.append(_arc_entity(eid, c, s, e, ccw=True))
        return e

    sealed = variant["sealed_sides"]
    if variant["quarter_round"] and abs(spec.width_mm - spec.height_mm) < 1e-6:
        first_start = _pt(-hx + r, -hy)
        cursor = first_start
        if spec.cols >= 2:
            bottom_centers = centers(spec.cols, spec.width_mm)
            if not sealed[0]:
                pts: list[list[float]] = []
                for cs in bottom_centers:
                    append_slot("bottom", cs, pts)
                for p in pts:
                    cursor = push_line(cursor, p)
            else:
                for cs in bottom_centers:
                    add_pocket("bottom", cs)
            cursor = push_line(cursor, _pt(hx - r, -hy))
            if r > 1e-6:
                cursor = push_arc(_pt(hx - r, -hy + r), _pt(hx - r, -hy), _pt(hx, -hy + r))
            pts = []
            append_slot("right", -0.5 * spec.pitch_mm, pts)
            for p in pts:
                cursor = push_line(cursor, p)
            cursor = push_line(cursor, _pt(hx, 0.0))
            cursor = push_arc(_pt(0.0, 0.0), _pt(hx, 0.0), _pt(0.0, hy))
            pts = []
            append_slot("top", 0.5 * spec.pitch_mm, pts)
            for p in pts:
                cursor = push_line(cursor, p)
            cursor = push_line(cursor, _pt(-hx + r, hy))
            if r > 1e-6:
                cursor = push_arc(_pt(-hx + r, hy - r), _pt(-hx + r, hy), _pt(-hx, hy - r))
            left_centers = centers(spec.rows, spec.height_mm)
            if not sealed[3]:
                pts = []
                for cs in left_centers:
                    append_slot("left", cs, pts)
                for p in pts:
                    cursor = push_line(cursor, p)
            else:
                for cs in left_centers:
                    add_pocket("left", cs)
            cursor = push_line(cursor, _pt(-hx, -hy + r))
            if r > 1e-6:
                cursor = push_arc(_pt(-hx + r, -hy + r), _pt(-hx, -hy + r), first_start)
        else:
            if not sealed[0]:
                pts = []
                append_slot("bottom", 0.0, pts)
                for p in pts:
                    cursor = push_line(cursor, p)
            else:
                add_pocket("bottom", 0.0)
            cursor = push_line(cursor, _pt(hx, -hy))
            cursor = push_arc(_pt(-hx, -hy), _pt(hx, -hy), _pt(-hx, hy))
            if not sealed[3]:
                pts = []
                append_slot("left", 0.0, pts)
                for p in pts:
                    cursor = push_line(cursor, p)
            else:
                add_pocket("left", 0.0)
            cursor = push_line(cursor, _pt(-hx, -hy + r))
            if r > 1e-6:
                cursor = push_arc(_pt(-hx + r, -hy + r), _pt(-hx, -hy + r), first_start)
    else:
        bottom_c = [] if (variant["only_lr_slots"] or variant["only_top_slot"]) else centers(spec.cols, spec.width_mm, pitch_x)
        right_c = [] if variant["only_top_slot"] else centers(spec.rows, spec.height_mm, pitch_y)
        top_c = [] if variant["only_lr_slots"] else ([0.0] if variant["only_top_slot"] else centers(spec.cols, spec.width_mm, pitch_x))
        left_c = [] if variant["only_top_slot"] else centers(spec.rows, spec.height_mm, pitch_y)

        sides = (
            (0, "bottom", bottom_c, _pt(hx - r, -hy + r), _pt(hx - r, -hy), _pt(hx, -hy + r)),
            (1, "right", right_c, _pt(hx - r, hy - r), _pt(hx, hy - r), _pt(hx - r, hy)),
            (2, "top", top_c, _pt(-hx + r, hy - r), _pt(-hx + r, hy), _pt(-hx, hy - r)),
            (3, "left", left_c, _pt(-hx + r, -hy + r), _pt(-hx, -hy + r), _pt(-hx + r, -hy)),
        )

        first_start = sides[3][5]
        cursor = first_start

        for sidx, side, sc_list, arc_c, arc_s, arc_e in sides:
            pts = []
            if not sealed[sidx]:
                for cs in sc_list:
                    append_slot(side, cs, pts)
            else:
                for cs in sc_list:
                    add_pocket(side, cs)
            pts.append(arc_s)
            for p in pts:
                cursor = push_line(cursor, p)
            if r > 1e-6:
                cursor = push_arc(arc_c, arc_s, arc_e)

        cursor = push_line(cursor, first_start)

    def add_relief_polygon(relief_idx: int, pts_poly: list[list[float]]) -> None:
        n_pts = len(pts_poly)
        s_ids: list[str] = []
        for i in range(n_pts):
            eid = f"relief_{relief_idx}_l_{i}"
            entities.append(line_entity(eid, pts_poly[i], pts_poly[(i + 1) % n_pts]))
            s_ids.append(eid)
        loops.append(profile_loop(f"relief_loop_{relief_idx}", s_ids, is_outer=False))

    def add_quarter_round_relief_loops() -> None:
        if spec.cols >= 2:
            w_r = max(spec.wall_thickness_mm, 1.8)
            c_half = max(6.2, 8.0 - 0.35 * w_r)
            cham = 1.5
            center_pts = [
                _pt(-c_half, -c_half + cham),
                _pt(-c_half + cham, -c_half),
                _pt(c_half - cham, -c_half),
                _pt(c_half, -c_half + cham),
                _pt(c_half, c_half - cham),
                _pt(c_half - cham, c_half),
                _pt(-c_half + cham, c_half),
                _pt(-c_half, c_half - cham),
            ]
            add_relief_polygon(0, center_pts)

            r_in = c_half + max(w_r, 2.8)
            r_out = hx - w_r
            y_min = -0.5 * spec.pitch_mm + 0.5 * spec.slot_inner_width_mm + w_r
            rib_shift = 0.5 * w_r * math.sqrt(2.0)
            if r_out > r_in + 3.0 and y_min < -1.0:
                b = -2.0 * rib_shift
                u_out = (-b + math.sqrt(b * b - 8.0 * (rib_shift * rib_shift - r_out * r_out))) / 4.0
                u_in = (-b + math.sqrt(b * b - 8.0 * (rib_shift * rib_shift - r_in * r_in))) / 4.0
                p_out_rib = _pt(u_out, u_out - rib_shift)
                p_in_rib = _pt(u_in, u_in - rib_shift)

                p_start = _pt(r_in, y_min)
                p_bot_r = _pt(r_out, y_min)
                p_arc0 = _pt(r_out, 0.0)
                p_in0 = _pt(r_in, 0.0)
                l1: list[str] = []
                for idx, (s_pt, e_pt) in enumerate(((p_start, p_bot_r), (p_bot_r, p_arc0))):
                    eid = f"relief_1_l_{idx}"
                    entities.append(line_entity(eid, s_pt, e_pt))
                    l1.append(eid)
                entities.append(_arc_entity("relief_1_arc_2", _pt(0.0, 0.0), p_arc0, p_out_rib, ccw=True))
                l1.append("relief_1_arc_2")
                entities.append(line_entity("relief_1_l_3", p_out_rib, p_in_rib))
                l1.append("relief_1_l_3")
                entities.append(_arc_entity("relief_1_arc_4", _pt(0.0, 0.0), p_in_rib, p_in0, ccw=False))
                l1.append("relief_1_arc_4")
                entities.append(line_entity("relief_1_l_5", p_in0, p_start))
                l1.append("relief_1_l_5")
                loops.append(profile_loop("relief_loop_1", l1, is_outer=False))

                q_start = _pt(y_min, r_in)
                q_in0 = _pt(0.0, r_in)
                q_in_rib = _pt(p_in_rib[1], p_in_rib[0])
                q_out_rib = _pt(p_out_rib[1], p_out_rib[0])
                q_arc0 = _pt(0.0, r_out)
                q_top_l = _pt(y_min, r_out)
                l2: list[str] = []
                entities.append(line_entity("relief_2_l_0", q_start, q_in0))
                l2.append("relief_2_l_0")
                entities.append(_arc_entity("relief_2_arc_1", _pt(0.0, 0.0), q_in0, q_in_rib, ccw=False))
                l2.append("relief_2_arc_1")
                entities.append(line_entity("relief_2_l_2", q_in_rib, q_out_rib))
                l2.append("relief_2_l_2")
                entities.append(_arc_entity("relief_2_arc_3", _pt(0.0, 0.0), q_out_rib, q_arc0, ccw=True))
                l2.append("relief_2_arc_3")
                for idx, (s_pt, e_pt) in enumerate(((q_arc0, q_top_l), (q_top_l, q_start))):
                    eid = f"relief_2_l_{idx + 4}"
                    entities.append(line_entity(eid, s_pt, e_pt))
                    l2.append(eid)
                loops.append(profile_loop("relief_loop_2", l2, is_outer=False))
            return

        w = min(2.30, max(1.60, 1.86 * (spec.wall_thickness_mm / 2.8)))
        r_out = spec.width_mm - w
        r_hub = 0.5 * spec.center_bore_diameter_mm + w
        y_bot = -hy + w
        x_slot = 0.5 * spec.slot_inner_width_mm + w

        bl_cham = min(-15.5, y_bot + 2.2)
        bl_pts = [
            _pt(-hx + w, bl_cham),
            _pt(bl_cham, -hy + w),
            _pt(-x_slot, -hy + w),
            _pt(-x_slot, -x_slot),
            _pt(-hx + w, -x_slot),
        ]
        add_relief_polygon(0, bl_pts)

        rib_shift = 0.5 * max(2.0, w * 1.1) * math.sqrt(2.0)
        b = -2.0 * rib_shift
        disc_out = b * b - 8.0 * (rib_shift * rib_shift - r_out * r_out)
        disc_hub = b * b - 8.0 * (rib_shift * rib_shift - r_hub * r_hub)
        chamfer_c = (diag_limit - hx) + w * math.sqrt(2.0)
        disc_ch = 2.0 * r_hub * r_hub - chamfer_c * chamfer_c
        if disc_out > 0.0 and disc_hub > 0.0 and disc_ch > 0.0:
            u_out = (-b + math.sqrt(disc_out)) / 4.0
            px_rib_out = u_out - hx
            py_rib_out = px_rib_out - rib_shift
            x_arc_bot = -hx + math.sqrt(r_out * r_out - (y_bot + hy) * (y_bot + hy))
            xi = (-b + math.sqrt(disc_hub)) / 4.0
            yi = xi - rib_shift
            y_ch = chamfer_c - x_slot
            x_int = 0.5 * (chamfer_c + math.sqrt(disc_ch))
            y_int = chamfer_c - x_int

            p_slot_bot = _pt(x_slot, y_bot)
            p_arc0 = _pt(x_arc_bot, y_bot)
            p_arc1 = _pt(px_rib_out, py_rib_out)
            p_hub1 = _pt(xi, yi)
            p_hub0 = _pt(x_int, y_int)
            p_slot_ch = _pt(x_slot, y_ch)

            entities.append(line_entity("relief_1_l_0", p_slot_bot, p_arc0))
            entities.append(_arc_entity("relief_1_arc_1", _pt(-hx, -hy), p_arc0, p_arc1, ccw=True))
            entities.append(line_entity("relief_1_l_2", p_arc1, p_hub1))
            entities.append(_arc_entity("relief_1_arc_3", _pt(0.0, 0.0), p_hub1, p_hub0, ccw=False))
            entities.append(line_entity("relief_1_l_4", p_hub0, p_slot_ch))
            entities.append(line_entity("relief_1_l_5", p_slot_ch, p_slot_bot))
            loops.append(
                profile_loop(
                    "relief_loop_1",
                    ["relief_1_l_0", "relief_1_arc_1", "relief_1_l_2", "relief_1_arc_3", "relief_1_l_4", "relief_1_l_5"],
                    is_outer=False,
                )
            )

            q_slot_bot = _pt(y_bot, x_slot)
            q_slot_ch = _pt(y_ch, x_slot)
            q_hub0 = _pt(y_int, x_int)
            q_hub1 = _pt(yi, xi)
            q_arc1 = _pt(py_rib_out, px_rib_out)
            q_arc0 = _pt(y_bot, x_arc_bot)
            entities.append(line_entity("relief_2_l_0", q_slot_bot, q_slot_ch))
            entities.append(line_entity("relief_2_l_1", q_slot_ch, q_hub0))
            entities.append(_arc_entity("relief_2_arc_2", _pt(0.0, 0.0), q_hub0, q_hub1, ccw=False))
            entities.append(line_entity("relief_2_l_3", q_hub1, q_arc1))
            entities.append(_arc_entity("relief_2_arc_4", _pt(-hx, -hy), q_arc1, q_arc0, ccw=True))
            entities.append(line_entity("relief_2_l_5", q_arc0, q_slot_bot))
            loops.append(
                profile_loop(
                    "relief_loop_2",
                    ["relief_2_l_0", "relief_2_l_1", "relief_2_arc_2", "relief_2_l_3", "relief_2_arc_4", "relief_2_l_5"],
                    is_outer=False,
                )
            )

    loops.insert(0, profile_loop("outer", outer_ids, is_outer=True))
    if variant["quarter_round"] and abs(spec.width_mm - spec.height_mm) < 1e-6:
        add_quarter_round_relief_loops()
    bore_r = 0.5 * spec.center_bore_diameter_mm
    bore_idx = 0
    if spec.code == "1020":
        bore_centers = [[-6.5, -1.5], [6.5, -1.5]]
    elif variant["quarter_round"] and spec.cols >= 2:
        p = 0.5 * spec.pitch_mm
        bore_centers = [[-p, -p], [-p, p], [p, -p]]
    else:
        bore_centers = [[round(cx, 6), round(cy, 6)] for cy in centers(spec.rows, spec.height_mm, pitch_y) for cx in centers(spec.cols, spec.width_mm, pitch_x)]

    for bc in bore_centers:
        eid = f"bore_{bore_idx}"
        lid = f"bore_loop_{bore_idx}"
        bore_idx += 1
        entities.append(circle_entity(eid, bc, round(bore_r, 6)))
        loops.append(profile_loop(lid, [eid], is_outer=False))

    return {
        "plane": {"kind": "datum", "plane": plane.lower()},
        "entities": entities,
        "profiles": loops,
    }


_TAP_DRILL_MM: dict[str, float] = {
    "M2": 1.60,
    "M2.5": 2.05,
    "M3": 2.50,
    "M4": 3.30,
    "M5": 4.20,
    "M6": 5.00,
    "M8": 6.80,
    "M10": 8.50,
    "M12": 10.20,
    "M14": 12.00,
    "M16": 14.00,
}


def _arc_sweep_rad(center: list[float], start: list[float], end: list[float], ccw: bool) -> float:
    a0 = math.atan2(start[1] - center[1], start[0] - center[0])
    a1 = math.atan2(end[1] - center[1], end[0] - center[0])
    d = a1 - a0
    if ccw:
        if d <= 1e-9:
            d += 2.0 * math.pi
    elif d >= -1e-9:
        d -= 2.0 * math.pi
    return d


def _exact_loop_area_mm2(entity_ids: list[str], entity_map: dict[str, dict[str, Any]]) -> float:
    signed = 0.0
    for eid in entity_ids:
        ent = entity_map[eid]
        kind = ent["kind"]
        if kind == "circle":
            return math.pi * float(ent["radius_mm"]) ** 2
        if kind == "line":
            s, e = ent["start_mm"], ent["end_mm"]
            signed += 0.5 * (s[0] * e[1] - e[0] * s[1])
        elif kind == "arc":
            c, s, e, ccw = ent["center_mm"], ent["start_mm"], ent["end_mm"], bool(ent["ccw"])
            signed += 0.5 * (s[0] * e[1] - e[0] * s[1])
            r = math.hypot(s[0] - c[0], s[1] - c[1])
            dth = _arc_sweep_rad(c, s, e, ccw)
            signed += 0.5 * r * r * (dth - math.sin(dth))
    return abs(signed)


def estimate_profile_enclosed_area_mm2(code: str) -> float:
    """Return the exact enclosed 2D cross-section area in mm² for ``code``."""
    spec, variant = _resolve_profile_and_variant(code)
    payload = _extrusion_sketch_payload(spec, variant=variant)
    emap = {e["id"]: e for e in payload["entities"]}
    outer_area = _exact_loop_area_mm2(payload["profiles"][0]["entity_ids"], emap)
    inner_area = sum(_exact_loop_area_mm2(lp["entity_ids"], emap) for lp in payload["profiles"][1:])
    return max(0.0, outer_area - inner_area)


def estimate_profile_linear_mass_kg_per_m(code: str, density_g_cm3: float = 2.70) -> float:
    """Estimate linear mass in kg/m from the exact cross-section area and material density."""
    if density_g_cm3 <= 0.0 or not math.isfinite(density_g_cm3):
        raise ValueError("density_g_cm3 must be finite and positive")
    area_mm2 = estimate_profile_enclosed_area_mm2(code)
    return round(area_mm2 * float(density_g_cm3) * 1.0e-3, 4)


def _profile_bore_centers(spec: ExtrusionProfileSpec, variant: dict[str, Any]) -> list[list[float]]:
    if spec.code == "1020":
        return [[-6.5, -1.5], [6.5, -1.5]]
    if variant["quarter_round"] and spec.cols >= 2:
        p = 0.5 * spec.pitch_mm
        return [[-p, -p], [-p, p], [p, -p]]
    x_start = -0.5 * spec.width_mm + 0.5 * spec.pitch_mm
    y_start = -0.5 * spec.height_mm + 0.5 * spec.pitch_mm
    return [
        [round(x_start + ix * spec.pitch_mm, 6), round(y_start + iy * spec.pitch_mm, 6)]
        for iy in range(spec.rows)
        for ix in range(spec.cols)
    ]


def _length_dim(value_mm: float) -> dict[str, Any]:
    return {"source": "literal", "dimension": "length", "value": float(value_mm), "unit": "mm"}


def _slug_id(raw: str) -> str:
    return re.sub(r"[^a-z0-9]+", "_", raw.strip().lower()).strip("_") or "profile"


def profile_end_tap_hole_commands(
    code: str,
    body_id: str,
    length_mm: float,
    *,
    thread_size: str | None = None,
    diameter_mm: float | None = None,
    depth_mm: float = 20.0,
    end: str = "top",
    bore_index: int = 0,
    sketch_id: str | None = None,
    feature_id: str | None = None,
) -> list[dict[str, Any]]:
    """Return ``[create_sketch, extrude_sketch]`` cut commands to drill/tap an extrusion end bore."""
    spec, variant = _resolve_profile_and_variant(code)
    if not body_id or not body_id.strip():
        raise ValueError("body_id cannot be empty")
    if length_mm <= 0.0 or depth_mm <= 0.0:
        raise ValueError("length_mm and depth_mm must be positive")
    if depth_mm > length_mm + 1e-6:
        raise ValueError("depth_mm cannot exceed length_mm")

    centers = _profile_bore_centers(spec, variant)
    if bore_index < 0 or bore_index >= len(centers):
        raise ValueError(f"bore_index {bore_index} out of range for {spec.code} ({len(centers)} bores)")
    bore_center = centers[bore_index]

    if diameter_mm is not None:
        cut_d = float(diameter_mm)
    elif thread_size is not None:
        key = thread_size.strip().upper()
        if key not in _TAP_DRILL_MM:
            raise ValueError(f"unsupported metric thread_size {thread_size!r}")
        cut_d = _TAP_DRILL_MM[key]
    else:
        cut_d = float(spec.center_bore_diameter_mm)

    if cut_d <= 0.0 or cut_d >= min(spec.width_mm, spec.height_mm):
        raise ValueError(f"diameter_mm {cut_d} is invalid for profile {spec.code}")

    end_norm = end.strip().lower()
    if end_norm in {"top", "end", "z_max"}:
        plane: dict[str, Any] = {
            "kind": "datum",
            "plane": "xy",
            "offset": {"binding": "literal", "dimension": "length", "value": float(length_mm), "unit": "mm"},
        }
        direction = [0.0, 0.0, -1.0]
        end_tag = "top"
    elif end_norm in {"start", "bottom", "z_min"}:
        plane = {"kind": "datum", "plane": "xy"}
        direction = [0.0, 0.0, 1.0]
        end_tag = "start"
    else:
        raise ValueError("end must be 'top'/'end' or 'start'/'bottom'")

    slug = _slug_id(code)
    sk_id = sketch_id or f"{slug}_end_tap_{end_tag}_{bore_index}_sk"
    feat_id = feature_id or f"{slug}_end_tap_{end_tag}_{bore_index}"
    return [
        {
            "command": "create_sketch",
            "args": {
                "node_id": sk_id,
                "name": f"Profile {spec.code} End Tap",
                "plane": plane,
                "entities": [circle_entity("tap_bore_c0", bore_center, round(0.5 * cut_d, 6))],
                "profiles": [profile_loop("tap_bore_loop", ["tap_bore_c0"], is_outer=True)],
            },
        },
        {
            "command": "extrude_sketch",
            "args": {
                "node_id": feat_id,
                "name": f"Profile {spec.code} End Tap Cut",
                "sketch": sk_id,
                "distance": _length_dim(depth_mm),
                "direction": direction,
                "symmetric": False,
                "operation": "cut",
                "target": body_id,
            },
        },
    ]


def profile_wrench_access_hole_commands(
    code: str,
    body_id: str,
    z_mm: float,
    *,
    diameter_mm: float = 6.0,
    face: str = "+x",
    transverse_offset_mm: float = 0.0,
    depth_mm: float | None = None,
    through: bool = True,
    hole_id: str | None = None,
) -> list[dict[str, Any]]:
    """Return a ``create_hole`` SemanticCommand for a transverse side wrench access hole."""
    spec, _ = _resolve_profile_and_variant(code)
    if not body_id or not body_id.strip():
        raise ValueError("body_id cannot be empty")
    if diameter_mm <= 0.0 or not math.isfinite(diameter_mm):
        raise ValueError("diameter_mm must be finite and positive")

    hx = 0.5 * spec.width_mm
    hy = 0.5 * spec.height_mm
    f_norm = face.strip().lower()
    if f_norm in {"+x", "x+", "x", "right"}:
        origin = [hx, float(transverse_offset_mm), float(z_mm)]
        axis = [-1.0, 0.0, 0.0]
        face_tag = "px"
    elif f_norm in {"-x", "x-", "left"}:
        origin = [-hx, float(transverse_offset_mm), float(z_mm)]
        axis = [1.0, 0.0, 0.0]
        face_tag = "nx"
    elif f_norm in {"+y", "y+", "y", "top"}:
        origin = [float(transverse_offset_mm), hy, float(z_mm)]
        axis = [0.0, -1.0, 0.0]
        face_tag = "py"
    elif f_norm in {"-y", "y-", "bottom"}:
        origin = [float(transverse_offset_mm), -hy, float(z_mm)]
        axis = [0.0, 1.0, 0.0]
        face_tag = "ny"
    else:
        raise ValueError(f"unsupported face {face!r}; expected '+x', '-x', '+y', or '-y'")

    if through and depth_mm is None:
        depth_spec: dict[str, Any] = {"kind": "through_all"}
    else:
        d_val = float(depth_mm if depth_mm is not None else spec.width_mm)
        if d_val <= 0.0:
            raise ValueError("depth_mm must be positive")
        depth_spec = {"kind": "blind", "depth": _length_dim(d_val)}

    slug = _slug_id(code)
    h_id = hole_id or f"{slug}_wrench_{face_tag}_{int(round(abs(z_mm)))}"
    return [
        {
            "command": "create_hole",
            "args": {
                "node_id": h_id,
                "name": f"Profile {spec.code} Wrench Access",
                "solid": body_id,
                "origin_mm": [round(v, 6) for v in origin],
                "axis": axis,
                "definition": {
                    "hole": "generic",
                    "diameter": _length_dim(diameter_mm),
                    "depth": depth_spec,
                    "profile": {"kind": "simple"},
                },
            },
        }
    ]


def profile_miter_cut_commands(
    code: str,
    body_id: str,
    length_mm: float,
    *,
    angle_deg: float = 45.0,
    end: str = "top",
    axis: str = "y",
    slope_sign: int = 1,
    sketch_id: str | None = None,
    feature_id: str | None = None,
) -> list[dict[str, Any]]:
    """Return ``[create_sketch, extrude_sketch]`` cut commands for an angled end miter cut."""
    spec, _ = _resolve_profile_and_variant(code)
    if not body_id or not body_id.strip():
        raise ValueError("body_id cannot be empty")
    if length_mm <= 0.0:
        raise ValueError("length_mm must be positive")
    if not (0.0 < angle_deg < 85.0):
        raise ValueError("angle_deg must be strictly between 0 and 85 degrees")
    if slope_sign not in (1, -1):
        raise ValueError("slope_sign must be 1 or -1")

    axis_norm = axis.strip().lower()
    if axis_norm == "y":
        plane_name = "xz"
        cut_span = spec.width_mm
        extrude_span = spec.height_mm
    elif axis_norm == "x":
        plane_name = "yz"
        cut_span = spec.height_mm
        extrude_span = spec.width_mm
    else:
        raise ValueError("axis must be 'y' (tilt in XZ) or 'x' (tilt in YZ)")

    tan_a = math.tan(math.radians(float(angle_deg)))
    cut_depth = cut_span * tan_a
    if cut_depth >= length_mm - 1e-3:
        raise ValueError(
            f"miter cut depth {cut_depth:.2f} mm meets or exceeds extrusion length {length_mm:.2f} mm"
        )

    margin = 2.0
    half_u = 0.5 * cut_span
    u_lo = -half_u - margin
    u_hi = half_u + margin

    def z_miter(u: float) -> float:
        offset = (u + half_u) * tan_a if slope_sign == 1 else (half_u - u) * tan_a
        return length_mm - offset if end_norm == "top" else offset

    end_in = end.strip().lower()
    if end_in in {"top", "end", "z_max"}:
        end_norm = "top"
        z_lo = z_miter(u_lo)
        z_hi = z_miter(u_hi)
        z_cap = max(z_lo, z_hi) + margin
        pts = [
            _pt(u_lo, z_lo),
            _pt(u_hi, z_hi),
            _pt(u_hi, z_cap),
            _pt(u_lo, z_cap),
        ]
    elif end_in in {"start", "bottom", "z_min"}:
        end_norm = "start"
        z_lo = z_miter(u_lo)
        z_hi = z_miter(u_hi)
        z_cap = min(z_lo, z_hi) - margin
        pts = [
            _pt(u_lo, z_cap),
            _pt(u_hi, z_cap),
            _pt(u_hi, z_hi),
            _pt(u_lo, z_lo),
        ]
    else:
        raise ValueError("end must be 'top'/'end' or 'start'/'bottom'")

    slug = _slug_id(code)
    sk_id = sketch_id or f"{slug}_miter_{end_norm}_sk"
    feat_id = feature_id or f"{slug}_miter_{end_norm}"
    ents = polyline_entities(pts, prefix="miter", closed=True)
    return [
        {
            "command": "create_sketch",
            "args": {
                "node_id": sk_id,
                "name": f"Profile {spec.code} Miter Cut",
                "plane": {"kind": "datum", "plane": plane_name},
                "entities": ents,
                "profiles": [profile_loop("miter_prism_loop", [e["id"] for e in ents], is_outer=True)],
            },
        },
        {
            "command": "extrude_sketch",
            "args": {
                "node_id": feat_id,
                "name": f"Profile {spec.code} Miter Cut",
                "sketch": sk_id,
                "distance": _length_dim(extrude_span + 2.0 * margin),
                "symmetric": True,
                "operation": "cut",
                "target": body_id,
            },
        },
    ]


_PARAM_NAME_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
_OVERRIDABLE_SPEC_FIELDS = frozenset(
    {
        "width_mm",
        "height_mm",
        "wall_thickness_mm",
        "center_bore_diameter_mm",
        "slot_width_mm",
        "slot_mouth_width_mm",
        "slot_inner_width_mm",
        "slot_depth_mm",
        "slot_lip_thickness_mm",
        "outer_fillet_radius_mm",
    }
)


def _validate_param_name(name: str, label: str) -> str:
    if not isinstance(name, str) or _PARAM_NAME_RE.fullmatch(name) is None:
        raise ValueError(
            f"{label} {name!r} must start with a letter or underscore and contain only letters, digits, and underscores"
        )
    return name


def _positive_finite(value: Any, label: str) -> float:
    if isinstance(value, bool) or not isinstance(value, Real):
        raise TypeError(f"{label} must be a positive finite number")
    num = float(value)
    if not math.isfinite(num) or num <= 0.0:
        raise ValueError(f"{label} must be finite and positive, got {value!r}")
    return num


def _apply_spec_overrides(
    spec: ExtrusionProfileSpec,
    variant: dict[str, Any],
    overrides: Mapping[str, float],
) -> tuple[ExtrusionProfileSpec, dict[str, Any]]:
    if not isinstance(overrides, Mapping):
        raise TypeError("overrides must be a mapping of dimension names to positive floats")
    unknown = sorted(set(overrides.keys()) - _OVERRIDABLE_SPEC_FIELDS)
    if unknown:
        raise ValueError(f"unsupported profile override keys: {', '.join(unknown)}")
    if not overrides:
        return spec, variant

    vals: dict[str, float] = {
        field: getattr(spec, field) for field in _OVERRIDABLE_SPEC_FIELDS
    }
    for key, raw_val in overrides.items():
        vals[key] = _positive_finite(raw_val, key)

    if "slot_width_mm" in overrides and "slot_mouth_width_mm" not in overrides:
        mouth_delta = spec.slot_mouth_width_mm - spec.slot_width_mm
        vals["slot_mouth_width_mm"] = vals["slot_width_mm"] + max(0.0, mouth_delta)

    new_variant = dict(variant)
    uniform_grid = (
        abs(spec.width_mm - spec.cols * spec.pitch_mm) < 1e-6
        and abs(spec.height_mm - spec.rows * spec.pitch_mm) < 1e-6
    )
    if uniform_grid and ("width_mm" in overrides or "height_mm" in overrides):
        pitch_x = vals["width_mm"] / spec.cols
        pitch_y = vals["height_mm"] / spec.rows
        new_pitch = min(pitch_x, pitch_y)
        new_variant["pitch_x_mm"] = pitch_x
        new_variant["pitch_y_mm"] = pitch_y
    else:
        pitch_x = spec.pitch_mm
        pitch_y = spec.pitch_mm
        new_pitch = spec.pitch_mm

    new_spec = ExtrusionProfileSpec(
        spec.code,
        spec.aliases,
        spec.standard,
        spec.series,
        new_pitch,
        spec.cols,
        spec.rows,
        vals["width_mm"],
        vals["height_mm"],
        vals["slot_width_mm"],
        vals["slot_mouth_width_mm"],
        vals["slot_inner_width_mm"],
        vals["slot_depth_mm"],
        vals["slot_lip_thickness_mm"],
        vals["center_bore_diameter_mm"],
        vals["wall_thickness_mm"],
        vals["outer_fillet_radius_mm"],
        spec.recommended_material,
    )
    _validate_profile_spec(new_spec, new_variant)
    return new_spec, new_variant


def _validate_profile_spec(spec: ExtrusionProfileSpec, variant: Mapping[str, Any]) -> None:
    cell_w = spec.width_mm / spec.cols
    cell_h = spec.height_mm / spec.rows
    cell_min = min(cell_w, cell_h)
    bore_r = 0.5 * spec.center_bore_diameter_mm

    if spec.wall_thickness_mm >= 0.45 * cell_min:
        raise ValueError(
            f"wall_thickness_mm ({spec.wall_thickness_mm}) is too large for cell size ({cell_min} mm)"
        )
    if bore_r + spec.wall_thickness_mm >= 0.5 * cell_min:
        raise ValueError(
            f"center_bore_diameter_mm ({spec.center_bore_diameter_mm}) and wall_thickness_mm "
            f"({spec.wall_thickness_mm}) exceed cell span ({cell_min} mm)"
        )
    if spec.outer_fillet_radius_mm >= 0.5 * cell_min:
        raise ValueError(
            f"outer_fillet_radius_mm ({spec.outer_fillet_radius_mm}) must be less than half cell span ({0.5 * cell_min} mm)"
        )
    if spec.slot_mouth_width_mm < spec.slot_width_mm - 1e-9:
        raise ValueError("slot_mouth_width_mm cannot be smaller than slot_width_mm")
    if spec.slot_inner_width_mm < spec.slot_width_mm - 1e-9:
        raise ValueError("slot_inner_width_mm cannot be smaller than slot_width_mm")
    if spec.slot_inner_width_mm >= cell_min:
        raise ValueError(
            f"slot_inner_width_mm ({spec.slot_inner_width_mm}) must be smaller than cell span ({cell_min} mm)"
        )
    if spec.slot_depth_mm <= spec.slot_lip_thickness_mm + 0.4:
        raise ValueError(
            f"slot_depth_mm ({spec.slot_depth_mm}) must exceed slot_lip_thickness_mm + 0.4 mm"
        )
    if variant.get("only_top_slot"):
        if spec.slot_depth_mm >= spec.height_mm - spec.wall_thickness_mm:
            raise ValueError("slot_depth_mm leaves insufficient wall thickness")
    elif variant.get("only_lr_slots"):
        if bore_r + spec.slot_depth_mm >= 0.5 * cell_w:
            raise ValueError(
                f"center_bore_diameter_mm ({spec.center_bore_diameter_mm}) interferes with slot_depth_mm ({spec.slot_depth_mm})"
            )
    else:
        sealed = variant.get("sealed_sides", [False, False, False, False])
        if not (sealed[0] and sealed[2]) and bore_r + spec.slot_depth_mm >= 0.5 * cell_h:
            raise ValueError(
                f"center_bore_diameter_mm ({spec.center_bore_diameter_mm}) interferes with vertical slot_depth_mm ({spec.slot_depth_mm})"
            )
        if not (sealed[1] and sealed[3]) and bore_r + spec.slot_depth_mm >= 0.5 * cell_w:
            raise ValueError(
                f"center_bore_diameter_mm ({spec.center_bore_diameter_mm}) interferes with horizontal slot_depth_mm ({spec.slot_depth_mm})"
            )


def _upsert_length_param_command(name: str, value_mm: float) -> dict[str, Any]:
    return {
        "command": "upsert_parameter",
        "args": {
            "name": name,
            "ir_type": "length",
            "value": {
                "type": "quantity",
                "value": mm(float(value_mm)).to_json(),
            },
        },
    }


def _parameterize_profile_commands(
    commands: Sequence[Mapping[str, Any]],
    *,
    length_param: str = "extrude_length",
    bore_param_prefix: str = "bore_diameter",
    diameter_tol_mm: float = 0.15,
) -> list[dict[str, Any]]:
    """Bind extrude length and circular inner holes to explicit parameters and GCS constraints."""
    _validate_param_name(length_param, "length_param")
    _validate_param_name(bore_param_prefix, "bore_param_prefix")

    copied = copy.deepcopy([dict(cmd) for cmd in commands])
    sk_cmd = next((c for c in copied if c.get("command") == "create_sketch"), None)
    ex_cmd = next((c for c in copied if c.get("command") == "extrude_sketch"), None)
    if sk_cmd is None:
        return copied

    param_cmds: list[dict[str, Any]] = []
    if ex_cmd is not None:
        ex_args = ex_cmd["args"]
        dist = ex_args.get("distance")
        if isinstance(dist, Mapping) and dist.get("source") == "literal":
            dist_mm = float(dist["value"])
            param_cmds.append(_upsert_length_param_command(length_param, dist_mm))
            ex_args["distance"] = {"source": "param", "param_id": length_param}

    sk_args = sk_cmd["args"]
    entities = list(sk_args.get("entities", []))
    profiles = list(sk_args.get("profiles", []))
    constraints = list(sk_args.get("constraints", []))

    hole_eids = {
        eid
        for lp in profiles
        if not lp.get("is_outer", True)
        for eid in lp.get("entity_ids", [])
    }

    groups: list[tuple[float, list[dict[str, Any]]]] = []
    for ent in entities:
        if ent.get("kind") != "circle" or ent.get("construction", False):
            continue
        if ent.get("id") not in hole_eids:
            continue
        diam = 2.0 * float(ent["radius_mm"])
        placed = False
        for rep_d, members in groups:
            if abs(diam - rep_d) <= diameter_tol_mm + 1e-9:
                members.append(ent)
                placed = True
                break
        if not placed:
            groups.append((diam, [ent]))

    existing_ids = {str(ent.get("id")) for ent in entities}
    for g_idx, (_, members) in enumerate(groups, start=1):
        param_name = bore_param_prefix if len(groups) == 1 else f"{bore_param_prefix}_{g_idx}"
        _validate_param_name(param_name, "bore_param")
        mean_diam = round(sum(2.0 * float(m["radius_mm"]) for m in members) / len(members), 6)
        param_cmds.append(_upsert_length_param_command(param_name, mean_diam))
        for ent in members:
            eid = str(ent["id"])
            pin_id = f"{eid}_pin"
            if pin_id in existing_ids:
                suffix = 2
                while f"{eid}_pin_{suffix}" in existing_ids:
                    suffix += 1
                pin_id = f"{eid}_pin_{suffix}"
            existing_ids.add(pin_id)
            center_mm = [float(ent["center_mm"][0]), float(ent["center_mm"][1])]
            entities.append(
                {
                    "kind": "point",
                    "id": pin_id,
                    "position_mm": center_mm,
                    "fixed": True,
                    "construction": True,
                }
            )
            constraints.append(
                {
                    "kind": "coincident",
                    "a": {"entity_id": eid, "anchor": "center"},
                    "b": {"entity_id": pin_id, "anchor": "point"},
                }
            )
            constraints.append(
                {
                    "kind": "diameter",
                    "entity": eid,
                    "value": {"binding": "param", "param_id": param_name},
                }
            )

    sk_args["entities"] = entities
    if constraints:
        sk_args["constraints"] = constraints

    return [*param_cmds, *copied]


def extrusion_profile_commands(
    code: str,
    length_mm: float,
    *,
    plane: str = "xy",
    sketch_id: str | None = None,
    body_id: str | None = None,
    symmetric: bool = False,
    overrides: Mapping[str, float] | None = None,
    parametric: bool = False,
    length_param: str = "extrude_length",
    bore_param_prefix: str = "bore_diameter",
) -> list[dict[str, Any]]:
    """Return SemanticCommands for a standard profile (optionally overridden & parametric)."""
    spec, variant = _resolve_profile_and_variant(code)
    length_val = _positive_finite(length_mm, "length_mm")
    if overrides is not None:
        spec, variant = _apply_spec_overrides(spec, variant, overrides)
    slug = re.sub(r"[^a-z0-9]+", "_", code.strip().lower()).strip("_") or spec.code.lower().replace("-", "_")
    sk_id = sketch_id or f"profile_{slug}_sk"
    ex_id = body_id or f"profile_{slug}_body"
    payload = _extrusion_sketch_payload(spec, plane=plane, variant=variant)
    cmds: list[dict[str, Any]] = [
        {
            "command": "create_sketch",
            "args": {
                "node_id": sk_id,
                "name": f"Profile {spec.code}",
                **payload,
            },
        },
        {
            "command": "extrude_sketch",
            "args": {
                "node_id": ex_id,
                "name": f"Profile {spec.code} Extrude",
                "sketch": sk_id,
                "distance": {
                    "source": "literal",
                    "dimension": "length",
                    "value": length_val,
                    "unit": "mm",
                },
                "symmetric": bool(symmetric),
                "operation": "new_body",
            },
        },
    ]
    if parametric:
        return _parameterize_profile_commands(
            cmds,
            length_param=length_param,
            bore_param_prefix=bore_param_prefix,
        )
    return cmds


def parametric_extrusion_profile_commands(
    code: str,
    length_mm: float = 100.0,
    *,
    width_mm: float | None = None,
    height_mm: float | None = None,
    wall_thickness_mm: float | None = None,
    center_bore_diameter_mm: float | None = None,
    slot_width_mm: float | None = None,
    slot_depth_mm: float | None = None,
    outer_fillet_radius_mm: float | None = None,
    plane: str = "xy",
    symmetric: bool = False,
    sketch_id: str = "profile_sk",
    body_id: str = "profile_body",
    length_param: str = "extrude_length",
    bore_param: str = "bore_diameter",
) -> list[dict[str, Any]]:
    """Build a parametric extrusion profile with optional cross-section dimension overrides."""
    raw_overrides: dict[str, float] = {}
    for key, val in (
        ("width_mm", width_mm),
        ("height_mm", height_mm),
        ("wall_thickness_mm", wall_thickness_mm),
        ("center_bore_diameter_mm", center_bore_diameter_mm),
        ("slot_width_mm", slot_width_mm),
        ("slot_depth_mm", slot_depth_mm),
        ("outer_fillet_radius_mm", outer_fillet_radius_mm),
    ):
        if val is not None:
            raw_overrides[key] = val
    return extrusion_profile_commands(
        code,
        length_mm,
        plane=plane,
        sketch_id=sketch_id,
        body_id=body_id,
        symmetric=symmetric,
        overrides=raw_overrides or None,
        parametric=True,
        length_param=length_param,
        bore_param_prefix=bore_param,
    )


def _segments_to_sketch_commands(
    loops_raw: list[tuple[list[dict[str, Any]], list[tuple[float, float]]]],
    *,
    plane: str,
    sketch_id: str,
    sketch_name: str,
    extrude_mm: float | None,
    body_id: str | None,
    symmetric: bool,
) -> list[dict[str, Any]]:
    def area(poly: list[tuple[float, float]]) -> float:
        if len(poly) < 3:
            return 0.0
        s = 0.0
        for i in range(len(poly)):
            x0, y0 = poly[i]
            x1, y1 = poly[(i + 1) % len(poly)]
            s += x0 * y1 - x1 * y0
        return 0.5 * s

    def pip(pt_xy: tuple[float, float], poly: list[tuple[float, float]]) -> bool:
        x, y = pt_xy
        inside = False
        n = len(poly)
        j = n - 1
        for i in range(n):
            xi, yi = poly[i]
            xj, yj = poly[j]
            if ((yi > y) != (yj > y)) and (x < (xj - xi) * (y - yi) / ((yj - yi) + 1e-30) + xi):
                inside = not inside
            j = i
        return inside

    areas = [abs(area(poly)) for _, poly in loops_raw]
    entities: list[dict[str, Any]] = []
    profiles: list[dict[str, Any]] = []
    for idx, (ents, poly) in enumerate(loops_raw):
        probe = (
            sum(p[0] for p in poly) / len(poly),
            sum(p[1] for p in poly) / len(poly),
        ) if poly else (0.0, 0.0)
        depth = sum(
            1
            for j, (_, poly_j) in enumerate(loops_raw)
            if j != idx and areas[j] > areas[idx] + 1e-6 and pip(probe, poly_j)
        )
        entities.extend(ents)
        profiles.append(profile_loop(f"loop_{idx}", [e["id"] for e in ents], is_outer=(depth % 2 == 0)))

    cmds: list[dict[str, Any]] = [
        {
            "command": "create_sketch",
            "args": {
                "node_id": sketch_id,
                "name": sketch_name,
                "plane": {"kind": "datum", "plane": plane.lower()},
                "entities": entities,
                "profiles": profiles,
            },
        }
    ]
    if extrude_mm is not None:
        cmds.append(
            {
                "command": "extrude_sketch",
                "args": {
                    "node_id": body_id or f"{sketch_id}_body",
                    "name": f"{sketch_name} Extrude",
                    "sketch": sketch_id,
                    "distance": {
                        "source": "literal",
                        "dimension": "length",
                        "value": float(extrude_mm),
                        "unit": "mm",
                    },
                    "symmetric": bool(symmetric),
                    "operation": "new_body",
                },
            }
        )
    return cmds


def _weld_open_segments(
    open_segs: list[tuple[str, tuple[float, float], tuple[float, float], tuple[float, float] | None, bool]],
    tol: float,
    next_id: list[int],
) -> list[tuple[list[dict[str, Any]], list[tuple[float, float]]]]:
    result: list[tuple[list[dict[str, Any]], list[tuple[float, float]]]] = []
    pool = list(open_segs)
    while pool:
        chain = [pool.pop(0)]
        start_pt = chain[0][1]
        while True:
            cur_end = chain[-1][2]
            if len(chain) >= 2 and math.hypot(cur_end[0] - start_pt[0], cur_end[1] - start_pt[1]) <= tol:
                break
            best = None
            for i, seg in enumerate(pool):
                d0 = math.hypot(cur_end[0] - seg[1][0], cur_end[1] - seg[1][1])
                if d0 <= tol and (best is None or d0 < best[2]):
                    best = (i, False, d0)
                d1 = math.hypot(cur_end[0] - seg[2][0], cur_end[1] - seg[2][1])
                if d1 <= tol and (best is None or d1 < best[2]):
                    best = (i, True, d1)
            if best is None:
                raise ValueError(f"open 2D contour near ({cur_end[0]:.3f}, {cur_end[1]:.3f}) mm")
            seg = pool.pop(best[0])
            if best[1]:
                seg = (seg[0], seg[2], seg[1], seg[3], not seg[4])
            chain.append(seg)

        ents: list[dict[str, Any]] = []
        poly: list[tuple[float, float]] = []
        for kind, s_pt, e_pt, c_pt, ccw in chain:
            eid = f"imp_s_{next_id[0]}"
            next_id[0] += 1
            if kind == "line":
                poly.append(s_pt)
                ents.append(line_entity(eid, list(s_pt), list(e_pt)))
            else:
                assert c_pt is not None
                poly.append(s_pt)
                poly.append((0.5 * (s_pt[0] + e_pt[0]), 0.5 * (s_pt[1] + e_pt[1])))
                ents.append(_arc_entity(eid, list(c_pt), list(s_pt), list(e_pt), ccw=ccw))
        result.append((ents, poly))
    return result


def load_dxf_sketch_commands(
    dxf_path_or_text: str | Path,
    *,
    plane: str = "xy",
    sketch_id: str = "dxf_profile",
    extrude_mm: float | None = None,
    body_id: str | None = None,
    symmetric: bool = False,
    weld_tolerance_mm: float = 0.01,
) -> list[dict[str, Any]]:
    """Load an ASCII DXF 2D section (`LINE`/`CIRCLE`/`ARC`/`LWPOLYLINE`) into SemanticCommands."""
    if isinstance(dxf_path_or_text, Path) or (
        isinstance(dxf_path_or_text, str) and "\n" not in dxf_path_or_text and Path(dxf_path_or_text).exists()
    ):
        text = Path(dxf_path_or_text).read_text(encoding="utf-8", errors="replace")
    else:
        text = str(dxf_path_or_text)
    lines = text.splitlines()
    pairs = [(int(lines[i].strip()), lines[i + 1].strip()) for i in range(0, len(lines) - 1, 2) if lines[i].strip().lstrip("-").isdigit()]

    scale = 1.0
    unit_map = {1: 25.4, 2: 304.8, 4: 1.0, 5: 10.0, 6: 1000.0}
    for i, (code, val) in enumerate(pairs):
        if code == 9 and val.upper() == "$INSUNITS":
            for _, v2 in pairs[i + 1 : i + 4]:
                if v2.isdigit() and int(v2) in unit_map:
                    scale = unit_map[int(v2)]
                    break
            break

    loops_raw: list[tuple[list[dict[str, Any]], list[tuple[float, float]]]] = []
    open_segs: list[tuple[str, tuple[float, float], tuple[float, float], tuple[float, float] | None, bool]] = []
    next_id = [0]

    records: list[tuple[str, list[tuple[int, str]]]] = []
    cur_kind = None
    cur_fields: list[tuple[int, str]] = []
    for code, val in pairs:
        if code == 0:
            if cur_kind is not None:
                records.append((cur_kind, cur_fields))
            cur_kind = val.upper()
            cur_fields = []
        elif cur_kind is not None:
            cur_fields.append((code, val))
    if cur_kind is not None:
        records.append((cur_kind, cur_fields))

    for kind, fields in records:
        fmap = {c: v for c, v in fields}
        if kind == "LINE" and all(c in fmap for c in (10, 20, 11, 21)):
            p0 = (float(fmap[10]) * scale, float(fmap[20]) * scale)
            p1 = (float(fmap[11]) * scale, float(fmap[21]) * scale)
            open_segs.append(("line", p0, p1, None, True))
        elif kind == "CIRCLE" and all(c in fmap for c in (10, 20, 40)):
            cx, cy, r = float(fmap[10]) * scale, float(fmap[20]) * scale, float(fmap[40]) * scale
            eid = f"imp_c_{next_id[0]}"
            next_id[0] += 1
            poly = [(cx + r * math.cos(2 * math.pi * k / 24), cy + r * math.sin(2 * math.pi * k / 24)) for k in range(24)]
            loops_raw.append(([circle_entity(eid, [round(cx, 6), round(cy, 6)], round(r, 6))], poly))
        elif kind == "ARC" and all(c in fmap for c in (10, 20, 40, 50, 51)):
            cx, cy, r = float(fmap[10]) * scale, float(fmap[20]) * scale, float(fmap[40]) * scale
            a0, a1 = math.radians(float(fmap[50])), math.radians(float(fmap[51]))
            open_segs.append(("arc", (cx + r * math.cos(a0), cy + r * math.sin(a0)), (cx + r * math.cos(a1), cy + r * math.sin(a1)), (cx, cy), True))
        elif kind == "LWPOLYLINE":
            closed = (int(fmap.get(70, "0")) & 1) != 0
            verts: list[tuple[tuple[float, float], float]] = []
            vx = vy = None
            vb = 0.0
            for c, v in fields:
                if c == 10:
                    if vx is not None and vy is not None:
                        verts.append(((vx * scale, vy * scale), vb))
                        vb = 0.0
                    vx = float(v)
                elif c == 20:
                    vy = float(v)
                elif c == 42:
                    vb = float(v)
            if vx is not None and vy is not None:
                verts.append(((vx * scale, vy * scale), vb))
            count = len(verts) if closed else max(0, len(verts) - 1)
            for idx in range(count):
                p0, b = verts[idx]
                p1, _ = verts[(idx + 1) % len(verts)]
                chord = math.hypot(p1[0] - p0[0], p1[1] - p0[1])
                if chord <= 1e-7:
                    continue
                if abs(b) <= 1e-7:
                    open_segs.append(("line", p0, p1, None, True))
                else:
                    nx, ny = -(p1[1] - p0[1]) / chord, (p1[0] - p0[0]) / chord
                    h = chord * (1.0 - b * b) / (4.0 * b)
                    cx, cy = 0.5 * (p0[0] + p1[0]) + nx * h, 0.5 * (p0[1] + p1[1]) + ny * h
                    open_segs.append(("arc", p0, p1, (cx, cy), b > 0.0))

    loops_raw.extend(_weld_open_segments(open_segs, weld_tolerance_mm, next_id))
    return _segments_to_sketch_commands(
        loops_raw,
        plane=plane,
        sketch_id=sketch_id,
        sketch_name=sketch_id,
        extrude_mm=extrude_mm,
        body_id=body_id,
        symmetric=symmetric,
    )


def load_svg_sketch_commands(
    svg_path_or_text: str | Path,
    *,
    plane: str = "xy",
    sketch_id: str = "svg_profile",
    extrude_mm: float | None = None,
    body_id: str | None = None,
    symmetric: bool = False,
    weld_tolerance_mm: float = 0.01,
) -> list[dict[str, Any]]:
    """Load an SVG 2D section (`<rect>`, `<circle>`, `<polygon>`, `<line>`) into SemanticCommands."""
    if isinstance(svg_path_or_text, Path) or (
        isinstance(svg_path_or_text, str) and "<" not in svg_path_or_text and Path(svg_path_or_text).exists()
    ):
        text = Path(svg_path_or_text).read_text(encoding="utf-8", errors="replace")
    else:
        text = str(svg_path_or_text)
    root = ET.fromstring(text)
    vb_raw = root.attrib.get("viewBox", "")
    vb_nums = [float(x) for x in re.findall(r"[-+]?\d*\.?\d+(?:[eE][-+]?\d+)?", vb_raw)]
    flip_y = (vb_nums[1] + vb_nums[3]) if len(vb_nums) == 4 else 0.0
    scale = 1.0

    loops_raw: list[tuple[list[dict[str, Any]], list[tuple[float, float]]]] = []
    open_segs: list[tuple[str, tuple[float, float], tuple[float, float], tuple[float, float] | None, bool]] = []
    next_id = [0]

    for elem in root.iter():
        tag = elem.tag.split("}")[-1].lower()
        if tag == "circle" and "r" in elem.attrib:
            cx = float(elem.attrib.get("cx", "0")) * scale
            cy = (flip_y - float(elem.attrib.get("cy", "0"))) * scale
            r = float(elem.attrib["r"]) * scale
            eid = f"imp_c_{next_id[0]}"
            next_id[0] += 1
            poly = [(cx + r * math.cos(2 * math.pi * k / 24), cy + r * math.sin(2 * math.pi * k / 24)) for k in range(24)]
            loops_raw.append(([circle_entity(eid, [round(cx, 6), round(cy, 6)], round(r, 6))], poly))
        elif tag == "rect" and "width" in elem.attrib and "height" in elem.attrib:
            x = float(elem.attrib.get("x", "0")) * scale
            y = float(elem.attrib.get("y", "0"))
            w = float(elem.attrib["width"]) * scale
            h = float(elem.attrib["height"]) * scale
            pts = [(x, (flip_y - y) * scale), (x + w, (flip_y - y) * scale), (x + w, (flip_y - (y + h)) * scale), (x, (flip_y - (y + h)) * scale)]
            for i in range(4):
                open_segs.append(("line", pts[i], pts[(i + 1) % 4], None, True))
        elif tag == "polygon" and "points" in elem.attrib:
            nums = [float(v) for v in re.findall(r"[-+]?\d*\.?\d+(?:[eE][-+]?\d+)?", elem.attrib["points"])]
            pts = [(nums[i] * scale, (flip_y - nums[i + 1]) * scale) for i in range(0, len(nums) - 1, 2)]
            for i in range(len(pts)):
                open_segs.append(("line", pts[i], pts[(i + 1) % len(pts)], None, True))
        elif tag == "path" and "d" in elem.attrib:
            tokens = re.findall(r"[A-Za-z]|[-+]?\d*\.?\d+(?:[eE][-+]?\d+)?", elem.attrib["d"])
            idx = 0
            cmd = ""
            cx_p = cy_p = sx_p = sy_p = 0.0
            while idx < len(tokens):
                tok = tokens[idx]
                if tok.isalpha():
                    cmd = tok
                    idx += 1
                    if cmd in {"Z", "z"}:
                        if math.hypot(sx_p - cx_p, sy_p - cy_p) > 1e-7:
                            open_segs.append(("line", (cx_p * scale, (flip_y - cy_p) * scale), (sx_p * scale, (flip_y - sy_p) * scale), None, True))
                        cx_p, cy_p = sx_p, sy_p
                    continue
                if cmd in {"M", "m", "L", "l"} and idx + 1 < len(tokens):
                    x, y = float(tokens[idx]), float(tokens[idx + 1])
                    idx += 2
                    nx = (cx_p + x) if cmd.islower() else x
                    ny = (cy_p + y) if cmd.islower() else y
                    if cmd in {"M", "m"}:
                        cx_p, cy_p = nx, ny
                        sx_p, sy_p = nx, ny
                        cmd = "l" if cmd == "m" else "L"
                    else:
                        if math.hypot(nx - cx_p, ny - cy_p) > 1e-7:
                            open_segs.append(("line", (cx_p * scale, (flip_y - cy_p) * scale), (nx * scale, (flip_y - ny) * scale), None, True))
                        cx_p, cy_p = nx, ny
                elif cmd in {"H", "h"}:
                    x = float(tokens[idx])
                    idx += 1
                    nx = (cx_p + x) if cmd == "h" else x
                    if abs(nx - cx_p) > 1e-7:
                        open_segs.append(("line", (cx_p * scale, (flip_y - cy_p) * scale), (nx * scale, (flip_y - cy_p) * scale), None, True))
                    cx_p = nx
                elif cmd in {"V", "v"}:
                    y = float(tokens[idx])
                    idx += 1
                    ny = (cy_p + y) if cmd == "v" else y
                    if abs(ny - cy_p) > 1e-7:
                        open_segs.append(("line", (cx_p * scale, (flip_y - cy_p) * scale), (cx_p * scale, (flip_y - ny) * scale), None, True))
                    cy_p = ny
                else:
                    idx += 1

    loops_raw.extend(_weld_open_segments(open_segs, weld_tolerance_mm, next_id))
    return _segments_to_sketch_commands(
        loops_raw,
        plane=plane,
        sketch_id=sketch_id,
        sketch_name=sketch_id,
        extrude_mm=extrude_mm,
        body_id=body_id,
        symmetric=symmetric,
    )
