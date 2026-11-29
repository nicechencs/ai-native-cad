"""Geometric primitive fitting (Taubin/Kasa circles, circular arcs, and H/V/45 snapping)."""

from __future__ import annotations

import math
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class CircleFit:
    """Result of an algebraic 2D circle fit."""

    center_mm: tuple[float, float]
    radius_mm: float
    max_radial_dev_ratio: float
    rms_radial_dev_ratio: float


def signed_area(poly: Sequence[tuple[float, float]]) -> float:
    """Compute signed shoelace area of a closed 2D polygon."""
    n = len(poly)
    if n < 3:
        return 0.0
    s = 0.0
    for i in range(n):
        x0, y0 = poly[i]
        x1, y1 = poly[(i + 1) % n]
        s += x0 * y1 - x1 * y0
    return 0.5 * s


def _orient2d(a: tuple[float, float], b: tuple[float, float], c: tuple[float, float]) -> float:
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def segs_intersect(
    a: tuple[float, float],
    b: tuple[float, float],
    c: tuple[float, float],
    d: tuple[float, float],
) -> bool:
    """Return True if open/proper line segments (a,b) and (c,d) strictly intersect."""
    if max(a[0], b[0]) < min(c[0], d[0]) - 1e-9 or max(c[0], d[0]) < min(a[0], b[0]) - 1e-9:
        return False
    if max(a[1], b[1]) < min(c[1], d[1]) - 1e-9 or max(c[1], d[1]) < min(a[1], b[1]) - 1e-9:
        return False
    o1 = _orient2d(a, b, c)
    o2 = _orient2d(a, b, d)
    o3 = _orient2d(c, d, a)
    o4 = _orient2d(c, d, b)
    return (o1 * o2 < -1e-9) and (o3 * o4 < -1e-9)


