"""Render-and-compare 2D cross-section fidelity and linear mass verification."""

from __future__ import annotations

import math
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from aicad.catalog_import import (
    VectorizedProfile,
    _decode_rgb_image,
    _detect_cross_section_roi_rgb,
    _extract_style_a_mask,
    _extract_style_b_mask,
    _extract_thin_wall_mask,
    _remove_isolated_specks,
)
from aicad.primitive_fitting import signed_area


@dataclass
class ProfileFidelityReport:
    """Verification report comparing vectorized 2D geometry against image & catalog specs."""

    area_mm2: float
    computed_linear_mass_kg_per_m: float
    hole_count: int
    outer_count: int
    silhouette_iou: float | None
    mass_rel_error: float | None
    status: str
    hints: list[str] = field(default_factory=list)


def _sample_arc_poly(
    center: tuple[float, float],
    start: tuple[float, float],
    end: tuple[float, float],
    ccw: bool,
) -> list[tuple[float, float]]:
    r = math.hypot(start[0] - center[0], start[1] - center[1])
    if r <= 1e-9:
        return [start, end]
    a1 = math.atan2(start[1] - center[1], start[0] - center[0])
    a2 = math.atan2(end[1] - center[1], end[0] - center[0])
    raw = (a2 - a1) % (2.0 * math.pi)
    if ccw:
        dtheta = raw if raw > 1e-9 else 2.0 * math.pi
    else:
        dtheta = (raw - 2.0 * math.pi) if raw > 1e-9 else -2.0 * math.pi
    steps = max(12, int(math.ceil(abs(dtheta) / (math.pi / 24.0))))
    pts = [start]
    for k in range(1, steps):
        ang = a1 + dtheta * (k / float(steps))
        pts.append((center[0] + r * math.cos(ang), center[1] + r * math.sin(ang)))
    pts.append(end)
    return pts


