"""Quantitative 2D HLR-to-PDF vector comparison and 3D STEP B-Rep metrology.

Replaces open-loop heuristic verification with deterministic geometric audits that
report exact dimensional deltas, hole matches, and contour Chamfer/Hausdorff
deviations directly into the agent retry loop.
"""

from __future__ import annotations

import math
import re
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Sequence

from .contracts import VerificationCheck, VerificationLayer
from .multiview_verify import DimensionTarget, audit_part_dimensions
from .pdf_vector_extract import VectorSegment2D

_L2_LAYER: VerificationLayer = "L2_interfaces_constraints"
_HLR_DIFF_CODE = "L2_HLR_VECTOR_DIFF"

_SKIP_SVG_CLASSES = ("frame", "border", "grid", "title", "dimension", "paper", "section-cut", "view-frame")
_HIDDEN_SVG_CLASSES = ("hidden", "hlr-hidden")
_NUM_RE = re.compile(r"[-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][-+]?\d+)?")
_PATH_CMD_RE = re.compile(r"([MmLlHhVvZz])|([-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][-+]?\d+)?)")


@dataclass(frozen=True, slots=True)
class StepCylinder:
    """Coaxial deduplicated cylindrical surface parsed from an ISO-10303-21 STEP file."""

    center_mm: tuple[float, float, float]
    axis: tuple[float, float, float]
    radius_mm: float

    @property
    def diameter_mm(self) -> float:
        return 2.0 * self.radius_mm

    def to_dict(self) -> dict[str, Any]:
        return {
            "center_mm": [round(v, 4) for v in self.center_mm],
            "axis": [round(v, 4) for v in self.axis],
            "radius_mm": round(self.radius_mm, 4),
            "diameter_mm": round(self.diameter_mm, 4),
        }


@dataclass(frozen=True, slots=True)
class StepGeometryMeasurement:
    """Exact bounding box and cylindrical features parsed from STEP B-Rep entities."""

    vertex_count: int
    bbox_min_mm: tuple[float, float, float]
    bbox_max_mm: tuple[float, float, float]
    bbox_size_mm: tuple[float, float, float]
    cylinders: tuple[StepCylinder, ...]

    def to_dict(self) -> dict[str, Any]:
        return {
            "vertex_count": self.vertex_count,
            "bbox_min_mm": [round(v, 4) for v in self.bbox_min_mm],
            "bbox_max_mm": [round(v, 4) for v in self.bbox_max_mm],
            "bbox_size_mm": [round(v, 4) for v in self.bbox_size_mm],
            "cylinders": [c.to_dict() for c in self.cylinders],
        }


def parse_hlr_svg_segments(
    svg_source: Path | str,
    *,
    view_group_id: str | None = None,
    include_hidden: bool = False,
) -> list[tuple[float, float, float, float]]:
    """Parse SVG outline geometry (lines, polylines, polygons, M/L/H/V/Z paths) into 2D segments."""
    if isinstance(svg_source, Path):
        if not svg_source.is_file():
            return []
        text = svg_source.read_text(encoding="utf-8", errors="replace")
    else:
        text = str(svg_source)
    if not text.strip():
        return []

    try:
        root = ET.fromstring(text)
    except ET.ParseError:
        return []

    vb_w, vb_h = _svg_viewbox_size(root)
    search_root = root
    if view_group_id:
        found = _find_element_by_id(root, view_group_id)
        if found is None:
            return []
        search_root = found

    segments: list[tuple[float, float, float, float]] = []
    _collect_svg_segments(search_root, vb_w, vb_h, include_hidden, segments)
    return segments


