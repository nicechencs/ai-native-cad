//! B-Rep face-graph sheet-metal recognition and flat-pattern unfolding.
//!
//! Recognizes constant-thickness planar wall pairs and connecting cylindrical
//! bend faces directly from an evaluated or imported [`SolidShape`] and unfolds
//! the spanning tree into a pure-data [`FlatPattern2D`] suitable for
//! `cad_render::render_flat_pattern_dxf`.

use std::collections::{HashMap, HashSet, VecDeque};

use cad_ir::{
    FlatPattern2D, FlatPatternBendLine, FlatPatternCircle, FlatPatternPolyline, SheetMetalBendSide,
};
use cad_kernel_occt::{BRepFace, SolidShape, SurfaceType};
use cad_stdlib::compute_bend_allowance;

use crate::sheet_metal_unfold::signed_area_2d;

/// Configuration options for B-Rep face-graph sheet-metal unfolding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BRepUnfoldOptions {
    pub k_factor: f64,
    pub thickness_tol_mm: f64,
    pub min_thickness_mm: f64,
    pub max_thickness_mm: f64,
}

impl Default for BRepUnfoldOptions {
    fn default() -> Self {
        Self {
            k_factor: 0.42,
            thickness_tol_mm: 0.25,
            min_thickness_mm: 0.15,
            max_thickness_mm: 25.0,
        }
    }
}

/// Diagnostic metadata summarizing what the B-Rep recognizer found.
#[derive(Debug, Clone, PartialEq)]
pub struct BRepSheetRecognition {
    pub detected_thickness_mm: f64,
    pub recognized_walls: usize,
    pub recognized_bends: usize,
    pub unfolded_walls: usize,
    pub unvisited_walls: usize,
}

#[derive(Debug, Clone)]
struct PlanarWall {
    id: usize,
    normal: [f64; 3],
    origin: [f64; 3],
    outer_loop_3d: Vec<[f64; 3]>,
    inner_loops_3d: Vec<Vec<[f64; 3]>>,
    area_mm2: f64,
}

#[derive(Debug, Clone)]
struct CylindricalBend {
    wall_a: usize,
    wall_b: usize,
    axis_point: [f64; 3],
    edge_dir: [f64; 3],
    tan_a_3d: [f64; 3],
    tan_b_3d: [f64; 3],
    outward_a_3d: [f64; 3],
    inward_b_3d: [f64; 3],
    bend_span_start: [f64; 3],
    bend_span_end: [f64; 3],
    inner_radius_mm: f64,
    angle_deg: f64,
    bend_allowance_mm: f64,
    bend_deduction_mm: f64,
}

#[derive(Debug, Clone, Copy)]
struct WallFlatMap {
    origin_3d: [f64; 3],
    u_axis_3d: [f64; 3],
    v_axis_3d: [f64; 3],
    origin_2d: [f64; 2],
    u_axis_2d: [f64; 2],
    v_axis_2d: [f64; 2],
}

impl WallFlatMap {
    fn map_point(&self, p: [f64; 3]) -> [f64; 2] {
        let d = sub3(p, self.origin_3d);
        let u = dot3(d, self.u_axis_3d);
        let v = dot3(d, self.v_axis_3d);
        [
            self.origin_2d[0] + u * self.u_axis_2d[0] + v * self.v_axis_2d[0],
            self.origin_2d[1] + u * self.u_axis_2d[1] + v * self.v_axis_2d[1],
        ]
    }

    fn map_dir(&self, dir: [f64; 3]) -> [f64; 2] {
        let u = dot3(dir, self.u_axis_3d);
        let v = dot3(dir, self.v_axis_3d);
        let raw = [
            u * self.u_axis_2d[0] + v * self.v_axis_2d[0],
            u * self.u_axis_2d[1] + v * self.v_axis_2d[1],
        ];
        normalize2(raw).unwrap_or([1.0, 0.0])
    }
}