def _extract_loops_from_input(
    profile_or_commands: VectorizedProfile | Sequence[Mapping[str, Any]] | Mapping[str, Any],
) -> list[tuple[bool, list[tuple[float, float]], float]]:
    """Return list of `(is_outer, sampled_polygon_mm, exact_area_mm2)`."""
    if isinstance(profile_or_commands, VectorizedProfile):
        out: list[tuple[bool, list[tuple[float, float]], float]] = []
        for lp in profile_or_commands.loops:
            if lp.is_circle and lp.circle_center_mm is not None and lp.circle_radius_mm is not None:
                cx, cy = lp.circle_center_mm
                r = lp.circle_radius_mm
                poly = [
                    (cx + r * math.cos(2.0 * math.pi * k / 64.0), cy + r * math.sin(2.0 * math.pi * k / 64.0))
                    for k in range(64)
                ]
                out.append((lp.is_outer, poly, math.pi * r * r))
            elif lp.segments:
                poly = []
                for seg in lp.segments:
                    kind = seg.get("kind")
                    if kind == "arc":
                        c = (float(seg["center_mm"][0]), float(seg["center_mm"][1]))
                        s = (float(seg["start_mm"][0]), float(seg["start_mm"][1]))
                        e = (float(seg["end_mm"][0]), float(seg["end_mm"][1]))
                        arc_pts = _sample_arc_poly(c, s, e, bool(seg.get("ccw", True)))
                        if poly and math.hypot(poly[-1][0] - arc_pts[0][0], poly[-1][1] - arc_pts[0][1]) <= 1e-4:
                            poly.extend(arc_pts[1:-1])
                        else:
                            poly.extend(arc_pts[:-1])
                    else:
                        s = (float(seg["start_mm"][0]), float(seg["start_mm"][1]))
                        if not poly or math.hypot(poly[-1][0] - s[0], poly[-1][1] - s[1]) > 1e-5:
                            poly.append(s)
                if len(poly) >= 3:
                    out.append((lp.is_outer, poly, abs(signed_area(poly))))
            elif len(lp.points_mm) >= 3:
                poly = [(float(p[0]), float(p[1])) for p in lp.points_mm]
                out.append((lp.is_outer, poly, abs(signed_area(poly))))
        return out

    # SemanticCommand list or single create_sketch dict
    sketch_cmd: Mapping[str, Any] | None = None
    if isinstance(profile_or_commands, Mapping):
        sketch_cmd = profile_or_commands
    else:
        for cmd in profile_or_commands:
            if isinstance(cmd, Mapping) and cmd.get("command") == "create_sketch":
                sketch_cmd = cmd
                break
    if sketch_cmd is None:
        raise ValueError("profile_or_commands does not contain a create_sketch command or VectorizedProfile")

    args = sketch_cmd.get("args", {})
    entities_by_id: dict[str, Mapping[str, Any]] = {
        str(e["id"]): e for e in args.get("entities", ()) if isinstance(e, Mapping) and "id" in e
    }
    loops_out: list[tuple[bool, list[tuple[float, float]], float]] = []
    for prof in args.get("profiles", ()):
        if not isinstance(prof, Mapping):
            continue
        is_outer = bool(prof.get("is_outer", True))
        eids = [str(eid) for eid in prof.get("entity_ids", ())]
        if not eids:
            continue
        if len(eids) == 1 and eids[0] in entities_by_id:
            ent = entities_by_id[eids[0]]
            kind = ent.get("kind")
            if kind == "circle":
                cx, cy = float(ent["center_mm"][0]), float(ent["center_mm"][1])
                r = float(ent["radius_mm"])
                poly = [
                    (cx + r * math.cos(2.0 * math.pi * k / 64.0), cy + r * math.sin(2.0 * math.pi * k / 64.0))
                    for k in range(64)
                ]
                loops_out.append((is_outer, poly, math.pi * r * r))
                continue
            if kind == "rectangle":
                ox, oy = float(ent["origin_mm"][0]), float(ent["origin_mm"][1])
                rw, rh = float(ent["width_mm"]), float(ent["height_mm"])
                if ent.get("centered"):
                    x0, y0 = ox - 0.5 * rw, oy - 0.5 * rh
                else:
                    x0, y0 = ox, oy
                poly = [(x0, y0), (x0 + rw, y0), (x0 + rw, y0 + rh), (x0, y0 + rh)]
                loops_out.append((is_outer, poly, rw * rh))
                continue

        # Chain line / arc entities into a closed polygon
        poly_pts: list[tuple[float, float]] = []
        for eid in eids:
            ent = entities_by_id.get(eid)
            if ent is None:
                continue
            kind = ent.get("kind")
            if kind == "line":
                s = (float(ent["start_mm"][0]), float(ent["start_mm"][1]))
                e = (float(ent["end_mm"][0]), float(ent["end_mm"][1]))
                if poly_pts and math.hypot(poly_pts[-1][0] - e[0], poly_pts[-1][1] - e[1]) < math.hypot(poly_pts[-1][0] - s[0], poly_pts[-1][1] - s[1]) - 1e-4:
                    s, e = e, s
                if not poly_pts or math.hypot(poly_pts[-1][0] - s[0], poly_pts[-1][1] - s[1]) > 1e-5:
                    poly_pts.append(s)
                poly_pts.append(e)
            elif kind == "arc":
                c = (float(ent["center_mm"][0]), float(ent["center_mm"][1]))
                s = (float(ent["start_mm"][0]), float(ent["start_mm"][1]))
                e = (float(ent["end_mm"][0]), float(ent["end_mm"][1]))
                ccw = bool(ent.get("ccw", True))
                if poly_pts and math.hypot(poly_pts[-1][0] - e[0], poly_pts[-1][1] - e[1]) < math.hypot(poly_pts[-1][0] - s[0], poly_pts[-1][1] - s[1]) - 1e-4:
                    s, e = e, s
                    ccw = not ccw
                arc_pts = _sample_arc_poly(c, s, e, ccw)
                if poly_pts and math.hypot(poly_pts[-1][0] - arc_pts[0][0], poly_pts[-1][1] - arc_pts[0][1]) <= 1e-4:
                    poly_pts.extend(arc_pts[1:])
                else:
                    poly_pts.extend(arc_pts)
        if len(poly_pts) >= 4 and math.hypot(poly_pts[0][0] - poly_pts[-1][0], poly_pts[0][1] - poly_pts[-1][1]) <= 1e-3:
            poly_pts.pop()
        if len(poly_pts) >= 3:
            loops_out.append((is_outer, poly_pts, abs(signed_area(poly_pts))))
    return loops_out