def _collect_svg_segments(
    elem: ET.Element,
    vb_w: float,
    vb_h: float,
    include_hidden: bool,
    segments: list[tuple[float, float, float, float]],
) -> None:
    cls_tokens = {c.lower() for c in (elem.attrib.get("class") or "").split()}
    cls_raw = (elem.attrib.get("class") or "").lower()
    if any(skip in cls_raw for skip in _SKIP_SVG_CLASSES):
        return
    if not include_hidden and any(h in cls_tokens or h in cls_raw for h in _HIDDEN_SVG_CLASSES):
        return

    tag = elem.tag.split("}")[-1].lower()
    if tag == "line":
        x1 = _attr_float(elem, "x1")
        y1 = _attr_float(elem, "y1")
        x2 = _attr_float(elem, "x2")
        y2 = _attr_float(elem, "y2")
        if None not in (x1, y1, x2, y2):
            if math.hypot(x2 - x1, y2 - y1) > 1e-6:  # type: ignore[operator]
                segments.append((x1, y1, x2, y2))  # type: ignore[arg-type]
    elif tag in ("polyline", "polygon"):
        nums = [float(m.group(0)) for m in _NUM_RE.finditer(elem.attrib.get("points") or "")]
        pts = [(nums[i], nums[i + 1]) for i in range(0, len(nums) - 1, 2)]
        if len(pts) >= 2:
            for i in range(len(pts) - 1):
                if math.hypot(pts[i + 1][0] - pts[i][0], pts[i + 1][1] - pts[i][1]) > 1e-6:
                    segments.append((pts[i][0], pts[i][1], pts[i + 1][0], pts[i + 1][1]))
            if tag == "polygon" and len(pts) >= 3:
                if math.hypot(pts[0][0] - pts[-1][0], pts[0][1] - pts[-1][1]) > 1e-6:
                    segments.append((pts[-1][0], pts[-1][1], pts[0][0], pts[0][1]))
    elif tag == "path":
        segments.extend(_parse_svg_path_d(elem.attrib.get("d") or ""))
    elif tag == "rect":
        raw_w = (elem.attrib.get("width") or "").strip()
        raw_h = (elem.attrib.get("height") or "").strip()
        fill_val = (elem.attrib.get("fill") or "").strip().lower()
        stroke_val = (elem.attrib.get("stroke") or "").strip().lower()
        if "%" in raw_w or "%" in raw_h:
            pass
        elif fill_val in ("white", "#fff", "#ffffff") and stroke_val in ("", "none"):
            pass
        else:
            rw = _attr_float(elem, "width") or 0.0
            rh = _attr_float(elem, "height") or 0.0
            if not (vb_w > 0.0 and vb_h > 0.0 and (rw > 0.85 * vb_w or rh > 0.85 * vb_h)):
                rx = _attr_float(elem, "x") or 0.0
                ry = _attr_float(elem, "y") or 0.0
                if rw > 1e-6 and rh > 1e-6:
                    segments.extend(
                        [
                            (rx, ry, rx + rw, ry),
                            (rx + rw, ry, rx + rw, ry + rh),
                            (rx + rw, ry + rh, rx, ry + rh),
                            (rx, ry + rh, rx, ry),
                        ]
                    )
    elif tag == "circle":
        cx = _attr_float(elem, "cx")
        cy = _attr_float(elem, "cy")
        r = _attr_float(elem, "r")
        if cx is not None and cy is not None and r is not None and r > 1e-4:
            n = 16
            pts = [
                (cx + r * math.cos(2.0 * math.pi * k / n), cy + r * math.sin(2.0 * math.pi * k / n))
                for k in range(n)
            ]
            for k in range(n):
                p0, p1 = pts[k], pts[(k + 1) % n]
                segments.append((p0[0], p0[1], p1[0], p1[1]))

    for child in elem:
        _collect_svg_segments(child, vb_w, vb_h, include_hidden, segments)


