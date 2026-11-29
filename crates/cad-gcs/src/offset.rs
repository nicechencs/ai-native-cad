//! Analytic offsets of single closed contours made of segments and circular arcs.

use std::f64::consts::TAU;

use cad_math::tolerance::{LINEAR_TOLERANCE_MM, ZERO_AREA_EPSILON_MM2};
use cad_math::{add2, cross2, dot2, finite2, norm2, normalize2, scale2, sub2};
use thiserror::Error;

use crate::trim::{
    Arc2, Segment2, intersect_arc_arc, intersect_segment_arc, intersect_segment_segment,
};

const EPS: f64 = LINEAR_TOLERANCE_MM;
const ROUND_OFF: f64 = 32.0 * f64::EPSILON;

type Point = [f64; 2];

/// One directed edge of the contour. Arc angles are in radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OffsetCurve {
    Segment(Segment2),
    Arc(Arc2),
}

/// Treatment of exposed corners. Recessed corners trim to the intersection in either mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetJoin {
    /// Extend the adjacent supports to their local intersection.
    Miter,
    /// Insert a circular arc of radius `abs(distance)` centered at the original vertex.
    Arc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum OffsetError {
    #[error("offset distance must be finite")]
    InvalidDistance,
    #[error("expected a finite, ordered, closed contour with nonzero area")]
    InvalidContour,
    #[error("an offset edge or the entire contour collapsed")]
    Collapsed,
    #[error("the offset supports cannot be joined at a corner")]
    UnsupportedJoin,
    #[error("self-intersecting or overlapping contours are unsupported")]
    UnsupportedSelfIntersection,
}

