"""Multi-view CAD PDF layout classifier and annotation crop generator.

Splits closely packed vector clusters (e.g., side view + isometric view),
separates isometric projections from orthographic views, assigns deterministic
orthographic roles (``front``, ``top``, ``right``, ``left``) under both ISO
first-angle and ASME third-angle projection, and emits normalized crop regions
for title blocks, BOM tables, technical notes, and per-view dimension halos.
"""

from __future__ import annotations

import math
import re
import unicodedata
from dataclasses import dataclass
from typing import Any, Literal, Sequence

from .pdf_vector_extract import PdfVectorDocument, PdfViewVectorCluster, VectorCircle2D, VectorSegment2D

ViewRole = Literal["front", "top", "right", "left", "section", "detail", "iso", "unknown"]
AnnotationCropKind = Literal["title_block", "bom_table", "notes_block", "view_dimensions"]
ProjectionSystem = Literal["first_angle", "third_angle", "unknown"]

_DIAG_RATIO_THRESHOLD = 0.18
_MIN_CLUSTER_SEGS = 3
_VIEW_LABELS: dict[ViewRole, str] = {
    "front": r"front(?: view)?|主视图|正视图|正面図|Vorderansicht",
    "top": r"top(?: view)?|俯视图|顶视图|平面図|上面図|Draufsicht",
    "right": r"right(?:[- ]side)?(?: view)?|右视图|右侧视图|右側面図|rechte\s+Seitenansicht|Seitenansicht\s+von\s+rechts|Ansicht\s+von\s+rechts",
    "left": r"left(?:[- ]side)?(?: view)?|左视图|左侧视图|左側面図|linke\s+Seitenansicht|Seitenansicht\s+von\s+links|Ansicht\s+von\s+links",
    "iso": r"iso(?:metric)?(?: view)?|等轴测图|轴测图|等角図|等角投影図|アイソメ図|Isometrie|isometrische Ansicht",
    "section": r"section(?: view)?|剖视图|剖面图|断面図|Schnitt(?:ansicht)?",
    "detail": r"detail(?: view)?|详图|局部放大图|詳細図|Detailansicht|Einzelheit",
}
_CALLOUT_TAG = r"[A-Z](?:[-–][A-Z])?"
_SCALE_TAG = r"(?:\(\s*(?:(?:Scale|Maßstab|尺度|比例)\s*[:：]?\s*)?\d+\s*:\s*\d+\s*\)|(?:M\s*)?\d+\s*:\s*\d+)"
_VIEW_LABEL_PATTERNS = {
    role: re.compile(
        rf"(?:{_CALLOUT_TAG}\s*[:：]?\s*)?(?:{labels})"
        rf"(?:\s*[:：]?\s*{_CALLOUT_TAG})?"
        rf"(?:\s*{_SCALE_TAG})?",
        re.IGNORECASE,
    )
    for role, labels in _VIEW_LABELS.items()
}


def _role_from_label(label: str) -> ViewRole | None:
    normalized = " ".join(unicodedata.normalize("NFKC", label).split())
    return next((role for role, pattern in _VIEW_LABEL_PATTERNS.items() if pattern.fullmatch(normalized)), None)


@dataclass(frozen=True, slots=True)
class ClassifiedPdfView:
    """Single classified drawing view extracted from a PDF vector sheet."""

    view_id: str
    role: ViewRole
    bbox_mm: tuple[float, float, float, float]
    width_mm: float
    height_mm: float
    visible_segments: tuple[VectorSegment2D, ...]
    circles: tuple[VectorCircle2D, ...]
    alignment_score: float
    crop_box_norm: tuple[float, float, float, float]

    def to_digest_dict(self, *, max_circles: int = 24) -> dict[str, Any]:
        return {
            "view_id": self.view_id,
            "role": self.role,
            "bbox_mm": [round(v, 3) for v in self.bbox_mm],
            "width_mm": round(self.width_mm, 3),
            "height_mm": round(self.height_mm, 3),
            "visible_segment_count": len(self.visible_segments),
            "circles": [c.to_dict() for c in self.circles[:max_circles]],
            "alignment_score": round(self.alignment_score, 4),
            "crop_box_norm": [round(v, 4) for v in self.crop_box_norm],
        }


