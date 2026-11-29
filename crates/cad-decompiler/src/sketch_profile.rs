//! Recover editable sketch geometry from ordered planar boundary samples.

use cad_gcs::{
    Constraint, DofAnalysis, EdgeId, PointId, SketchGeom, SketchSystem, SolveStatus, analyze_dof,
};
use cad_ir::{
    LengthUnit, Quantity, SketchAnchor, SketchConstraint2D, SketchDimValue, SketchEntity2D,
    SketchEntityId, SketchPlaneSpec, SketchPointRef, SketchProfileLoop, StructuredSketch2D,
};
use serde::{Deserialize, Serialize};

use crate::aag::{Vec3, cross, dot, scale, sub, unit};

const RANK_TOL: f64 = 1e-8;
// Keep inferred relations within the evaluator's solve tolerance.
const RELATION_TOL: f64 = 1e-8;

/// Support for a circular span, normally obtained from its cylindrical sweep wall.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CircularRim {
    pub center_mm: Vec3,
    pub radius_mm: f64,
}

/// An ordered planar boundary. Circular supports, when provided, correspond to
/// spans from each sample to the next, including the implicit closing span.
#[derive(Debug, Clone, Copy)]
pub struct PlanarRim<'a> {
    pub points: &'a [Vec3],
    pub circular_spans: Option<&'a [Option<CircularRim>]>,
    pub is_outer: bool,
}

/// Geometry and the diagnostics of the independent solver constraints emitted into it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoveredSketchProfile {
    pub sketch: StructuredSketch2D,
    pub solver_constraints: Vec<Constraint>,
    pub variable_count: usize,
    pub equation_count: usize,
    pub jacobian_rank: usize,
    pub remaining_dof: usize,
}