/// Offsets one simple contour, preserving its traversal direction.
///
/// Distances are in millimetres. Positive distances grow the contour and negative distances
/// shrink it, in either winding.
/// Endpoints must connect within `LINEAR_TOLERANCE_MM`. Edges no longer than that tolerance
/// are removed when the remaining contour closes. A single arc with sweep `±2π` is a circle.
/// A zero distance validates and cleans the input. Offset topology changes that require
/// rebuilding the contour or returning multiple loops are outside this operation's scope.
///
/// # Errors
/// Returns [`OffsetError`] for invalid geometry, collapse, a corner without a local join,
/// or self-intersection of either the input or the offset.
pub fn offset_closed_contour(
    contour: &[OffsetCurve],
    distance: f64,
    join: OffsetJoin,
) -> Result<Vec<OffsetCurve>, OffsetError> {
    if !distance.is_finite() {
        return Err(OffsetError::InvalidDistance);
    }
    if !contour.iter().all(|edge| edge.is_valid()) || !is_closed(contour) {
        return Err(OffsetError::InvalidContour);
    }
    let mut source = contour.to_vec();
    source.retain(|edge| edge.length() > EPS);
    if !is_closed(&source) {
        return Err(OffsetError::InvalidContour);
    }
    check_intersections(&source)?;
    let area = signed_double_area(&source);
    if !area.is_finite() || area.abs() <= 2.0 * ZERO_AREA_EPSILON_MM2 {
        return Err(OffsetError::InvalidContour);
    }
    if distance == 0.0 {
        return Ok(source);
    }

    // A positive right offset is outward for a counterclockwise contour.
    let right = area.signum() * distance;
    let shifted = source
        .iter()
        .map(|&edge| edge.shifted(right))
        .collect::<Result<Vec<_>, _>>()?;
    if shifted.len() == 1 {
        return validate_result(shifted, area.signum());
    }

    let count = source.len();
    let joins = (0..count)
        .map(|i| {
            let next = (i + 1) % count;
            join_at(
                source[i],
                source[next],
                shifted[i],
                shifted[next],
                right,
                join,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = Vec::with_capacity(count);
    for (i, edge) in shifted.into_iter().enumerate() {
        let start = joins[(i + count - 1) % count].outgoing;
        if let Some(edge) = edge.with_endpoint_changes(start, joins[i].incoming)? {
            result.push(edge);
        }
        if let Some(arc) = joins[i].arc {
            result.push(OffsetCurve::Arc(arc));
        }
    }
    validate_result(result, area.signum())
}

fn validate_result(
    result: Vec<OffsetCurve>,
    winding: f64,
) -> Result<Vec<OffsetCurve>, OffsetError> {
    if !is_closed(&result) {
        return Err(OffsetError::Collapsed);
    }
    if !result.iter().all(|edge| edge.is_valid()) {
        return Err(OffsetError::UnsupportedJoin);
    }
    check_intersections(&result)?;
    let result_area = signed_double_area(&result);
    if !result_area.is_finite() {
        return Err(OffsetError::UnsupportedJoin);
    }
    if result_area * winding <= 2.0 * ZERO_AREA_EPSILON_MM2 {
        return Err(OffsetError::Collapsed);
    }
    Ok(result)
}

impl OffsetCurve {
    /// Evaluate the edge at `t`, where 0 and 1 are the directed endpoints.
    pub fn point_at(self, t: f64) -> [f64; 2] {
        match self {
            Self::Segment(line) => line.point_at(t),
            Self::Arc(arc) => arc.point_at(t),
        }
    }

    fn length(self) -> f64 {
        match self {
            Self::Segment(line) => distance_between(line.start, line.end),
            Self::Arc(arc) => arc.radius * arc.sweep.abs(),
        }
    }

    fn is_valid(self) -> bool {
        let parameters_valid = match self {
            Self::Segment(line) => finite2(line.start) && finite2(line.end),
            Self::Arc(arc) => {
                finite2(arc.center)
                    && arc.radius.is_finite()
                    && arc.radius > 0.0
                    && arc.start_angle.is_finite()
                    && arc.sweep.is_finite()
                    && arc.sweep.abs() <= TAU
            }
        };
        parameters_valid
            && self.length().is_finite()
            && finite2(self.point_at(0.0))
            && finite2(self.point_at(1.0))
    }

    fn tangent(self, t: f64) -> Option<Point> {
        match self {
            Self::Segment(line) => normalize2(sub2(line.end, line.start)).ok(),
            Self::Arc(arc) => {
                let (sin, cos) = arc.sweep.mul_add(t, arc_start_angle(arc)).sin_cos();
                Some(scale2([-sin, cos], arc.sweep.signum()))
            }
        }
    }

    fn shifted(self, right: f64) -> Result<Self, OffsetError> {
        let shifted = match self {
            Self::Segment(line) => {
                let [x, y] = self.tangent(0.0).ok_or(OffsetError::InvalidContour)?;
                let delta = scale2([y, -x], right);
                Self::Segment(Segment2 {
                    start: add2(line.start, delta),
                    end: add2(line.end, delta),
                })
            }
            Self::Arc(arc) => {
                let radius = arc.radius + right * arc.sweep.signum();
                if radius <= 0.0 || radius * arc.sweep.abs() <= EPS {
                    return Err(OffsetError::Collapsed);
                }
                Self::Arc(Arc2 { radius, ..arc })
            }
        };
        if !shifted.is_valid() {
            return Err(OffsetError::UnsupportedJoin);
        }
        if shifted.length() <= EPS {
            return Err(OffsetError::Collapsed);
        }
        Ok(shifted)
    }

    // Signed travel along the support, relative to the specified original endpoint.
    fn endpoint_change(self, t: f64, point: Point) -> Option<f64> {
        let tangent = self.tangent(t)?;
        Some(match self {
            Self::Segment(_) => dot2(sub2(point, self.point_at(t)), tangent),
            Self::Arc(arc) => {
                let angle = arc.sweep.mul_add(t, arc_start_angle(arc));
                let (sin, cos) = angle.sin_cos();
                let radial = [cos, sin];
                let target = sub2(point, arc.center);
                cross2(radial, target).atan2(dot2(radial, target)) * arc.radius * arc.sweep.signum()
            }
        })
    }

    fn with_endpoint_changes(self, start: f64, end: f64) -> Result<Option<Self>, OffsetError> {
        let length = self.length() + end - start;
        if length < -EPS {
            return Err(OffsetError::Collapsed);
        }
        if length <= EPS {
            return Ok(None);
        }
        let edge = match self {
            Self::Segment(line) => {
                let tangent = self.tangent(0.0).ok_or(OffsetError::Collapsed)?;
                Self::Segment(Segment2 {
                    start: add2(line.start, scale2(tangent, start)),
                    end: add2(line.end, scale2(tangent, end)),
                })
            }
            Self::Arc(arc) => {
                let sweep = arc.sweep + (end - start) / arc.radius * arc.sweep.signum();
                if sweep.abs() >= TAU {
                    return Err(OffsetError::UnsupportedSelfIntersection);
                }
                Self::Arc(Arc2 {
                    start_angle: arc_start_angle(arc) + start / arc.radius * arc.sweep.signum(),
                    sweep,
                    ..arc
                })
            }
        };
        Ok(Some(edge))
    }

    fn support(self) -> Option<Support> {
        match self {
            Self::Segment(line) => Some(Support::Line(line.start, self.tangent(0.0)?)),
            Self::Arc(arc) => Some(Support::Circle(arc.center, arc.radius)),
        }
    }

    // Called only for probes on coincident supports.
    fn contains_interior_on_support(self, point: Point) -> bool {
        let start = self.point_at(0.0);
        let end = self.point_at(1.0);
        if distance_between(point, start) <= EPS || distance_between(point, end) <= EPS {
            return false;
        }
        match self {
            Self::Segment(line) => {
                let Some(direction) = self.tangent(0.0) else {
                    return false;
                };
                let along = dot2(sub2(point, line.start), direction);
                along > 0.0 && along < self.length()
            }
            Self::Arc(arc) => {
                let (sin, cos) = arc.start_angle.sin_cos();
                let radial = [cos, sin];
                let target = sub2(point, arc.center);
                let angle = cross2(radial, target).atan2(dot2(radial, target));
                (angle * arc.sweep.signum()).rem_euclid(TAU) < arc.sweep.abs()
            }
        }
    }
}

fn arc_start_angle(arc: Arc2) -> f64 {
    // Match Arc2::point_at when adding a sweep to a large start angle.
    if arc.start_angle.abs() <= TAU {
        arc.start_angle
    } else {
        let (sin, cos) = arc.start_angle.sin_cos();
        sin.atan2(cos)
    }
}

fn distance_between(a: Point, b: Point) -> f64 {
    norm2(sub2(a, b))
}

fn is_closed(contour: &[OffsetCurve]) -> bool {
    !contour.is_empty()
        && contour.iter().enumerate().all(|(i, edge)| {
            distance_between(
                edge.point_at(1.0),
                contour[(i + 1) % contour.len()].point_at(0.0),
            ) <= EPS
        })
}

fn signed_double_area(contour: &[OffsetCurve]) -> f64 {
    let origin = contour[0].point_at(0.0);
    contour
        .iter()
        .map(|edge| {
            let chord = cross2(
                sub2(edge.point_at(0.0), origin),
                sub2(edge.point_at(1.0), origin),
            );
            let OffsetCurve::Arc(arc) = edge else {
                return chord;
            };
            // Integrate the circular segment between the arc and its chord.
            let sweep = arc.sweep;
            let circular_segment = if sweep.abs() < 1.0e-3 {
                let squared = sweep * sweep;
                sweep * squared * (1.0 / 6.0 - squared / 120.0)
            } else {
                sweep - sweep.sin()
            };
            chord + arc.radius * (arc.radius * circular_segment)
        })
        .sum()
}

#[derive(Default)]
struct Join {
    incoming: f64,
    outgoing: f64,
    arc: Option<Arc2>,
}

fn join_at(
    source_in: OffsetCurve,
    source_out: OffsetCurve,
    incoming: OffsetCurve,
    outgoing: OffsetCurve,
    right: f64,
    style: OffsetJoin,
) -> Result<Join, OffsetError> {
    let a = source_in.tangent(1.0).ok_or(OffsetError::InvalidContour)?;
    let b = source_out.tangent(0.0).ok_or(OffsetError::InvalidContour)?;
    let sine = cross2(a, b);
    let cosine = dot2(a, b);
    let tip = incoming.point_at(1.0);
    let tail = outgoing.point_at(0.0);
    if sine.abs() <= ROUND_OFF {
        if cosine > 0.0 && distance_between(tip, tail) <= EPS {
            return Ok(Join::default());
        }
        // An exact reversal has no unique local side or round sweep.
        return Err(OffsetError::UnsupportedJoin);
    }
    let exposed = sine.signum() == right.signum();
    if exposed && style == OffsetJoin::Arc {
        let center = source_in.point_at(1.0);
        let [x, y] = scale2([a[1], -a[0]], right.signum());
        let sweep = sine.atan2(cosine);
        let radius = right.abs();
        let arc = (radius * sweep.abs() > EPS).then_some(Arc2 {
            center,
            radius,
            start_angle: y.atan2(x),
            sweep,
        });
        return Ok(Join {
            arc,
            ..Join::default()
        });
    }

    let a = incoming.support().ok_or(OffsetError::Collapsed)?;
    let b = outgoing.support().ok_or(OffsetError::Collapsed)?;
    let sense = if exposed { 1.0 } else { -1.0 };
    support_intersections(a, b)
        .points()
        .filter_map(|point| {
            let i = incoming.endpoint_change(1.0, point)?;
            let o = outgoing.endpoint_change(0.0, point)?;
            (i.is_finite() && o.is_finite() && sense * i >= -EPS && sense * o <= EPS).then_some(
                Join {
                    incoming: i,
                    outgoing: o,
                    arc: None,
                },
            )
        })
        .min_by(|a, b| {
            (a.incoming.abs() + a.outgoing.abs()).total_cmp(&(b.incoming.abs() + b.outgoing.abs()))
        })
        .ok_or(OffsetError::UnsupportedJoin)
}

fn check_intersections(contour: &[OffsetCurve]) -> Result<(), OffsetError> {
    if contour.len() > 1
        && contour
            .iter()
            .any(|edge| matches!(edge, OffsetCurve::Arc(arc) if arc.sweep.abs() == TAU))
    {
        return Err(OffsetError::UnsupportedSelfIntersection);
    }
    for (i, &a) in contour.iter().enumerate() {
        let support_a = a.support().ok_or(OffsetError::InvalidContour)?;
        for (j, &b) in contour.iter().enumerate().skip(i + 1) {
            let support_b = b.support().ok_or(OffsetError::InvalidContour)?;
            let adjacent = |point, end: OffsetCurve, start: OffsetCurve| {
                distance_between(point, end.point_at(1.0)) <= EPS
                    && distance_between(point, start.point_at(0.0)) <= EPS
            };
            let allowed_contact = |point| {
                (j == i + 1 && adjacent(point, a, b))
                    || (i == 0 && j == contour.len() - 1 && adjacent(point, b, a))
            };
            // Trim reports overlap boundaries. Also check interiors so adjacent
            // curves with only shared endpoints cannot hide a coincident overlap.
            let overlap = support_a.coincides_with(support_b)
                && [(a, b), (b, a)].into_iter().any(|(edge, other)| {
                    [0.0, 0.5, 1.0]
                        .into_iter()
                        .any(|t| other.contains_interior_on_support(edge.point_at(t)))
                });
            let hits = match (a, b) {
                (OffsetCurve::Segment(a), OffsetCurve::Segment(b)) => {
                    intersect_segment_segment(a, b)
                }
                (OffsetCurve::Arc(a), OffsetCurve::Arc(b)) => intersect_arc_arc(a, b),
                (OffsetCurve::Segment(line), OffsetCurve::Arc(arc))
                | (OffsetCurve::Arc(arc), OffsetCurve::Segment(line)) => {
                    intersect_segment_arc(line, arc)
                }
            };
            if overlap || hits.iter().any(|hit| !allowed_contact(hit.point)) {
                return Err(OffsetError::UnsupportedSelfIntersection);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Support {
    Line(Point, Point), // origin and unit direction
    Circle(Point, f64),
}

impl Support {
    fn coincides_with(self, other: Self) -> bool {
        match (self, other) {
            (Self::Line(a, u), Self::Line(b, v)) => {
                cross2(u, v).abs() <= ROUND_OFF && cross2(sub2(b, a), u).abs() <= EPS
            }
            (Self::Circle(a, ra), Self::Circle(b, rb)) => {
                distance_between(a, b) + (ra - rb).abs() <= EPS
            }
            _ => false,
        }
    }
}

enum Intersections {
    None,
    One(Point),
    Two(Point, Point),
}

impl Intersections {
    fn points(self) -> impl Iterator<Item = Point> {
        match self {
            Self::None => [None, None],
            Self::One(point) => [Some(point), None],
            Self::Two(a, b) => [Some(a), Some(b)],
        }
        .into_iter()
        .flatten()
        .filter(|&point| finite2(point))
    }
}

fn support_intersections(a: Support, b: Support) -> Intersections {
    match (a, b) {
        (Support::Line(a, u), Support::Line(b, v)) => {
            let delta = sub2(b, a);
            let denominator = cross2(u, v);
            if denominator.abs() > ROUND_OFF {
                Intersections::One(add2(a, scale2(u, cross2(delta, v) / denominator)))
            } else {
                Intersections::None
            }
        }
        (Support::Line(origin, dir), Support::Circle(center, radius))
        | (Support::Circle(center, radius), Support::Line(origin, dir)) => {
            let normal = [-dir[1], dir[0]];
            let height = cross2(dir, sub2(center, origin));
            let foot = sub2(center, scale2(normal, height));
            let gap = radius - height.abs();
            let round_off = ROUND_OFF * radius.max(height.abs());
            if gap < -round_off {
                Intersections::None
            } else if gap <= round_off {
                Intersections::One(foot)
            } else {
                let spread = gap.sqrt() * (radius + height.abs()).sqrt();
                Intersections::Two(
                    add2(foot, scale2(dir, spread)),
                    sub2(foot, scale2(dir, spread)),
                )
            }
        }
        (Support::Circle(a, ra), Support::Circle(b, rb)) => {
            let delta = sub2(b, a);
            let distance = norm2(delta);
            let difference = ra - rb;
            let round_off = ROUND_OFF * ra.max(rb).max(distance);
            if distance <= round_off {
                return Intersections::None;
            }
            let outer_gap = ra + rb - distance;
            let inner_gap = distance - difference.abs();
            if outer_gap < -round_off || inner_gap < -round_off {
                return Intersections::None;
            }
            let direction = delta.map(|x| x / distance);
            let along = 0.5 * (distance + (difference / distance) * (ra + rb));
            let foot = add2(a, scale2(direction, along));
            if outer_gap <= round_off || inner_gap <= round_off {
                return Intersections::One(foot);
            }
            // The triangle altitude from the circle intersection to the line of centers.
            let spread = 0.5
                * outer_gap.sqrt()
                * (1.0 + (ra + rb) / distance).sqrt()
                * inner_gap.sqrt()
                * (1.0 + difference.abs() / distance).sqrt();
            let normal = [-direction[1], direction[0]];
            Intersections::Two(
                add2(foot, scale2(normal, spread)),
                sub2(foot, scale2(normal, spread)),
            )
        }
    }
}