@dataclass(frozen=True, slots=True)
class AnnotationCropRegion:
    """Normalized and millimeter crop region for downstream SHX/VLM text reading."""

    region_id: str
    kind: AnnotationCropKind
    bbox_norm: tuple[float, float, float, float]
    bbox_mm: tuple[float, float, float, float]
    label: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "region_id": self.region_id,
            "kind": self.kind,
            "bbox_norm": [round(v, 4) for v in self.bbox_norm],
            "bbox_mm": [round(v, 3) for v in self.bbox_mm],
            "label": self.label,
        }


@dataclass(frozen=True, slots=True)
class ClassifiedSheetLayout:
    """Complete multi-view classification and annotation crop plan for one PDF sheet."""

    page_width_mm: float
    page_height_mm: float
    drawing_scale: float
    projection_system: ProjectionSystem
    views: tuple[ClassifiedPdfView, ...]
    annotation_regions: tuple[AnnotationCropRegion, ...]

    def to_digest_dict(self) -> dict[str, Any]:
        return {
            "page_width_mm": round(self.page_width_mm, 3),
            "page_height_mm": round(self.page_height_mm, 3),
            "drawing_scale": self.drawing_scale,
            "projection_system": self.projection_system,
            "views": [v.to_digest_dict() for v in self.views],
            "annotation_regions": [r.to_dict() for r in self.annotation_regions],
        }


@dataclass(frozen=True, slots=True)
class _CandidateCluster:
    view_id: str
    bbox_mm: tuple[float, float, float, float]
    width_mm: float
    height_mm: float
    visible_segments: tuple[VectorSegment2D, ...]
    circles: tuple[VectorCircle2D, ...]
    is_iso: bool
    diag_score: float


def classify_pdf_views(vec_doc: PdfVectorDocument) -> ClassifiedSheetLayout:
    """Split, separate, and classify multi-view clusters and annotation crop regions."""
    scale = max(1e-6, float(vec_doc.drawing_scale))
    scaled_w = max(1e-6, float(vec_doc.page_width_mm) * scale)
    scaled_h = max(1e-6, float(vec_doc.page_height_mm) * scale)
    min_gutter_mm = 6.0 * scale

    raw_clusters = list(vec_doc.view_clusters)
    split_clusters: list[PdfViewVectorCluster] = []
    for cluster in raw_clusters:
        split_clusters.extend(
            _split_cluster_recursive(
                cluster,
                all_circles=vec_doc.circles,
                min_gutter_mm=min_gutter_mm,
            )
        )

    candidates: list[_CandidateCluster] = []
    label_roles: dict[int, ViewRole] = {}
    used_ids: set[str] = set()
    for idx, cl in enumerate(split_clusters, start=1):
        vid = cl.view_id
        if vid in used_ids:
            vid = f"{cl.view_id}_{idx}"
        used_ids.add(vid)
        is_iso, diag_score = _classify_isometric(cl.visible_segments, cl.circles, cl.width_mm, cl.height_mm)
        label_role = _role_from_label(cl.label)
        if label_role is not None:
            label_roles[len(candidates)] = label_role
            is_iso = label_role == "iso"
        candidates.append(
            _CandidateCluster(
                view_id=vid,
                bbox_mm=cl.bbox_mm,
                width_mm=cl.width_mm,
                height_mm=cl.height_mm,
                visible_segments=cl.visible_segments,
                circles=cl.circles,
                is_iso=is_iso,
                diag_score=diag_score,
            )
        )

    iso_indices = {i for i, c in enumerate(candidates) if c.is_iso}
    ortho_indices = [
        i for i in range(len(candidates)) if i not in iso_indices and label_roles.get(i) not in {"section", "detail"}
    ]
    roles, alignment_scores, projection_system = _assign_orthographic_roles(candidates, ortho_indices)
    # Keep inferred roles where the title does not identify another view in that role.
    labeled_axes = {label_roles[i] for i in ortho_indices if i in label_roles}
    roles = {i: role for i, role in roles.items() if i in label_roles or role not in labeled_axes}
    roles.update(label_roles)
    front = next((i for i in ortho_indices if roles.get(i) == "front"), None)
    top = next((i for i in ortho_indices if roles.get(i) == "top"), None)
    if front is not None and top is not None and (front in label_roles or top in label_roles):
        front_box, top_box = candidates[front].bbox_mm, candidates[top].bbox_mm
        if _overlap_ratio_1d(front_box[0], front_box[2], top_box[0], top_box[2]) >= 0.35:
            projection_system = "first_angle" if _center(top_box)[1] > _center(front_box)[1] else "third_angle"

    classified_views: list[ClassifiedPdfView] = []
    for idx, cand in enumerate(candidates):
        if idx in iso_indices:
            role: ViewRole = "iso"
            align_score = cand.diag_score
        else:
            role = roles.get(idx, "unknown")
            align_score = alignment_scores.get(idx, 0.0)
        classified_views.append(
            ClassifiedPdfView(
                view_id=cand.view_id,
                role=role,
                bbox_mm=cand.bbox_mm,
                width_mm=cand.width_mm,
                height_mm=cand.height_mm,
                visible_segments=cand.visible_segments,
                circles=cand.circles,
                alignment_score=max(0.0, min(1.0, align_score)),
                crop_box_norm=_bbox_to_norm(cand.bbox_mm, scaled_w, scaled_h),
            )
        )

    role_order = {"front": 0, "top": 1, "right": 2, "left": 3, "section": 4, "detail": 5, "iso": 6, "unknown": 7}
    classified_views.sort(key=lambda v: (role_order.get(v.role, 9), -(v.width_mm * v.height_mm), v.view_id))

    annotation_regions = _build_annotation_regions(
        vec_doc=vec_doc,
        views=classified_views,
        scaled_w=scaled_w,
        scaled_h=scaled_h,
        scale=scale,
    )

    return ClassifiedSheetLayout(
        page_width_mm=vec_doc.page_width_mm,
        page_height_mm=vec_doc.page_height_mm,
        drawing_scale=vec_doc.drawing_scale,
        projection_system=projection_system,
        views=tuple(classified_views),
        annotation_regions=tuple(annotation_regions),
    )


