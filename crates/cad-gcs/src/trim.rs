//! Intersections and trimming for bounded 2D sketch curves.
//!
//! Curve parameters run from 0 (start) to 1 (end). Coordinates and radii are in
//! millimetres, and arc angles are in radians.

use std::f64::consts::TAU;

use cad_math::tolerance::{ANGULAR_TOLERANCE_RAD, LINEAR_TOLERANCE_MM, ZERO_LENGTH_EPSILON_MM};
use cad_math::{add2, cross2, dot2, finite2, norm2, scale2, sub2};

/// A directed, bounded line segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment2 {
    pub start: [f64; 2],
    pub end: [f64; 2],
}

impl Segment2 {
    /// Evaluate the segment at `t`, extrapolating outside `[0, 1]`.
    pub fn point_at(self, t: f64) -> [f64; 2] {
        if t == 0.0 {
            self.start
        } else if t == 1.0 {
            self.end
        } else {
            add2(self.start, scale2(sub2(self.end, self.start), t))
        }
    }

    /// Split at an interior `t`, provided both pieces are nondegenerate.
    pub fn split_at(self, t: f64) -> Option<(Self, Self)> {
        Some((self.trim(0.0, t)?, self.trim(t, 1.0)?))
    }

    /// Keep the nondegenerate subsegment from `t0` to `t1` in `[0, 1]`.
    pub fn trim(self, t0: f64, t1: f64) -> Option<Self> {
        if !valid_interval(t0, t1) {
            return None;
        }
        let piece = Self {
            start: self.point_at(t0),
            end: self.point_at(t1),
        };
        piece.axis()?;
        Some(piece)
    }

    /// Return the piece containing `pick_t`, using hit parameters and the curve
    /// endpoints as cuts. Hits can be unsorted; invalid hits are ignored. A
    /// pick exactly on an interior hit selects the piece after it.
    pub fn trim_between_hits(self, pick_t: f64, hit_ts: &[f64]) -> Option<Self> {
        let (t0, t1) = adjacent_interval(pick_t, hit_ts)?;
        self.trim(t0, t1)
    }

    fn axis(self) -> Option<([f64; 2], f64)> {
        let delta = sub2(self.end, self.start);
        let length = norm2(delta);
        (length.is_finite() && length > ZERO_LENGTH_EPSILON_MM)
            .then(|| (delta.map(|x| x / length), length))
    }
}

/// A circular arc of at most one full turn. Positive sweep is counterclockwise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Arc2 {
    pub center: [f64; 2],
    pub radius: f64,
    pub start_angle: f64,
    pub sweep: f64,
}

impl Arc2 {
    /// Evaluate the arc at `t`, extrapolating outside `[0, 1]`. A full turn
    /// returns exactly to its start at `t = 1`.
    pub fn point_at(self, t: f64) -> [f64; 2] {
        let t = if t == 1.0 && self.sweep.abs() == TAU {
            0.0
        } else {
            t
        };
        let (sin, cos) = self.angle_at(t).sin_cos();
        add2(self.center, scale2([cos, sin], self.radius))
    }

    /// Split at an interior `t`, provided both pieces are nondegenerate.
    pub fn split_at(self, t: f64) -> Option<(Self, Self)> {
        Some((self.trim(0.0, t)?, self.trim(t, 1.0)?))
    }

    /// Keep the nondegenerate subarc from `t0` to `t1` in `[0, 1]`.
    pub fn trim(self, t0: f64, t1: f64) -> Option<Self> {
        if !self.is_valid() || !valid_interval(t0, t1) {
            return None;
        }
        let piece = Self {
            start_angle: if t0 == 0.0 {
                self.start_angle
            } else {
                self.angle_at(t0)
            },
            sweep: self.sweep * (t1 - t0),
            ..self
        };
        piece.is_valid().then_some(piece)
    }

    /// Return the piece containing `pick_t`, using hit parameters and the curve
    /// endpoints as cuts. Hits can be unsorted; invalid hits are ignored. A
    /// pick exactly on an interior hit selects the piece after it.
    pub fn trim_between_hits(self, pick_t: f64, hit_ts: &[f64]) -> Option<Self> {
        let (t0, t1) = adjacent_interval(pick_t, hit_ts)?;
        self.trim(t0, t1)
    }

    fn angle_at(self, t: f64) -> f64 {
        // Reduce large angles so adding a small sweep does not lose it.
        let start = if self.start_angle.abs() <= TAU {
            self.start_angle
        } else {
            let (sin, cos) = self.start_angle.sin_cos();
            sin.atan2(cos)
        };
        self.sweep.mul_add(t, start)
    }

    fn is_valid(self) -> bool {
        let sweep = self.sweep.abs();
        valid_circle(self.center, self.radius)
            && self.start_angle.is_finite()
            && sweep <= TAU
            && sweep > ZERO_LENGTH_EPSILON_MM / self.radius
    }