/// Recognize uniform sheet-metal walls & cylindrical bends in `solid` and unfold into a 2D pattern.
pub fn recognize_and_unfold_brep(
    solid: &SolidShape,
    options: &BRepUnfoldOptions,
) -> Result<(FlatPattern2D, BRepSheetRecognition), String> {
    if !options.k_factor.is_finite() || options.k_factor <= 0.0 || options.k_factor >= 1.0 {
        return Err("k_factor must be finite and strictly within (0, 1)".to_owned());
    }
    if solid.faces.is_empty() {
        return Err("solid has no B-Rep faces to recognize".to_owned());
    }

    let (thickness_mm, walls) = detect_planar_walls(&solid.faces, options)?;
    if walls.is_empty() {
        return Err("no uniform-thickness planar sheet-metal walls detected".to_owned());
    }

    let bends = detect_cylindrical_bends(&solid.faces, &walls, thickness_mm, options);
    if bends.is_empty() {
        let max_span_mm = walls
            .iter()
            .flat_map(|w| {
                let mut mn = [f64::INFINITY; 3];
                let mut mx = [f64::NEG_INFINITY; 3];
                for p in &w.outer_loop_3d {
                    for k in 0..3 {
                        mn[k] = mn[k].min(p[k]);
                        mx[k] = mx[k].max(p[k]);
                    }
                }
                [mx[0] - mn[0], mx[1] - mn[1], mx[2] - mn[2]]
            })
            .fold(0.0_f64, f64::max);
        if thickness_mm > 6.0 || max_span_mm < 5.0 * thickness_mm {
            return Err(format!(
                "no bent sheet-metal geometry recognized (thickness={thickness_mm:.2}mm, max_span={max_span_mm:.2}mm, bends=0)"
            ));
        }
    }

    // Choose largest-area wall as root frame.
    let root_idx = walls
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.area_mm2.total_cmp(&b.area_mm2))
        .map(|(idx, _)| idx)
        .unwrap_or(0);

    let (root_u, root_v) = plane_basis(walls[root_idx].normal, &walls[root_idx].outer_loop_3d);
    let mut maps: HashMap<usize, WallFlatMap> = HashMap::new();
    let mut oriented_normals: HashMap<usize, [f64; 3]> = HashMap::new();
    oriented_normals.insert(root_idx, walls[root_idx].normal);
    maps.insert(
        root_idx,
        WallFlatMap {
            origin_3d: walls[root_idx].origin,
            u_axis_3d: root_u,
            v_axis_3d: root_v,
            origin_2d: [0.0, 0.0],
            u_axis_2d: [1.0, 0.0],
            v_axis_2d: [0.0, 1.0],
        },
    );

    let mut adj: HashMap<usize, Vec<(usize, &CylindricalBend)>> = HashMap::new();
    for bend in &bends {
        adj.entry(bend.wall_a).or_default().push((bend.wall_b, bend));
        adj.entry(bend.wall_b).or_default().push((bend.wall_a, bend));
    }

    let mut queue = VecDeque::new();
    queue.push_back(root_idx);
    let mut outer_contours: Vec<FlatPatternPolyline> = Vec::new();
    let mut hole_contours: Vec<FlatPatternPolyline> = Vec::new();
    let mut hole_circles: Vec<FlatPatternCircle> = Vec::new();
    let mut bend_lines: Vec<FlatPatternBendLine> = Vec::new();
    let mut used_bends: HashSet<(usize, usize)> = HashSet::new();

    append_wall_2d(
        &walls[root_idx],
        &maps[&root_idx],
        &mut outer_contours,
        &mut hole_contours,
        &mut hole_circles,
    );

    while let Some(curr) = queue.pop_front() {
        let (Some(curr_map), Some(curr_normal)) =
            (maps.get(&curr).copied(), oriented_normals.get(&curr).copied())
        else {
            continue;
        };
        if let Some(neighbors) = adj.get(&curr) {
            for &(next, bend) in neighbors {
                let key = if curr < next { (curr, next) } else { (next, curr) };
                if maps.contains_key(&next) || !used_bends.insert(key) {
                    continue;
                }
                let (tan_curr, outward_curr_3d, tan_next, inward_next_3d) =
                    if bend.wall_a == curr {
                        (
                            bend.tan_a_3d,
                            bend.outward_a_3d,
                            bend.tan_b_3d,
                            bend.inward_b_3d,
                        )
                    } else {
                        (
                            bend.tan_b_3d,
                            negate3(bend.inward_b_3d),
                            bend.tan_a_3d,
                            negate3(bend.outward_a_3d),
                        )
                    };
                // Determine bend side and propagate consistent sheet-side normal across chains.
                let r_curr = sub3(tan_curr, bend.axis_point);
                let r_next = sub3(tan_next, bend.axis_point);
                let sign_curr = dot3(r_curr, curr_normal);
                let bend_side = if sign_curr <= 0.0 {
                    SheetMetalBendSide::Up
                } else {
                    SheetMetalBendSide::Down
                };
                let next_raw_normal = walls[next].normal;
                let sign_next = dot3(r_next, next_raw_normal);
                let next_normal = if (sign_curr <= 0.0) == (sign_next <= 0.0) {
                    next_raw_normal
                } else {
                    negate3(next_raw_normal)
                };
                oriented_normals.insert(next, next_normal);

                // Project bend span onto `curr` tangent plane and trace exact [p0, p1].
                let span_a_len = dot3(sub3(bend.bend_span_start, bend.axis_point), bend.edge_dir);
                let span_b_len = dot3(sub3(bend.bend_span_end, bend.axis_point), bend.edge_dir);
                let edge_vec_curr = unit_or(bend.edge_dir, [1.0, 0.0, 0.0]);
                let p0_curr = add3(tan_curr, scale3(edge_vec_curr, span_a_len));
                let p1_curr = add3(tan_curr, scale3(edge_vec_curr, span_b_len));
                let p0_2d = curr_map.map_point(p0_curr);
                let p1_2d = curr_map.map_point(p1_curr);
                let edge_2d = normalize2([p1_2d[0] - p0_2d[0], p1_2d[1] - p0_2d[1]])
                    .unwrap_or_else(|| curr_map.map_dir(edge_vec_curr));
                let out_2d = curr_map.map_dir(outward_curr_3d);

                let center_offset = 0.5 * bend.bend_allowance_mm;
                bend_lines.push(FlatPatternBendLine {
                    feature_id: format!("brep_bend_{curr}_{next}"),
                    start_mm: [p0_2d[0] + out_2d[0] * center_offset, p0_2d[1] + out_2d[1] * center_offset],
                    end_mm: [p1_2d[0] + out_2d[0] * center_offset, p1_2d[1] + out_2d[1] * center_offset],
                    bend_side,
                    angle_deg: bend.angle_deg,
                    inner_radius_mm: bend.inner_radius_mm,
                    k_factor: options.k_factor,
                    bend_allowance_mm: bend.bend_allowance_mm,
                    bend_deduction_mm: bend.bend_deduction_mm,
                    is_curl: false,
                });

                let next_map = WallFlatMap {
                    origin_3d: add3(tan_next, scale3(edge_vec_curr, span_a_len)),
                    u_axis_3d: edge_vec_curr,
                    v_axis_3d: unit_or(inward_next_3d, [0.0, 1.0, 0.0]),
                    origin_2d: [
                        p0_2d[0] + out_2d[0] * bend.bend_allowance_mm,
                        p0_2d[1] + out_2d[1] * bend.bend_allowance_mm,
                    ],
                    u_axis_2d: edge_2d,
                    v_axis_2d: out_2d,
                };
                maps.insert(next, next_map);
                append_wall_2d(
                    &walls[next],
                    &next_map,
                    &mut outer_contours,
                    &mut hole_contours,
                    &mut hole_circles,
                );
                queue.push_back(next);
            }
        }
    }

    // Also include planar outer-boundary loops for bend faces as connecting rectangles
    // between tangent lines so outer profile covers the bend allowance zone seamlessly.
    let mut all_bbox_min = [f64::INFINITY; 2];
    let mut all_bbox_max = [f64::NEG_INFINITY; 2];
    for contour in &outer_contours {
        for p in &contour.points_mm {
            all_bbox_min[0] = all_bbox_min[0].min(p[0]);
            all_bbox_min[1] = all_bbox_min[1].min(p[1]);
            all_bbox_max[0] = all_bbox_max[0].max(p[0]);
            all_bbox_max[1] = all_bbox_max[1].max(p[1]);
        }
    }
    for bl in &bend_lines {
        for p in [bl.start_mm, bl.end_mm] {
            all_bbox_min[0] = all_bbox_min[0].min(p[0]);
            all_bbox_min[1] = all_bbox_min[1].min(p[1]);
            all_bbox_max[0] = all_bbox_max[0].max(p[0]);
            all_bbox_max[1] = all_bbox_max[1].max(p[1]);
        }
    }
    if !all_bbox_min[0].is_finite() || !all_bbox_max[0].is_finite() {
        return Err("failed to project any unfolded sheet-metal geometry".to_owned());
    }

    let flat_width_mm = (all_bbox_max[0] - all_bbox_min[0]).max(0.0);
    let flat_height_mm = (all_bbox_max[1] - all_bbox_min[1]).max(0.0);
    let wall_area: f64 = outer_contours
        .iter()
        .map(|c| signed_area_2d(&c.points_mm).abs())
        .sum();
    let bend_area: f64 = bend_lines
        .iter()
        .map(|bl| {
            let len = (bl.end_mm[0] - bl.start_mm[0]).hypot(bl.end_mm[1] - bl.start_mm[1]);
            len * bl.bend_allowance_mm
        })
        .sum();
    let hole_poly_area: f64 = hole_contours
        .iter()
        .map(|h| signed_area_2d(&h.points_mm).abs())
        .sum();
    let hole_circle_area: f64 = hole_circles
        .iter()
        .map(|c| std::f64::consts::PI * c.radius_mm * c.radius_mm)
        .sum();
    let flat_area_mm2 = (wall_area + bend_area - hole_poly_area - hole_circle_area).max(0.0);

    let mean_inner_radius = if bends.is_empty() {
        thickness_mm
    } else {
        bends.iter().map(|b| b.inner_radius_mm).sum::<f64>() / bends.len() as f64
    };

    let recognition = BRepSheetRecognition {
        detected_thickness_mm: thickness_mm,
        recognized_walls: walls.len(),
        recognized_bends: bends.len(),
        unfolded_walls: maps.len(),
        unvisited_walls: walls.len().saturating_sub(maps.len()),
    };

    let pattern = FlatPattern2D {
        thickness_mm,
        default_bend_radius_mm: mean_inner_radius.max(0.1),
        k_factor: options.k_factor,
        bbox_min_mm: all_bbox_min,
        bbox_max_mm: all_bbox_max,
        flat_width_mm,
        flat_height_mm,
        flat_area_mm2,
        outer_contours,
        hole_contours,
        hole_circles,
        bend_lines,
    };

    Ok((pattern, recognition))
}

