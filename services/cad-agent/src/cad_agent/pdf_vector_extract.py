"""Vector-first PDF CAD drawing extractor.

Separates exact 2D geometric vector paths (millimeter coordinates, stroke-weight
layers, circle/hole primitives, and spatially clustered view bounding boxes) from
raster sheet heuristics in ``drawing_pdf.py``.
"""

from __future__ import annotations

import math
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal, Protocol, Sequence

from .drawing_pdf import DrawingViewRegion

StrokeLayer = Literal["visible_outline", "thin_annotation", "border_frame"]


@dataclass(frozen=True, slots=True)
class VectorSegment2D:
    """Single 2D straight segment in sheet millimeters."""

    x0: float
    y0: float
    x1: float
    y1: float
    stroke_pt: float
    layer: StrokeLayer

    @property
    def length_mm(self) -> float:
        return math.hypot(self.x1 - self.x0, self.y1 - self.y0)

    def bbox(self) -> tuple[float, float, float, float]:
        return (
            min(self.x0, self.x1),
            min(self.y0, self.y1),
            max(self.x0, self.x1),
            max(self.y0, self.y1),
        )


@dataclass(frozen=True, slots=True)
class VectorCircle2D:
    """Detected circular loop (drilled hole, boss, or pitch circle) in sheet millimeters."""

    center_x_mm: float
    center_y_mm: float
    diameter_mm: float
    stroke_pt: float
    layer: StrokeLayer
    source_kind: Literal["bezier_circle", "polygon_circle"]

    def to_dict(self) -> dict[str, Any]:
        return {
            "center_mm": [round(self.center_x_mm, 3), round(self.center_y_mm, 3)],
            "diameter_mm": round(self.diameter_mm, 3),
            "stroke_pt": round(self.stroke_pt, 3),
            "layer": self.layer,
            "source_kind": self.source_kind,
        }


@dataclass(frozen=True, slots=True)
class PdfViewVectorCluster:
    """Clustered vector primitives belonging to a single orthographic/isometric drawing view."""

    view_id: str
    label: str
    bbox_mm: tuple[float, float, float, float]
    width_mm: float
    height_mm: float
    visible_segments: tuple[VectorSegment2D, ...]
    circles: tuple[VectorCircle2D, ...]

    def to_digest_dict(self, *, max_circles: int = 24) -> dict[str, Any]:
        return {
            "view_id": self.view_id,
            "label": self.label,
            "bbox_mm": [round(v, 3) for v in self.bbox_mm],
            "width_mm": round(self.width_mm, 3),
            "height_mm": round(self.height_mm, 3),
            "visible_segment_count": len(self.visible_segments),
            "circles": [c.to_dict() for c in self.circles[:max_circles]],
        }


@dataclass(frozen=True, slots=True)
class PdfVectorDocument:
    """Full structured vector geometry extracted from one PDF sheet page."""

    page_index: int
    page_width_mm: float
    page_height_mm: float
    drawing_scale: float
    stroke_widths_pt: tuple[float, ...]
    outline_stroke_threshold_pt: float
    visible_segments: tuple[VectorSegment2D, ...]
    thin_segments: tuple[VectorSegment2D, ...]
    border_segments: tuple[VectorSegment2D, ...]
    circles: tuple[VectorCircle2D, ...]
    view_clusters: tuple[PdfViewVectorCluster, ...]
    overall_bbox_mm: tuple[float, float, float, float] | None
    curve_count: int = 0

    def to_digest_dict(
        self,
        *,
        max_views: int = 6,
        max_circles_per_view: int = 24,
    ) -> dict[str, Any]:
        return {
            "page_index": self.page_index,
            "page_width_mm": round(self.page_width_mm, 3),
            "page_height_mm": round(self.page_height_mm, 3),
            "drawing_scale": self.drawing_scale,
            "stroke_widths_pt": [round(w, 3) for w in self.stroke_widths_pt],
            "outline_stroke_threshold_pt": round(self.outline_stroke_threshold_pt, 3),
            "visible_segment_count": len(self.visible_segments),
            "thin_segment_count": len(self.thin_segments),
            "border_segment_count": len(self.border_segments),
            "circle_count": len(self.circles),
            "overall_bbox_mm": [round(v, 3) for v in self.overall_bbox_mm]
            if self.overall_bbox_mm is not None
            else None,
            "views": [
                vc.to_digest_dict(max_circles=max_circles_per_view)
                for vc in self.view_clusters[:max_views]
            ],
        }