def _split_cluster_recursive(
    cluster: PdfViewVectorCluster,
    *,
    all_circles: Sequence[VectorCircle2D],
    min_gutter_mm: float,
    depth: int = 0,
) -> list[PdfViewVectorCluster]:
    segs = cluster.visible_segments
    if depth >= 4 or len(segs) < _MIN_CLUSTER_SEGS * 2:
        return [cluster]

    best_split = _find_best_gutter_split(segs, min_gutter_mm=min_gutter_mm)
    if best_split is None:
        return [cluster]

    left_segs, right_segs = best_split
    out: list[PdfViewVectorCluster] = []
    for part_idx, part_segs in enumerate((left_segs, right_segs), start=1):
        sub_cluster = _cluster_from_segments(
            f"{cluster.view_id}_{part_idx}",
            f"{cluster.label} [{part_idx}]" if cluster.label else "",
            part_segs,
            all_circles=all_circles,
        )
        out.extend(
            _split_cluster_recursive(
                sub_cluster,
                all_circles=all_circles,
                min_gutter_mm=min_gutter_mm,
                depth=depth + 1,
            )
        )
    return out


def _find_best_gutter_split(
    segs: Sequence[VectorSegment2D],
    *,
    min_gutter_mm: float,
) -> tuple[list[VectorSegment2D], list[VectorSegment2D]] | None:
    total_len = sum(s.length_mm for s in segs) or 1e-6
    min_edge_gap = 0.25 * min_gutter_mm
    best_candidate: tuple[int, float, float, str, list[VectorSegment2D], list[VectorSegment2D]] | None = None

    for axis in ("x", "y"):
        items: list[tuple[float, float, float, VectorSegment2D]] = []
        for s in segs:
            if axis == "x":
                lo, hi = min(s.x0, s.x1), max(s.x0, s.x1)
                mid = 0.5 * (s.x0 + s.x1)
            else:
                lo, hi = min(s.y0, s.y1), max(s.y0, s.y1)
                mid = 0.5 * (s.y0 + s.y1)
            items.append((mid, lo, hi, s))
        items.sort(key=lambda t: t[0])

        for i in range(len(items) - 1):
            m_left = items[i][0]
            m_right = items[i + 1][0]
            mid_gap = m_right - m_left
            if mid_gap < min_gutter_mm:
                continue

            left_group = items[: i + 1]
            right_group = items[i + 1 :]
            if len(left_group) < _MIN_CLUSTER_SEGS or len(right_group) < _MIN_CLUSTER_SEGS:
                continue

            max_left_edge = max(t[2] for t in left_group)
            min_right_edge = min(t[1] for t in right_group)

            candidate_splits = [0.5 * (m_left + m_right)]
            if max_left_edge <= min_right_edge:
                candidate_splits.append(0.5 * (max_left_edge + min_right_edge))
            for _mid, lo, hi, _seg in items:
                if m_left < lo - 0.05 < m_right:
                    candidate_splits.append(lo - 0.05)
                if m_left < hi + 0.05 < m_right:
                    candidate_splits.append(hi + 0.05)

            for split_val in candidate_splits:
                crossing = [t for t in items if t[1] < split_val - 0.02 and t[2] > split_val + 0.02]
                crossing_count = len(crossing)
                crossing_len = sum(t[3].length_mm for t in crossing)
                allowed_crossing = crossing_count == 0 or (
                    crossing_count <= 1
                    and len(left_group) >= 4
                    and len(right_group) >= 4
                    and (crossing_len / total_len) <= 0.03
                )
                if not allowed_crossing:
                    continue

                crossing_ids = {id(t[3]) for t in crossing}
                left_non_cross = [t for t in items if id(t[3]) not in crossing_ids and t[0] <= split_val]
                right_non_cross = [t for t in items if id(t[3]) not in crossing_ids and t[0] > split_val]
                if len(left_non_cross) < _MIN_CLUSTER_SEGS or len(right_non_cross) < _MIN_CLUSTER_SEGS:
                    continue

                edge_gap = min(t[1] for t in right_non_cross) - max(t[2] for t in left_non_cross)
                if edge_gap < min_edge_gap:
                    continue

                left_segs = [t[3] for t in items if t[0] <= split_val]
                right_segs = [t[3] for t in items if t[0] > split_val]
                if len(left_segs) < _MIN_CLUSTER_SEGS or len(right_segs) < _MIN_CLUSTER_SEGS:
                    continue
                if not (_segments_span_ok(left_segs) and _segments_span_ok(right_segs)):
                    continue
                if _shares_endpoints([t[3] for t in left_non_cross], [t[3] for t in right_non_cross]):
                    continue

                score_tuple = (-crossing_count, edge_gap + mid_gap)
                if best_candidate is None or score_tuple > (best_candidate[0], best_candidate[1]):
                    best_candidate = (-crossing_count, edge_gap + mid_gap, split_val, axis, left_segs, right_segs)

    if best_candidate is None:
        return None
    return best_candidate[4], best_candidate[5]