/// Interference report for a 2D flat pattern's outer contours.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FlatPatternInterferenceReport {
    pub has_overlap: bool,
    pub has_edge_intersection: bool,
    pub overlapping_contour_pairs: Vec<(usize, usize)>,
    pub intersecting_segment_count: usize,
}

/// Emit rectangular bend-zone bridge quads (`width = bend_allowance_mm` centered on each
/// [`FlatPatternBendLine`], spanning `start_mm..end_mm`) so CAM/laser tools can merge walls
/// and bend strips cleanly.
pub fn stitch_flat_pattern_bend_bridges(pattern: &FlatPattern2D) -> Vec<FlatPatternPolyline> {
    let mut bridges = Vec::with_capacity(pattern.bend_lines.len());
    for bl in &pattern.bend_lines {
        let dx = bl.end_mm[0] - bl.start_mm[0];
        let dy = bl.end_mm[1] - bl.start_mm[1];
        let len = dx.hypot(dy);
        if !len.is_finite()
            || len <= 1e-6
            || !bl.bend_allowance_mm.is_finite()
            || bl.bend_allowance_mm <= 1e-6
        {
            continue;
        }
        let dir = [dx / len, dy / len];
        let perp = [-dir[1], dir[0]];
        let half_w = 0.5 * bl.bend_allowance_mm;
        let p0 = [
            bl.start_mm[0] - perp[0] * half_w,
            bl.start_mm[1] - perp[1] * half_w,
        ];
        let p1 = [
            bl.end_mm[0] - perp[0] * half_w,
            bl.end_mm[1] - perp[1] * half_w,
        ];
        let p2 = [
            bl.end_mm[0] + perp[0] * half_w,
            bl.end_mm[1] + perp[1] * half_w,
        ];
        let p3 = [
            bl.start_mm[0] + perp[0] * half_w,
            bl.start_mm[1] + perp[1] * half_w,
        ];
        bridges.push(FlatPatternPolyline {
            points_mm: vec![p0, p1, p2, p3],
            closed: true,
            is_hole: false,
        });
    }
    bridges
}