def compare_hlr_to_pdf_vectors(
    pdf_segments: Sequence[VectorSegment2D | tuple[float, float, float, float]],
    hlr_segments: Sequence[VectorSegment2D | tuple[float, float, float, float]],
    *,
    view_name: str = "front",
    tolerance: float = 0.06,
    normalize_scale: bool = True,
) -> VerificationCheck:
    """Compare PDF visible vector lines against 3D HLR projected SVG segments."""
    pdf_raw = [_as_seg_tuple(s) for s in pdf_segments]
    hlr_raw = [_as_seg_tuple(s) for s in hlr_segments]
    pdf_raw = [s for s in pdf_raw if math.hypot(s[2] - s[0], s[3] - s[1]) > 1e-6]
    hlr_raw = [s for s in hlr_raw if math.hypot(s[2] - s[0], s[3] - s[1]) > 1e-6]

    if not pdf_raw or not hlr_raw:
        return VerificationCheck(
            code=_HLR_DIFF_CODE,
            layer=_L2_LAYER,
            status="UNKNOWN",
            message=f"Insufficient vector segments for {view_name} HLR-to-PDF diff.",
            evidence={
                "view": view_name,
                "pdf_segment_count": len(pdf_raw),
                "hlr_segment_count": len(hlr_raw),
                "missing_evidence": True,
            },
        )

    pdf_bbox = _segments_bbox(pdf_raw)
    hlr_bbox = _segments_bbox(hlr_raw)
    pdf_w = max(1e-6, pdf_bbox[2] - pdf_bbox[0])
    pdf_h = max(1e-6, pdf_bbox[3] - pdf_bbox[1])
    hlr_w = max(1e-6, hlr_bbox[2] - hlr_bbox[0])
    hlr_h = max(1e-6, hlr_bbox[3] - hlr_bbox[1])

    pdf_pts = _sample_segments(pdf_raw, target_count=320)
    hlr_pts = _sample_segments(hlr_raw, target_count=320)

    if normalize_scale:
        pdf_span = max(pdf_w, pdf_h)
        hlr_span = max(hlr_w, hlr_h)
        pdf_norm = [((x - pdf_bbox[0]) / pdf_span, (y - pdf_bbox[1]) / pdf_span) for x, y in pdf_pts]
        hlr_norm = [((x - hlr_bbox[0]) / hlr_span, (y - hlr_bbox[1]) / hlr_span) for x, y in hlr_pts]
        unit_label = "normalized"
    else:
        pdf_norm = [(x - pdf_bbox[0], y - pdf_bbox[1]) for x, y in pdf_pts]
        hlr_norm = [(x - hlr_bbox[0], y - hlr_bbox[1]) for x, y in hlr_pts]
        unit_label = "mm"

    d_pdf_to_hlr = [_min_point_dist(p, hlr_norm) for p in pdf_norm]
    d_hlr_to_pdf = [_min_point_dist(q, pdf_norm) for q in hlr_norm]

    mean_chamfer = 0.5 * (
        (sum(d_pdf_to_hlr) / len(d_pdf_to_hlr)) + (sum(d_hlr_to_pdf) / len(d_hlr_to_pdf))
    )
    all_dists = sorted(d_pdf_to_hlr + d_hlr_to_pdf)
    p95_hausdorff = all_dists[min(len(all_dists) - 1, int(0.95 * (len(all_dists) - 1)))]
    aspect_pdf = pdf_w / pdf_h
    aspect_hlr = hlr_w / hlr_h
    aspect_delta = abs(aspect_pdf - aspect_hlr) / max(aspect_pdf, aspect_hlr)

    passed = mean_chamfer <= tolerance and aspect_delta <= 0.15
    status = "PASS" if passed else "FAIL"
    evidence: dict[str, Any] = {
        "view": view_name,
        "unit": unit_label,
        "tolerance": tolerance,
        "mean_chamfer_error": round(mean_chamfer, 5),
        "p95_hausdorff_error": round(p95_hausdorff, 5),
        "aspect_delta": round(aspect_delta, 4),
        "pdf_bbox_mm": [round(v, 3) for v in pdf_bbox],
        "hlr_bbox": [round(v, 3) for v in hlr_bbox],
        "pdf_segment_count": len(pdf_raw),
        "hlr_segment_count": len(hlr_raw),
    }

    if passed:
        message = (
            f"HLR-to-PDF vector match PASS on {view_name} "
            f"(chamfer={mean_chamfer:.4f} {unit_label}, aspect_delta={aspect_delta:.3f})."
        )
    else:
        worst_idx = max(range(len(pdf_norm)), key=lambda i: d_pdf_to_hlr[i])
        remediation = (
            f"Adjust {view_name} projection dimensions/flanges/holes: mean_chamfer={mean_chamfer:.4f} {unit_label} "
            f"(tol={tolerance:.4f}), p95_hausdorff={p95_hausdorff:.4f}, aspect_delta={aspect_delta:.3f} "
            f"(pdf={pdf_w:.2f}x{pdf_h:.2f}mm, hlr={hlr_w:.2f}x{hlr_h:.2f})."
        )
        evidence["worst_norm_point"] = [round(pdf_norm[worst_idx][0], 4), round(pdf_norm[worst_idx][1], 4)]
        evidence["remediation"] = remediation
        message = f"HLR-to-PDF vector diff FAIL on {view_name}: {remediation}"

    return VerificationCheck(
        code=_HLR_DIFF_CODE,
        layer=_L2_LAYER,
        status=status,
        message=message,
        evidence=evidence,
    )