def _shares_endpoints(
    left_segs: Sequence[VectorSegment2D],
    right_segs: Sequence[VectorSegment2D],
    *,
    tol_mm: float = 0.25,
) -> bool:
    right_pts = [(s.x0, s.y0) for s in right_segs] + [(s.x1, s.y1) for s in right_segs]
    for s in left_segs:
        for lx, ly in ((s.x0, s.y0), (s.x1, s.y1)):
            for rx, ry in right_pts:
                if abs(lx - rx) <= tol_mm and abs(ly - ry) <= tol_mm:
                    return True
    return False


def _segments_span_ok(segs: Sequence[VectorSegment2D]) -> bool:
    xs = [s.x0 for s in segs] + [s.x1 for s in segs]
    ys = [s.y0 for s in segs] + [s.y1 for s in segs]
    return (max(xs) - min(xs)) > 2.0 and (max(ys) - min(ys)) > 2.0


def _cluster_from_segments(
    view_id: str,
    label: str,
    segs: Sequence[VectorSegment2D],
    *,
    all_circles: Sequence[VectorCircle2D],
) -> PdfViewVectorCluster:
    bx0 = min(min(s.x0, s.x1) for s in segs)
    by0 = min(min(s.y0, s.y1) for s in segs)
    bx1 = max(max(s.x0, s.x1) for s in segs)
    by1 = max(max(s.y0, s.y1) for s in segs)
    view_circles = [
        c
        for c in all_circles
        if bx0 - 1.0 <= c.center_x_mm <= bx1 + 1.0 and by0 - 1.0 <= c.center_y_mm <= by1 + 1.0
    ]
    return PdfViewVectorCluster(
        view_id=view_id,
        label=label,
        bbox_mm=(bx0, by0, bx1, by1),
        width_mm=bx1 - bx0,
        height_mm=by1 - by0,
        visible_segments=tuple(segs),
        circles=tuple(view_circles),
    )