@dataclass(frozen=True, slots=True)
class PdfVectorSummaryCompat:
    """Compatibility summary payload mapped onto ``drawing_pdf.PdfVectorSummary``."""

    page_width_mm: float
    page_height_mm: float
    stroke_widths_pt: tuple[float, ...]
    line_count: int
    curve_count: int
    overall_bbox_mm: tuple[float, float, float, float] | None


class PdfVectorExtractor(Protocol):
    """Swappable backend protocol for exact 2D PDF vector extraction."""

    def extract(
        self,
        pdf_source: Path | bytes,
        *,
        page_index: int = 0,
        drawing_scale: float = 1.0,
        view_regions: Sequence[DrawingViewRegion] | None = None,
    ) -> PdfVectorDocument | None:
        """Extract structured vector geometry from one PDF page."""


class PyMuPdfVectorExtractor:
    """PyMuPDF (``fitz``) vector extractor for stroked/Bezier CAD PDF sheets."""

    def extract(
        self,
        pdf_source: Path | bytes,
        *,
        page_index: int = 0,
        drawing_scale: float = 1.0,
        view_regions: Sequence[DrawingViewRegion] | None = None,
    ) -> PdfVectorDocument | None:
        if drawing_scale <= 0.0:
            raise ValueError("drawing_scale must be > 0")
        if isinstance(pdf_source, Path) and not pdf_source.is_file():
            return None
        try:
            import fitz  # type: ignore[import-not-found]
        except ImportError:
            return None

        tools = getattr(fitz, "TOOLS", None)
        if tools is not None:
            for setter_name in ("mupdf_display_errors", "mupdf_display_warnings"):
                setter = getattr(tools, setter_name, None)
                if callable(setter):
                    try:
                        setter(False)
                    except Exception:
                        pass

        doc = (
            fitz.open(stream=pdf_source, filetype="pdf")
            if isinstance(pdf_source, (bytes, bytearray))
            else fitz.open(str(pdf_source))
        )
        try:
            if page_index < 0 or page_index >= len(doc):
                return None
            page = doc[page_index]
            rect = page.rect
            pt_to_sheet_mm = 25.4 / 72.0
            pt_to_mm = pt_to_sheet_mm * float(drawing_scale)
            page_width_mm = round(float(rect.width) * pt_to_sheet_mm, 3)
            page_height_mm = round(float(rect.height) * pt_to_sheet_mm, 3)

            drawings = page.get_drawings() or ()
            if not drawings:
                return None

            raw_paths, stroke_widths, raw_line_count, raw_curve_count, overall_bbox = _collect_raw_paths(
                drawings,
                pt_to_mm=pt_to_mm,
            )
            if raw_line_count == 0 and raw_curve_count == 0:
                return None

            interior_width_counts: dict[float, int] = {}
            for w, segs, _c in raw_paths:
                if w > 0.0 and segs and not _is_sheet_frame_path(segs, page_width_mm * drawing_scale, page_height_mm * drawing_scale):
                    interior_width_counts[w] = interior_width_counts.get(w, 0) + len(segs)
            max_interior_w = max(interior_width_counts) if interior_width_counts else (max(stroke_widths) if stroke_widths else 0.5)
            outline_thresh = _select_outline_stroke_threshold(
                sorted(stroke_widths),
                max_interior_w,
                interior_width_counts=interior_width_counts,
            )

            visible_segments: list[VectorSegment2D] = []
            thin_segments: list[VectorSegment2D] = []
            border_segments: list[VectorSegment2D] = []
            circles: list[VectorCircle2D] = []

            scaled_page_w = page_width_mm * float(drawing_scale)
            scaled_page_h = page_height_mm * float(drawing_scale)

            for width_pt, segs, bezier_loops in raw_paths:
                is_border = _is_sheet_frame_path(segs, scaled_page_w, scaled_page_h)
                if is_border:
                    layer: StrokeLayer = "border_frame"
                elif width_pt >= outline_thresh or (len(stroke_widths) <= 1 and len(segs) > 0):
                    layer = "visible_outline"
                else:
                    layer = "thin_annotation"

                for x0, y0, x1, y1 in segs:
                    seg = VectorSegment2D(x0=x0, y0=y0, x1=x1, y1=y1, stroke_pt=width_pt, layer=layer)
                    if layer == "border_frame":
                        border_segments.append(seg)
                    elif layer == "visible_outline":
                        visible_segments.append(seg)
                    else:
                        thin_segments.append(seg)

                if layer != "border_frame":
                    circles.extend(_fit_polygonal_circles(segs, stroke_pt=width_pt, layer=layer))
                    for b_pts in bezier_loops:
                        b_circle = _fit_circle_points(b_pts, stroke_pt=width_pt, layer=layer, source_kind="bezier_circle")
                        if b_circle is not None:
                            circles.append(b_circle)

            dedup_circles = _deduplicate_circles(circles)
            view_clusters = _cluster_views(
                visible_segments,
                dedup_circles,
                page_width_mm=page_width_mm,
                page_height_mm=page_height_mm,
                drawing_scale=drawing_scale,
                view_regions=view_regions,
            )

            vec_doc = PdfVectorDocument(
                page_index=page_index,
                page_width_mm=page_width_mm,
                page_height_mm=page_height_mm,
                drawing_scale=drawing_scale,
                stroke_widths_pt=tuple(sorted(stroke_widths)),
                outline_stroke_threshold_pt=outline_thresh,
                visible_segments=tuple(visible_segments),
                thin_segments=tuple(thin_segments),
                border_segments=tuple(border_segments),
                circles=tuple(dedup_circles),
                view_clusters=tuple(view_clusters),
                overall_bbox_mm=overall_bbox,
                curve_count=raw_curve_count,
            )
            return vec_doc
        finally:
            doc.close()