def _rasterize_loops_grid(
    loops: Sequence[tuple[bool, list[tuple[float, float]], float]],
    grid_size: int = 256,
) -> list[bytearray]:
    """Rasterize outer + hole loops onto a normalized `grid_size x grid_size` Y-up binary grid."""
    grid = [bytearray(grid_size) for _ in range(grid_size)]
    outer_pts = [pt for is_outer, poly, _ in loops if is_outer for pt in poly]
    if not outer_pts:
        outer_pts = [pt for _, poly, _ in loops for pt in poly]
    if not outer_pts:
        return grid

    xmin = min(p[0] for p in outer_pts)
    xmax = max(p[0] for p in outer_pts)
    ymin = min(p[1] for p in outer_pts)
    ymax = max(p[1] for p in outer_pts)
    span_x = max(1e-6, xmax - xmin)
    span_y = max(1e-6, ymax - ymin)

    pad = 1.0
    usable = float(grid_size - 2)
    mapped_loops: list[list[tuple[float, float]]] = []
    for _, poly, _ in loops:
        mapped_loops.append(
            [
                (
                    pad + (px - xmin) / span_x * usable,
                    pad + (py - ymin) / span_y * usable,
                )
                for px, py in poly
            ]
        )

    for row in range(grid_size):
        scan_y = row + 0.5
        xs: list[float] = []
        for poly in mapped_loops:
            n = len(poly)
            for i in range(n):
                ax, ay = poly[i]
                bx, by = poly[(i + 1) % n]
                if (ay <= scan_y < by) or (by <= scan_y < ay):
                    xs.append(ax + (scan_y - ay) * (bx - ax) / (by - ay))
        xs.sort()
        row_buf = grid[row]
        for k in range(0, len(xs) - 1, 2):
            c0 = max(0, int(math.floor(xs[k])))
            c1 = min(grid_size - 1, int(math.floor(xs[k + 1])))
            for col in range(c0, c1 + 1):
                if col + 0.5 >= xs[k] and col + 0.5 <= xs[k + 1]:
                    row_buf[col] = 1
    return grid


def _extract_reference_grid(
    reference_image: str | Path | bytes,
    *,
    crop_box: tuple[int, int, int, int] | None = None,
    grid_size: int = 256,
) -> list[bytearray]:
    w, h, rgb = _decode_rgb_image(reference_image)
    eff_crop = crop_box
    if eff_crop is None and w > 2.2 * h:
        eff_crop = _detect_cross_section_roi_rgb(w, h, rgb)
    if eff_crop is not None:
        x0, y0, x1, y1 = eff_crop
        x0, y0 = max(0, x0), max(0, y0)
        x1, y1 = min(w, x1), min(h, y1)
        rgb = [rgb[yy * w + xx] for yy in range(y0, y1) for xx in range(x0, x1)]
        w, h = x1 - x0, y1 - y0

    mask, is_b = _extract_style_b_mask(rgb, w, h, allow_multi_body=False)
    if not is_b:
        mask_thin, is_thin = _extract_thin_wall_mask(rgb, w, h, allow_multi_body=False)
        mask = mask_thin if is_thin else _extract_style_a_mask(rgb, w, h)
    mask = _remove_isolated_specks(mask, w, h)

    fg = [(x, y) for y in range(h) for x in range(w) if mask[y][x]]
    grid = [bytearray(grid_size) for _ in range(grid_size)]
    if not fg:
        return grid

    rx_min = min(p[0] for p in fg)
    rx_max = max(p[0] for p in fg) + 1
    ry_min = min(p[1] for p in fg)
    ry_max = max(p[1] for p in fg) + 1
    r_span_x = max(1.0, float(rx_max - rx_min))
    r_span_y = max(1.0, float(ry_max - ry_min))

    pad = 1.0
    usable = float(grid_size - 2)
    for row in range(grid_size):
        # Grid row 0 corresponds to Y-up bottom (iy = ry_max); grid row 255 is Y-up top (iy = ry_min)
        gy_norm = (row + 0.5 - pad) / usable
        if gy_norm < 0.0 or gy_norm > 1.0:
            continue
        iy = int(math.floor(float(ry_max) - gy_norm * r_span_y))
        if iy < 0 or iy >= h:
            continue
        src_row = mask[iy]
        dst_row = grid[row]
        for col in range(grid_size):
            gx_norm = (col + 0.5 - pad) / usable
            if gx_norm < 0.0 or gx_norm > 1.0:
                continue
            ix = int(math.floor(float(rx_min) + gx_norm * r_span_x))
            if 0 <= ix < w and src_row[ix]:
                dst_row[col] = 1
    return grid


