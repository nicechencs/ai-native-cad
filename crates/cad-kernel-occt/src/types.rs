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

impl BRepFace {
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
#[derive(Debug, Clone, Copy, PartialEq)]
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