def extract_pdf_vector_document(
    pdf_source: Path | bytes,
    *,
    page_index: int = 0,
    drawing_scale: float = 1.0,
    view_regions: Sequence[DrawingViewRegion] | None = None,
    extractor: PdfVectorExtractor | None = None,
) -> PdfVectorDocument | None:
    """Extract layered vector geometry, detected circles, and view clusters from a CAD PDF."""
    active = extractor or PyMuPdfVectorExtractor()
    return active.extract(
        pdf_source,
        page_index=page_index,
        drawing_scale=drawing_scale,
        view_regions=view_regions,
    )


def extract_raw_pdf_vector_summary(
    pdf_path: Path,
    *,
    page_index: int = 0,
    drawing_scale: float = 1.0,
) -> PdfVectorSummaryCompat | None:
    """Extract raw stroke/line/curve summary for compatibility with ``drawing_pdf``."""
    if not pdf_path.is_file():
        return None
    if drawing_scale <= 0.0:
        raise ValueError("drawing_scale must be > 0")
    try:
        import fitz  # type: ignore[import-not-found]
    except ImportError:
        return None

    pt_to_mm = (25.4 / 72.0) * float(drawing_scale)
    doc = fitz.open(pdf_path)
    try:
        if page_index < 0 or page_index >= len(doc):
            return None
        page = doc[page_index]
        page_rect = page.rect
        page_width_mm = round(float(page_rect.width) * (25.4 / 72.0), 3)
        page_height_mm = round(float(page_rect.height) * (25.4 / 72.0), 3)
        drawings = page.get_drawings() or ()
        if not drawings:
            return None
        _paths, stroke_widths, line_count, curve_count, overall_bbox = _collect_raw_paths(
            drawings,
            pt_to_mm=pt_to_mm,
        )
        if line_count == 0 and curve_count == 0:
            return None
        return PdfVectorSummaryCompat(
            page_width_mm=page_width_mm,
            page_height_mm=page_height_mm,
            stroke_widths_pt=tuple(sorted(stroke_widths)),
            line_count=line_count,
            curve_count=curve_count,
            overall_bbox_mm=overall_bbox,
        )
    finally:
        doc.close()