def _segment_belongs_to_circle(seg: VectorSegment2D, circles: Sequence[VectorCircle2D]) -> bool:
    if not circles:
        return False
    mx = 0.5 * (seg.x0 + seg.x1)
    my = 0.5 * (seg.y0 + seg.y1)
    seg_len = seg.length_mm
    for c in circles:
        r = 0.5 * c.diameter_mm
        if r <= 0.1 or seg_len > 0.55 * c.diameter_mm + 0.2:
            continue
        dist = math.hypot(mx - c.center_x_mm, my - c.center_y_mm)
        if abs(dist - r) <= max(0.5, 0.2 * r):
            return True
    return False


def _classify_isometric(
    segs: Sequence[VectorSegment2D],
    circles: Sequence[VectorCircle2D],
    width_mm: float,
    height_mm: float,
) -> tuple[bool, float]:
    if not segs or width_mm <= 1e-6 or height_mm <= 1e-6:
        return False, 0.0

    aspect = max(width_mm, height_mm) / min(width_mm, height_mm)
    non_circle_segs = [s for s in segs if not _segment_belongs_to_circle(s, circles)]
    active = non_circle_segs if len(non_circle_segs) >= 3 else list(segs)

    diag_count = 0
    diag_len = 0.0
    total_len = 0.0
    for s in active:
        seg_len = s.length_mm
        if seg_len <= 1e-6:
            continue
        dx = abs(s.x1 - s.x0)
        dy = abs(s.y1 - s.y0)
        total_len += seg_len
        if min(dx, dy) / seg_len > _DIAG_RATIO_THRESHOLD:
            diag_count += 1
            diag_len += seg_len

    if total_len <= 1e-6:
        return False, 0.0

    diag_count_frac = diag_count / float(len(active))
    diag_len_ratio = diag_len / total_len
    is_iso = aspect <= 2.4 and diag_count_frac >= 0.35 and diag_len_ratio >= 0.35
    return is_iso, round(diag_len_ratio, 4)


def _overlap_ratio_1d(a0: float, a1: float, b0: float, b1: float) -> float:
    inter = max(0.0, min(a1, b1) - max(a0, b0))
    denom = max(1e-6, min(a1 - a0, b1 - b0))
    return inter / denom


def _center(bbox: tuple[float, float, float, float]) -> tuple[float, float]:
    return (0.5 * (bbox[0] + bbox[2]), 0.5 * (bbox[1] + bbox[3]))


def _single_side_role(proj_sys: ProjectionSystem, side_cx: float, front_cx: float) -> ViewRole:
    if proj_sys == "first_angle":
        return "right" if side_cx < front_cx else "left"
    return "left" if side_cx < front_cx else "right"