    // Check the angular domain of a point on the supporting circle.
    fn parameter(self, point: [f64; 2]) -> Option<f64> {
        let radial = sub2(point, self.center);
        if !finite2(radial) || radial == [0.0, 0.0] {
            return None;
        }
        let angle = radial[1].atan2(radial[0]);
        let sweep = self.sweep.abs();
        let progress = ((angle - self.angle_at(0.0)) * self.sweep.signum()).rem_euclid(TAU);
        if sweep == TAU && (progress <= f64::EPSILON * TAU || TAU - progress <= f64::EPSILON * TAU)
        {
            return Some(0.0);
        }
        if progress <= sweep {
            return Some(progress / sweep);
        }

        let tolerance = ANGULAR_TOLERANCE_RAD.min(LINEAR_TOLERANCE_MM / self.radius);
        let from_start = TAU - progress;
        let from_end = progress - sweep;
        if from_start <= tolerance && from_start <= from_end {
            Some(0.0)
        } else if from_end <= tolerance {
            Some(1.0)
        } else {
            None
        }
    }
}

/// One intersection point and its parameters on the first and second inputs.
/// Parameters are clamped to `[0, 1]` when a hit is within endpoint tolerance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Intersection2 {
    pub point: [f64; 2],
    pub t_a: f64,
    pub t_b: f64,
}

/// Intersect two bounded segments, ordered along `a`. For collinear overlap,
/// return its distinct boundary points rather than its interior.
pub fn intersect_segment_segment(a: Segment2, b: Segment2) -> Vec<Intersection2> {
    let (Some((dir_a, len_a)), Some((dir_b, len_b))) = (a.axis(), b.axis()) else {
        return Vec::new();
    };
    let delta = sub2(b.start, a.start);
    let cross = cross2(dir_a, dir_b);
    let mut hits = Vec::new();

    if cross.abs() <= ANGULAR_TOLERANCE_RAD
        && [b.start, b.end]
            .into_iter()
            .all(|p| cross2(sub2(p, a.start), dir_a).abs() <= LINEAR_TOLERANCE_MM)
        && [a.start, a.end]
            .into_iter()
            .all(|p| cross2(sub2(p, b.start), dir_b).abs() <= LINEAR_TOLERANCE_MM)
    {
        // Some overlap boundaries may be endpoints of the first segment and
        // others endpoints of the second; check both sets.
        for (point, t_a) in [(a.start, 0.0), (a.end, 1.0)] {
            if let Some(t_b) = segment_parameter(dot2(sub2(point, b.start), dir_b), len_b)
                && norm2(sub2(point, b.point_at(t_b))) <= LINEAR_TOLERANCE_MM
            {
                hits.push(Intersection2 { point, t_a, t_b });
            }
        }
        for (point, t_b) in [(b.start, 0.0), (b.end, 1.0)] {
            if let Some(t_a) = segment_parameter(dot2(sub2(point, a.start), dir_a), len_a)
                && norm2(sub2(point, a.point_at(t_a))) <= LINEAR_TOLERANCE_MM
            {
                hits.push(Intersection2 { point, t_a, t_b });
            }
        }
    } else if cross != 0.0
        && let (Some(t_a), Some(t_b)) = (
            segment_parameter(cross2(delta, dir_b) / cross, len_a),
            segment_parameter(cross2(delta, dir_a) / cross, len_b),
        )
    {
        hits.push(Intersection2 {
            point: a.point_at(t_a),
            t_a,
            t_b,
        });
    }

    ordered_hits(hits)
}

/// Intersect a bounded segment and a circle, ordered along the segment.
/// The circle's `t_b` is the counterclockwise fraction of a turn from +X.
/// Tangency returns one hit.
pub fn intersect_segment_circle(
    segment: Segment2,
    center: [f64; 2],
    radius: f64,
) -> Vec<Intersection2> {
    ordered_hits(segment_circle_hits(segment, center, radius))
}

/// Intersect a bounded segment and a bounded arc, ordered along the segment.
pub fn intersect_segment_arc(segment: Segment2, arc: Arc2) -> Vec<Intersection2> {
    if !arc.is_valid() {
        return Vec::new();
    }
    ordered_hits(
        segment_circle_hits(segment, arc.center, arc.radius)
            .into_iter()
            .filter_map(|mut hit| {
                hit.t_b = arc.parameter(hit.point)?;
                Some(hit)
            })
            .collect(),
    )
}