def _grid_iou(grid_a: Sequence[bytearray], grid_b: Sequence[bytearray]) -> float:
    inter = 0
    union = 0
    for ra, rb in zip(grid_a, grid_b):
        for a, b in zip(ra, rb):
            if a and b:
                inter += 1
                union += 1
            elif a or b:
                union += 1
    return (inter / float(union)) if union > 0 else 0.0


def verify_profile_fidelity(
    profile_or_commands: VectorizedProfile | Sequence[Mapping[str, Any]] | Mapping[str, Any],
    *,
    reference_image: str | Path | bytes | None = None,
    expected_linear_mass_kg_per_m: float | None = None,
    material_density_g_cm3: float = 2.70,
    crop_box: tuple[int, int, int, int] | None = None,
    iou_pass_threshold: float = 0.72,
    mass_tol_ratio: float = 0.10,
) -> ProfileFidelityReport:
    """Rasterize 2D loops onto a 256x256 normalized grid and verify IoU & linear mass."""
    loops = _extract_loops_from_input(profile_or_commands)
    outer_count = sum(1 for is_outer, _, _ in loops if is_outer)
    hole_count = sum(1 for is_outer, _, _ in loops if not is_outer)

    outer_area = sum(a for is_outer, _, a in loops if is_outer)
    hole_area = sum(a for is_outer, _, a in loops if not is_outer)
    area_mm2 = max(0.0, outer_area - hole_area)
    computed_mass = area_mm2 * float(material_density_g_cm3) * 1e-3

    hints: list[str] = []
    if outer_count == 0 or area_mm2 <= 1e-6:
        hints.append("No valid closed outer profile loop with positive enclosed area was found.")
        return ProfileFidelityReport(
            area_mm2=round(area_mm2, 4),
            computed_linear_mass_kg_per_m=round(computed_mass, 4),
            hole_count=hole_count,
            outer_count=outer_count,
            silhouette_iou=0.0 if reference_image is not None else None,
            mass_rel_error=None,
            status="FAIL",
            hints=hints,
        )

    silhouette_iou: float | None = None
    if reference_image is not None:
        vec_grid = _rasterize_loops_grid(loops, grid_size=256)
        ref_grid = _extract_reference_grid(reference_image, crop_box=crop_box, grid_size=256)
        silhouette_iou = round(_grid_iou(vec_grid, ref_grid), 4)

    mass_rel_error: float | None = None
    if expected_linear_mass_kg_per_m is not None:
        if expected_linear_mass_kg_per_m <= 0.0:
            raise ValueError("expected_linear_mass_kg_per_m must be positive")
        mass_rel_error = round(
            abs(computed_mass - expected_linear_mass_kg_per_m) / expected_linear_mass_kg_per_m,
            4,
        )

    iou_ok = silhouette_iou is None or silhouette_iou >= iou_pass_threshold
    mass_ok = mass_rel_error is None or mass_rel_error <= mass_tol_ratio

    if not iou_ok:
        assert silhouette_iou is not None
        hints.append(
            f"Silhouette IoU ({silhouette_iou:.3f}) is below threshold {iou_pass_threshold:.2f}; "
            "check crop_box, composite sheet ROI detection, or thin-wall contour recovery."
        )
    if not mass_ok:
        assert mass_rel_error is not None and expected_linear_mass_kg_per_m is not None
        direction = "higher" if computed_mass > expected_linear_mass_kg_per_m else "lower"
        hints.append(
            f"Computed linear mass ({computed_mass:.3f} kg/m) is {mass_rel_error * 100:.1f}% {direction} "
            f"than expected ({expected_linear_mass_kg_per_m:.3f} kg/m); check physical dimensions, "
            "missing bores/pockets, or wall thickness."
        )

    if iou_ok and mass_ok:
        status = "PASS"
    else:
        critical_iou = silhouette_iou is not None and silhouette_iou < max(0.50, iou_pass_threshold - 0.15)
        critical_mass = mass_rel_error is not None and mass_rel_error > 2.0 * mass_tol_ratio
        if critical_iou or critical_mass or (not iou_ok and not mass_ok):
            status = "FAIL"
        else:
            status = "WARN"

    return ProfileFidelityReport(
        area_mm2=round(area_mm2, 4),
        computed_linear_mass_kg_per_m=round(computed_mass, 4),
        hole_count=hole_count,
        outer_count=outer_count,
        silhouette_iou=silhouette_iou,
        mass_rel_error=mass_rel_error,
        status=status,
        hints=hints,
    )