/// Verify that `pattern.outer_contours` neither overlap in interior (> 0.05 mm boundary tolerance)
/// nor contain non-adjacent segment crossings.
pub fn check_flat_pattern_self_intersection(
    pattern: &FlatPattern2D,
) -> FlatPatternInterferenceReport {
    const BOUNDARY_TOL_MM: f64 = 0.05;
    const SEG_END_TOL_MM: f64 = 1e-3;

    let clean_contours: Vec<(Vec<[f64; 2]>, bool)> = pattern
        .outer_contours
        .iter()
        .map(|c| (clean_polyline_points(&c.points_mm, c.closed), c.closed))
        .collect();

    let mut overlapping_contour_pairs = Vec::new();
    let mut intersecting_segment_count = 0usize;

    // 1. Check non-adjacent segment crossings within each contour.
    for (pts, closed) in &clean_contours {
        let segs = polyline_segments(pts, *closed);
        let n = segs.len();
        for a in 0..n {
            for b in (a + 1)..n {
                if are_adjacent_segments(a, b, n, *closed) {
                    continue;
                }
                if segment_proper_intersection(segs[a], segs[b], SEG_END_TOL_MM).is_some()
                    || collinear_segments_overlap(segs[a], segs[b], BOUNDARY_TOL_MM)
                {
                    intersecting_segment_count += 1;
                }
            }
        }
    }

    // 2. Check cross-contour segment crossings and polygon interior overlaps.
    for i in 0..clean_contours.len() {
        let (pts_a, closed_a) = &clean_contours[i];
        let segs_a = polyline_segments(pts_a, *closed_a);
        for (j, (pts_b, closed_b)) in clean_contours.iter().enumerate().skip(i + 1) {
            let segs_b = polyline_segments(pts_b, *closed_b);
            let mut crossings = Vec::new();
            for &sa in &segs_a {
                for &sb in &segs_b {
                    if let Some(point) = segment_proper_intersection(sa, sb, SEG_END_TOL_MM) {
                        intersecting_segment_count += 1;
                        crossings.push(SegmentCrossing {
                            seg_a: sa,
                            seg_b: sb,
                            point,
                        });
                    }
                }
            }
            if *closed_a
                && *closed_b
                && polygons_overlap_interior(pts_a, pts_b, &crossings, BOUNDARY_TOL_MM)
            {
                overlapping_contour_pairs.push((i, j));
            }
        }
    }

    FlatPatternInterferenceReport {
        has_overlap: !overlapping_contour_pairs.is_empty(),
        has_edge_intersection: intersecting_segment_count > 0,
        overlapping_contour_pairs,
        intersecting_segment_count,
    }
}

pub(crate) fn point_to_segment_dist_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 1e-12 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let proj = [a[0] + t * dx, a[1] + t * dy];
    (p[0] - proj[0]).hypot(p[1] - proj[1])
}

fn clean_polyline_points(pts: &[[f64; 2]], closed: bool) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if !p[0].is_finite() || !p[1].is_finite() {
            continue;
        }
        if out
            .last()
            .is_some_and(|prev| (prev[0] - p[0]).hypot(prev[1] - p[1]) <= 1e-6)
        {
            continue;
        }
        out.push(p);
    }
    if closed
        && out.len() >= 2
        && let (Some(&first), Some(&last)) = (out.first(), out.last())
        && (first[0] - last[0]).hypot(first[1] - last[1]) <= 1e-6
    {
        out.pop();
    }
    out
}

fn polyline_segments(pts: &[[f64; 2]], closed: bool) -> Vec<([f64; 2], [f64; 2])> {
    if pts.len() < 2 {
        return Vec::new();
    }
    let count = if closed && pts.len() >= 3 {
        pts.len()
    } else {
        pts.len() - 1
    };
    (0..count)
        .map(|i| (pts[i], pts[(i + 1) % pts.len()]))
        .filter(|&(a, b)| (b[0] - a[0]).hypot(b[1] - a[1]) > 1e-6)
        .collect()
}

fn are_adjacent_segments(a: usize, b: usize, n: usize, closed: bool) -> bool {
    if a == b {
        return true;
    }
    if closed && n >= 3 {
        (a + 1) % n == b || (b + 1) % n == a
    } else {
        a + 1 == b || b + 1 == a
    }
}

fn segment_proper_intersection(
    (a0, a1): ([f64; 2], [f64; 2]),
    (b0, b1): ([f64; 2], [f64; 2]),
    end_tol_mm: f64,
) -> Option<[f64; 2]> {
    if a0[0].max(a1[0]) < b0[0].min(b1[0]) - 1e-6
        || b0[0].max(b1[0]) < a0[0].min(a1[0]) - 1e-6
        || a0[1].max(a1[1]) < b0[1].min(b1[1]) - 1e-6
        || b0[1].max(b1[1]) < a0[1].min(a1[1]) - 1e-6
    {
        return None;
    }
    let da = [a1[0] - a0[0], a1[1] - a0[1]];
    let db = [b1[0] - b0[0], b1[1] - b0[1]];
    let len_a = da[0].hypot(da[1]);
    let len_b = db[0].hypot(db[1]);
    if len_a <= 1e-6 || len_b <= 1e-6 {
        return None;
    }
    let denom = da[0] * db[1] - da[1] * db[0];
    if denom.abs() <= 1e-9 * len_a * len_b {
        return None;
    }
    let r = [b0[0] - a0[0], b0[1] - a0[1]];
    let t = (r[0] * db[1] - r[1] * db[0]) / denom;
    let u = (r[0] * da[1] - r[1] * da[0]) / denom;
    if t * len_a > end_tol_mm
        && (1.0 - t) * len_a > end_tol_mm
        && u * len_b > end_tol_mm
        && (1.0 - u) * len_b > end_tol_mm
    {
        Some([a0[0] + t * da[0], a0[1] + t * da[1]])
    } else {
        None
    }
}

fn collinear_segments_overlap(
    (a0, a1): ([f64; 2], [f64; 2]),
    (b0, b1): ([f64; 2], [f64; 2]),
    tol_mm: f64,
) -> bool {
    let da = [a1[0] - a0[0], a1[1] - a0[1]];
    let db = [b1[0] - b0[0], b1[1] - b0[1]];
    let len_a = da[0].hypot(da[1]);
    let len_b = db[0].hypot(db[1]);
    if len_a <= 1e-6 || len_b <= 1e-6 {
        return false;
    }
    let cross = da[0] * db[1] - da[1] * db[0];
    if cross.abs() > 1e-7 * len_a * len_b {
        return false;
    }
    let dir_a = [da[0] / len_a, da[1] / len_a];
    let perp_dist = ((b0[0] - a0[0]) * dir_a[1] - (b0[1] - a0[1]) * dir_a[0]).abs();
    if perp_dist > 1e-4 {
        return false;
    }
    let u0 = (b0[0] - a0[0]) * dir_a[0] + (b0[1] - a0[1]) * dir_a[1];
    let u1 = (b1[0] - a0[0]) * dir_a[0] + (b1[1] - a0[1]) * dir_a[1];
    let lo = 0.0_f64.max(u0.min(u1));
    let hi = len_a.min(u0.max(u1));
    hi - lo > tol_mm
}