def measure_step_geometry(step_path: Path) -> StepGeometryMeasurement:
    """Parse exact B-Rep vertex bounding box and cylindrical features from a STEP AP214/AP242 file."""
    path = Path(step_path)
    if not path.is_file():
        raise FileNotFoundError(f"STEP file not found: {path}")
    text = path.read_text(encoding="utf-8", errors="replace")

    cartesians: dict[str, tuple[float, float, float]] = {}
    for eid, body in re.findall(r"(#\d+)\s*=\s*CARTESIAN_POINT\s*\(\s*'[^']*'\s*,\s*\(([^)]+)\)\s*\)\s*;", text):
        coords = [float(x) for x in _NUM_RE.findall(body)]
        if len(coords) >= 3:
            cartesians[eid] = (coords[0], coords[1], coords[2])

    directions: dict[str, tuple[float, float, float]] = {}
    for eid, body in re.findall(r"(#\d+)\s*=\s*DIRECTION\s*\(\s*'[^']*'\s*,\s*\(([^)]+)\)\s*\)\s*;", text):
        coords = [float(x) for x in _NUM_RE.findall(body)]
        if len(coords) >= 3:
            norm = math.sqrt(coords[0] ** 2 + coords[1] ** 2 + coords[2] ** 2) or 1.0
            directions[eid] = (coords[0] / norm, coords[1] / norm, coords[2] / norm)

    placements: dict[str, tuple[str, str | None]] = {}
    for eid, pt_id, dir_id in re.findall(
        r"(#\d+)\s*=\s*AXIS2_PLACEMENT_3D\s*\(\s*'[^']*'\s*,\s*(#\d+)\s*,\s*(#\d+|\$)\s*,\s*(?:#\d+|\$)\s*\)\s*;",
        text,
    ):
        placements[eid] = (pt_id, None if dir_id == "$" else dir_id)

    vertex_pts: list[tuple[float, float, float]] = []
    for pt_id in re.findall(r"#\d+\s*=\s*VERTEX_POINT\s*\(\s*'[^']*'\s*,\s*(#\d+)\s*\)\s*;", text):
        if pt_id in cartesians:
            vertex_pts.append(cartesians[pt_id])

    pts_for_bbox = vertex_pts if vertex_pts else list(cartesians.values())
    if not pts_for_bbox:
        raise ValueError(f"STEP file `{path}` contains no geometric CARTESIAN_POINT entities")

    min_x = min(p[0] for p in pts_for_bbox)
    min_y = min(p[1] for p in pts_for_bbox)
    min_z = min(p[2] for p in pts_for_bbox)
    max_x = max(p[0] for p in pts_for_bbox)
    max_y = max(p[1] for p in pts_for_bbox)
    max_z = max(p[2] for p in pts_for_bbox)

    raw_cyls: list[StepCylinder] = []
    for pl_id, rad_s in re.findall(
        r"#\d+\s*=\s*CYLINDRICAL_SURFACE\s*\(\s*'[^']*'\s*,\s*(#\d+)\s*,\s*([-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][-+]?\d+)?)\s*\)\s*;",
        text,
    ):
        if pl_id not in placements:
            continue
        pt_id, dir_id = placements[pl_id]
        if pt_id not in cartesians:
            continue
        center = cartesians[pt_id]
        axis = directions.get(dir_id, (0.0, 0.0, 1.0)) if dir_id else (0.0, 0.0, 1.0)
        raw_cyls.append(StepCylinder(center_mm=center, axis=axis, radius_mm=float(rad_s)))

    # Deduplicate split seam halves (OCCT often emits two 180-deg cylindrical surfaces per hole).
    dedup_cyls: list[StepCylinder] = []
    for c in raw_cyls:
        found = False
        for e in dedup_cyls:
            if abs(c.radius_mm - e.radius_mm) > 0.02:
                continue
            dot = abs(c.axis[0] * e.axis[0] + c.axis[1] * e.axis[1] + c.axis[2] * e.axis[2])
            if dot < 0.995:
                continue
            dx, dy, dz = c.center_mm[0] - e.center_mm[0], c.center_mm[1] - e.center_mm[1], c.center_mm[2] - e.center_mm[2]
            proj = dx * e.axis[0] + dy * e.axis[1] + dz * e.axis[2]
            perp_dist = math.sqrt(max(0.0, dx * dx + dy * dy + dz * dz - proj * proj))
            if perp_dist <= 0.05:
                found = True
                break
        if not found:
            dedup_cyls.append(c)

    return StepGeometryMeasurement(
        vertex_count=len(vertex_pts),
        bbox_min_mm=(min_x, min_y, min_z),
        bbox_max_mm=(max_x, max_y, max_z),
        bbox_size_mm=(max_x - min_x, max_y - min_y, max_z - min_z),
        cylinders=tuple(dedup_cyls),
    )


