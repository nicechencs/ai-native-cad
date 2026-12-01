//! Stage 2: 3D-to-2D visibility classification combining HLR curve proximity
//! with a fast 3D mesh ray-occlusion oracle (so AnalyticKernel fallback views
//! also distinguish visible vs hidden features).

use cad_kernel_occt::SolidShape;
use cad_math::{add3, cross3, dot3, norm3, normalize3, scale3, sub3};

use super::extract::{LinearSpanProbe, RequirementGeometry, axis_idx};
use super::obstacle::{Point2, point_segment_distance_sq};
use crate::drawing_sheet::views::ProjectedViewContext;

const EPS: f64 = 1.0e-9;

/// Visibility state of a 3D feature as observed from a projected drawing view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisibilityClass {
    SectionCutVisible,
    FullyVisible,
    SilhouetteVisible,
    Hidden,
    ClippedOut,
}

impl VisibilityClass {
    pub(crate) fn score(self) -> f64 {
        match self {
            Self::SectionCutVisible => 1.08,
            Self::FullyVisible => 1.00,
            Self::SilhouetteVisible => 0.85,
            Self::Hidden => 0.15,
            Self::ClippedOut => 0.0,
        }
    }

    pub(crate) fn is_visible(self) -> bool {
        matches!(
            self,
            Self::SectionCutVisible | Self::FullyVisible | Self::SilhouetteVisible
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct Tri3 {
    a: [f64; 3],
    b: [f64; 3],
    c: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
    centroid: [f64; 3],
}

#[derive(Debug, Clone, Copy)]
struct OracleBvhNode {
    min: [f64; 3],
    max: [f64; 3],
    /// For leaf (`tri_count > 0`): start index into `tris`.
    /// For interior (`tri_count == 0`): right child index (`left` is `node_idx + 1`).
    first_or_right: u32,
    tri_count: u32,
}

/// BVH-accelerated 3D triangle mesh occlusion tester built from `SolidShape`.
/// Immutable and `Send + Sync` for lock-free multi-core visibility queries.
pub(crate) struct SolidVisibilityOracle {
    tris: Vec<Tri3>,
    nodes: Vec<OracleBvhNode>,
}

const ORACLE_LEAF_MAX_TRIS: usize = 8;

impl SolidVisibilityOracle {
    pub(crate) fn new(solid: &SolidShape) -> Self {
        let mut tris = Vec::new();
        for face in &solid.faces {
            let verts = face.vertices.as_chunks::<3>().0;
            for idx in face.indices.chunks_exact(3) {
                let (i0, i1, i2) = (idx[0] as usize, idx[1] as usize, idx[2] as usize);
                if i0 >= verts.len() || i1 >= verts.len() || i2 >= verts.len() {
                    continue;
                }
                let (a, b, c) = (verts[i0], verts[i1], verts[i2]);
                let min = [
                    a[0].min(b[0]).min(c[0]),
                    a[1].min(b[1]).min(c[1]),
                    a[2].min(b[2]).min(c[2]),
                ];
                let max = [
                    a[0].max(b[0]).max(c[0]),
                    a[1].max(b[1]).max(c[1]),
                    a[2].max(b[2]).max(c[2]),
                ];
                let centroid = [
                    (a[0] + b[0] + c[0]) / 3.0,
                    (a[1] + b[1] + c[1]) / 3.0,
                    (a[2] + b[2] + c[2]) / 3.0,
                ];
                tris.push(Tri3 {
                    a,
                    b,
                    c,
                    min,
                    max,
                    centroid,
                });
            }
        }
        let mut nodes = Vec::new();
        if !tris.is_empty() {
            nodes.reserve(tris.len() / 2 + 1);
            let len = tris.len();
            build_oracle_bvh(&mut tris, &mut nodes, 0, len);
        }
        Self { tris, nodes }
    }

    /// True if a ray starting just in front of `point` toward `view_normal` hits
    /// solid material (meaning `point` is occluded from the camera).
    pub(crate) fn is_occluded(&self, point: [f64; 3], view_normal: [f64; 3]) -> bool {
        self.is_occluded_with_section(point, view_normal, None)
    }

    /// Section-aware occlusion test: ignores triangles strictly on the clipped-away
    /// camera side of `section_plane = Some((origin_mm, plane_normal))`.
    pub(crate) fn is_occluded_with_section(
        &self,
        point: [f64; 3],
        view_normal: [f64; 3],
        section_plane: Option<([f64; 3], [f64; 3])>,
    ) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let Ok(dir) = normalize3(view_normal) else {
            return false;
        };
        let origin = add3(point, scale3(dir, 0.12));
        let mut stack = [0usize; 64];
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let idx = stack[sp];
            let node = self.nodes[idx];
            if ray_misses_aabb(origin, dir, node.min, node.max) {
                continue;
            }
            if node.tri_count > 0 {
                let start = node.first_or_right as usize;
                let end = start + node.tri_count as usize;
                for tri in &self.tris[start..end] {
                    if ray_misses_aabb(origin, dir, tri.min, tri.max) {
                        continue;
                    }
                    if let Some(t) = ray_hits_triangle(origin, dir, tri.a, tri.b, tri.c)
                        && t > 0.05
                    {
                        if let Some((sec_origin, sec_normal)) = section_plane {
                            let hit = add3(origin, scale3(dir, t));
                            if dot3(sub3(hit, sec_origin), sec_normal) > 0.05 {
                                continue;
                            }
                        }
                        return true;
                    }
                }
            } else {
                let left = idx + 1;
                let right = node.first_or_right as usize;
                if sp + 2 <= stack.len() {
                    stack[sp] = right;
                    stack[sp + 1] = left;
                    sp += 2;
                }
            }
        }
        false
    }
}

fn build_oracle_bvh(
    tris: &mut [Tri3],
    nodes: &mut Vec<OracleBvhNode>,
    start: usize,
    end: usize,
) -> usize {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut cmin = [f64::INFINITY; 3];
    let mut cmax = [f64::NEG_INFINITY; 3];
    for tri in &tris[start..end] {
        for axis in 0..3 {
            min[axis] = min[axis].min(tri.min[axis]);
            max[axis] = max[axis].max(tri.max[axis]);
            cmin[axis] = cmin[axis].min(tri.centroid[axis]);
            cmax[axis] = cmax[axis].max(tri.centroid[axis]);
        }
    }
    let count = end - start;
    let node_idx = nodes.len();
    nodes.push(OracleBvhNode {
        min,
        max,
        first_or_right: start as u32,
        tri_count: count as u32,
    });
    if count <= ORACLE_LEAF_MAX_TRIS {
        return node_idx;
    }
    let extents = [cmax[0] - cmin[0], cmax[1] - cmin[1], cmax[2] - cmin[2]];
    let axis = if extents[0] >= extents[1] && extents[0] >= extents[2] {
        0
    } else if extents[1] >= extents[2] {
        1
    } else {
        2
    };
    if extents[axis] <= EPS {
        return node_idx;
    }
    let mid_idx = start + count / 2;
    tris[start..end].select_nth_unstable_by(count / 2, |a, b| {
        a.centroid[axis].total_cmp(&b.centroid[axis])
    });
    build_oracle_bvh(tris, nodes, start, mid_idx);
    let right_idx = build_oracle_bvh(tris, nodes, mid_idx, end);
    nodes[node_idx].first_or_right = right_idx as u32;
    nodes[node_idx].tri_count = 0;
    node_idx
}

/// Evaluate visibility of a single 3D sample point in one projected view.
pub(crate) fn classify_point_visibility(
    view: &ProjectedViewContext,
    point_3d: [f64; 3],
    oracle: &SolidVisibilityOracle,
) -> VisibilityClass {
    if view.is_section {
        if let (Some(plane_origin), Some(plane_normal)) =
            (view.section_plane_origin_mm, view.section_plane_normal)
        {
            if let Ok(n) = normalize3(plane_normal) {
                let signed = dot3(sub3(point_3d, plane_origin), n);
                if signed.abs() <= 0.45 {
                    return VisibilityClass::SectionCutVisible;
                }
                if signed > 0.45 {
                    return VisibilityClass::ClippedOut;
                }
            }
        }
    }

    let p2 = view.camera.project(point_3d);
    let tol_mm = (0.35 / view.scale.max(0.1)).clamp(0.18, 1.25);
    let tol_sq = tol_mm * tol_mm;

    let vis_d2 = min_dist_sq_to_paths(p2, &view.visible_paths)
        .min(min_dist_sq_to_loops(p2, &view.hatch_loops));
    let hid_d2 = min_dist_sq_to_paths(p2, &view.hidden_paths);

    // When exact HLR supplied both visible and hidden curves, trust HLR directly.
    if !view.hidden_paths.is_empty() {
        if vis_d2 <= tol_sq && vis_d2 <= hid_d2 + 1.0e-4 {
            return VisibilityClass::FullyVisible;
        }
        if hid_d2 <= tol_sq && vis_d2 > tol_sq * 2.0 {
            return VisibilityClass::Hidden;
        }
    }

    // Fallback or interior sample point: verify with 3D raycast toward the camera.
    if oracle.is_occluded(point_3d, view.camera.normal) {
        VisibilityClass::Hidden
    } else if vis_d2 <= tol_sq * 4.0 {
        VisibilityClass::FullyVisible
    } else {
        VisibilityClass::SilhouetteVisible
    }
}

/// Evaluate visibility of a 3D dimension requirement in a specific projected view.
pub(crate) fn classify_requirement_visibility(
    view: &ProjectedViewContext,
    geometry: &RequirementGeometry,
    oracle: &SolidVisibilityOracle,
) -> VisibilityClass {
    match geometry {
        RequirementGeometry::LinearSpan {
            p1_3d,
            p2_3d,
            probe,
            ..
        } => match probe {
            LinearSpanProbe::Envelope => VisibilityClass::FullyVisible,
            LinearSpanProbe::Endpoints => {
                let v1 = classify_point_visibility(view, *p1_3d, oracle);
                let v2 = classify_point_visibility(view, *p2_3d, oracle);
                combine_pair(v1, v2)
            }
            LinearSpanProbe::HolePosition {
                hole_axis,
                hole_radius_mm,
                hole_min_t,
                hole_max_t,
                hole_origin,
            } => {
                let axial_dot = dot3(*hole_axis, view.camera.normal).abs();
                if axial_dot >= 0.95 {
                    let near_t = if dot3(*hole_axis, view.camera.normal) >= 0.0 {
                        *hole_max_t
                    } else {
                        *hole_min_t
                    };
                    let near_end = add3(*hole_origin, scale3(*hole_axis, near_t));
                    classify_circle_rim_visibility(
                        view,
                        near_end,
                        *hole_axis,
                        *hole_radius_mm,
                        oracle,
                    )
                } else if view.is_section {
                    let mid = add3(
                        *hole_origin,
                        scale3(*hole_axis, 0.5 * (*hole_min_t + *hole_max_t)),
                    );
                    classify_point_visibility(view, mid, oracle)
                } else {
                    VisibilityClass::Hidden
                }
            }
            LinearSpanProbe::BossAxial {
                axis_dir,
                radius_mm,
            } => {
                let span_vec = sub3(*p2_3d, *p1_3d);
                let span_len = norm3(span_vec);
                let nudge = (span_len * 0.1).min(0.3);
                let axis_unit = normalize3(span_vec).unwrap_or(*axis_dir);
                let a_in = add3(*p1_3d, scale3(axis_unit, nudge));
                let b_in = sub3(*p2_3d, scale3(axis_unit, nudge));
                let radial_eye = sub3(
                    view.camera.normal,
                    scale3(*axis_dir, dot3(view.camera.normal, *axis_dir)),
                );
                let front_dir = normalize3(radial_eye).unwrap_or(view.camera.normal);
                let a_front = add3(a_in, scale3(front_dir, *radius_mm));
                let b_front = add3(b_in, scale3(front_dir, *radius_mm));
                combine_pair(
                    classify_point_visibility(view, a_front, oracle),
                    classify_point_visibility(view, b_front, oracle),
                )
            }
            LinearSpanProbe::PlanarStep {
                face_boundary_samples,
            } => {
                let mut best = VisibilityClass::Hidden;
                let mut clipped = 0usize;
                for &sample in face_boundary_samples {
                    let v = classify_point_visibility(view, sample, oracle);
                    if v == VisibilityClass::ClippedOut {
                        clipped += 1;
                    } else if v.score() > best.score() {
                        best = v;
                    }
                }
                if !face_boundary_samples.is_empty() && clipped == face_boundary_samples.len() {
                    VisibilityClass::ClippedOut
                } else {
                    best
                }
            }
        },
        RequirementGeometry::Diameter {
            center_3d,
            axis_dir,
            radius_mm,
            axial_span_mm,
            is_hole,
            ..
        } => {
            let axial_dot = dot3(*axis_dir, view.camera.normal).abs();
            // Circular view: probe rim points at the entry end facing the camera.
            if axial_dot >= 0.95 {
                let half = axial_span_mm * 0.5;
                let dir_toward_eye = if dot3(*axis_dir, view.camera.normal) >= 0.0 {
                    *axis_dir
                } else {
                    scale3(*axis_dir, -1.0)
                };
                let near_end = add3(*center_3d, scale3(dir_toward_eye, half));
                classify_circle_rim_visibility(view, near_end, *axis_dir, *radius_mm, oracle)
            } else {
                // Side / profile view: check silhouette points along wall.
                let perp = normalize3(cross3(*axis_dir, view.camera.normal)).unwrap_or(view.camera.x);
                let p_plus = add3(*center_3d, scale3(perp, *radius_mm));
                let p_minus = add3(*center_3d, scale3(perp, -*radius_mm));
                let v1 = classify_point_visibility(view, p_plus, oracle);
                let v2 = classify_point_visibility(view, p_minus, oracle);
                let combined = combine_pair(v1, v2);
                if *is_hole && combined == VisibilityClass::SilhouetteVisible {
                    // An internal bore viewed from the side is usually hidden unless sectioned.
                    if view.is_section {
                        VisibilityClass::SectionCutVisible
                    } else {
                        VisibilityClass::Hidden
                    }
                } else {
                    combined
                }
            }
        }
        RequirementGeometry::Radius { rim_point_3d, .. } => {
            classify_point_visibility(view, *rim_point_3d, oracle)
        }
        RequirementGeometry::Chamfer { anchor_3d, .. } => {
            classify_point_visibility(view, *anchor_3d, oracle)
        }
        RequirementGeometry::PitchCircle {
            center_3d,
            axis_dir,
            radius_mm,
            ..
        } => {
            let samples = circle_rim_samples(*center_3d, *axis_dir, *radius_mm);
            let visible = samples
                .into_iter()
                .filter(|&p| classify_point_visibility(view, p, oracle).is_visible())
                .count();
            if visible >= 2 {
                VisibilityClass::FullyVisible
            } else {
                VisibilityClass::Hidden
            }
        }
    }
}

/// True-shape geometric clarity score in `0.0..=1.0` (0.0 means geometrically
/// unsuitable or foreshortened in this view).
pub(crate) fn true_shape_score(
    view: &ProjectedViewContext,
    geometry: &RequirementGeometry,
) -> f64 {
    if view.is_isometric {
        return 0.0;
    }
    match geometry {
        RequirementGeometry::LinearSpan {
            p1_3d,
            p2_3d,
            measure_dir,
            witness_normal,
            probe,
            axis,
        } => {
            // Length direction must be perpendicular to camera normal (no foreshortening).
            if dot3(*measure_dir, view.camera.normal).abs() > 0.09 {
                return 0.0;
            }
            let p1 = view.camera.project(*p1_3d);
            let p2 = view.camera.project(*p2_3d);
            let span_2d = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
            if span_2d < 0.2 {
                return 0.0;
            }
            if let LinearSpanProbe::HolePosition { hole_axis, .. } = probe {
                return if dot3(*hole_axis, view.camera.normal).abs() >= 0.99 {
                    1.0
                } else if view.is_section {
                    0.90
                } else {
                    0.25
                };
            }
            let mut score = 0.85_f64;
            if let Some(wn) = witness_normal {
                // Edge-on planar face gives crisp witness lines.
                if dot3(*wn, view.camera.normal).abs() <= 0.12 {
                    score += 0.15;
                }
            } else if let Some(ax) = axis {
                let _ = axis_idx(*ax);
                score += 0.10;
            }
            score.min(1.0)
        }
        RequirementGeometry::Diameter {
            axis_dir,
            is_hole,
            ..
        } => {
            let align = dot3(*axis_dir, view.camera.normal).abs();
            if align >= 0.99 {
                // True circular view: ideal for hole and bolt-circle diameter callouts.
                1.0
            } else if align <= 0.09 {
                // Profile view: good for bosses/shafts or sectioned bores, weak for unsectioned holes.
                if view.is_section {
                    0.92
                } else if !*is_hole {
                    0.75
                } else {
                    0.30
                }
            } else {
                0.0
            }
        }
        RequirementGeometry::Radius { axis_dir, .. } => {
            if dot3(*axis_dir, view.camera.normal).abs() >= 0.99 {
                1.0
            } else {
                0.0
            }
        }
        RequirementGeometry::PitchCircle { axis_dir, .. } => {
            if dot3(*axis_dir, view.camera.normal).abs() >= 0.99 {
                1.0
            } else {
                0.0
            }
        }
        RequirementGeometry::Chamfer { face_normal, .. } => {
            if dot3(*face_normal, view.camera.normal).abs() <= 0.12 {
                1.0
            } else {
                0.0
            }
        }
    }
}

fn combine_pair(a: VisibilityClass, b: VisibilityClass) -> VisibilityClass {
    use VisibilityClass::*;
    match (a, b) {
        (ClippedOut, _) | (_, ClippedOut) => ClippedOut,
        (SectionCutVisible, SectionCutVisible)
        | (SectionCutVisible, FullyVisible)
        | (FullyVisible, SectionCutVisible) => SectionCutVisible,
        (FullyVisible, FullyVisible) => FullyVisible,
        (FullyVisible, SilhouetteVisible)
        | (SilhouetteVisible, FullyVisible)
        | (SilhouetteVisible, SilhouetteVisible) => SilhouetteVisible,
        _ => Hidden,
    }
}

fn classify_circle_rim_visibility(
    view: &ProjectedViewContext,
    center: [f64; 3],
    axis_dir: [f64; 3],
    radius: f64,
    oracle: &SolidVisibilityOracle,
) -> VisibilityClass {
    // Fast exact path when native OCCT analytic HLR supplied exact 2D circles/arcs.
    if !view.exact_circles.is_empty() {
        let c2 = view.camera.project(center);
        let mut matched_visible = false;
        let mut matched_hidden = false;
        for &(ec, er, hidden) in &view.exact_circles {
            if (ec[0] - c2[0]).hypot(ec[1] - c2[1]) <= 0.15 && (er - radius).abs() <= 0.15 {
                if hidden {
                    matched_hidden = true;
                } else {
                    matched_visible = true;
                }
            }
        }
        if matched_visible {
            return VisibilityClass::FullyVisible;
        }
        if matched_hidden {
            return VisibilityClass::Hidden;
        }
    }
    let samples = circle_rim_samples(center, axis_dir, radius);
    let mut vis_count = 0usize;
    let mut sec_count = 0usize;
    let mut clipped_count = 0usize;
    for s in samples {
        match classify_point_visibility(view, s, oracle) {
            VisibilityClass::SectionCutVisible => sec_count += 1,
            VisibilityClass::FullyVisible | VisibilityClass::SilhouetteVisible => vis_count += 1,
            VisibilityClass::ClippedOut => clipped_count += 1,
            VisibilityClass::Hidden => {}
        }
    }
    if sec_count >= 2 {
        VisibilityClass::SectionCutVisible
    } else if vis_count >= 2 {
        VisibilityClass::FullyVisible
    } else if clipped_count == samples.len() {
        VisibilityClass::ClippedOut
    } else {
        VisibilityClass::Hidden
    }
}

fn circle_rim_samples(center: [f64; 3], axis_dir: [f64; 3], radius: f64) -> [[f64; 3]; 4] {
    let helper = if axis_dir[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u = normalize3(cross3(helper, axis_dir)).unwrap_or([1.0, 0.0, 0.0]);
    let v = cross3(axis_dir, u);
    [
        add3(center, scale3(u, radius)),
        add3(center, scale3(u, -radius)),
        add3(center, scale3(v, radius)),
        add3(center, scale3(v, -radius)),
    ]
}

fn min_dist_sq_to_paths(point: Point2, paths: &[Vec<Point2>]) -> f64 {
    let mut best = f64::INFINITY;
    for path in paths {
        for seg in path.windows(2) {
            best = best.min(point_segment_distance_sq(point, seg[0], seg[1]));
        }
    }
    best
}

fn min_dist_sq_to_loops(point: Point2, loops: &[Vec<Point2>]) -> f64 {
    let mut best = f64::INFINITY;
    for ring in loops {
        if ring.len() < 2 {
            continue;
        }
        for i in 0..ring.len() {
            let a = ring[i];
            let b = ring[(i + 1) % ring.len()];
            best = best.min(point_segment_distance_sq(point, a, b));
        }
    }
    best
}

fn ray_misses_aabb(origin: [f64; 3], dir: [f64; 3], min: [f64; 3], max: [f64; 3]) -> bool {
    let mut tmin = 0.0_f64;
    let mut tmax = f64::INFINITY;
    for i in 0..3 {
        if dir[i].abs() <= EPS {
            if origin[i] < min[i] - 1.0e-6 || origin[i] > max[i] + 1.0e-6 {
                return true;
            }
        } else {
            let inv = 1.0 / dir[i];
            let mut t0 = (min[i] - origin[i]) * inv;
            let mut t1 = (max[i] - origin[i]) * inv;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmax < tmin {
                return true;
            }
        }
    }
    false
}

/// Möller–Trumbore ray-triangle intersection returning positive ray distance `t`.
fn ray_hits_triangle(
    origin: [f64; 3],
    dir: [f64; 3],
    v0: [f64; 3],
    v1: [f64; 3],
    v2: [f64; 3],
) -> Option<f64> {
    let e1 = sub3(v1, v0);
    let e2 = sub3(v2, v0);
    let h = cross3(dir, e2);
    let a = dot3(e1, h);
    if a.abs() <= EPS {
        return None;
    }
    let f = 1.0 / a;
    let s = sub3(origin, v0);
    let u = f * dot3(s, h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross3(s, e1);
    let v = f * dot3(dir, q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = f * dot3(e2, q);
    (t > EPS && norm3(e1) > EPS && norm3(e2) > EPS).then_some(t)
}