fn poly_bbox_2d(pts: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
    let mut mn = [f64::INFINITY; 2];
    let mut mx = [f64::NEG_INFINITY; 2];
    for &p in pts {
        mn[0] = mn[0].min(p[0]);
        mn[1] = mn[1].min(p[1]);
        mx[0] = mx[0].max(p[0]);
        mx[1] = mx[1].max(p[1]);
    }
    (mn, mx)
}

fn point_in_polygon_2d(p: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let a = poly[i];
        let b = poly[j];
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x_intersect = (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0];
            if p[0] < x_intersect {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn point_to_loop_dist_2d(p: [f64; 2], poly: &[[f64; 2]]) -> f64 {
    let n = poly.len();
    if n < 2 {
        return f64::INFINITY;
    }
    let mut best = f64::INFINITY;
    for i in 0..n {
        best = best.min(point_to_segment_dist_2d(p, poly[i], poly[(i + 1) % n]));
    }
    best
}

fn strictly_inside_polygon_2d(p: [f64; 2], poly: &[[f64; 2]], boundary_tol_mm: f64) -> bool {
    point_in_polygon_2d(p, poly) && point_to_loop_dist_2d(p, poly) > boundary_tol_mm
}

fn polygon_centroid_2d(poly: &[[f64; 2]]) -> [f64; 2] {
    let n = poly.len() as f64;
    let sum = poly
        .iter()
        .fold([0.0, 0.0], |acc, p| [acc[0] + p[0], acc[1] + p[1]]);
    [sum[0] / n, sum[1] / n]
}

#[derive(Clone, Copy)]
struct SegmentCrossing {
    seg_a: ([f64; 2], [f64; 2]),
    seg_b: ([f64; 2], [f64; 2]),
    point: [f64; 2],
}

fn polygons_overlap_interior(
    poly_a: &[[f64; 2]],
    poly_b: &[[f64; 2]],
    crossings: &[SegmentCrossing],
    boundary_tol_mm: f64,
) -> bool {
    if poly_a.len() < 3
        || poly_b.len() < 3
        || signed_area_2d(poly_a).abs() <= 1e-6
        || signed_area_2d(poly_b).abs() <= 1e-6
    {
        return false;
    }
    let (min_a, max_a) = poly_bbox_2d(poly_a);
    let (min_b, max_b) = poly_bbox_2d(poly_b);
    let ox0 = min_a[0].max(min_b[0]);
    let oy0 = min_a[1].max(min_b[1]);
    let ox1 = max_a[0].min(max_b[0]);
    let oy1 = max_a[1].min(max_b[1]);
    if ox1 - ox0 <= boundary_tol_mm || oy1 - oy0 <= boundary_tol_mm {
        return false;
    }

    let both_strictly_inside = |p: [f64; 2]| {
        strictly_inside_polygon_2d(p, poly_a, boundary_tol_mm)
            && strictly_inside_polygon_2d(p, poly_b, boundary_tol_mm)
    };

    if both_strictly_inside(polygon_centroid_2d(poly_a))
        || both_strictly_inside(polygon_centroid_2d(poly_b))
    {
        return true;
    }

    for poly in [poly_a, poly_b] {
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            let mid = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
            if both_strictly_inside(mid) {
                return true;
            }
            if let Some(dir) = normalize2([b[0] - a[0], b[1] - a[1]]) {
                let perp = [-dir[1], dir[0]];
                for offset in [boundary_tol_mm + 0.01, -boundary_tol_mm - 0.01, 0.25, -0.25] {
                    let probe = [mid[0] + perp[0] * offset, mid[1] + perp[1] * offset];
                    if both_strictly_inside(probe) {
                        return true;
                    }
                }
            }
        }
    }

    for &SegmentCrossing {
        seg_a: (a0, a1),
        seg_b: (b0, b1),
        point: hit,
    } in crossings
    {
        if let (Some(da), Some(db)) = (
            normalize2([a1[0] - a0[0], a1[1] - a0[1]]),
            normalize2([b1[0] - b0[0], b1[1] - b0[1]]),
        ) {
            for diag in [
                [da[0] + db[0], da[1] + db[1]],
                [da[0] - db[0], da[1] - db[1]],
                [-da[0] + db[0], -da[1] + db[1]],
                [-da[0] - db[0], -da[1] - db[1]],
            ] {
                if let Some(u) = normalize2(diag) {
                    let probe = [
                        hit[0] + u[0] * (boundary_tol_mm + 0.02),
                        hit[1] + u[1] * (boundary_tol_mm + 0.02),
                    ];
                    if both_strictly_inside(probe) {
                        return true;
                    }
                }
            }
        }
    }

    for gx in 1..=9 {
        let fx = f64::from(gx) / 10.0;
        let x = ox0 + (ox1 - ox0) * fx;
        for gy in 1..=9 {
            let fy = f64::from(gy) / 10.0;
            let y = oy0 + (oy1 - oy0) * fy;
            if both_strictly_inside([x, y]) {
                return true;
            }
        }
    }

    false
}

fn detect_planar_walls(
    faces: &[BRepFace],
    options: &BRepUnfoldOptions,
) -> Result<(f64, Vec<PlanarWall>), String> {
    let candidates: Vec<(usize, &BRepFace)> = faces
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.surface_type == SurfaceType::Plane && f.area_mm2 >= 0.5 && f.outer_loop.len() >= 3
        })
        .collect();

    if candidates.len() < 2 {
        return Err("solid has fewer than two significant planar faces".to_owned());
    }

    #[derive(Clone, Copy)]
    struct PairCandidate {
        i: usize,
        j: usize,
        thickness: f64,
        score: f64,
    }

    let mut pairs = Vec::new();
    for a in 0..candidates.len() {
        let (idx_a, fa) = candidates[a];
        let Some(na) = normalize3(fa.normal_hint) else {
            continue;
        };
        for &(idx_b, fb) in &candidates[(a + 1)..] {
            let Some(nb) = normalize3(fb.normal_hint) else {
                continue;
            };
            if dot3(na, nb) > -0.985 {
                continue;
            }
            let d = dot3(sub3(fa.center_hint, fb.center_hint), na);
            if !d.is_finite() || d < options.min_thickness_mm || d > options.max_thickness_mm {
                continue;
            }
            let overlap = projected_bbox_overlap_ratio(na, &fa.outer_loop, &fb.outer_loop);
            if overlap < 0.35 {
                continue;
            }
            let min_area = fa.area_mm2.min(fb.area_mm2);
            // Ignore microscopic boolean-root slivers (e.g. eps_root = 0.05 mm strips).
            if min_area < 2.0 * d && (min_in_plane_span(na, &fa.outer_loop) < 0.4 * d) {
                continue;
            }
            pairs.push(PairCandidate {
                i: idx_a,
                j: idx_b,
                thickness: d,
                score: min_area * overlap,
            });
        }
    }

    if pairs.is_empty() {
        return Err("no anti-parallel planar sheet pairs within thickness bounds".to_owned());
    }

    // Dominant sheet thickness maximizing total paired wall area.
    let mut best_t = pairs[0].thickness;
    let mut best_cluster_score = -1.0;
    for anchor in &pairs {
        let mut sum_score = 0.0;
        let mut weighted_t = 0.0;
        for cand in &pairs {
            if (cand.thickness - anchor.thickness).abs() <= options.thickness_tol_mm {
                sum_score += cand.score;
                weighted_t += cand.thickness * cand.score;
            }
        }
        if sum_score > best_cluster_score {
            best_cluster_score = sum_score;
            best_t = weighted_t / sum_score.max(1e-9);
        }
    }

    pairs.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut used_faces = HashSet::new();
    let mut walls: Vec<PlanarWall> = Vec::new();
    for pair in pairs {
        if (pair.thickness - best_t).abs() > options.thickness_tol_mm {
            continue;
        }
        if !used_faces.insert(pair.i) || !used_faces.insert(pair.j) {
            continue;
        }
        let fi = &faces[pair.i];
        let fj = &faces[pair.j];
        let primary = if fi.inner_loops.len() >= fj.inner_loops.len() {
            fi
        } else {
            fj
        };
        let normal = normalize3(primary.normal_hint).unwrap_or([0.0, 0.0, 1.0]);
        let origin = loop_centroid_3d(&primary.outer_loop);
        // Coplanar adjacent fragment (< 10% area of already accepted coplanar wall within 0.05mm): skip duplicate sliver.
        let is_coplanar_fragment = walls.iter().any(|w| {
            dot3(w.normal, normal).abs() > 0.999
                && dot3(sub3(origin, w.origin), w.normal).abs() <= 0.05
                && primary.area_mm2 < 0.1 * w.area_mm2
        });
        if is_coplanar_fragment {
            continue;
        }
        walls.push(PlanarWall {
            id: walls.len(),
            normal,
            origin,
            outer_loop_3d: primary.outer_loop.clone(),
            inner_loops_3d: primary.inner_loops.clone(),
            area_mm2: primary.area_mm2,
        });
    }

    Ok((best_t, walls))
}