def _assign_orthographic_roles(
    candidates: Sequence[_CandidateCluster],
    ortho_indices: Sequence[int],
) -> tuple[dict[int, ViewRole], dict[int, float], ProjectionSystem]:
    if not ortho_indices:
        return {}, {}, "unknown"

    if len(ortho_indices) == 1:
        idx = ortho_indices[0]
        return {idx: "front"}, {idx: 1.0}, "unknown"

    if len(ortho_indices) == 2:
        i0, i1 = ortho_indices[0], ortho_indices[1]
        c0, c1 = candidates[i0], candidates[i1]
        x_ov = _overlap_ratio_1d(c0.bbox_mm[0], c0.bbox_mm[2], c1.bbox_mm[0], c1.bbox_mm[2])
        y_ov = _overlap_ratio_1d(c0.bbox_mm[1], c0.bbox_mm[3], c1.bbox_mm[1], c1.bbox_mm[3])
        cx0, cy0 = _center(c0.bbox_mm)
        cx1, cy1 = _center(c1.bbox_mm)
        a0 = c0.width_mm * c0.height_mm
        a1 = c1.width_mm * c1.height_mm

        if x_ov >= y_ov and x_ov >= 0.35:
            # Vertically stacked pair -> front + top.
            front_i, top_i = (i0, i1) if a0 >= a1 * 0.9 else (i1, i0)
            if abs(a0 - a1) / max(a0, a1, 1e-6) <= 0.15:
                front_i, top_i = (i0, i1) if cy0 <= cy1 else (i1, i0)
            cy_f = _center(candidates[front_i].bbox_mm)[1]
            cy_t = _center(candidates[top_i].bbox_mm)[1]
            proj: ProjectionSystem = "first_angle" if cy_t > cy_f else "third_angle"
            return {front_i: "front", top_i: "top"}, {front_i: x_ov, top_i: x_ov}, proj

        # Side-by-side or diagonal pair -> front + right.
        front_i, side_i = (i0, i1) if a0 >= a1 * 0.9 else (i1, i0)
        if abs(a0 - a1) / max(a0, a1, 1e-6) <= 0.15:
            front_i, side_i = (i0, i1) if cx0 <= cx1 else (i1, i0)
        score = max(y_ov, x_ov)
        return {front_i: "front", side_i: "right"}, {front_i: score, side_i: score}, "unknown"

    # 3+ orthographic views: find best (front, top, side) L-pivot triple.
    max_area = max(candidates[i].width_mm * candidates[i].height_mm for i in ortho_indices) or 1.0
    best_triple: tuple[float, int, int, int, float, float] | None = None

    for fi in ortho_indices:
        cf = candidates[fi]
        cf_cx, cf_cy = _center(cf.bbox_mm)
        area_bonus = 0.05 * ((cf.width_mm * cf.height_mm) / max_area)
        for ti in ortho_indices:
            if ti == fi:
                continue
            ct = candidates[ti]
            ct_cx, ct_cy = _center(ct.bbox_mm)
            x_ov = _overlap_ratio_1d(cf.bbox_mm[0], cf.bbox_mm[2], ct.bbox_mm[0], ct.bbox_mm[2])
            if x_ov < 0.35 or abs(ct_cy - cf_cy) <= 0.25 * min(cf.height_mm, ct.height_mm):
                continue
            for si in ortho_indices:
                if si == fi or si == ti:
                    continue
                cs = candidates[si]
                cs_cx, cs_cy = _center(cs.bbox_mm)
                y_ov = _overlap_ratio_1d(cf.bbox_mm[1], cf.bbox_mm[3], cs.bbox_mm[1], cs.bbox_mm[3])
                if y_ov < 0.35 or abs(cs_cx - cf_cx) <= 0.25 * min(cf.width_mm, cs.width_mm):
                    continue
                score = x_ov + y_ov + area_bonus
                if best_triple is None or score > best_triple[0]:
                    best_triple = (score, fi, ti, si, x_ov, y_ov)

    if best_triple is None:
        # Fallback when views are not in an L-pivot: largest -> front, next aligned/largest -> top, right.
        sorted_by_area = sorted(ortho_indices, key=lambda i: candidates[i].width_mm * candidates[i].height_mm, reverse=True)
        fi = sorted_by_area[0]
        cf = candidates[fi]
        cf_cx, cf_cy = _center(cf.bbox_mm)
        roles: dict[int, ViewRole] = {fi: "front"}
        scores: dict[int, float] = {fi: 0.5}
        rem = sorted_by_area[1:]
        top_i = max(rem, key=lambda i: _overlap_ratio_1d(cf.bbox_mm[0], cf.bbox_mm[2], candidates[i].bbox_mm[0], candidates[i].bbox_mm[2]))
        roles[top_i] = "top"
        scores[top_i] = _overlap_ratio_1d(cf.bbox_mm[0], cf.bbox_mm[2], candidates[top_i].bbox_mm[0], candidates[top_i].bbox_mm[2])
        rem2 = [i for i in rem if i != top_i]
        proj_fb: ProjectionSystem = "first_angle" if _center(candidates[top_i].bbox_mm)[1] > cf_cy else "third_angle"
        if rem2:
            side_i = max(rem2, key=lambda i: _overlap_ratio_1d(cf.bbox_mm[1], cf.bbox_mm[3], candidates[i].bbox_mm[1], candidates[i].bbox_mm[3]))
            roles[side_i] = _single_side_role(proj_fb, _center(candidates[side_i].bbox_mm)[0], cf_cx)
            scores[side_i] = _overlap_ratio_1d(cf.bbox_mm[1], cf.bbox_mm[3], candidates[side_i].bbox_mm[1], candidates[side_i].bbox_mm[3])
            for extra in rem2:
                if extra != side_i:
                    roles[extra] = "detail"
                    scores[extra] = 0.0
        return roles, scores, proj_fb

    _, fi, ti, si, best_x_ov, best_y_ov = best_triple
    cf_cx, cf_cy = _center(candidates[fi].bbox_mm)
    ct_cy = _center(candidates[ti].bbox_mm)[1]
    proj_sys: ProjectionSystem = "first_angle" if ct_cy > cf_cy else "third_angle"

    roles = {fi: "front", ti: "top"}
    scores = {fi: 0.5 * (best_x_ov + best_y_ov), ti: best_x_ov}

    # Check if there are multiple Y-aligned side views (both left and right of front).
    remaining = [i for i in ortho_indices if i not in (fi, ti)]
    y_aligned_sides = [
        i
        for i in remaining
        if _overlap_ratio_1d(
            candidates[fi].bbox_mm[1],
            candidates[fi].bbox_mm[3],
            candidates[i].bbox_mm[1],
            candidates[i].bbox_mm[3],
        )
        >= 0.35
    ]

    if len(y_aligned_sides) >= 2:
        left_sides = [i for i in y_aligned_sides if _center(candidates[i].bbox_mm)[0] < cf_cx]
        right_sides = [i for i in y_aligned_sides if _center(candidates[i].bbox_mm)[0] > cf_cx]
        if left_sides and right_sides:
            ls = max(left_sides, key=lambda i: candidates[i].width_mm * candidates[i].height_mm)
            rs = max(right_sides, key=lambda i: candidates[i].width_mm * candidates[i].height_mm)
            if proj_sys == "first_angle":
                roles[ls] = "right"
                roles[rs] = "left"
            else:
                roles[rs] = "right"
                roles[ls] = "left"
            scores[ls] = _overlap_ratio_1d(candidates[fi].bbox_mm[1], candidates[fi].bbox_mm[3], candidates[ls].bbox_mm[1], candidates[ls].bbox_mm[3])
            scores[rs] = _overlap_ratio_1d(candidates[fi].bbox_mm[1], candidates[fi].bbox_mm[3], candidates[rs].bbox_mm[1], candidates[rs].bbox_mm[3])
        else:
            roles[si] = _single_side_role(proj_sys, _center(candidates[si].bbox_mm)[0], cf_cx)
            scores[si] = best_y_ov
    else:
        cs_cx = _center(candidates[si].bbox_mm)[0]
        roles[si] = _single_side_role(proj_sys, cs_cx, cf_cx)
        scores[si] = best_y_ov

    front_area = candidates[fi].width_mm * candidates[fi].height_mm or 1.0
    for idx in ortho_indices:
        if idx not in roles:
            area_ratio = (candidates[idx].width_mm * candidates[idx].height_mm) / front_area
            roles[idx] = "detail" if area_ratio < 0.45 else "section"
            scores[idx] = 0.0

    return roles, scores, proj_sys