def _enrich_dimension_check(check: VerificationCheck) -> VerificationCheck:
    ev = dict(check.evidence) if isinstance(check.evidence, dict) else {}
    raw_dims = ev.get("dimensions")
    if not isinstance(raw_dims, list):
        return check

    enriched: list[dict[str, Any]] = []
    for item in raw_dims:
        if not isinstance(item, dict):
            continue
        entry = dict(item)
        label = str(entry.get("label") or entry.get("id") or "")
        entry["id"] = str(entry.get("id") or label)
        entry["label"] = label
        if "abs_error_mm" not in entry and "expected_mm" in entry and "measured_mm" in entry:
            entry["abs_error_mm"] = round(
                abs(float(entry["measured_mm"]) - float(entry["expected_mm"])), 4
            )
        enriched.append(entry)
    ev["dimensions"] = enriched
    return VerificationCheck(
        code=check.code,
        layer=check.layer,
        status=check.status,
        message=check.message,
        evidence=ev,
    )


def audit_step_against_targets(
    step_path: Path,
    targets: Sequence[DimensionTarget],
) -> VerificationCheck:
    """Delegate target list audit via ``audit_part_dimensions`` after confirming STEP integrity."""
    _ = measure_step_geometry(step_path)
    return _enrich_dimension_check(audit_part_dimensions(targets))


def audit_step_bbox_and_holes(
    step_path: Path,
    *,
    expected_bbox_size_mm: tuple[float | None, float | None, float | None] | None = None,
    expected_hole_diameters_mm: Sequence[float] = (),
    tolerance_mm: float = 0.2,
) -> VerificationCheck:
    """Build concrete ``DimensionTarget`` checks directly from STEP B-Rep bbox and hole cylinders."""
    meas = measure_step_geometry(step_path)
    targets: list[DimensionTarget] = []
    if expected_bbox_size_mm is not None:
        for axis_name, exp_val, meas_val in zip(("bbox_x_mm", "bbox_y_mm", "bbox_z_mm"), expected_bbox_size_mm, meas.bbox_size_mm):
            if exp_val is not None:
                targets.append(DimensionTarget(label=axis_name, expected_mm=float(exp_val), measured_mm=meas_val, tolerance_mm=tolerance_mm))

    available = list(meas.cylinders)
    for idx, exp_d in enumerate(expected_hole_diameters_mm):
        if not available:
            targets.append(DimensionTarget(label=f"hole_{idx}_d_{exp_d:.2f}mm", expected_mm=float(exp_d), measured_mm=0.0, tolerance_mm=tolerance_mm))
            continue
        best_i = min(range(len(available)), key=lambda i: abs(available[i].diameter_mm - exp_d))
        matched = available.pop(best_i)
        targets.append(
            DimensionTarget(
                label=f"hole_{idx}_d_{exp_d:.2f}mm",
                expected_mm=float(exp_d),
                measured_mm=matched.diameter_mm,
                tolerance_mm=tolerance_mm,
            )
        )

    return _enrich_dimension_check(audit_part_dimensions(targets))


def _as_seg_tuple(seg: VectorSegment2D | tuple[float, float, float, float]) -> tuple[float, float, float, float]:
    if isinstance(seg, VectorSegment2D):
        return (seg.x0, seg.y0, seg.x1, seg.y1)
    return (float(seg[0]), float(seg[1]), float(seg[2]), float(seg[3]))


def _attr_float(elem: ET.Element, key: str) -> float | None:
    raw = elem.attrib.get(key)
    if raw is None:
        return None
    m = _NUM_RE.search(raw)
    return float(m.group(0)) if m else None