fn detect_cylindrical_bends(
    faces: &[BRepFace],
    walls: &[PlanarWall],
    thickness_mm: f64,
    options: &BRepUnfoldOptions,
) -> Vec<CylindricalBend> {
    struct CylHit {
        axis_dir: [f64; 3],
        radius: f64,
        rad_a: [f64; 3],
        rad_b: [f64; 3],
        angle_deg: f64,
        span_start: [f64; 3],
        span_end: [f64; 3],
    }

    let mut cyl_hits = Vec::new();
    for face in faces {
        if face.surface_type != SurfaceType::Cylinder {
            continue;
        }
        let Some(radius) = face.radius_hint.filter(|r| r.is_finite() && *r > 1e-3) else {
            continue;
        };
        let Some(axis_dir) = normalize3(face.normal_hint) else {
            continue;
        };
        let axis_pt = face.center_hint;
        let pts = collect_face_sample_points(face);
        if pts.len() < 4 {
            continue;
        }
        let mut radials = Vec::with_capacity(pts.len());
        let mut s_min = f64::INFINITY;
        let mut s_max = f64::NEG_INFINITY;
        for &p in &pts {
            let rel = sub3(p, axis_pt);
            let s = dot3(rel, axis_dir);
            s_min = s_min.min(s);
            s_max = s_max.max(s);
            let perp = sub3(rel, scale3(axis_dir, s));
            if let Some(u) = normalize3(perp) {
                radials.push(u);
            }
        }
        if radials.len() < 3 || !s_min.is_finite() || (s_max - s_min) <= 1e-3 {
            continue;
        }
        let sum_rad = radials.iter().fold([0.0; 3], |acc, &r| add3(acc, r));
        let Some(mean_rad) = normalize3(sum_rad) else {
            continue;
        };
        let mut a_min = f64::INFINITY;
        let mut a_max = f64::NEG_INFINITY;
        let mut rad_min = mean_rad;
        let mut rad_max = mean_rad;
        for r in radials {
            let sin_a = dot3(cross3(mean_rad, r), axis_dir);
            let cos_a = dot3(mean_rad, r);
            let ang = sin_a.atan2(cos_a);
            if ang < a_min {
                a_min = ang;
                rad_min = r;
            }
            if ang > a_max {
                a_max = ang;
                rad_max = r;
            }
        }
        let angle_deg = (a_max - a_min).to_degrees();
        if !angle_deg.is_finite() || angle_deg < 5.0 || angle_deg > 179.0 {
            continue;
        }
        cyl_hits.push(CylHit {
            axis_dir,
            radius,
            rad_a: rad_min,
            rad_b: rad_max,
            angle_deg,
            span_start: add3(axis_pt, scale3(axis_dir, s_min)),
            span_end: add3(axis_pt, scale3(axis_dir, s_max)),
        });
    }

    let mut out = Vec::new();
    for wa_idx in 0..walls.len() {
        for wb_idx in (wa_idx + 1)..walls.len() {
            let wa = &walls[wa_idx];
            let wb = &walls[wb_idx];
            let cross_n = cross3(wa.normal, wb.normal);
            let Some(seam_dir) = normalize3(cross_n) else {
                continue;
            };
            let proximity_limit = thickness_mm + 2.0;

            let mut matching: Vec<&CylHit> = Vec::new();
            for hit in &cyl_hits {
                if dot3(hit.axis_dir, seam_dir).abs() < 0.96 {
                    continue;
                }
                let span_mid = scale3(add3(hit.span_start, hit.span_end), 0.5);
                let p_min_mid = add3(span_mid, scale3(hit.rad_a, hit.radius));
                let p_max_mid = add3(span_mid, scale3(hit.rad_b, hit.radius));
                let d_min_a = point_to_wall_slab_dist(p_min_mid, wa, thickness_mm);
                let d_min_b = point_to_wall_slab_dist(p_min_mid, wb, thickness_mm);
                let d_max_a = point_to_wall_slab_dist(p_max_mid, wa, thickness_mm);
                let d_max_b = point_to_wall_slab_dist(p_max_mid, wb, thickness_mm);
                let links = (d_min_a <= proximity_limit && d_max_b <= proximity_limit)
                    || (d_max_a <= proximity_limit && d_min_b <= proximity_limit);
                if links && point_to_wall_bbox_dist(&span_mid, wa) <= hit.radius + thickness_mm * 3.0 + 5.0 {
                    matching.push(hit);
                }
            }
            if matching.is_empty() {
                continue;
            }
            // Pick smallest radius as inner bend cylinder if inner/outer pair is present.
            matching.sort_by(|a, b| a.radius.total_cmp(&b.radius));
            let chosen = matching[0];
            let inner_radius_mm = if matching.len() >= 2
                && (matching.last().unwrap().radius - chosen.radius - thickness_mm).abs()
                    <= options.thickness_tol_mm
            {
                chosen.radius
            } else {
                // Single cylinder: fall back to positive cylindrical radius.
                chosen.radius.max(0.05)
            };

            let span_mid = scale3(add3(chosen.span_start, chosen.span_end), 0.5);
            let p_a0 = add3(span_mid, scale3(chosen.rad_a, chosen.radius));
            let p_b0 = add3(span_mid, scale3(chosen.rad_b, chosen.radius));
            let a_is_first = point_to_wall_slab_dist(p_a0, wa, thickness_mm)
                + point_to_wall_slab_dist(p_b0, wb, thickness_mm)
                <= point_to_wall_slab_dist(p_b0, wa, thickness_mm)
                    + point_to_wall_slab_dist(p_a0, wb, thickness_mm);
            let (tan_a_3d, rad_a_pt, tan_b_3d, rad_b_pt) = if a_is_first {
                (p_a0, chosen.rad_a, p_b0, chosen.rad_b)
            } else {
                (p_b0, chosen.rad_b, p_a0, chosen.rad_a)
            };

            let bend_tangent_at_a = cross3(chosen.axis_dir, rad_a_pt);
            let outward_a_raw = if dot3(sub3(tan_a_3d, wa.origin), bend_tangent_at_a) >= 0.0 {
                bend_tangent_at_a
            } else {
                negate3(bend_tangent_at_a)
            };
            let outward_a_3d =
                unit_or(reject_onto_plane(outward_a_raw, wa.normal), [1.0, 0.0, 0.0]);

            let bend_tangent_at_b = cross3(chosen.axis_dir, rad_b_pt);
            let inward_b_raw = if dot3(sub3(wb.origin, tan_b_3d), bend_tangent_at_b) >= 0.0 {
                bend_tangent_at_b
            } else {
                negate3(bend_tangent_at_b)
            };
            let inward_b_3d =
                unit_or(reject_onto_plane(inward_b_raw, wb.normal), [0.0, 1.0, 0.0]);

            let Ok(allowance) = compute_bend_allowance(
                thickness_mm,
                inner_radius_mm,
                chosen.angle_deg,
                options.k_factor,
            ) else {
                continue;
            };

            out.push(CylindricalBend {
                wall_a: wa.id,
                wall_b: wb.id,
                axis_point: span_mid,
                edge_dir: chosen.axis_dir,
                tan_a_3d,
                tan_b_3d,
                outward_a_3d,
                inward_b_3d,
                bend_span_start: chosen.span_start,
                bend_span_end: chosen.span_end,
                inner_radius_mm,
                angle_deg: chosen.angle_deg,
                bend_allowance_mm: allowance.bend_allowance_mm,
                bend_deduction_mm: allowance.bend_deduction_mm,
            });
        }
    }
    out
}

