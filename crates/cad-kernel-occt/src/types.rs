use cad_syntax::Span;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BBox3 {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Default for BBox3 {
    fn default() -> Self {
        Self {
            min: [0.0, 0.0, 0.0],
            max: [0.0, 0.0, 0.0],
        }
    }
}

impl BBox3 {
    pub fn empty() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }

    pub fn is_valid(&self) -> bool {
        (0..3).all(|i| {
            self.min[i].is_finite() && self.max[i].is_finite() && self.min[i] <= self.max[i]
        })
    }

    pub fn expand_point(&mut self, p: [f64; 3]) {
        for i in 0..3 {
            self.min[i] = self.min[i].min(p[i]);
            self.max[i] = self.max[i].max(p[i]);
        }
    }

    pub fn union(self, other: BBox3) -> BBox3 {
        if !self.is_valid() {
            return other;
        }
        if !other.is_valid() {
            return self;
        }
        BBox3 {
            min: [
                self.min[0].min(other.min[0]),
                self.min[1].min(other.min[1]),
                self.min[2].min(other.min[2]),
            ],
            max: [
                self.max[0].max(other.max[0]),
                self.max[1].max(other.max[1]),
                self.max[2].max(other.max[2]),
            ],
        }
    }

    pub fn size(&self) -> [f64; 3] {
        if !self.is_valid() {
            return [0.0, 0.0, 0.0];
        }
        [
            (self.max[0] - self.min[0]).max(0.0),
            (self.max[1] - self.min[1]).max(0.0),
            (self.max[2] - self.min[2]).max(0.0),
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceType {
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
    Bspline,
    Mesh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CurveType {
    Line,
    Circle,
    Arc,
    Ellipse,
    Bspline,
    Polyline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BRepFace {
    pub face_id: String,
    pub surface_type: SurfaceType,
    pub normal_hint: [f64; 3],
    pub center_hint: [f64; 3],
    pub radius_hint: Option<f64>,
    pub area_mm2: f64,
    pub vertices: Vec<f64>,
    pub normals: Vec<f64>,
    pub indices: Vec<u32>,
    /// Ordered 3D outer boundary loop vertices for STEP FACE_OUTER_BOUND & topological validation.
    pub outer_loop: Vec<[f64; 3]>,
    /// Optional second rim loop for cylindrical/conical surface bounds (STEP FACE_BOUND).
    pub top_loop: Option<Vec<[f64; 3]>>,
    /// Ordered 3D inner hole boundary loops for STEP FACE_BOUND & perforated planar faces.
    pub inner_loops: Vec<Vec<[f64; 3]>>,
    pub provenance_tags: Vec<String>,
    pub exact_interface: bool,
    pub component_id: Option<String>,
    pub ast_span: Span,
}

impl Default for BRepFace {
    fn default() -> Self {
        Self {
            face_id: String::new(),
            surface_type: SurfaceType::Plane,
            normal_hint: [0.0, 0.0, 0.0],
            center_hint: [0.0, 0.0, 0.0],
            radius_hint: None,
            area_mm2: 0.0,
            vertices: Vec::new(),
            normals: Vec::new(),
            indices: Vec::new(),
            outer_loop: Vec::new(),
            top_loop: None,
            inner_loops: Vec::new(),
            provenance_tags: Vec::new(),
            exact_interface: false,
            component_id: None,
            ast_span: Span::default(),
        }
    }
}

// Reserved provenance entry for discretized boundaries whose analytic curve
// is absent from the B-Rep. Using the existing serialized field preserves
// compatibility with callers that construct faces directly.
const DISCRETIZATION_DEFLECTION_TAG: &str = "cad:discretization_deflection_mm=";

impl BRepFace {
    /// Returns the stored chord deviation bound in millimeters for this face.
    pub fn discretization_deflection_mm(&self) -> f64 {
        self.provenance_tags
            .iter()
            .filter_map(|tag| {
                tag.strip_prefix(DISCRETIZATION_DEFLECTION_TAG)?
                    .parse()
                    .ok()
            })
            .fold(0.0, f64::max)
    }

    pub(crate) fn set_discretization_deflection_mm(&mut self, bound: f64) {
        self.provenance_tags
            .retain(|tag| !tag.starts_with(DISCRETIZATION_DEFLECTION_TAG));
        if bound > 0.0 {
            self.provenance_tags
                .push(format!("{DISCRETIZATION_DEFLECTION_TAG}{bound}"));
        }
    }

    /// Iterates over valid indexed triangles in the face mesh.
    pub fn mesh_triangles(&self) -> impl Iterator<Item = [[f64; 3]; 3]> + '_ {
        let vertices = self.vertices.as_chunks::<3>().0;
        self.indices
            .as_chunks::<3>()
            .0
            .iter()
            .filter_map(|&[a, b, c]| {
                Some([
                    *vertices.get(a as usize)?,
                    *vertices.get(b as usize)?,
                    *vertices.get(c as usize)?,
                ])
            })
    }

    /// Bounds the radial deviation of a mesh triangle from its analytic surface.
    /// Infinity indicates that the available surface hints cannot bound the deviation.
    pub fn curved_triangle_deflection_mm(&self, triangle: [[f64; 3]; 3]) -> f64 {
        use cad_math::distance::point_triangle_dist_sq_3d;
        use cad_math::{dot3, norm3, scale3, sub3};

        let axis = match self.surface_type {
            SurfaceType::Plane | SurfaceType::Mesh => return 0.0,
            SurfaceType::Sphere => None,
            SurfaceType::Cylinder | SurfaceType::Cone => {
                let Some(axis) = self.axis_dir() else {
                    return f64::INFINITY;
                };
                Some(axis)
            }
            SurfaceType::Torus | SurfaceType::Bspline => return f64::INFINITY,
        };
        let cone = self.surface_type == SurfaceType::Cone;
        let radius = self.radius_hint.unwrap_or(f64::INFINITY);
        if (!cone && (!radius.is_finite() || radius <= 0.0))
            || self.center_hint.iter().any(|x| !x.is_finite())
        {
            return f64::INFINITY;
        }
        let vertices = triangle.map(|p| {
            let offset = sub3(p, self.center_hint);
            axis.map_or(offset, |axis| {
                sub3(offset, scale3(axis, dot3(offset, axis)))
            })
        });
        let radii = vertices.map(norm3);
        if radii.iter().any(|r| !r.is_finite()) {
            return f64::INFINITY;
        }
        let max_radius = radii.into_iter().fold(0.0, f64::max);
        if cone {
            // The cone's radius is linear in the axial coordinate. Apex
            // vertices contribute no weight to the angular direction.
            let dirs: [_; 3] = std::array::from_fn(|i| {
                (radii[i] > 0.0).then(|| scale3(vertices[i], radii[i].recip()))
            });
            let Some(first) = dirs.into_iter().flatten().next() else {
                return 0.0;
            };
            let [a, b, c] = dirs.map(|d| d.unwrap_or(first));
            return max_radius * (1.0 - point_triangle_dist_sq_3d([0.0; 3], a, b, c).sqrt());
        }
        let [a, b, c] = vertices;
        let min_radius = point_triangle_dist_sq_3d([0.0; 3], a, b, c).sqrt();
        (radius - min_radius).max(max_radius - radius)
    }

    /// Returns the unit axis direction for cylindrical or conical faces.
    pub fn axis_dir(&self) -> Option<[f64; 3]> {
        if !matches!(self.surface_type, SurfaceType::Cylinder | SurfaceType::Cone) {
            return None;
        }
        let [x, y, z] = self.normal_hint;
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return None;
        }
        let len = x.hypot(y).hypot(z);
        if len <= 1e-12 {
            None
        } else {
            Some([x / len, y / len, z / len])
        }
    }

    /// Returns a point on the axis for cylindrical or conical faces.
    pub fn axis_origin(&self) -> Option<[f64; 3]> {
        if !matches!(self.surface_type, SurfaceType::Cylinder | SurfaceType::Cone) {
            return None;
        }
        self.center_hint
            .iter()
            .all(|v| v.is_finite())
            .then_some(self.center_hint)
    }

    /// Sets the axis origin and normalized axis direction on this face.
    pub fn with_axis(mut self, origin: [f64; 3], dir: [f64; 3]) -> Self {
        let len = dir[0].hypot(dir[1]).hypot(dir[2]);
        if len.is_finite() && len > 1e-12 {
            self.normal_hint = [dir[0] / len, dir[1] / len, dir[2] / len];
        } else {
            self.normal_hint = dir;
        }
        self.center_hint = origin;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BRepEdge {
    pub edge_id: String,
    pub curve_type: CurveType,
    pub polyline: Vec<f64>,
    pub provenance_tags: Vec<String>,
    pub component_id: Option<String>,
    pub ast_span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmiRecord {
    pub kind: String,
    pub label: String,
    pub tolerance_mm: Option<f64>,
    pub datum: Option<String>,
    pub target_tags: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MateRecord {
    pub kind: String,
    pub component_a: String,
    pub component_b: String,
    pub satisfied: bool,
    pub message: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentMeta {
    pub component_id: String,
    pub part_name: String,
    pub origin_mm: [f64; 3],
    pub rotation_deg: [f64; 3],
    pub volume_mm3: f64,
    pub bbox_mm: BBox3,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckReport {
    pub watertight: bool,
    pub volume_mm3: f64,
    pub surface_area_mm2: f64,
    pub bbox_mm: BBox3,
    pub face_count: usize,
    pub edge_count: usize,
    pub open_edge_count: usize,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SketchPlane {
    Xy,
    Xz,
    Yz,
}

impl SketchPlane {
    pub fn to_3d(self, u: f64, v: f64, offset: f64) -> [f64; 3] {
        match self {
            SketchPlane::Xy => [u, v, offset],
            SketchPlane::Xz => [u, offset, v],
            SketchPlane::Yz => [offset, u, v],
        }
    }

    pub fn from_3d(self, p: [f64; 3]) -> (f64, f64, f64) {
        match self {
            SketchPlane::Xy => (p[0], p[1], p[2]),
            SketchPlane::Xz => (p[0], p[2], p[1]),
            SketchPlane::Yz => (p[1], p[2], p[0]),
        }
    }

    pub fn normal(self) -> [f64; 3] {
        match self {
            SketchPlane::Xy => [0.0, 0.0, 1.0],
            SketchPlane::Xz => [0.0, 1.0, 0.0],
            SketchPlane::Yz => [1.0, 0.0, 0.0],
        }
    }
}

/// Exact 2D curve segment belonging to a planar closed sketch loop.
/// Framed profile operations interpret these coordinates in the supplied profile frame.
#[derive(Debug, Clone, PartialEq)]
pub enum ProfileSegment2D {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        start: [f64; 2],
        mid: [f64; 2],
        end: [f64; 2],
    },
    Circle {
        center: [f64; 2],
        radius: f64,
        ccw: bool,
    },
    EllipseArc {
        center: [f64; 2],
        rx: f64,
        ry: f64,
        rotation_rad: f64,
        start_rad: f64,
        end_rad: f64,
        full: bool,
        ccw: bool,
    },
    /// Distinct knots and their multiplicities in OCCT order. `closed` selects
    /// a periodic spline, with one period of poles and knots.
    BSpline2D {
        degree: u32,
        closed: bool,
        poles: Vec<[f64; 2]>,
        weights: Option<Vec<f64>>,
        knots: Vec<f64>,
        multiplicities: Vec<i32>,
    },
}

impl ProfileSegment2D {
    pub fn from_cad_math_bspline(bspline: &cad_math::BSpline2D) -> Self {
        let degree = bspline.degree();
        let closed = bspline.is_closed();
        let mut poles = bspline.poles();
        let (mut knots, mut multiplicities) = bspline.to_occt_knots_mults();
        if closed {
            // cad_math stores an unrolled period with extra knots and repeated poles.
            poles.truncate(poles.len() - degree);
            knots.truncate(knots.len() - degree);
            multiplicities.truncate(knots.len());
            knots.drain(..degree);
            multiplicities.drain(..degree);
        }
        Self::BSpline2D {
            degree: degree as u32,
            closed,
            poles,
            weights: None,
            knots,
            multiplicities,
        }
    }

    /// Return the exact endpoints of an open segment, if it has valid coordinates.
    pub fn endpoints(&self) -> Option<([f64; 2], [f64; 2])> {
        if self.is_full_curve() {
            return None;
        }
        self.curve_endpoints()
    }

    pub(crate) fn curve_endpoints(&self) -> Option<([f64; 2], [f64; 2])> {
        let (start, end) = match *self {
            Self::Line { start, end } | Self::Arc { start, end, .. } => (start, end),
            Self::EllipseArc {
                center,
                rx,
                ry,
                rotation_rad,
                start_rad,
                end_rad,
                full: false,
                ..
            } => (
                ellipse_point(center, rx, ry, rotation_rad, start_rad),
                ellipse_point(center, rx, ry, rotation_rad, end_rad),
            ),
            Self::EllipseArc {
                center,
                rx,
                ry,
                rotation_rad,
                full: true,
                ..
            } => {
                let seam = ellipse_point(center, rx, ry, rotation_rad, ellipse_seam_angle(rx, ry));
                (seam, seam)
            }
            Self::BSpline2D { .. } => {
                let spline = ProfileSpline::new(self)?;
                let p = spline.degree;
                let n = spline.poles.len();
                let first = spline.knots[p];
                let last = spline.knots[n];
                let first_span = spline.knots.partition_point(|&k| k <= first) - 1;
                let last_span = spline.knots.partition_point(|&k| k < last) - 1;
                (
                    project_pole(spline.blossom(first_span, first, first, 0)),
                    project_pole(spline.blossom(last_span, last, last, 0)),
                )
            }
            _ => return None,
        };
        start
            .into_iter()
            .chain(end)
            .all(f64::is_finite)
            .then_some((start, end))
    }

    pub(crate) fn is_full_curve(&self) -> bool {
        matches!(
            self,
            Self::Circle { .. }
                | Self::EllipseArc { full: true, .. }
                | Self::BSpline2D { closed: true, .. }
        )
    }

    pub(crate) fn uses_profile_aux(&self) -> bool {
        matches!(self, Self::EllipseArc { .. } | Self::BSpline2D { .. })
    }

    /// Sample in curve order, including both endpoints. Closed curves repeat their
    /// first point at the end. An empty result indicates invalid geometry or a
    /// sample budget too small for the requested chord tolerance.
    pub fn sample_points(&self, chord_tol_mm: f64, max_samples: usize) -> Vec<[f64; 2]> {
        use std::f64::consts::TAU;
        if !chord_tol_mm.is_finite() || chord_tol_mm <= 0.0 || max_samples < 2 {
            return Vec::new();
        }
        let mut points = match *self {
            Self::Line { start, end } => vec![start, end],
            Self::Circle {
                center,
                radius,
                ccw,
            } => {
                let sweep = if ccw { TAU } else { -TAU };
                sample_conic(radius, sweep, chord_tol_mm, max_samples, |angle| {
                    ellipse_point(center, radius, radius, 0.0, angle)
                })
            }
            Self::EllipseArc {
                center,
                rx,
                ry,
                rotation_rad,
                start_rad,
                end_rad,
                full,
                ccw,
            } => {
                if !(rx > 0.0 && ry > 0.0 && start_rad.is_finite() && end_rad.is_finite()) {
                    return Vec::new();
                }
                let sign = if ccw { 1.0 } else { -1.0 };
                let start = if full {
                    ellipse_seam_angle(rx, ry)
                } else {
                    start_rad % TAU
                };
                let sweep = if full {
                    sign * TAU
                } else {
                    sign * (sign * (end_rad % TAU - start)).rem_euclid(TAU)
                };
                sample_conic(rx.max(ry), sweep, chord_tol_mm, max_samples, |angle| {
                    ellipse_point(center, rx, ry, rotation_rad, start + angle)
                })
            }
            Self::Arc { start, mid, end } => {
                // Work relative to the first point to avoid squaring world coordinates.
                let [bx, by] = [mid[0] - start[0], mid[1] - start[1]];
                let [cx, cy] = [end[0] - start[0], end[1] - start[1]];
                let det = 2.0 * (bx * cy - by * cx);
                if det == 0.0 {
                    return if max_samples >= 3
                        && [start, mid, end].into_iter().flatten().all(f64::is_finite)
                    {
                        vec![start, mid, end]
                    } else {
                        Vec::new()
                    };
                }
                let b2 = bx * bx + by * by;
                let c2 = cx * cx + cy * cy;
                let u = (b2 * cy - c2 * by) / det;
                let v = (bx * c2 - cx * b2) / det;
                let radius = u.hypot(v);
                let start_angle = (-v).atan2(-u);
                let mid_angle = ((by - v).atan2(bx - u) - start_angle).rem_euclid(TAU);
                let end_angle = ((cy - v).atan2(cx - u) - start_angle).rem_euclid(TAU);
                let sweep = if mid_angle <= end_angle {
                    end_angle
                } else {
                    end_angle - TAU
                };
                let center = [start[0] + u, start[1] + v];
                sample_conic(radius, sweep, chord_tol_mm, max_samples, |angle| {
                    ellipse_point(center, radius, radius, 0.0, start_angle + angle)
                })
            }
            Self::BSpline2D { .. } => ProfileSpline::new(self)
                .and_then(|spline| spline.sample(chord_tol_mm, max_samples))
                .unwrap_or_default(),
        };
        if points.iter().flatten().any(|v| !v.is_finite()) {
            return Vec::new();
        }
        if points.len() >= 2 {
            let last = points.len() - 1;
            match self {
                Self::Arc { start, end, .. } => {
                    points[0] = *start;
                    points[last] = *end;
                }
                Self::EllipseArc { full: false, .. } => {
                    let Some((start, end)) = self.endpoints() else {
                        return Vec::new();
                    };
                    points[0] = start;
                    points[last] = end;
                }
                _ if self.is_full_curve() => points[last] = points[0],
                _ => {}
            }
        }
        points
    }
}

fn ellipse_seam_angle(rx: f64, ry: f64) -> f64 {
    if ry > rx {
        std::f64::consts::FRAC_PI_2
    } else {
        0.0
    }
}

fn ellipse_point(center: [f64; 2], rx: f64, ry: f64, rotation: f64, angle: f64) -> [f64; 2] {
    let (sin, cos) = (angle % std::f64::consts::TAU).sin_cos();
    let (sr, cr) = (rotation % std::f64::consts::TAU).sin_cos();
    let (x, y) = (rx * cos, ry * sin);
    [center[0] + x * cr - y * sr, center[1] + x * sr + y * cr]
}

/// Maximum angular step with the given sagitta on a circle. Scaling a circle
/// to an ellipse bounds its chord deviation by the larger ellipse radius.
pub(crate) fn chord_angle(radius: f64, tol: f64) -> f64 {
    4.0 * (tol / radius / 2.0)
        .sqrt()
        .min(std::f64::consts::FRAC_1_SQRT_2)
        .asin()
}

fn sample_conic(
    radius: f64,
    sweep: f64,
    tol: f64,
    limit: usize,
    eval: impl Fn(f64) -> [f64; 2],
) -> Vec<[f64; 2]> {
    if !radius.is_finite() || radius <= 0.0 || !sweep.is_finite() || sweep == 0.0 {
        return Vec::new();
    }
    let min_steps = if sweep.abs() == std::f64::consts::TAU {
        4.0
    } else {
        2.0
    };
    let steps = (sweep.abs() / chord_angle(radius, tol))
        .ceil()
        .max(min_steps) as usize;
    if steps >= limit {
        return Vec::new();
    }
    (0..=steps)
        .map(|i| eval(sweep * (i as f64 / steps as f64)))
        .collect()
}

struct ProfileSpline {
    degree: usize,
    poles: Vec<[f64; 3]>,
    knots: Vec<f64>,
}

impl ProfileSpline {
    fn new(segment: &ProfileSegment2D) -> Option<Self> {
        let ProfileSegment2D::BSpline2D {
            degree,
            closed,
            poles,
            weights,
            knots,
            multiplicities,
        } = segment
        else {
            return None;
        };
        let p = *degree as usize;
        let n = poles.len();
        if !(1..=25).contains(&p)
            || n <= p
            || knots.len() < 2
            || knots.len() != multiplicities.len()
            || knots.iter().any(|k| !k.is_finite())
            || knots.windows(2).any(|k| k[0] >= k[1])
            || weights.as_ref().is_some_and(|w| w.len() != n)
        {
            return None;
        }
        let last = knots.len() - 1;
        let period = knots[last] - knots[0];
        if !period.is_finite() || (*closed && multiplicities[0] != multiplicities[last]) {
            return None;
        }
        let mut expanded = Vec::new();
        for (i, (&knot, &mult)) in knots.iter().zip(multiplicities).enumerate() {
            let max = p + usize::from(!closed && (i == 0 || i == last));
            if mult < 1 || mult as usize > max {
                return None;
            }
            expanded.extend(std::iter::repeat_n(knot, mult as usize));
        }
        let (extended, pole_count) = if *closed {
            let seam_mult = multiplicities[0] as usize;
            if expanded.len() != n + seam_mult {
                return None;
            }
            // Extend both ends with neighboring periods and repeat the leading poles.
            let pad = p + 1 - seam_mult;
            let mut periodic = Vec::with_capacity(n + pad + p + 1);
            periodic.extend(expanded[n - pad..n].iter().map(|k| k - period));
            periodic.extend_from_slice(&expanded);
            periodic.extend(
                expanded[seam_mult..seam_mult + pad]
                    .iter()
                    .map(|k| k + period),
            );
            (periodic, n + pad)
        } else {
            if expanded.len() != n + p + 1 {
                return None;
            }
            (expanded, n)
        };
        if extended.iter().any(|k| !k.is_finite()) || extended[p] >= extended[pole_count] {
            return None;
        }
        let mut homogeneous = Vec::with_capacity(pole_count);
        for i in 0..pole_count {
            let [x, y] = poles[i % n];
            let w = weights.as_ref().map_or(1.0, |w| w[i % n]);
            let point = [x * w, y * w, w];
            if w <= 0.0 || point.iter().any(|v| !v.is_finite()) {
                return None;
            }
            homogeneous.push(point);
        }
        Some(Self {
            degree: p,
            poles: homogeneous,
            knots: extended,
        })
    }

    // The de Boor recurrence in homogeneous coordinates. With repeated copies
    // of the two span boundaries it also yields the span's Bézier controls.
    fn blossom(&self, span: usize, left: f64, right: f64, right_count: usize) -> [f64; 3] {
        let p = self.degree;
        let mut work = [[0.0; 3]; 26];
        work[..=p].copy_from_slice(&self.poles[span - p..=span]);
        for r in 1..=p {
            let t = if r <= p - right_count { left } else { right };
            for j in (r..=p).rev() {
                let i = span - p + j;
                let a = self.knots[i];
                let b = self.knots[i + p + 1 - r];
                let frac = (t - a) / (b - a);
                work[j] = interpolate_pole(work[j - 1], work[j], frac);
            }
        }
        work[p]
    }

    fn sample(&self, tol: f64, limit: usize) -> Option<Vec<[f64; 2]>> {
        let mut points = Vec::new();
        for span in self.degree..self.poles.len() {
            let (left, right) = (self.knots[span], self.knots[span + 1]);
            if left == right {
                continue;
            }
            let controls: Vec<_> = (0..=self.degree)
                .map(|j| self.blossom(span, left, right, j))
                .collect();
            if points.is_empty() {
                points.push(project_pole(controls[0]));
            }
            sample_bezier(&controls, tol, limit, &mut points, 0)?;
        }
        Some(points)
    }
}

fn interpolate_pole(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| (1.0 - t) * a[i] + t * b[i])
}

fn project_pole([x, y, w]: [f64; 3]) -> [f64; 2] {
    [x / w, y / w]
}

fn sample_bezier(
    controls: &[[f64; 3]],
    tol: f64,
    limit: usize,
    points: &mut Vec<[f64; 2]>,
    depth: usize,
) -> Option<()> {
    if points.len() >= limit {
        return None;
    }
    let p = controls.len() - 1;
    let [ax, ay] = project_pole(controls[0]);
    let end = project_pole(controls[p]);
    let [dx, dy] = [end[0] - ax, end[1] - ay];
    let length = dx.hypot(dy);
    if !length.is_finite() {
        return None;
    }
    let (ux, uy) = if length > 0.0 {
        (dx / length, dy / length)
    } else {
        (0.0, 0.0)
    };
    // A positive-weight rational Bézier curve lies in the convex hull of its
    // projected controls, including when its midpoint lies on the chord.
    if controls.iter().copied().map(project_pole).all(|[x, y]| {
        let (x, y) = (x - ax, y - ay);
        let along = (x * ux + y * uy).clamp(0.0, length);
        (x - along * ux).hypot(y - along * uy) <= tol
    }) {
        points.push(end);
        return Some(());
    }
    if depth == 64 || points.len() + 1 == limit {
        return None;
    }
    let mut work = controls.to_vec();
    let mut left = work.clone();
    let mut right = work.clone();
    for r in 1..=p {
        for j in 0..=p - r {
            work[j] = interpolate_pole(work[j], work[j + 1], 0.5);
        }
        left[r] = work[0];
        right[p - r] = work[p - r];
    }
    sample_bezier(&left, tol, limit - 1, points, depth + 1)?;
    sample_bezier(&right, tol, limit, points, depth + 1)
}

/// Closed planar loop together with exact curve segments, polygon approximation,
/// and outer vs. inner cavity classification.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileLoop2D {
    pub segments: Vec<ProfileSegment2D>,
    pub polygon_2d: Vec<[f64; 2]>,
    pub is_outer: bool,
}

/// Point-based spine used by the low-level analytic B-Rep sweep helpers.
/// Kernel sweeps also accept helices via [`crate::SweepSpine3D`].
#[derive(Debug, Clone, PartialEq)]
pub enum SweepSpine3D {
    Polyline {
        points: Vec<[f64; 3]>,
        closed: bool,
    },
    BSplineInterpolate {
        points: Vec<[f64; 3]>,
        closed: bool,
        start_tangent: Option<[f64; 3]>,
        end_tangent: Option<[f64; 3]>,
        samples_per_span: usize,
    },
}

pub(crate) mod curve_sweep {
    /// 3D spine path definition for curve-guided sweeps.
    #[derive(Debug, Clone, PartialEq)]
    pub enum SweepSpine3D {
        Polyline {
            points: Vec<[f64; 3]>,
            closed: bool,
        },
        BSplineInterpolate {
            points: Vec<[f64; 3]>,
            closed: bool,
            start_tangent: Option<[f64; 3]>,
            end_tangent: Option<[f64; 3]>,
            samples_per_span: usize,
        },
        /// Open cylindrical helix advancing along `axis`, starting at `origin_mm + radius_mm * X`.
        /// `X` is `x_dir` projected onto the plane perpendicular to `axis` and normalized.
        Helix {
            radius_mm: f64,
            pitch_mm: f64,
            turns: f64,
            origin_mm: [f64; 3],
            axis: [f64; 3],
            x_dir: [f64; 3],
            left_handed: bool,
            samples_per_turn: usize,
        },
    }
}