def pt_seg_dist(p: tuple[float, float], a: tuple[float, float], b: tuple[float, float]) -> float:
    """Minimum Euclidean distance from point p to segment [a, b]."""
    abx, aby = b[0] - a[0], b[1] - a[1]
    l2 = abx * abx + aby * aby
    if l2 <= 1e-12:
        return math.hypot(p[0] - a[0], p[1] - a[1])
    t = max(0.0, min(1.0, ((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / l2))
    return math.hypot(p[0] - (a[0] + t * abx), p[1] - (a[1] + t * aby))


def has_self_intersection(poly: Sequence[tuple[float, float]]) -> bool:
    """Return True if a closed polygon self-intersects or has near-touching non-adjacent edges."""
    n = len(poly)
    if n < 4:
        return False
    for i in range(n):
        a, b = poly[i], poly[(i + 1) % n]
        for j in range(i + 2, n):
            if i == 0 and j == n - 1:
                continue
            if segs_intersect(a, b, poly[j], poly[(j + 1) % n]):
                return True
        for j in range(n):
            if j == i or (j + 1) % n == i or (i + 1) % n == j:
                continue
            if pt_seg_dist(poly[i], poly[j], poly[(j + 1) % n]) < 1e-3:
                return True
    return False


def poly_min_clearance(
    poly_a: Sequence[tuple[float, float]],
    poly_b: Sequence[tuple[float, float]],
) -> float:
    """Minimum boundary-to-boundary distance between two polygons."""
    best = float("inf")
    na, nb = len(poly_a), len(poly_b)
    for pa in poly_a:
        for j in range(nb):
            d = pt_seg_dist(pa, poly_b[j], poly_b[(j + 1) % nb])
            if d < best:
                best = d
    for pb in poly_b:
        for i in range(na):
            d = pt_seg_dist(pb, poly_a[i], poly_a[(i + 1) % na])
            if d < best:
                best = d
    return best


def point_in_poly(pt: tuple[float, float], poly: Sequence[tuple[float, float]]) -> bool:
    """Ray-casting point-in-polygon test."""
    x, y = pt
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


def _kasa_fit(pts: Sequence[tuple[float, float]]) -> tuple[float, float, float] | None:
    n = len(pts)
    if n < 3:
        return None
    mx = sum(p[0] for p in pts) / n
    my = sum(p[1] for p in pts) / n
    sxx = syy = sxy = sxxx = syyy = 0.0
    for px, py in pts:
        dx = px - mx
        dy = py - my
        r2 = dx * dx + dy * dy
        sxx += dx * dx
        syy += dy * dy
        sxy += dx * dy
        sxxx += dx * r2
        syyy += dy * r2
    det = sxx * syy - sxy * sxy
    if abs(det) <= 1e-14:
        return None
    uc = 0.5 * (sxxx * syy - syyy * sxy) / det
    vc = 0.5 * (sxx * syyy - sxy * sxxx) / det
    r2_c = uc * uc + vc * vc + (sxx + syy) / n
    if r2_c <= 1e-12:
        return None
    return mx + uc, my + vc, math.sqrt(r2_c)


def _taubin_fit(pts: Sequence[tuple[float, float]]) -> tuple[float, float, float] | None:
    n = len(pts)
    if n < 3:
        return None
    mx = sum(p[0] for p in pts) / n
    my = sum(p[1] for p in pts) / n
    mxx = myy = mxy = mxz = myz = mzz = 0.0
    for px, py in pts:
        xi = px - mx
        yi = py - my
        zi = xi * xi + yi * yi
        mxy += xi * yi
        mxx += xi * xi
        myy += yi * yi
        mxz += xi * zi
        myz += yi * zi
        mzz += zi * zi
    mxx /= n
    myy /= n
    mxy /= n
    mxz /= n
    myz /= n
    mzz /= n
    mz = mxx + myy
    cov_xy = mxx * myy - mxy * mxy
    var_z = mzz - mz * mz
    a3 = 4.0 * mz
    a2 = -3.0 * mz * mz - mzz
    a1 = var_z * mz + 4.0 * cov_xy * mz - mxz * mxz - myz * myz
    a0 = mxz * (mxz * myy - myz * mxy) + myz * (myz * mxx - mxz * mxy) - var_z * cov_xy
    a22 = a2 + a2
    a33 = a3 + a3 + a3
    x = 0.0
    y = a0
    for _ in range(96):
        dy = a1 + x * (a22 + a33 * x)
        if abs(dy) <= 1e-18:
            break
        x_new = x - y / dy
        if not math.isfinite(x_new) or x_new == x:
            break
        y_new = a0 + x_new * (a1 + x_new * (a2 + x_new * a3))
        if abs(y_new) >= abs(y):
            break
        x, y = x_new, y_new
    det = x * x - x * mz + cov_xy
    if abs(det) <= 1e-14:
        return None
    xc = (mxz * (myy - x) - myz * mxy) / (2.0 * det)
    yc = (myz * (mxx - x) - mxz * mxy) / (2.0 * det)
    r2 = xc * xc + yc * yc + mz - x
    if not math.isfinite(r2) or r2 <= 1e-12:
        return None
    return mx + xc, my + yc, math.sqrt(r2)


def fit_circle_2d(
    points: Sequence[Sequence[float]],
    *,
    use_taubin: bool = True,
) -> CircleFit | None:
    """Fit a 2D circle via Taubin (default) or Kasa algebraic least-squares."""
    pts = [(float(p[0]), float(p[1])) for p in points]
    if len(pts) < 3:
        return None
    raw = _taubin_fit(pts) if use_taubin else _kasa_fit(pts)
    if raw is None and use_taubin:
        raw = _kasa_fit(pts)
    if raw is None:
        return None
    cx, cy, r = raw
    if not (math.isfinite(cx) and math.isfinite(cy) and math.isfinite(r)) or r <= 1e-9:
        return None
    devs = [abs(math.hypot(px - cx, py - cy) - r) / r for px, py in pts]
    max_dev = max(devs)
    rms_dev = math.sqrt(sum(d * d for d in devs) / len(devs))
    return CircleFit(
        center_mm=(cx, cy),
        radius_mm=r,
        max_radial_dev_ratio=max_dev,
        rms_radial_dev_ratio=rms_dev,
    )


def _midpoint_smooth_closed(pts: Sequence[tuple[float, float]], passes: int = 2) -> list[tuple[float, float]]:
    work = list(pts)
    for _ in range(passes):
        n = len(work)
        if n < 3:
            break
        work = [
            (0.5 * (work[i][0] + work[(i + 1) % n][0]), 0.5 * (work[i][1] + work[(i + 1) % n][1]))
            for i in range(n)
        ]
    return work


def fit_hole_circle_2d(
    simplified_pts: Sequence[tuple[float, float]],
    raw_ring: Sequence[tuple[float, float]] | None = None,
    *,
    min_radius_mm: float = 1.2,
    max_radial_dev_ratio: float = 0.14,
    area_fill_range: tuple[float, float] = (0.80, 1.20),
) -> tuple[tuple[float, float], float] | None:
    """Classify and fit a closed hole ring as an exact circle when round within raster tolerances."""
    raw = list(raw_ring) if raw_ring else []
    simp = list(simplified_pts)
    candidates: list[tuple[list[tuple[float, float]], float]] = []
    if len(raw) >= 12:
        candidates.append((_midpoint_smooth_closed(raw, passes=2), abs(signed_area(raw))))
    if len(simp) >= 8:
        candidates.append((simp, abs(signed_area(simp))))

    for sample, ref_area in candidates:
        xs = [p[0] for p in sample]
        ys = [p[1] for p in sample]
        bw = max(xs) - min(xs)
        bh = max(ys) - min(ys)
        if bw <= 1e-6 or bh <= 1e-6 or max(bw, bh) / min(bw, bh) > 1.20:
            continue
        fit = fit_circle_2d(sample, use_taubin=True)
        if fit is None:
            continue
        cx, cy = fit.center_mm
        r = fit.radius_mm
        if r <= 1e-6:
            continue
        area_fill = ref_area / (math.pi * r * r)
        if not (area_fill_range[0] <= area_fill <= area_fill_range[1]):
            continue

        # Reject low-vertex regular polygons (e.g. 8-gon chamfered pockets) via chord-midpoint deviation
        if len(sample) < 12:
            mid_devs = [
                abs(
                    math.hypot(
                        0.5 * (sample[k][0] + sample[(k + 1) % len(sample)][0]) - cx,
                        0.5 * (sample[k][1] + sample[(k + 1) % len(sample)][1]) - cy,
                    )
                    - r
                )
                / r
                for k in range(len(sample))
            ]
            if max(mid_devs) > 0.05:
                continue

        # Check longest simplified chord relative to radius to reject chamfered/polygonal pockets
        if len(simp) >= 3:
            max_edge = max(
                math.hypot(simp[(k + 1) % len(simp)][0] - simp[k][0], simp[(k + 1) % len(simp)][1] - simp[k][1])
                for k in range(len(simp))
            )
            edge_limit = 1.55 if r <= 4.0 else 1.48
            if max_edge / r > edge_limit:
                continue

        devs = sorted(abs(math.hypot(px - cx, py - cy) - r) / r for px, py in sample)
        p90_idx = max(0, int(0.90 * len(devs)) - 1)
        p90_dev = devs[p90_idx]

        if r < min_radius_mm:
            if fit.max_radial_dev_ratio <= 0.085 and 0.85 <= area_fill <= 1.15:
                return (cx, cy), r
        elif r <= 4.0:
            # Small raster bores (e.g. 4-Ø4.2) may have 1-2px crosshair entry notches on raw contour
            if p90_dev <= max_radial_dev_ratio and fit.rms_radial_dev_ratio <= 0.11:
                return (cx, cy), r
        else:
            if fit.max_radial_dev_ratio <= max_radial_dev_ratio and fit.rms_radial_dev_ratio <= 0.10:
                return (cx, cy), r
    return None


def _is_safe_polygon(
    cand: Sequence[tuple[float, float]],
    *,
    is_outer: bool,
    other_loops: Sequence[Sequence[tuple[float, float]]],
    min_clearance_mm: float,
) -> bool:
    if len(cand) < 3 or abs(signed_area(cand)) <= 1e-3 or has_self_intersection(cand):
        return False
    for other in other_loops:
        if len(other) < 3:
            continue
        if poly_min_clearance(cand, other) < min_clearance_mm:
            return False
        if is_outer:
            if not all(point_in_poly(pt, cand) for pt in other):
                return False
        else:
            if not all(point_in_poly(pt, other) for pt in cand):
                return False
    return True


def _merge_collinear_closed(
    poly: list[tuple[float, float]],
    *,
    sin_tol: float,
    is_outer: bool,
    other_loops: Sequence[Sequence[tuple[float, float]]],
    min_clearance_mm: float,
) -> list[tuple[float, float]]:
    work = list(poly)
    changed = True
    while changed and len(work) > 3:
        changed = False
        n = len(work)
        for i in range(n):
            p_prev = work[(i - 1) % n]
            p_cur = work[i]
            p_next = work[(i + 1) % n]
            ux, uy = p_cur[0] - p_prev[0], p_cur[1] - p_prev[1]
            vx, vy = p_next[0] - p_cur[0], p_next[1] - p_cur[1]
            lu, lv = math.hypot(ux, uy), math.hypot(vx, vy)
            if lu <= 1e-8 or lv <= 1e-8:
                cand = work[:i] + work[i + 1 :]
                if _is_safe_polygon(cand, is_outer=is_outer, other_loops=other_loops, min_clearance_mm=min_clearance_mm):
                    work = cand
                    changed = True
                    break
                continue
            cross = abs(ux * vy - uy * vx) / (lu * lv)
            dot = (ux * vx + uy * vy) / (lu * lv)
            if cross <= sin_tol and dot > 0.0:
                cand = work[:i] + work[i + 1 :]
                if _is_safe_polygon(cand, is_outer=is_outer, other_loops=other_loops, min_clearance_mm=min_clearance_mm):
                    work = cand
                    changed = True
                    break
    return work


def _snap_edge_direction(dx: float, dy: float, hv_deg: float, diag_deg: float) -> tuple[float, float] | None:
    ang = math.degrees(math.atan2(dy, dx))
    best_target: float | None = None
    best_diff = float("inf")
    for target in (-180.0, -90.0, 0.0, 90.0, 180.0):
        diff = abs(ang - target)
        if diff <= hv_deg and diff < best_diff:
            best_diff = diff
            best_target = target
    if best_target is None:
        for target in (-135.0, -45.0, 45.0, 135.0):
            diff = abs(ang - target)
            if diff <= diag_deg and diff < best_diff:
                best_diff = diff
                best_target = target
    if best_target is None:
        return None
    rad = math.radians(best_target)
    return math.cos(rad), math.sin(rad)


def _snap_segments_safe(
    poly: list[tuple[float, float]],
    *,
    hv_deg: float,
    diag_deg: float,
    is_outer: bool,
    other_loops: Sequence[Sequence[tuple[float, float]]],
    min_clearance_mm: float,
) -> list[tuple[float, float]]:
    work = list(poly)
    n = len(work)
    if n < 3:
        return work

    # Build target snapped line (point_on_line, unit_dir) per edge when eligible
    lines: list[tuple[tuple[float, float], tuple[float, float]] | None] = [None] * n
    for i in range(n):
        a = work[i]
        b = work[(i + 1) % n]
        dx, dy = b[0] - a[0], b[1] - a[1]
        length = math.hypot(dx, dy)
        if length < 0.45:
            continue
        snapped_dir = _snap_edge_direction(dx, dy, hv_deg, diag_deg)
        if snapped_dir is not None:
            mid = (0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]))
            lines[i] = (mid, snapped_dir)

    # Incrementally solve vertex positions safely
    for i in range(n):
        l_prev = lines[(i - 1) % n]
        l_cur = lines[i]
        if l_prev is None and l_cur is None:
            continue
        p_orig = work[i]
        p_prev = work[(i - 1) % n]
        p_next = work[(i + 1) % n]
        min_adj_len = min(math.hypot(p_orig[0] - p_prev[0], p_orig[1] - p_prev[1]), math.hypot(p_next[0] - p_orig[0], p_next[1] - p_orig[1]))
        max_shift = min(0.55, 0.45 * min_adj_len)

        p_new: tuple[float, float] | None = None
        if l_prev is not None and l_cur is not None:
            m1, d1 = l_prev
            m2, d2 = l_cur
            denom = d1[0] * d2[1] - d1[1] * d2[0]
            if abs(denom) > 0.20:
                rhs_x = m2[0] - m1[0]
                rhs_y = m2[1] - m1[1]
                t = (rhs_x * d2[1] - rhs_y * d2[0]) / denom
                p_new = (m1[0] + t * d1[0], m1[1] + t * d1[1])
            else:
                # Nearly parallel snapped directions -> project onto average line
                p_new = (
                    0.5 * (m1[0] + ((p_orig[0] - m1[0]) * d1[0] + (p_orig[1] - m1[1]) * d1[1]) * d1[0]
                           + m2[0] + ((p_orig[0] - m2[0]) * d2[0] + (p_orig[1] - m2[1]) * d2[1]) * d2[0]),
                    0.5 * (m1[1] + ((p_orig[0] - m1[0]) * d1[0] + (p_orig[1] - m1[1]) * d1[1]) * d1[1]
                           + m2[1] + ((p_orig[0] - m2[0]) * d2[0] + (p_orig[1] - m2[1]) * d2[1]) * d2[1]),
                )
        else:
            m, d = l_prev if l_prev is not None else l_cur  # type: ignore[misc]
            proj = (p_orig[0] - m[0]) * d[0] + (p_orig[1] - m[1]) * d[1]
            p_new = (m[0] + proj * d[0], m[1] + proj * d[1])

        if p_new is None or math.hypot(p_new[0] - p_orig[0], p_new[1] - p_orig[1]) > max_shift:
            continue
        cand = list(work)
        cand[i] = p_new
        if _is_safe_polygon(cand, is_outer=is_outer, other_loops=other_loops, min_clearance_mm=min_clearance_mm):
            work = cand
    return work