/// Recover a sketch in a deterministic orthonormal frame on the supplied plane.
/// The first rim must be an outer boundary. Circular spans need ordered samples
/// spaced by less than half a turn so their sweep direction is unambiguous.
pub fn recover_sketch_profile(
    origin_mm: Vec3,
    normal: Vec3,
    rims: &[PlanarRim<'_>],
    tolerance_mm: f64,
) -> Option<RecoveredSketchProfile> {
    if !rims.first()?.is_outer || !tolerance_mm.is_finite() || tolerance_mm <= 0.0 {
        return None;
    }
    let normal = unit(normal)?;
    let reference = if normal[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let x_axis = unit(sub(reference, scale(normal, dot(reference, normal))))?;
    let y_axis = cross(normal, x_axis);
    let project = |p| {
        let relative = sub(p, origin_mm);
        let height = dot(relative, normal);
        (height.is_finite() && height.abs() <= tolerance_mm)
            .then(|| [dot(relative, x_axis), dot(relative, y_axis)])
    };
    let mut system = SketchSystem::new();
    let mut sketch = StructuredSketch2D::new(SketchPlaneSpec::Custom {
        origin_mm,
        normal,
        x_axis: Some(x_axis),
    });
    let mut candidates = Vec::new();
    for (index, rim) in rims.iter().enumerate() {
        let mut points = rim
            .points
            .iter()
            .copied()
            .map(project)
            .collect::<Option<Vec<_>>>()?;
        if points.len() > 1 && distance(points[0], *points.last()?) <= RELATION_TOL {
            points.pop();
        }
        if points.len() < 3 || signed_area(&points).abs() <= RELATION_TOL.powi(2) {
            return None;
        }
        let spans = if let Some(supports) = rim.circular_spans {
            if supports.len() != points.len() {
                return None;
            }
            supports
                .iter()
                .map(|support| match support {
                    Some(circle) if circle.radius_mm.is_finite() && circle.radius_mm > 0.0 => {
                        Some(Some((project(circle.center_mm)?, circle.radius_mm)))
                    }
                    None => Some(None),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?
        } else {
            vec![None; points.len()]
        };
        let pieces = make_pieces(&points, &spans, tolerance_mm)?;
        let mut lines = Vec::new();
        let mut anchors = Vec::new();
        let mut ids = Vec::new();
        for (i, piece) in pieces.into_iter().enumerate() {
            let id = format!("rim_{}_{}", index + 1, i + 1);
            let entity = match piece {
                Piece::Circle((center, radius)) => {
                    let edge = system.add_circle(center[0], center[1], radius, false);
                    if let SketchGeom::Circle { radius_fixed, .. } = &mut system.geoms[edge] {
                        *radius_fixed = false;
                    }
                    push_radius(&mut candidates, &id, edge, radius);
                    SketchEntity2D::Circle {
                        id: id.clone(),
                        center_mm: center,
                        radius_mm: radius,
                        construction: false,
                    }
                }
                Piece::Segment { start, end, arc } => {
                    let p1 = system.add_point(start[0], start[1], false);
                    let p2 = system.add_point(end[0], end[1], false);
                    anchors.push((id.clone(), p1, p2));
                    if let Some((center, ccw)) = arc {
                        let edge = system.add_arc_oriented(
                            p1,
                            p2,
                            Some((center[0], center[1])),
                            Some(ccw),
                        );
                        push_radius(&mut candidates, &id, edge, distance(start, center));
                        SketchEntity2D::Arc {
                            id: id.clone(),
                            center_mm: center,
                            start_mm: start,
                            end_mm: end,
                            ccw,
                            construction: false,
                        }
                    } else {
                        system.add_line(p1, p2);
                        lines.push(Line {
                            id: id.clone(),
                            p1,
                            p2,
                            delta: delta(start, end),
                        });
                        SketchEntity2D::Line {
                            id: id.clone(),
                            start_mm: start,
                            end_mm: end,
                            construction: false,
                        }
                    }
                }
            };
            sketch.entities.push(entity);
            ids.push(id);
        }
        for (i, (a, _, p1)) in anchors.iter().enumerate() {
            let (b, p2, _) = &anchors[(i + 1) % anchors.len()];
            let name = format!("{}_join", a);
            system.add_constraint(Constraint::Coincident {
                name: name.clone(),
                p1: *p1,
                p2: *p2,
            });
            sketch.constraints.push(SketchConstraint2D::Coincident {
                name: Some(name),
                a: anchor(a, SketchAnchor::End),
                b: anchor(b, SketchAnchor::Start),
            });
        }
        line_constraints(&lines, &mut candidates);
        sketch.profiles.push(SketchProfileLoop {
            id: format!("rim_{}", index + 1),
            entity_ids: ids,
            is_outer: rim.is_outer,
        });
    }

    // Keep topology first and retain geometric relations in discovery order. Each
    // optional relation has one equation; a relation is useful only if it adds rank.
    let mut analysis = analyze_dof(&system, RANK_TOL);
    retain_independent(&mut system, &mut sketch, &mut analysis, &candidates);
    if analysis.equation_count != analysis.jacobian_rank {
        return None;
    }
    if system.solve(0, 1e-6).status != SolveStatus::Converged {
        return None;
    }
    let remaining_dof = analysis.variable_count - analysis.jacobian_rank;
    sketch.remaining_dof = Some(u32::try_from(remaining_dof).ok()?);
    Some(RecoveredSketchProfile {
        sketch,
        solver_constraints: system.constraints,
        variable_count: analysis.variable_count,
        equation_count: analysis.equation_count,
        jacobian_rank: analysis.jacobian_rank,
        remaining_dof,
    })
}

fn retain_independent(
    system: &mut SketchSystem,
    sketch: &mut StructuredSketch2D,
    analysis: &mut DofAnalysis,
    candidates: &[Candidate],
) {
    if candidates.is_empty() {
        return;
    }
    let old_len = system.constraints.len();
    system
        .constraints
        .extend(candidates.iter().map(|(solver, _)| solver.clone()));
    let next = analyze_dof(system, RANK_TOL);
    if next.jacobian_rank == analysis.jacobian_rank + candidates.len() {
        sketch
            .constraints
            .extend(candidates.iter().map(|(_, ir)| ir.clone()));
        *analysis = next;
    } else {
        system.constraints.truncate(old_len);
        // Split only dependent batches, keeping the candidate priority order.
        if candidates.len() > 1 {
            let (first, second) = candidates.split_at(candidates.len() / 2);
            retain_independent(system, sketch, analysis, first);
            retain_independent(system, sketch, analysis, second);
        }
    }
}

type Point = [f64; 2];
type Circle = (Point, f64);
type Candidate = (Constraint, SketchConstraint2D);

enum Piece {
    Circle(Circle),
    Segment {
        start: Point,
        end: Point,
        arc: Option<(Point, bool)>,
    },
}

fn make_pieces(points: &[Point], spans: &[Option<Circle>], tolerance: f64) -> Option<Vec<Piece>> {
    let n = points.len();
    let start = (0..n).find(|&i| spans[i].is_none() || spans[i] != spans[(i + n - 1) % n]);
    let mut pieces = Vec::new();
    let mut consumed = 0;
    while consumed < n {
        let i = (start.unwrap_or(0) + consumed) % n;
        let a = points[i];
        let mut count = 1;
        let arc = if let Some((center, radius)) = spans[i] {
            let mut sweep = 0.0_f64;
            loop {
                let k = (i + count - 1) % n;
                let u = delta(center, points[k]);
                let v = delta(center, points[(k + 1) % n]);
                let angle = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]);
                if (u[0].hypot(u[1]) - radius).abs() > tolerance
                    || (v[0].hypot(v[1]) - radius).abs() > tolerance
                    || angle.abs() <= RELATION_TOL
                    || angle.abs() >= std::f64::consts::PI - RELATION_TOL
                    || (sweep != 0.0 && sweep.signum() != angle.signum())
                {
                    return None;
                }
                sweep += angle;
                if consumed + count == n || spans[(i + count) % n] != spans[i] {
                    break;
                }
                count += 1;
            }
            if count == n {
                return ((sweep.abs() - std::f64::consts::TAU).abs() <= RELATION_TOL * n as f64)
                    .then(|| vec![Piece::Circle((center, radius))]);
            }
            if sweep.abs() >= std::f64::consts::TAU {
                return None;
            }
            // The solver's arc equation requires both endpoints at the same radius.
            if (distance(center, a) - distance(center, points[(i + count) % n])).abs() > 1e-6 {
                return None;
            }
            Some((center, sweep > 0.0))
        } else {
            None
        };
        let end = points[(i + count) % n];
        if distance(a, end) <= RELATION_TOL {
            return None;
        }
        pieces.push(Piece::Segment { start: a, end, arc });
        consumed += count;
    }
    Some(pieces)
}

struct Line {
    id: SketchEntityId,
    p1: PointId,
    p2: PointId,
    delta: Point,
}

fn line_constraints(lines: &[Line], candidates: &mut Vec<Candidate>) {
    for line in lines {
        let [dx, dy] = line.delta;
        let entity = line.id.clone();
        let (p1, p2) = (line.p1, line.p2);
        if dy.abs() <= RELATION_TOL {
            let name = format!("{}_horizontal", entity);
            candidates.push((
                Constraint::Horizontal {
                    name: name.clone(),
                    p1,
                    p2,
                },
                SketchConstraint2D::Horizontal {
                    name: Some(name),
                    entity: entity.clone(),
                },
            ));
        }
        if dx.abs() <= RELATION_TOL {
            let name = format!("{}_vertical", entity);
            candidates.push((
                Constraint::Vertical {
                    name: name.clone(),
                    p1,
                    p2,
                },
                SketchConstraint2D::Vertical {
                    name: Some(name),
                    entity,
                },
            ));
        }
    }
    // Compare each line with the first matching line in each family. This avoids
    // filling the Jacobian with all pairwise duplicates on segmented rims.
    for (i, b) in lines.iter().enumerate() {
        let [bx, by] = b.delta;
        let bl = bx.hypot(by);
        for relation in ["parallel", "perpendicular", "equal"] {
            if let Some(a) = lines[..i].iter().find(|a| {
                let [ax, ay] = a.delta;
                let al = ax.hypot(ay);
                match relation {
                    "parallel" => (ax * by - ay * bx).abs() <= RELATION_TOL * al * bl,
                    "perpendicular" => (ax * bx + ay * by).abs() <= RELATION_TOL * al * bl,
                    _ => (al - bl).abs() <= RELATION_TOL,
                }
            }) {
                let name = format!("{}_{}_{relation}", a.id, b.id);
                let (a1, a2, b1, b2) = (a.p1, a.p2, b.p1, b.p2);
                let solver = match relation {
                    "parallel" => Constraint::Parallel {
                        name: name.clone(),
                        a1,
                        a2,
                        b1,
                        b2,
                    },
                    "perpendicular" => Constraint::Perpendicular {
                        name: name.clone(),
                        a1,
                        a2,
                        b1,
                        b2,
                    },
                    _ => Constraint::EqualLength {
                        name: name.clone(),
                        a1,
                        a2,
                        b1,
                        b2,
                    },
                };
                let (name, a, b) = (Some(name), a.id.clone(), b.id.clone());
                let ir = match relation {
                    "parallel" => SketchConstraint2D::Parallel { name, a, b },
                    "perpendicular" => SketchConstraint2D::Perpendicular { name, a, b },
                    _ => SketchConstraint2D::Equal { name, a, b },
                };
                candidates.push((solver, ir));
            }
        }
    }
    for line in lines {
        let name = format!("{}_length", line.id);
        let target = line.delta[0].hypot(line.delta[1]);
        candidates.push((
            Constraint::Distance {
                name: name.clone(),
                p1: line.p1,
                p2: line.p2,
                target,
            },
            SketchConstraint2D::Distance {
                name: Some(name),
                a: anchor(&line.id, SketchAnchor::Start),
                b: anchor(&line.id, SketchAnchor::End),
                value: length(target),
            },
        ));
    }
}

fn push_radius(
    candidates: &mut Vec<Candidate>,
    entity: &SketchEntityId,
    edge_id: EdgeId,
    target: f64,
) {
    let name = format!("{}_radius", entity);
    candidates.push((
        Constraint::Radius {
            name: name.clone(),
            edge_id,
            target,
        },
        SketchConstraint2D::Radius {
            name: Some(name),
            entity: entity.clone(),
            value: length(target),
        },
    ));
}

fn anchor(id: &SketchEntityId, kind: SketchAnchor) -> SketchPointRef {
    SketchPointRef::anchor(id.clone(), kind)
}

fn length(value: f64) -> SketchDimValue {
    SketchDimValue::quantity(Quantity::Length {
        value,
        unit: LengthUnit::Mm,
    })
}

fn delta(a: Point, b: Point) -> Point {
    [b[0] - a[0], b[1] - a[1]]
}

fn distance(a: Point, b: Point) -> f64 {
    let [x, y] = delta(a, b);
    x.hypot(y)
}

fn signed_area(points: &[Point]) -> f64 {
    let origin = points[0];
    points[1..]
        .windows(2)
        .map(|p| {
            let [ax, ay] = delta(origin, p[0]);
            let [bx, by] = delta(origin, p[1]);
            (ax * by - ay * bx) * 0.5
        })
        .sum()
}