def _collect_raw_paths(
    drawings: Sequence[Any],
    *,
    pt_to_mm: float,
) -> tuple[
    list[tuple[float, list[tuple[float, float, float, float]], list[list[tuple[float, float]]]]],
    set[float],
    int,
    int,
    tuple[float, float, float, float] | None,
]:
    raw_paths: list[
        tuple[float, list[tuple[float, float, float, float]], list[list[tuple[float, float]]]]
    ] = []
    stroke_widths: set[float] = set()
    line_count = 0
    curve_count = 0
    min_x = float("inf")
    min_y = float("inf")
    max_x = float("-inf")
    max_y = float("-inf")
    found_geom = False

    for d in drawings:
        raw_w = d.get("width")
        width_pt = round(float(raw_w), 3) if isinstance(raw_w, (int, float)) and raw_w > 0 else 0.0
        if width_pt > 0.0:
            stroke_widths.add(width_pt)
        items = d.get("items") or ()
        if not items:
            continue

        segs: list[tuple[float, float, float, float]] = []
        bezier_loops: list[list[tuple[float, float]]] = []
        current_bezier_pts: list[tuple[float, float]] = []

        for item in items:
            op = item[0] if item else ""
            if op == "l" and len(item) >= 3:
                line_count += 1
                p0 = (float(item[1].x) * pt_to_mm, float(item[1].y) * pt_to_mm)
                p1 = (float(item[2].x) * pt_to_mm, float(item[2].y) * pt_to_mm)
                segs.append((p0[0], p0[1], p1[0], p1[1]))
            elif op == "re" and len(item) >= 2:
                line_count += 4
                r = item[1]
                rx0, ry0 = float(r.x0) * pt_to_mm, float(r.y0) * pt_to_mm
                rx1, ry1 = float(r.x1) * pt_to_mm, float(r.y1) * pt_to_mm
                segs.extend(
                    [
                        (rx0, ry0, rx1, ry0),
                        (rx1, ry0, rx1, ry1),
                        (rx1, ry1, rx0, ry1),
                        (rx0, ry1, rx0, ry0),
                    ]
                )
            elif op == "c" and len(item) >= 5:
                curve_count += 1
                p0 = (float(item[1].x) * pt_to_mm, float(item[1].y) * pt_to_mm)
                p3 = (float(item[4].x) * pt_to_mm, float(item[4].y) * pt_to_mm)
                current_bezier_pts.append(p0)
                current_bezier_pts.append(p3)
                # Also emit chord segment so HLR/bbox metrics include curved arcs smoothly.
                p1 = (float(item[2].x) * pt_to_mm, float(item[2].y) * pt_to_mm)
                p2 = (float(item[3].x) * pt_to_mm, float(item[3].y) * pt_to_mm)
                mid = (
                    0.125 * (p0[0] + 3 * p1[0] + 3 * p2[0] + p3[0]),
                    0.125 * (p0[1] + 3 * p1[1] + 3 * p2[1] + p3[1]),
                )
                segs.append((p0[0], p0[1], mid[0], mid[1]))
                segs.append((mid[0], mid[1], p3[0], p3[1]))

        if current_bezier_pts:
            bezier_loops.append(current_bezier_pts)

        rect = d.get("rect")
        if rect is not None:
            min_x = min(min_x, float(rect.x0) * pt_to_mm)
            min_y = min(min_y, float(rect.y0) * pt_to_mm)
            max_x = max(max_x, float(rect.x1) * pt_to_mm)
            max_y = max(max_y, float(rect.y1) * pt_to_mm)
            found_geom = True
        for x0, y0, x1, y1 in segs:
            min_x = min(min_x, x0, x1)
            min_y = min(min_y, y0, y1)
            max_x = max(max_x, x0, x1)
            max_y = max(max_y, y0, y1)
            found_geom = True

        raw_paths.append((width_pt, segs, bezier_loops))

    overall_bbox = (
        (round(min_x, 3), round(min_y, 3), round(max_x, 3), round(max_y, 3))
        if found_geom
        else None
    )
    return raw_paths, stroke_widths, line_count, curve_count, overall_bbox


def _select_outline_stroke_threshold(
    widths: Sequence[float],
    max_interior_w: float,
    interior_width_counts: dict[float, int] | None = None,
) -> float:
    positive = [w for w in widths if w > 0.0]
    if len(positive) <= 1:
        return positive[0] if positive else 0.0

    eff_max_w = max_interior_w
    if interior_width_counts:
        total_interior = sum(cnt for w, cnt in interior_width_counts.items() if w > 0.0)
        min_bulk = max(4, int(0.03 * total_interior))
        bulk_widths = [w for w, cnt in interior_width_counts.items() if w > 0.0 and cnt >= min_bulk]
        if bulk_widths:
            eff_max_w = max(bulk_widths)

    # CAD exporters normally separate thin annotation (~0.18-0.25 pt) from object outline (>=0.35 pt).
    if eff_max_w >= 0.45:
        return max(0.38, eff_max_w * 0.65)
    return eff_max_w * 0.82