def _project_center_perpendicular_bisector(
    c0: tuple[float, float],
    p_start: tuple[float, float],
    p_end: tuple[float, float],
) -> tuple[float, float] | None:
    dx, dy = p_end[0] - p_start[0], p_end[1] - p_start[1]
    chord = math.hypot(dx, dy)
    if chord <= 1e-8:
        return None
    mx, my = 0.5 * (p_start[0] + p_end[0]), 0.5 * (p_start[1] + p_end[1])
    nx, ny = -dy / chord, dx / chord
    t = (c0[0] - mx) * nx + (c0[1] - my) * ny
    return mx + t * nx, my + t * ny


def _arc_sweep_angle(
    center: tuple[float, float],
    start: tuple[float, float],
    end: tuple[float, float],
    ccw: bool,
) -> float:
    a1 = math.atan2(start[1] - center[1], start[0] - center[0])
    a2 = math.atan2(end[1] - center[1], end[0] - center[0])
    raw = (a2 - a1) % (2.0 * math.pi)
    if ccw:
        return raw if raw > 1e-9 else 2.0 * math.pi
    return (raw - 2.0 * math.pi) if raw > 1e-9 else -2.0 * math.pi


def _sample_arc_points(
    center: tuple[float, float],
    start: tuple[float, float],
    end: tuple[float, float],
    ccw: bool,
    steps: int = 16,
) -> list[tuple[float, float]]:
    r = math.hypot(start[0] - center[0], start[1] - center[1])
    a1 = math.atan2(start[1] - center[1], start[0] - center[0])
    dtheta = _arc_sweep_angle(center, start, end, ccw)
    pts: list[tuple[float, float]] = []
    for k in range(1, steps):
        ang = a1 + dtheta * (k / float(steps))
        pts.append((center[0] + r * math.cos(ang), center[1] + r * math.sin(ang)))
    return pts


