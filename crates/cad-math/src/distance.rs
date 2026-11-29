//! Closest-point projections and squared distances in millimetres.

use crate::tolerance::ZERO_LENGTH_SQ_EPSILON;

const TRIANGLE_AREA_SQ_EPSILON: f64 = 1.0e-30;

/// Projects onto a 2D segment and returns its closest point and parameter in `[0, 1]`.
pub fn closest_point_on_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> ([f64; 2], f64) {
    closest_point_on_segment(p, a, b)
}

/// Returns the squared distance to a 2D segment.
pub fn point_segment_dist_sq_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    dist_sq(p, closest_point_on_segment_2d(p, a, b).0)
}

/// Projects onto a 3D segment and returns its closest point and parameter in `[0, 1]`.
pub fn closest_point_on_segment_3d(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> ([f64; 3], f64) {
    closest_point_on_segment(p, a, b)
}

/// Returns the squared distance to a 3D segment.
pub fn point_segment_dist_sq_3d(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    dist_sq(p, closest_point_on_segment_3d(p, a, b).0)
}

/// Projects onto a 3D triangle using Ericson's Voronoi regions.
/// Degenerate triangles are treated as the union of their three edges.
pub fn closest_point_on_triangle_3d(
    p: [f64; 3],
    a: [f64; 3],
    b: [f64; 3],
    c: [f64; 3],
) -> [f64; 3] {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let [ux, uy, uz] = ab;
    let [vx, vy, vz] = ac;
    let normal = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
    // Check before classifying regions, which assumes a non-degenerate triangle.
    let area_sq = dot(normal, normal);
    if area_sq <= TRIANGLE_AREA_SQ_EPSILON || !area_sq.is_finite() {
        return closest_point_on_triangle_edges(p, a, b, c);
    }

    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    let ab_denom = d1 - d3;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 && ab_denom > 0.0 {
        return add_scaled(a, ab, d1 / ab_denom);
    }

    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    let ac_denom = d2 - d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 && ac_denom > 0.0 {
        return add_scaled(a, ac, d2 / ac_denom);
    }

    let va = d3 * d6 - d5 * d4;
    let bc_from_b = d4 - d3;
    let bc_from_c = d5 - d6;
    let bc_denom = bc_from_b + bc_from_c;
    if va <= 0.0 && bc_from_b >= 0.0 && bc_from_c >= 0.0 && bc_denom > 0.0 {
        return add_scaled(b, sub(c, b), bc_from_b / bc_denom);
    }

    let denom = va + vb + vc;
    if denom <= TRIANGLE_AREA_SQ_EPSILON || !denom.is_finite() {
        return closest_point_on_triangle_edges(p, a, b, c);
    }
    let inv_denom = 1.0 / denom;
    let v = vb * inv_denom;
    let w = vc * inv_denom;
    std::array::from_fn(|i| a[i] + ab[i] * v + ac[i] * w)
}

/// Returns the squared distance to a 3D triangle.
pub fn point_triangle_dist_sq_3d(p: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    dist_sq(p, closest_point_on_triangle_3d(p, a, b, c))
}

fn closest_point_on_triangle_edges(p: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let mut best = closest_point_on_segment_3d(p, a, b).0;
    let mut best_dist_sq = dist_sq(p, best);
    for (start, end) in [(b, c), (c, a)] {
        let candidate = closest_point_on_segment_3d(p, start, end).0;
        let candidate_dist_sq = dist_sq(p, candidate);
        if candidate_dist_sq < best_dist_sq {
            best = candidate;
            best_dist_sq = candidate_dist_sq;
        }
    }
    best
}

fn closest_point_on_segment<const N: usize>(
    p: [f64; N],
    a: [f64; N],
    b: [f64; N],
) -> ([f64; N], f64) {
    let ab = sub(b, a);
    let len_sq = dot(ab, ab);
    if len_sq <= ZERO_LENGTH_SQ_EPSILON {
        return (a, 0.0);
    }
    let t = (dot(sub(p, a), ab) / len_sq).clamp(0.0, 1.0);
    (add_scaled(a, ab, t), t)
}

fn sub<const N: usize>(a: [f64; N], b: [f64; N]) -> [f64; N] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot<const N: usize>(a: [f64; N], b: [f64; N]) -> f64 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}

fn dist_sq<const N: usize>(a: [f64; N], b: [f64; N]) -> f64 {
    let delta = sub(a, b);
    dot(delta, delta)
}

fn add_scaled<const N: usize>(base: [f64; N], direction: [f64; N], t: f64) -> [f64; N] {
    std::array::from_fn(|i| base[i] + direction[i] * t)
}