def _is_sheet_frame_path(
    segs: Sequence[tuple[float, float, float, float]],
    page_w_mm: float,
    page_h_mm: float,
) -> bool:
    if not segs or page_w_mm <= 0.0 or page_h_mm <= 0.0:
        return False
    edge_margin_x = max(8.0, page_w_mm * 0.05)
    edge_margin_y = max(8.0, page_h_mm * 0.05)
    long_span_x = page_w_mm * 0.55
    long_span_y = page_h_mm * 0.55
    for x0, y0, x1, y1 in segs:
        dx = abs(x1 - x0)
        dy = abs(y1 - y0)
        if dx >= long_span_x and dy <= 0.5 and (
            min(y0, y1) <= edge_margin_y or max(y0, y1) >= page_h_mm - edge_margin_y
        ):
            return True
        if dy >= long_span_y and dx <= 0.5 and (
            min(x0, x1) <= edge_margin_x or max(x0, x1) >= page_w_mm - edge_margin_x
        ):
            return True
    return False


def _fit_polygonal_circles(
    segs: Sequence[tuple[float, float, float, float]],
    *,
    stroke_pt: float,
    layer: StrokeLayer,
) -> list[VectorCircle2D]:
    """Split contiguous subpaths inside a PDF drawing and fit closed polygonal circles."""
    if not segs:
        return []
    subpaths: list[list[tuple[float, float, float, float]]] = [[segs[0]]]
    for s in segs[1:]:
        prev = subpaths[-1][-1]
        if math.hypot(s[0] - prev[2], s[1] - prev[3]) <= 0.15:
            subpaths[-1].append(s)
        else:
            subpaths.append([s])

    found: list[VectorCircle2D] = []
    for sub in subpaths:
        if len(sub) < 12:
            continue
        start = (sub[0][0], sub[0][1])
        end = (sub[-1][2], sub[-1][3])
        if math.hypot(end[0] - start[0], end[1] - start[1]) > 0.25:
            continue
        pts = [(s[0], s[1]) for s in sub]
        circle = _fit_circle_points(pts, stroke_pt=stroke_pt, layer=layer, source_kind="polygon_circle")
        if circle is not None:
            found.append(circle)
    return found


def _fit_circle_points(
    pts: Sequence[tuple[float, float]],
    *,
    stroke_pt: float,
    layer: StrokeLayer,
    source_kind: Literal["bezier_circle", "polygon_circle"],
) -> VectorCircle2D | None:
    if len(pts) < 6:
        return None
    xs = [p[0] for p in pts]
    ys = [p[1] for p in pts]
    min_x, max_x = min(xs), max(xs)
    min_y, max_y = min(ys), max(ys)
    w = max_x - min_x
    h = max_y - min_y
    if w <= 0.4 or h <= 0.4 or max(w, h) / min(w, h) > 1.12:
        return None
    cx = 0.5 * (min_x + max_x)
    cy = 0.5 * (min_y + max_y)
    radii = [math.hypot(px - cx, py - cy) for px, py in pts]
    mean_r = sum(radii) / len(radii)
    if mean_r <= 0.2:
        return None
    max_rel_err = max(abs(r - mean_r) / mean_r for r in radii)
    if max_rel_err > 0.06:
        return None
    return VectorCircle2D(
        center_x_mm=cx,
        center_y_mm=cy,
        diameter_mm=2.0 * mean_r,
        stroke_pt=stroke_pt,
        layer=layer,
        source_kind=source_kind,
    )


def _deduplicate_circles(circles: Sequence[VectorCircle2D]) -> list[VectorCircle2D]:
    unique: list[VectorCircle2D] = []
    for c in circles:
        duplicate = False
        for existing in unique:
            if (
                math.hypot(c.center_x_mm - existing.center_x_mm, c.center_y_mm - existing.center_y_mm) <= 0.35
                and abs(c.diameter_mm - existing.diameter_mm) <= 0.35
            ):
                duplicate = True
                break
        if not duplicate:
            unique.append(c)
    return unique