def _validate_arc_run(
    run: Sequence[tuple[float, float]],
    *,
    max_arc_dev_ratio: float,
) -> tuple[tuple[float, float], bool] | None:
    if len(run) < 4:
        return None
    chords = [
        math.hypot(run[k + 1][0] - run[k][0], run[k + 1][1] - run[k][1])
        for k in range(len(run) - 1)
    ]
    if min(chords) <= 1e-7 or max(chords) / min(chords) > 5.0:
        return None

    # Require interior points to bow consistently to one side of the start->end chord (for <=180deg arcs)
    # and forbid sharp multi-feature corners on long chords.
    net_turn = 0.0
    for k in range(1, len(run) - 1):
        ux, uy = run[k][0] - run[k - 1][0], run[k][1] - run[k - 1][1]
        vx, vy = run[k + 1][0] - run[k][0], run[k + 1][1] - run[k][1]
        lu, lv = math.hypot(ux, uy), math.hypot(vx, vy)
        if lu <= 1e-7 or lv <= 1e-7:
            return None
        ang = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        abs_deg = abs(math.degrees(ang))
        if abs_deg > 68.0 or (min(lu, lv) > 1.2 and abs_deg > 52.0):
            return None
        net_turn += ang
    if abs(math.degrees(net_turn)) < 18.0:
        return None
    ccw = net_turn > 0.0
    if min(chords) > 1.2:
        for k in range(1, len(run) - 1):
            ux, uy = run[k][0] - run[k - 1][0], run[k][1] - run[k - 1][1]
            vx, vy = run[k + 1][0] - run[k][0], run[k + 1][1] - run[k][1]
            ang = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
            if abs(math.degrees(ang)) < 4.0 or (ang > 0.0) != ccw:
                return None

    fit = fit_circle_2d(run, use_taubin=True)
    if fit is None:
        return None
    c_proj = _project_center_perpendicular_bisector(fit.center_mm, run[0], run[-1])
    if c_proj is None:
        return None
    r = math.hypot(run[0][0] - c_proj[0], run[0][1] - c_proj[1])
    if r < 0.35 or r > 150.0:
        return None

    dtheta = _arc_sweep_angle(c_proj, run[0], run[-1], ccw)
    abs_deg = abs(math.degrees(dtheta))
    if abs_deg < 22.0 or abs_deg > 310.0:
        return None
    sagitta = r * (1.0 - math.cos(0.5 * abs(dtheta)))
    if sagitta < 0.10:
        return None

    # Verify interior vertices advance monotonically along the arc and stay within radial tolerances
    a_start = math.atan2(run[0][1] - c_proj[1], run[0][0] - c_proj[0])
    prev_prog = 0.0
    devs: list[float] = []
    for idx, pt in enumerate(run):
        dist = math.hypot(pt[0] - c_proj[0], pt[1] - c_proj[1])
        devs.append(abs(dist - r))
        if 0 < idx < len(run) - 1:
            ai = math.atan2(pt[1] - c_proj[1], pt[0] - c_proj[0])
            if ccw:
                prog = (ai - a_start) % (2.0 * math.pi)
            else:
                prog = (a_start - ai) % (2.0 * math.pi)
            if prog <= prev_prog or prog >= abs(dtheta):
                return None
            prev_prog = prog

    # Also verify chord midpoints lie close to the circle (rejects coarse multi-feature corners)
    for k in range(len(run) - 1):
        mx = 0.5 * (run[k][0] + run[k + 1][0])
        my = 0.5 * (run[k][1] + run[k + 1][1])
        mdev = abs(math.hypot(mx - c_proj[0], my - c_proj[1]) - r)
        if mdev / r > max_arc_dev_ratio * 1.25 or mdev > 0.40:
            return None

    max_dev = max(devs)
    rms_dev = math.sqrt(sum(d * d for d in devs) / len(devs))
    if max_dev / r > max_arc_dev_ratio or max_dev > 0.40 or rms_dev / r > 0.055:
        return None

    # Ensure sampled arc tracks the original polyline without bulging across unrelated features
    poly_tol = max(0.35, 0.10 * r)
    for sp in _sample_arc_points(c_proj, run[0], run[-1], ccw, steps=12):
        min_d = min(pt_seg_dist(sp, run[k], run[k + 1]) for k in range(len(run) - 1))
        if min_d > poly_tol:
            return None
    return c_proj, ccw