fn append_wall_2d(
    wall: &PlanarWall,
    map: &WallFlatMap,
    outer_contours: &mut Vec<FlatPatternPolyline>,
    hole_contours: &mut Vec<FlatPatternPolyline>,
    hole_circles: &mut Vec<FlatPatternCircle>,
) {
    let pts: Vec<[f64; 2]> = wall.outer_loop_3d.iter().map(|&p| map.map_point(p)).collect();
    if pts.len() >= 3 {
        outer_contours.push(FlatPatternPolyline {
            points_mm: pts,
            closed: true,
            is_hole: false,
        });
    }
    for (idx, inner) in wall.inner_loops_3d.iter().enumerate() {
        let pts_2d: Vec<[f64; 2]> = inner.iter().map(|&p| map.map_point(p)).collect();
        if let Some((center_mm, radius_mm)) = try_fit_circle_2d(&pts_2d) {
            hole_circles.push(FlatPatternCircle {
                center_mm,
                radius_mm,
                feature_id: format!("brep_wall_{}_hole_{idx}", wall.id),
            });
        } else if pts_2d.len() >= 3 {
            hole_contours.push(FlatPatternPolyline {
                points_mm: pts_2d,
                closed: true,
                is_hole: true,
            });
        }
    }
}

fn try_fit_circle_2d(pts: &[[f64; 2]]) -> Option<([f64; 2], f64)> {
    if pts.len() < 8 {
        return None;
    }
    let n = pts.len() as f64;
    let cx = pts.iter().map(|p| p[0]).sum::<f64>() / n;
    let cy = pts.iter().map(|p| p[1]).sum::<f64>() / n;
    let radii: Vec<f64> = pts.iter().map(|p| (p[0] - cx).hypot(p[1] - cy)).collect();
    let mean_r = radii.iter().sum::<f64>() / n;
    if !mean_r.is_finite() || mean_r <= 0.1 {
        return None;
    }
    let max_dev = radii
        .iter()
        .map(|r| (r - mean_r).abs())
        .fold(0.0_f64, f64::max);
    if max_dev <= mean_r * 0.05 + 0.02 {
        Some(([cx, cy], mean_r))
    } else {
        None
    }
}