def _svg_viewbox_size(root: ET.Element) -> tuple[float, float]:
    vb = root.attrib.get("viewBox") or ""
    nums = [float(m.group(0)) for m in _NUM_RE.finditer(vb)]
    if len(nums) == 4:
        return nums[2], nums[3]
    w = _attr_float(root, "width") or 0.0
    h = _attr_float(root, "height") or 0.0
    return w, h


def _find_element_by_id(root: ET.Element, elem_id: str) -> ET.Element | None:
    for el in root.iter():
        if el.attrib.get("id") == elem_id:
            return el
    return None


def _parse_svg_path_d(d_str: str) -> list[tuple[float, float, float, float]]:
    tokens = [m.group(1) or m.group(2) for m in _PATH_CMD_RE.finditer(d_str)]
    segs: list[tuple[float, float, float, float]] = []
    idx = 0
    cmd = ""
    cx, cy = 0.0, 0.0
    sx, sy = 0.0, 0.0

    def next_f() -> float:
        nonlocal idx
        val = float(tokens[idx])
        idx += 1
        return val

    while idx < len(tokens):
        tok = tokens[idx]
        if tok.isalpha():
            cmd = tok
            idx += 1
            if cmd in ("Z", "z"):
                if math.hypot(sx - cx, sy - cy) > 1e-6:
                    segs.append((cx, cy, sx, sy))
                cx, cy = sx, sy
            continue
        if cmd in ("M", "m"):
            x = next_f()
            y = next_f()
            if cmd == "m":
                x += cx
                y += cy
            cx, cy = x, y
            sx, sy = x, y
            cmd = "L" if cmd == "M" else "l"
        elif cmd in ("L", "l"):
            x = next_f()
            y = next_f()
            if cmd == "l":
                x += cx
                y += cy
            if math.hypot(x - cx, y - cy) > 1e-6:
                segs.append((cx, cy, x, y))
            cx, cy = x, y
        elif cmd in ("H", "h"):
            x = next_f()
            if cmd == "h":
                x += cx
            if abs(x - cx) > 1e-6:
                segs.append((cx, cy, x, cy))
            cx = x
        elif cmd in ("V", "v"):
            y = next_f()
            if cmd == "v":
                y += cy
            if abs(y - cy) > 1e-6:
                segs.append((cx, cy, cx, y))
            cy = y
        else:
            idx += 1
    return segs


def _segments_bbox(segs: Sequence[tuple[float, float, float, float]]) -> tuple[float, float, float, float]:
    xs = [s[0] for s in segs] + [s[2] for s in segs]
    ys = [s[1] for s in segs] + [s[3] for s in segs]
    return (min(xs), min(ys), max(xs), max(ys))


def _sample_segments(segs: Sequence[tuple[float, float, float, float]], *, target_count: int) -> list[tuple[float, float]]:
    if not segs or target_count <= 0:
        return []
    lengths = [math.hypot(s[2] - s[0], s[3] - s[1]) for s in segs]
    total = sum(lengths)
    if total <= 1e-9:
        stride = max(1, len(segs) // target_count)
        return [(s[0], s[1]) for s in segs[::stride][:target_count]]
    if len(segs) * 2 <= target_count:
        pts: list[tuple[float, float]] = []
        for s, seg_len in zip(segs, lengths):
            n_pts = max(2, int(round(target_count * (seg_len / total))))
            for k in range(n_pts):
                t = k / float(max(1, n_pts - 1))
                pts.append((s[0] + t * (s[2] - s[0]), s[1] + t * (s[3] - s[1])))
        return pts

    step = total / float(target_count)
    pts = []
    seg_idx = 0
    cum_start = 0.0
    n_segs = len(segs)
    for k in range(target_count):
        target_d = (k + 0.5) * step
        while seg_idx + 1 < n_segs and cum_start + lengths[seg_idx] < target_d:
            cum_start += lengths[seg_idx]
            seg_idx += 1
        s = segs[seg_idx]
        seg_len = lengths[seg_idx]
        t = 0.0 if seg_len <= 1e-12 else max(0.0, min(1.0, (target_d - cum_start) / seg_len))
        pts.append((s[0] + t * (s[2] - s[0]), s[1] + t * (s[3] - s[1])))
    return pts


def _min_point_dist(pt: tuple[float, float], cloud: Sequence[tuple[float, float]]) -> float:
    px, py = pt
    return min(math.hypot(px - qx, py - qy) for qx, qy in cloud)