def fit_loop_primitives(
    points_mm: Sequence[Sequence[float]],
    *,
    loop_id: str = "loop_0",
    is_outer: bool = True,
    other_loops: Sequence[Sequence[tuple[float, float]]] = (),
    min_clearance_mm: float = 0.12,
    hv_snap_deg: float = 3.5,
    diag_snap_deg: float = 2.5,
    min_arc_vertices: int = 4,
    max_arc_dev_ratio: float = 0.08,
) -> tuple[tuple[tuple[float, float], ...], tuple[dict[str, Any], ...]]:
    """Snap H/V/45 segments safely, merge collinear runs, and fit circular arcs on multi-vertex runs."""
    pts = [(float(p[0]), float(p[1])) for p in points_mm]
    if len(pts) < 3:
        return tuple(pts), ()

    sin_collinear = math.sin(math.radians(1.5))
    work = _merge_collinear_closed(
        pts,
        sin_tol=sin_collinear,
        is_outer=is_outer,
        other_loops=other_loops,
        min_clearance_mm=min_clearance_mm,
    )
    work = _snap_segments_safe(
        work,
        hv_deg=hv_snap_deg,
        diag_deg=diag_snap_deg,
        is_outer=is_outer,
        other_loops=other_loops,
        min_clearance_mm=min_clearance_mm,
    )
    work = _merge_collinear_closed(
        work,
        sin_tol=sin_collinear,
        is_outer=is_outer,
        other_loops=other_loops,
        min_clearance_mm=min_clearance_mm,
    )

    n = len(work)
    if n < 3:
        return tuple(work), ()

    # Rotate so index 0 is a sharp corner (largest turning angle or longest edge), avoiding splitting arcs
    def _corner_score(idx: int) -> float:
        p0 = work[(idx - 1) % n]
        p1 = work[idx]
        p2 = work[(idx + 1) % n]
        ux, uy = p1[0] - p0[0], p1[1] - p0[1]
        vx, vy = p2[0] - p1[0], p2[1] - p1[1]
        lu, lv = math.hypot(ux, uy), math.hypot(vx, vy)
        if lu <= 1e-8 or lv <= 1e-8:
            return 0.0
        dot = max(-1.0, min(1.0, (ux * vx + uy * vy) / (lu * lv)))
        return math.acos(dot) * (lu + lv)

    start_idx = max(range(n), key=_corner_score)
    rot = work[start_idx:] + work[:start_idx]

    segments: list[dict[str, Any]] = []
    i = 0
    seg_idx = 0
    while i < n:
        best_arc: tuple[int, tuple[float, float], bool] | None = None
        if n - i + 1 >= min_arc_vertices and n >= min_arc_vertices + 1:
            max_m = min(n, n - i + 1)
            for m in range(min_arc_vertices, max_m + 1):
                if m == n and i == 0:
                    # Leave at least 1 closing segment if full closed ring wasn't a circle
                    continue
                run = [rot[(i + k) % n] for k in range(m)]
                arc_res = _validate_arc_run(run, max_arc_dev_ratio=max_arc_dev_ratio)
                if arc_res is not None:
                    c_proj, ccw = arc_res
                    # Ensure sampled arc + remaining polygon does not self-intersect
                    arc_poly = (
                        rot[:i]
                        + [run[0]]
                        + _sample_arc_points(c_proj, run[0], run[-1], ccw, steps=12)
                        + [run[-1]]
                        + rot[i + m :]
                    )
                    if len(arc_poly) >= 3 and not has_self_intersection(arc_poly):
                        best_arc = (m, c_proj, ccw)
                elif best_arc is not None:
                    break

        if best_arc is not None:
            m, c_proj, ccw = best_arc
            p_s = (round(rot[i][0], 6), round(rot[i][1], 6))
            p_e = (round(rot[(i + m - 1) % n][0], 6), round(rot[(i + m - 1) % n][1], 6))
            c_exact = _project_center_perpendicular_bisector(c_proj, p_s, p_e) or c_proj
            segments.append(
                {
                    "kind": "arc",
                    "id": f"{loop_id}_a_{seg_idx}",
                    "center_mm": [round(c_exact[0], 6), round(c_exact[1], 6)],
                    "start_mm": [p_s[0], p_s[1]],
                    "end_mm": [p_e[0], p_e[1]],
                    "ccw": bool(ccw),
                    "construction": False,
                }
            )
            seg_idx += 1
            i += m - 1
            if i >= n:
                break
        else:
            p_s = (round(rot[i][0], 6), round(rot[i][1], 6))
            p_e = (round(rot[(i + 1) % n][0], 6), round(rot[(i + 1) % n][1], 6))
            if math.hypot(p_e[0] - p_s[0], p_e[1] - p_s[1]) > 1e-6:
                segments.append(
                    {
                        "kind": "line",
                        "id": f"{loop_id}_l_{seg_idx}",
                        "start_mm": [p_s[0], p_s[1]],
                        "end_mm": [p_e[0], p_e[1]],
                        "construction": False,
                    }
                )
                seg_idx += 1
            i += 1

    rounded_pts = tuple((round(px, 4), round(py, 4)) for px, py in rot)
    return rounded_pts, tuple(segments)