def _bbox_to_norm(
    bbox_mm: tuple[float, float, float, float],
    scaled_w: float,
    scaled_h: float,
) -> tuple[float, float, float, float]:
    nx0 = max(0.0, min(1.0, bbox_mm[0] / scaled_w))
    ny0 = max(0.0, min(1.0, bbox_mm[1] / scaled_h))
    nx1 = max(nx0, min(1.0, bbox_mm[2] / scaled_w))
    ny1 = max(ny0, min(1.0, bbox_mm[3] / scaled_h))
    return (round(nx0, 4), round(ny0, 4), round(nx1, 4), round(ny1, 4))


def _norm_to_bbox_mm(
    bbox_norm: tuple[float, float, float, float],
    scaled_w: float,
    scaled_h: float,
) -> tuple[float, float, float, float]:
    return (
        round(bbox_norm[0] * scaled_w, 3),
        round(bbox_norm[1] * scaled_h, 3),
        round(bbox_norm[2] * scaled_w, 3),
        round(bbox_norm[3] * scaled_h, 3),
    )


def _point_outside_views(px: float, py: float, views: Sequence[ClassifiedPdfView], margin: float) -> bool:
    for v in views:
        vx0, vy0, vx1, vy1 = v.bbox_mm
        if vx0 - margin <= px <= vx1 + margin and vy0 - margin <= py <= vy1 + margin:
            return False
    return True