fn collect_face_sample_points(face: &BRepFace) -> Vec<[f64; 3]> {
    if !face.outer_loop.is_empty() {
        return face.outer_loop.clone();
    }
    face.vertices
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect()
}

fn loop_centroid_3d(pts: &[[f64; 3]]) -> [f64; 3] {
    if pts.is_empty() {
        return [0.0, 0.0, 0.0];
    }
    let sum = pts.iter().fold([0.0, 0.0, 0.0], |acc, &p| add3(acc, p));
    scale3(sum, 1.0 / pts.len() as f64)
}

fn point_to_wall_slab_dist(p: [f64; 3], wall: &PlanarWall, thickness_mm: f64) -> f64 {
    let plane_dist = dot3(sub3(p, wall.origin), wall.normal).abs();
    let slab_gap = (plane_dist - thickness_mm).max(0.0);
    let edge_gap = point_to_loop_dist_3d(p, &wall.outer_loop_3d);
    slab_gap.hypot(edge_gap)
}

fn point_to_wall_bbox_dist(p: &[f64; 3], wall: &PlanarWall) -> f64 {
    point_to_loop_dist_3d(*p, &wall.outer_loop_3d)
}

fn point_to_loop_dist_3d(p: [f64; 3], loop_pts: &[[f64; 3]]) -> f64 {
    if loop_pts.is_empty() {
        return f64::INFINITY;
    }
    let mut best = f64::INFINITY;
    for i in 0..loop_pts.len() {
        let a = loop_pts[i];
        let b = loop_pts[(i + 1) % loop_pts.len()];
        let ab = sub3(b, a);
        let len2 = dot3(ab, ab);
        let t = if len2 > 1e-12 {
            (dot3(sub3(p, a), ab) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let proj = add3(a, scale3(ab, t));
        best = best.min(norm3(sub3(p, proj)));
    }
    best
}

fn plane_basis(normal: [f64; 3], outer: &[[f64; 3]]) -> ([f64; 3], [f64; 3]) {
    if outer.len() >= 2 {
        let mut best_edge = None;
        let mut best_len = 0.0;
        for i in 0..outer.len() {
            let a = outer[i];
            let b = outer[(i + 1) % outer.len()];
            let dir = reject_onto_plane(sub3(b, a), normal);
            let len = norm3(dir);
            if len > best_len {
                best_len = len;
                best_edge = Some(scale3(dir, 1.0 / len));
            }
        }
        if let Some(u) = best_edge {
            let v = unit_or(cross3(normal, u), [0.0, 1.0, 0.0]);
            return (u, v);
        }
    }
    let ref_vec = if normal[0].abs() < 0.8 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = unit_or(cross3(ref_vec, normal), [1.0, 0.0, 0.0]);
    let v = unit_or(cross3(normal, u), [0.0, 1.0, 0.0]);
    (u, v)
}

fn min_in_plane_span(normal: [f64; 3], loop_pts: &[[f64; 3]]) -> f64 {
    let (u, v) = plane_basis(normal, loop_pts);
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for &p in loop_pts {
        let x = dot3(p, u);
        let y = dot3(p, v);
        min[0] = min[0].min(x);
        min[1] = min[1].min(y);
        max[0] = max[0].max(x);
        max[1] = max[1].max(y);
    }
    (max[0] - min[0]).min(max[1] - min[1]).max(0.0)
}

fn projected_bbox_overlap_ratio(normal: [f64; 3], loop_a: &[[f64; 3]], loop_b: &[[f64; 3]]) -> f64 {
    let (u, v) = plane_basis(normal, loop_a);
    let bounds = |pts: &[[f64; 3]]| {
        let mut min = [f64::INFINITY; 2];
        let mut max = [f64::NEG_INFINITY; 2];
        for &p in pts {
            let x = dot3(p, u);
            let y = dot3(p, v);
            min[0] = min[0].min(x);
            min[1] = min[1].min(y);
            max[0] = max[0].max(x);
            max[1] = max[1].max(y);
        }
        (min, max)
    };
    let (min_a, max_a) = bounds(loop_a);
    let (min_b, max_b) = bounds(loop_b);
    let ox = (max_a[0].min(max_b[0]) - min_a[0].max(min_b[0])).max(0.0);
    let oy = (max_a[1].min(max_b[1]) - min_a[1].max(min_b[1])).max(0.0);
    let overlap_area = ox * oy;
    let area_a = ((max_a[0] - min_a[0]) * (max_a[1] - min_a[1])).max(1e-9);
    let area_b = ((max_b[0] - min_b[0]) * (max_b[1] - min_b[1])).max(1e-9);
    (overlap_area / area_a.min(area_b)).clamp(0.0, 1.0)
}

fn normalize2(v: [f64; 2]) -> Option<[f64; 2]> {
    let len = v[0].hypot(v[1]);
    (len.is_finite() && len > 1e-9).then_some([v[0] / len, v[1] / len])
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn negate3(a: [f64; 3]) -> [f64; 3] {
    [-a[0], -a[1], -a[2]]
}

fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn reject_onto_plane(v: [f64; 3], n: [f64; 3]) -> [f64; 3] {
    sub3(v, scale3(n, dot3(v, n)))
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = norm3(v);
    (len.is_finite() && len > 1e-9).then_some([v[0] / len, v[1] / len, v[2] / len])
}

fn unit_or(v: [f64; 3], fallback: [f64; 3]) -> [f64; 3] {
    normalize3(v).unwrap_or(fallback)
}
