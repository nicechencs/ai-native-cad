//! Deterministic queries over evaluated B-Rep faces and verification results.

use std::cmp::Ordering;
use std::f64::consts::TAU;

use cad_ir::{TriVerdict, VerificationLayer};
use cad_kernel_occt::{BRepFace, SolidShape, SurfaceType};
use serde::Serialize;

use crate::BranchVerificationOutcome;

type Point = [f64; 3];
type Point2 = [f64; 2];
pub(crate) const GEOMETRY_TOL_MM: f64 = 0.001;
pub(crate) const PARALLEL_TOL: f64 = 1e-6;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClearMountingRegion {
    pub face_id: String,
    pub position_mm: Point,
    pub normal: Point,
    pub clearance_mm: f64,
}

/// Sample a fixed grid on each qualifying face and return the clearest points.
/// Clearance is the minimum distance to all supplied boundary loops, including
/// the full circular envelope for cutout loops sampled on a circle.
pub fn query_clear_mounting_regions(
    solid: &SolidShape,
    target_normal: Point,
    min_wall_mm: f64,
    hole_diameter_mm: f64,
    max_candidates: usize,
) -> Vec<ClearMountingRegion> {
    let Some(target) = unit(target_normal) else {
        return Vec::new();
    };
    let required = hole_diameter_mm * 0.5 + min_wall_mm;
    if max_candidates == 0 || !required.is_finite() || min_wall_mm < 0.0 || hole_diameter_mm < 0.0 {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    for face in &solid.faces {
        let Some(plane) = Plane::from_face(face) else {
            continue;
        };
        if dot(plane.normal, target) < 0.95 {
            continue;
        }
        let Some(outer) = Boundary::new(&plane, &face.outer_loop) else {
            continue;
        };
        let Some(inner) = face
            .inner_loops
            .iter()
            .map(|rim| Boundary::new(&plane, rim))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let min: Point2 = std::array::from_fn(|i| {
            outer
                .points
                .iter()
                .map(|p| p[i])
                .fold(f64::INFINITY, f64::min)
        });
        let max: Point2 = std::array::from_fn(|i| {
            outer
                .points
                .iter()
                .map(|p| p[i])
                .fold(f64::NEG_INFINITY, f64::max)
        });
        if (0..2).any(|i| max[i] - min[i] <= required * 2.0) {
            continue;
        }
        let mut face_candidates = Vec::new();
        // Sample the feasible bounding rectangle, including its midpoint.
        for x in 1..32 {
            for y in 1..32 {
                let p = std::array::from_fn(|i| {
                    let fraction = f64::from([x, y][i]) / 32.0;
                    min[i] + required + (max[i] - min[i] - 2.0 * required) * fraction
                });
                if !outer.contains(p) {
                    continue;
                }
                let mut clearance = outer.distance(p);
                for rim in &inner {
                    if rim.contains(p) {
                        clearance = 0.0;
                        break;
                    }
                    clearance = clearance.min(rim.distance(p));
                    if let Some(circle) = rim.circle {
                        clearance = clearance.min(distance2(p, circle.center) - circle.radius);
                    }
                }
                if clearance > 0.0 && clearance >= required {
                    face_candidates.push(ClearMountingRegion {
                        face_id: face.face_id.clone(),
                        position_mm: plane.lift(p),
                        normal: plane.normal,
                        clearance_mm: clearance,
                    });
                }
            }
        }
        face_candidates.sort_by(|a, b| b.clearance_mm.total_cmp(&a.clearance_mm));
        candidates.extend(face_candidates.into_iter().take(max_candidates));
    }
    candidates.sort_by(|a, b| {
        b.clearance_mm
            .total_cmp(&a.clearance_mm)
            .then_with(|| a.face_id.cmp(&b.face_id))
    });
    candidates.truncate(max_candidates);
    candidates
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanarDatumFace {
    pub face_id: String,
    pub area_mm2: f64,
    pub normal: Point,
    pub origin_mm: Point,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CylindricalKind {
    Bore,
    Boss,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CylindricalInterface {
    pub face_id: String,
    pub kind: CylindricalKind,
    pub axis: Point,
    pub radius_mm: f64,
    pub origin_mm: Point,
    pub exact_interface: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CoaxialBoreGroup {
    pub axis: Point,
    pub origin_mm: Point,
    pub face_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoltHolePattern {
    pub face_id: String,
    pub center_mm: Point,
    pub axis: Point,
    pub pitch_circle_radius_mm: f64,
    pub hole_radius_mm: f64,
    pub hole_centers_mm: Vec<Point>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlanarHoleGroup {
    pub face_id: String,
    pub center_mm: Point,
    pub axis: Point,
    pub hole_radius_mm: f64,
    pub holes: Vec<PlanarHole>,
    pub pitch_circle_radius_mm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlanarHole {
    pub center_mm: Point,
    pub radius_mm: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MatingInterfaceSummary {
    pub planar_datums: Vec<PlanarDatumFace>,
    pub cylindrical_interfaces: Vec<CylindricalInterface>,
    pub coaxial_bore_groups: Vec<CoaxialBoreGroup>,
    pub bolt_hole_patterns: Vec<BoltHolePattern>,
}

pub fn query_mating_interfaces(solid: &SolidShape) -> MatingInterfaceSummary {
    let mut summary = MatingInterfaceSummary::default();
    let mut bore_groups: Vec<CoaxialBoreGroup> = Vec::new();
    for face in &solid.faces {
        if let Some(plane) = Plane::from_face(face) {
            summary.planar_datums.push(plane.datum(face));
            summary
                .bolt_hole_patterns
                .extend(bolt_patterns(face, &plane));
        }
        let Some(cylinder) = cylindrical_interface(face) else {
            continue;
        };
        if cylinder.kind == CylindricalKind::Bore {
            let matching = bore_groups.iter_mut().find(|group| {
                length(cross(group.axis, cylinder.axis)) <= PARALLEL_TOL
                    && length(cross(sub(cylinder.origin_mm, group.origin_mm), group.axis))
                        <= GEOMETRY_TOL_MM
            });
            if let Some(group) = matching {
                group.face_ids.push(cylinder.face_id.clone());
            } else {
                bore_groups.push(CoaxialBoreGroup {
                    axis: cylinder.axis,
                    origin_mm: cylinder.origin_mm,
                    face_ids: vec![cylinder.face_id.clone()],
                });
            }
        }
        summary.cylindrical_interfaces.push(cylinder);
    }
    summary.coaxial_bore_groups = bore_groups
        .into_iter()
        .filter(|group| group.face_ids.len() > 1)
        .collect();
    summary
}

pub(crate) fn cylindrical_interface(face: &BRepFace) -> Option<CylindricalInterface> {
    if face.surface_type != SurfaceType::Cylinder || !finite_point(face.center_hint) {
        return None;
    }
    let radius = face
        .radius_hint
        .filter(|radius| radius.is_finite() && *radius > 0.0)?;
    // Analytic cylinders supply corresponding points on their two end rings.
    // Native cylinders supply the axis in the exact surface descriptor.
    let axis = match &face.top_loop {
        Some(top) => unit(sub(*top.first()?, *face.outer_loop.first()?))?,
        None => unit(face.normal_hint)?,
    };
    let orientation = face
        .vertices
        .chunks_exact(3)
        .zip(face.normals.chunks_exact(3))
        .filter_map(|(point, normal)| {
            let offset = sub([point[0], point[1], point[2]], face.center_hint);
            let radial = unit(sub(offset, scale(axis, dot(offset, axis))))?;
            let surface_normal = unit([normal[0], normal[1], normal[2]])?;
            Some(dot(radial, surface_normal))
        })
        .find(|cosine| cosine.abs() > 0.75);
    let kind = match orientation {
        Some(cosine) if cosine < 0.0 => CylindricalKind::Bore,
        Some(_) => CylindricalKind::Boss,
        None => CylindricalKind::Unknown,
    };
    Some(CylindricalInterface {
        face_id: face.face_id.clone(),
        kind,
        axis,
        radius_mm: radius,
        origin_mm: face.center_hint,
        exact_interface: face.exact_interface,
    })
}

pub(crate) fn planar_interfaces(
    face: &BRepFace,
) -> Option<(PlanarDatumFace, Vec<PlanarHoleGroup>)> {
    let plane = Plane::from_face(face)?;
    let equal_holes = equal_radius_hole_loops(face, &plane);
    let mut groups = pcd_bolt_patterns(face, &plane, &equal_holes);
    let pcd_count = groups.len();
    for group in equal_holes {
        if group.len() < 2 {
            continue;
        }
        let hole_radius_mm = group[0].radius;
        if groups[..pcd_count].iter().any(|pattern| {
            pattern.holes.len() == group.len()
                && (pattern.hole_radius_mm - hole_radius_mm).abs() <= GEOMETRY_TOL_MM
        }) {
            continue;
        }
        let center_2d = std::array::from_fn(|i| {
            group.iter().map(|hole| hole.center[i]).sum::<f64>() / group.len() as f64
        });
        groups.push(PlanarHoleGroup {
            face_id: face.face_id.clone(),
            center_mm: plane.lift(center_2d),
            axis: plane.normal,
            hole_radius_mm,
            holes: group
                .into_iter()
                .map(|hole| plane.lift_hole(hole))
                .collect(),
            pitch_circle_radius_mm: None,
        });
    }
    Some((plane.datum(face), groups))
}

fn equal_radius_hole_loops(face: &BRepFace, plane: &Plane) -> Vec<Vec<Circle>> {
    let mut equal_holes: Vec<Vec<Circle>> = Vec::new();
    for hole in face
        .inner_loops
        .iter()
        .filter_map(|rim| Boundary::new(plane, rim)?.circle)
    {
        if let Some(group) = equal_holes
            .iter_mut()
            .find(|group| (group[0].radius - hole.radius).abs() <= GEOMETRY_TOL_MM)
        {
            group.push(hole);
        } else {
            equal_holes.push(vec![hole]);
        }
    }
    equal_holes
}

fn bolt_patterns(face: &BRepFace, plane: &Plane) -> Vec<BoltHolePattern> {
    let equal_holes = equal_radius_hole_loops(face, plane);
    pcd_bolt_patterns(face, plane, &equal_holes)
        .into_iter()
        .filter_map(|group| {
            Some(BoltHolePattern {
                face_id: group.face_id,
                center_mm: group.center_mm,
                axis: group.axis,
                pitch_circle_radius_mm: group.pitch_circle_radius_mm?,
                hole_radius_mm: group.hole_radius_mm,
                hole_centers_mm: group.holes.into_iter().map(|hole| hole.center_mm).collect(),
            })
        })
        .collect()
}

fn pcd_bolt_patterns(
    face: &BRepFace,
    plane: &Plane,
    equal_holes: &[Vec<Circle>],
) -> Vec<PlanarHoleGroup> {
    let mut patterns = Vec::new();
    for group in equal_holes {
        if group.len() < 3 {
            continue;
        }
        let center = std::array::from_fn(|i| {
            group.iter().map(|hole| hole.center[i]).sum::<f64>() / group.len() as f64
        });
        let mut rings: Vec<(f64, Vec<Circle>)> = Vec::new();
        for &hole in group {
            let radius = distance2(center, hole.center);
            if radius <= hole.radius {
                continue;
            }
            if let Some((_, holes)) = rings
                .iter_mut()
                .find(|(pitch_radius, _)| (radius - pitch_radius).abs() <= GEOMETRY_TOL_MM)
            {
                holes.push(hole);
            } else {
                rings.push((radius, vec![hole]));
            }
        }
        for (radius, mut holes) in rings {
            // Opposite pairs alone do not define a regular bolt circle.
            if holes.len() < 3 {
                continue;
            }
            let angle =
                |hole: &Circle| (hole.center[1] - center[1]).atan2(hole.center[0] - center[0]);
            holes.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
            let step = TAU / holes.len() as f64;
            if holes
                .iter()
                .zip(holes.iter().cycle().skip(1))
                .any(|(a, b)| {
                    ((angle(b) - angle(a)).rem_euclid(TAU) - step).abs() * radius > GEOMETRY_TOL_MM
                })
            {
                continue;
            }
            patterns.push(PlanarHoleGroup {
                face_id: face.face_id.clone(),
                center_mm: plane.lift(center),
                axis: plane.normal,
                pitch_circle_radius_mm: Some(radius),
                hole_radius_mm: group[0].radius,
                holes: holes
                    .into_iter()
                    .map(|hole| plane.lift_hole(hole))
                    .collect(),
            });
        }
    }
    patterns
}

struct Plane {
    origin: Point,
    normal: Point,
    u: Point,
    v: Point,
}

impl Plane {
    fn from_face(face: &BRepFace) -> Option<Self> {
        if face.surface_type != SurfaceType::Plane || !finite_point(face.center_hint) {
            return None;
        }
        let normal = unit(face.normal_hint)?;
        let reference = if normal[2].abs() < 0.9 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let u = unit(cross(reference, normal))?;
        Some(Self {
            origin: face.center_hint,
            normal,
            u,
            v: cross(normal, u),
        })
    }

    fn datum(&self, face: &BRepFace) -> PlanarDatumFace {
        PlanarDatumFace {
            face_id: face.face_id.clone(),
            area_mm2: face.area_mm2,
            normal: self.normal,
            origin_mm: self.origin,
        }
    }

    fn project(&self, p: Point) -> Point2 {
        let q = sub(p, self.origin);
        [dot(q, self.u), dot(q, self.v)]
    }

    fn lift(&self, p: Point2) -> Point {
        std::array::from_fn(|i| self.origin[i] + self.u[i] * p[0] + self.v[i] * p[1])
    }

    fn lift_hole(&self, circle: Circle) -> PlanarHole {
        PlanarHole {
            center_mm: self.lift(circle.center),
            radius_mm: circle.radius,
        }
    }
}

struct Boundary {
    points: Vec<Point2>,
    circle: Option<Circle>,
}

impl Boundary {
    fn new(plane: &Plane, rim: &[Point]) -> Option<Self> {
        if rim.len() < 3
            || rim.iter().any(|&p| {
                !finite_point(p) || dot(sub(p, plane.origin), plane.normal).abs() > GEOMETRY_TOL_MM
            })
        {
            return None;
        }
        let points: Vec<_> = rim.iter().map(|p| plane.project(*p)).collect();
        let circle = Circle::fit(&points);
        Some(Self { points, circle })
    }

    fn segments(&self) -> impl Iterator<Item = (Point2, Point2)> + '_ {
        self.points
            .iter()
            .copied()
            .zip(self.points.iter().copied().cycle().skip(1))
    }

    fn contains(&self, p: Point2) -> bool {
        self.segments().fold(false, |inside, (a, b)| {
            inside
                ^ ((a[1] > p[1]) != (b[1] > p[1])
                    && p[0] < a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]))
        })
    }

    fn distance(&self, p: Point2) -> f64 {
        self.segments()
            .map(|(a, b)| {
                let v = [b[0] - a[0], b[1] - a[1]];
                let length_sq = v[0] * v[0] + v[1] * v[1];
                let t = if length_sq == 0.0 {
                    0.0
                } else {
                    (((p[0] - a[0]) * v[0] + (p[1] - a[1]) * v[1]) / length_sq).clamp(0.0, 1.0)
                };
                distance2(p, [a[0] + t * v[0], a[1] + t * v[1]])
            })
            .fold(f64::INFINITY, f64::min)
    }
}

#[derive(Clone, Copy)]
struct Circle {
    center: Point2,
    radius: f64,
}

impl Circle {
    fn fit(points: &[Point2]) -> Option<Self> {
        // Reject polygonal cutouts such as squares, whose vertices also share a circumcircle.
        if points.len() < 6 {
            return None;
        }
        let [a, b, c] = [
            points[0],
            points[points.len() / 3],
            points[2 * points.len() / 3],
        ];
        let [bx, by] = [b[0] - a[0], b[1] - a[1]];
        let [cx, cy] = [c[0] - a[0], c[1] - a[1]];
        let divisor = 2.0 * (bx * cy - by * cx);
        if divisor.abs() <= f64::EPSILON {
            return None;
        }
        let b2 = bx * bx + by * by;
        let c2 = cx * cx + cy * cy;
        let center = [
            a[0] + (cy * b2 - by * c2) / divisor,
            a[1] + (bx * c2 - cx * b2) / divisor,
        ];
        let radius = distance2(center, a);
        if !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let tolerance = GEOMETRY_TOL_MM.min(radius * 0.001);
        if points
            .iter()
            .any(|&p| (distance2(center, p) - radius).abs() > tolerance)
        {
            return None;
        }
        let max_chord = radius * 1.1;
        if points
            .iter()
            .copied()
            .zip(points.iter().copied().cycle().skip(1))
            .any(|(a, b)| distance2(a, b) > max_chord)
        {
            return None;
        }
        Some(Self {
            center,
            radius: points
                .iter()
                .map(|&p| distance2(center, p))
                .fold(radius, f64::max),
        })
    }
}

fn finite_point(p: Point) -> bool {
    p.into_iter().all(f64::is_finite)
}
fn sub(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] - b[i])
}
fn scale(p: Point, s: f64) -> Point {
    p.map(|value| value * s)
}
fn dot(a: Point, b: Point) -> f64 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}
fn cross([x, y, z]: Point, [u, v, w]: Point) -> Point {
    [y * w - z * v, z * u - x * w, x * v - y * u]
}
fn length([x, y, z]: Point) -> f64 {
    x.hypot(y).hypot(z)
}
fn distance2(a: Point2, b: Point2) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
fn unit(v: Point) -> Option<Point> {
    let largest = v.into_iter().map(f64::abs).fold(0.0, f64::max);
    if !finite_point(v) || largest == 0.0 {
        return None;
    }
    let scaled = v.map(|value| value / largest);
    Some(scale(scaled, 1.0 / length(scaled)))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParetoBranchInput {
    pub branch: String,
    pub passed_all_gates: bool,
    pub volume_mm3: f64,
    pub dfm_issue_count: usize,
    pub max_stress_mpa: Option<f64>,
    pub safety_margin: Option<f64>,
}

impl From<&BranchVerificationOutcome> for ParetoBranchInput {
    fn from(outcome: &BranchVerificationOutcome) -> Self {
        let mut dfm_issue_count = 0usize;
        let mut max_stress_mpa = None::<f64>;
        let mut safety_margin = None::<f64>;
        for check in &outcome.report.checks {
            if check.code == "L3_FEA" {
                let number =
                    |key: &str| check.evidence.get(key).and_then(serde_json::Value::as_f64);
                if check
                    .evidence
                    .get("converged")
                    .and_then(serde_json::Value::as_bool)
                    != Some(true)
                {
                    continue;
                }
                if let Some(stress) = number("max_von_mises_mpa") {
                    max_stress_mpa =
                        Some(max_stress_mpa.map_or(stress, |current| current.max(stress)));
                }
                if let Some((factor, required)) =
                    number("safety_factor").zip(number("required_safety_factor"))
                {
                    let margin = factor - required;
                    safety_margin =
                        Some(safety_margin.map_or(margin, |current| current.min(margin)));
                }
            } else if check.layer == VerificationLayer::L3ManufacturabilityPhysics
                && check.status == TriVerdict::Fail
            {
                let count = [
                    "thin_wall_face_count",
                    "draft_violation_face_count",
                    "inaccessible_face_count",
                    "undercut_count",
                ]
                .iter()
                .filter_map(|key| check.evidence.get(*key).and_then(serde_json::Value::as_u64))
                .fold(0u64, u64::saturating_add);
                dfm_issue_count = dfm_issue_count
                    .saturating_add(usize::try_from(count.max(1)).unwrap_or(usize::MAX));
            }
        }
        Self {
            branch: outcome.branch.clone(),
            passed_all_gates: outcome.report.is_pass(),
            volume_mm3: outcome.solids.total_volume_mm3,
            dfm_issue_count,
            max_stress_mpa,
            safety_margin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParetoRankedBranch {
    #[serde(flatten)]
    pub metrics: ParetoBranchInput,
    /// One-based non-dominated front index.
    pub rank: usize,
    pub on_frontier: bool,
}

/// Rank by non-domination. Missing stress or safety margin sorts behind a
/// finite measurement on that objective. Equal outcomes share a front.
pub fn rank_pareto_branches(entries: &[ParetoBranchInput]) -> Vec<ParetoRankedBranch> {
    let mut dominated = vec![Vec::new(); entries.len()];
    let mut incoming = vec![0usize; entries.len()];
    for (i, a) in entries.iter().enumerate() {
        for (j, b) in entries.iter().enumerate().skip(i + 1) {
            if dominates(a, b) {
                dominated[i].push(j);
                incoming[j] += 1;
            } else if dominates(b, a) {
                dominated[j].push(i);
                incoming[i] += 1;
            }
        }
    }
    let mut front: Vec<_> = (0..entries.len()).filter(|&i| incoming[i] == 0).collect();
    let mut ranked = Vec::with_capacity(entries.len());
    let mut rank = 1;
    while !front.is_empty() {
        front.sort_by(|&a, &b| entries[a].branch.cmp(&entries[b].branch).then(a.cmp(&b)));
        let mut next = Vec::new();
        for i in front {
            ranked.push(ParetoRankedBranch {
                metrics: entries[i].clone(),
                rank,
                on_frontier: rank == 1,
            });
            for &j in &dominated[i] {
                incoming[j] -= 1;
                if incoming[j] == 0 {
                    next.push(j);
                }
            }
        }
        front = next;
        rank += 1;
    }
    ranked
}

fn dominates(a: &ParetoBranchInput, b: &ParetoBranchInput) -> bool {
    let minimized = |value: Option<f64>| {
        value
            .filter(|value| value.is_finite())
            .unwrap_or(f64::INFINITY)
    };
    let compare = |a: f64, b: f64| a.partial_cmp(&b).expect("normalized metric");
    let comparisons = [
        b.passed_all_gates.cmp(&a.passed_all_gates),
        compare(minimized(Some(a.volume_mm3)), minimized(Some(b.volume_mm3))),
        a.dfm_issue_count.cmp(&b.dfm_issue_count),
        compare(minimized(a.max_stress_mpa), minimized(b.max_stress_mpa)),
        compare(
            minimized(a.safety_margin.map(|v| -v)),
            minimized(b.safety_margin.map(|v| -v)),
        ),
    ];
    !comparisons.contains(&Ordering::Greater) && comparisons.contains(&Ordering::Less)
}