/// Intersect two bounded arcs, ordered along `a`. For coincident supporting
/// circles, use endpoints of the bounded arcs as overlap boundaries; a full
/// circle has no boundary at its parameter seam.
pub fn intersect_arc_arc(a: Arc2, b: Arc2) -> Vec<Intersection2> {
    if !a.is_valid() || !b.is_valid() {
        return Vec::new();
    }
    let delta = sub2(b.center, a.center);
    let distance = norm2(delta);
    let mut hits = Vec::new();

    if distance + (a.radius - b.radius).abs() <= LINEAR_TOLERANCE_MM {
        if a.sweep.abs() < TAU {
            for t_a in [0.0, 1.0] {
                let point = a.point_at(t_a);
                if let Some(t_b) = b.parameter(point) {
                    hits.push(Intersection2 { point, t_a, t_b });
                }
            }
        }
        if b.sweep.abs() < TAU {
            for t_b in [0.0, 1.0] {
                let point = b.point_at(t_b);
                if let Some(t_a) = a.parameter(point) {
                    hits.push(Intersection2 { point, t_a, t_b });
                }
            }
        }
    } else if distance.is_finite() && distance > 0.0 {
        let radius_delta = (a.radius - b.radius).abs();
        let outer_gap = (distance - a.radius) - b.radius;
        let inner_gap = radius_delta - distance;
        // Roundoff in the center distance can otherwise turn exact tangency
        // into two widely separated hits on a large circle.
        let roundoff = (2.0 * f64::EPSILON) * distance;
        let tolerance = LINEAR_TOLERANCE_MM.max(roundoff);
        if outer_gap <= tolerance && inner_gap <= tolerance {
            let dir = delta.map(|x| x / distance);
            let (along, offset) = if outer_gap >= -roundoff || inner_gap >= -roundoff {
                let along = if inner_gap > outer_gap && a.radius < b.radius {
                    -a.radius
                } else {
                    a.radius
                };
                (along, 0.0)
            } else {
                // Scale the chord calculation, and factor the height to avoid
                // subtracting nearly equal squares near tangency.
                let scale = distance.max(a.radius).max(b.radius);
                let d = distance / scale;
                let sum = a.radius / scale + b.radius / scale;
                let ratio = radius_delta / distance;
                let along = (d + ((a.radius - b.radius) / distance) * sum) * 0.5 * scale;
                let offset = ((-outer_gap / scale) * (sum + d)).sqrt()
                    * ((-inner_gap / distance) * (1.0 + ratio)).sqrt()
                    * 0.5
                    * scale;
                (along, offset)
            };
            let base = add2(a.center, scale2(dir, along));
            let normal = [-dir[1], dir[0]];
            for signed_offset in [-offset, offset] {
                let point = add2(base, scale2(normal, signed_offset));
                if let (Some(t_a), Some(t_b)) = (a.parameter(point), b.parameter(point)) {
                    hits.push(Intersection2 { point, t_a, t_b });
                }
                if offset == 0.0 {
                    break;
                }
            }
        }
    }

    ordered_hits(hits)
}

fn segment_circle_hits(segment: Segment2, center: [f64; 2], radius: f64) -> Vec<Intersection2> {
    let Some((dir, length)) = segment.axis() else {
        return Vec::new();
    };
    if !valid_circle(center, radius) {
        return Vec::new();
    }
    let delta = sub2(center, segment.start);
    let along = dot2(delta, dir);
    let perpendicular = cross2(delta, dir).abs();
    let gap = perpendicular - radius;
    let roundoff = (2.0 * f64::EPSILON) * (delta[0] * dir[1]).abs().max((delta[1] * dir[0]).abs());
    if !gap.is_finite() || gap > LINEAR_TOLERANCE_MM.max(roundoff) {
        return Vec::new();
    }
    let offset = if gap >= -roundoff {
        0.0
    } else {
        // Equivalent to sqrt(radius² - perpendicular²).
        (-gap).sqrt() * radius.sqrt() * (1.0 + perpendicular / radius).sqrt()
    };
    let mut hits = Vec::new();
    for distance in [along - offset, along + offset] {
        if let Some(t_a) = segment_parameter(distance, length) {
            // Use the supporting line position so angular filtering still sees
            // the intersection even if the segment parameter was clamped.
            let point = add2(segment.start, scale2(dir, distance));
            let radial = sub2(point, center);
            let t_b = radial[1].atan2(radial[0]).rem_euclid(TAU) / TAU;
            hits.push(Intersection2 { point, t_a, t_b });
        }
        if offset == 0.0 {
            break;
        }
    }
    hits
}

fn ordered_hits(mut hits: Vec<Intersection2>) -> Vec<Intersection2> {
    hits.retain(|hit| finite2(hit.point));
    hits.sort_by(|a, b| a.t_a.total_cmp(&b.t_a).then(a.t_b.total_cmp(&b.t_b)));
    hits.dedup_by(|a, b| norm2(sub2(a.point, b.point)) <= LINEAR_TOLERANCE_MM);
    hits
}

fn segment_parameter(distance: f64, length: f64) -> Option<f64> {
    (distance >= -LINEAR_TOLERANCE_MM && distance - length <= LINEAR_TOLERANCE_MM)
        .then(|| (distance / length).clamp(0.0, 1.0))
}

fn valid_circle(center: [f64; 2], radius: f64) -> bool {
    finite2(center) && radius.is_finite() && radius > ZERO_LENGTH_EPSILON_MM
}

fn valid_interval(t0: f64, t1: f64) -> bool {
    0.0 <= t0 && t0 < t1 && t1 <= 1.0
}

fn adjacent_interval(pick_t: f64, hit_ts: &[f64]) -> Option<(f64, f64)> {
    if !(0.0..=1.0).contains(&pick_t) {
        return None;
    }
    let (mut before, mut after) = (0.0_f64, 1.0_f64);
    for &hit in hit_ts {
        if hit > 0.0 && hit < 1.0 {
            if hit <= pick_t {
                before = before.max(hit);
            } else {
                after = after.min(hit);
            }
        }
    }
    Some((before, after))
}