def _cluster_views(
    visible_segments: Sequence[VectorSegment2D],
    circles: Sequence[VectorCircle2D],
    *,
    page_width_mm: float,
    page_height_mm: float,
    drawing_scale: float,
    view_regions: Sequence[DrawingViewRegion] | None,
) -> list[PdfViewVectorCluster]:
    if not visible_segments:
        return []

    if view_regions:
        clusters: list[PdfViewVectorCluster] = []
        scaled_w = page_width_mm * drawing_scale
        scaled_h = page_height_mm * drawing_scale
        for region in view_regions:
            nx0, ny0, nx1, ny1 = region.bbox_norm
            rx0 = nx0 * scaled_w - 2.0
            ry0 = ny0 * scaled_h - 2.0
            rx1 = nx1 * scaled_w + 2.0
            ry1 = ny1 * scaled_h + 2.0
            segs = [
                s
                for s in visible_segments
                if (rx0 <= 0.5 * (s.x0 + s.x1) <= rx1) and (ry0 <= 0.5 * (s.y0 + s.y1) <= ry1)
            ]
            if not segs:
                continue
            bx0 = min(min(s.x0, s.x1) for s in segs)
            by0 = min(min(s.y0, s.y1) for s in segs)
            bx1 = max(max(s.x0, s.x1) for s in segs)
            by1 = max(max(s.y0, s.y1) for s in segs)
            view_circles = [
                c
                for c in circles
                if bx0 - 1.0 <= c.center_x_mm <= bx1 + 1.0 and by0 - 1.0 <= c.center_y_mm <= by1 + 1.0
            ]
            clusters.append(
                PdfViewVectorCluster(
                    view_id=region.view_id,
                    label=region.label,
                    bbox_mm=(bx0, by0, bx1, by1),
                    width_mm=bx1 - bx0,
                    height_mm=by1 - by0,
                    visible_segments=tuple(segs),
                    circles=tuple(view_circles),
                )
            )
        if clusters:
            return clusters

    # Fallback: merge nearby segment bounding boxes spatially into distinct view islands.
    margin_mm = 6.0 * drawing_scale
    boxes: list[tuple[float, float, float, float, list[VectorSegment2D]]] = []
    for seg in visible_segments:
        sx0, sy0, sx1, sy1 = seg.bbox()
        merged_idx: int | None = None
        for idx, (bx0, by0, bx1, by1, _segs) in enumerate(boxes):
            if not (sx1 + margin_mm < bx0 or sx0 - margin_mm > bx1 or sy1 + margin_mm < by0 or sy0 - margin_mm > by1):
                merged_idx = idx
                break
        if merged_idx is None:
            boxes.append((sx0, sy0, sx1, sy1, [seg]))
        else:
            bx0, by0, bx1, by1, bsegs = boxes[merged_idx]
            bsegs.append(seg)
            boxes[merged_idx] = (min(bx0, sx0), min(by0, sy0), max(bx1, sx1), max(by1, sy1), bsegs)

    # Iteratively merge overlapping island boxes.
    changed = True
    while changed and len(boxes) > 1:
        changed = False
        new_boxes: list[tuple[float, float, float, float, list[VectorSegment2D]]] = []
        while boxes:
            bx0, by0, bx1, by1, bsegs = boxes.pop(0)
            i = 0
            while i < len(boxes):
                ox0, oy0, ox1, oy1, osegs = boxes[i]
                if not (ox1 + margin_mm < bx0 or ox0 - margin_mm > bx1 or oy1 + margin_mm < by0 or oy0 - margin_mm > by1):
                    bx0 = min(bx0, ox0)
                    by0 = min(by0, oy0)
                    bx1 = max(bx1, ox1)
                    by1 = max(by1, oy1)
                    bsegs.extend(osegs)
                    boxes.pop(i)
                    changed = True
                else:
                    i += 1
            new_boxes.append((bx0, by0, bx1, by1, bsegs))
        boxes = new_boxes

    significant = [b for b in boxes if len(b[4]) >= 3 and (b[2] - b[0]) > 2.0 and (b[3] - b[1]) > 2.0]
    significant.sort(key=lambda b: (b[2] - b[0]) * (b[3] - b[1]), reverse=True)
    out: list[PdfViewVectorCluster] = []
    for idx, (bx0, by0, bx1, by1, bsegs) in enumerate(significant[:6], start=1):
        view_circles = [
            c
            for c in circles
            if bx0 - 1.0 <= c.center_x_mm <= bx1 + 1.0 and by0 - 1.0 <= c.center_y_mm <= by1 + 1.0
        ]
        out.append(
            PdfViewVectorCluster(
                view_id=f"view_{idx}",
                label=f"View Region {idx}",
                bbox_mm=(bx0, by0, bx1, by1),
                width_mm=bx1 - bx0,
                height_mm=by1 - by0,
                visible_segments=tuple(bsegs),
                circles=tuple(view_circles),
            )
        )
    return out