def _fit_thin_region_norm(
    thin_segs: Sequence[VectorSegment2D],
    views: Sequence[ClassifiedPdfView],
    zone_norm: tuple[float, float, float, float],
    *,
    scaled_w: float,
    scaled_h: float,
    pad_mm: float,
) -> tuple[float, float, float, float]:
    zx0, zy0, zx1, zy1 = zone_norm
    mx0, my0, mx1, my1 = zx0 * scaled_w, zy0 * scaled_h, zx1 * scaled_w, zy1 * scaled_h
    hits = [
        s
        for s in thin_segs
        if (mx0 <= 0.5 * (s.x0 + s.x1) <= mx1)
        and (my0 <= 0.5 * (s.y0 + s.y1) <= my1)
        and _point_outside_views(0.5 * (s.x0 + s.x1), 0.5 * (s.y0 + s.y1), views, pad_mm * 0.5)
    ]
    if len(hits) < 4:
        return zone_norm
    hx0 = max(mx0, min(min(s.x0, s.x1) for s in hits) - pad_mm)
    hy0 = max(my0, min(min(s.y0, s.y1) for s in hits) - pad_mm)
    hx1 = min(mx1, max(max(s.x0, s.x1) for s in hits) + pad_mm)
    hy1 = min(my1, max(max(s.y0, s.y1) for s in hits) + pad_mm)
    if hx1 - hx0 < 8.0 or hy1 - hy0 < 6.0:
        return zone_norm
    return _bbox_to_norm((hx0, hy0, hx1, hy1), scaled_w, scaled_h)


def _build_annotation_regions(
    *,
    vec_doc: PdfVectorDocument,
    views: Sequence[ClassifiedPdfView],
    scaled_w: float,
    scaled_h: float,
    scale: float,
) -> list[AnnotationCropRegion]:
    regions: list[AnnotationCropRegion] = []
    pad_mm = 3.0 * scale

    title_norm = _fit_thin_region_norm(
        vec_doc.thin_segments,
        views,
        (0.58, 0.74, 0.99, 0.99),
        scaled_w=scaled_w,
        scaled_h=scaled_h,
        pad_mm=pad_mm,
    )
    regions.append(
        AnnotationCropRegion(
            region_id="title_block",
            kind="title_block",
            bbox_norm=title_norm,
            bbox_mm=_norm_to_bbox_mm(title_norm, scaled_w, scaled_h),
            label="Title Block (Bottom-Right)",
        )
    )

    bom_norm = _fit_thin_region_norm(
        vec_doc.thin_segments,
        views,
        (0.56, 0.02, 0.99, 0.74),
        scaled_w=scaled_w,
        scaled_h=scaled_h,
        pad_mm=pad_mm,
    )
    if bom_norm == (0.56, 0.02, 0.99, 0.74):
        bom_norm = (0.58, 0.35, 0.98, 0.75)
    regions.append(
        AnnotationCropRegion(
            region_id="bom_table",
            kind="bom_table",
            bbox_norm=bom_norm,
            bbox_mm=_norm_to_bbox_mm(bom_norm, scaled_w, scaled_h),
            label="Candidate BOM Table",
        )
    )

    notes_norm = _fit_thin_region_norm(
        vec_doc.thin_segments,
        views,
        (0.02, 0.72, 0.56, 0.98),
        scaled_w=scaled_w,
        scaled_h=scaled_h,
        pad_mm=pad_mm,
    )
    regions.append(
        AnnotationCropRegion(
            region_id="notes_block",
            kind="notes_block",
            bbox_norm=notes_norm,
            bbox_mm=_norm_to_bbox_mm(notes_norm, scaled_w, scaled_h),
            label="Technical Notes Block",
        )
    )

    for view in views:
        halo = max(12.0 * scale, 0.16 * max(view.width_mm, view.height_mm))
        hx0 = max(0.0, view.bbox_mm[0] - halo)
        hy0 = max(0.0, view.bbox_mm[1] - halo)
        hx1 = min(scaled_w, view.bbox_mm[2] + halo)
        hy1 = min(scaled_h, view.bbox_mm[3] + halo)
        halo_bbox = (round(hx0, 3), round(hy0, 3), round(hx1, 3), round(hy1, 3))
        regions.append(
            AnnotationCropRegion(
                region_id=f"dims_{view.view_id}",
                kind="view_dimensions",
                bbox_norm=_bbox_to_norm(halo_bbox, scaled_w, scaled_h),
                bbox_mm=halo_bbox,
                label=f"{view.role} dimensions halo",
            )
        )

    return regions
