use std::f64::consts::TAU;

use cad_math::CoordFrame3D;
use cad_syntax::Span;

use crate::{KernelError, SolidShape, SweepSpine3D, types::SweepSpine3D as SampledSweepSpine};

/// Analytic evaluation of a cylindrical sweep spine in its world-space frame.
#[derive(Debug, Clone, Copy)]
pub struct Helix3D {
    frame: CoordFrame3D,
    radius: f64,
    pitch: f64,
    turns: f64,
    direction: f64,
    length_per_turn: f64,
    segments: usize,
}

impl Helix3D {
    pub fn point_at(&self, t: f64) -> [f64; 3] {
        let turns = self.turns * t.clamp(0.0, 1.0);
        let (sin, cos) = (TAU * turns * self.direction).sin_cos();
        self.frame
            .local_to_world_point([self.radius * cos, self.radius * sin, self.pitch * turns])
    }

    pub fn tangent_at(&self, t: f64) -> [f64; 3] {
        let turns = self.turns * t.clamp(0.0, 1.0);
        let (sin, cos) = (TAU * turns * self.direction).sin_cos();
        let radial = self.direction * (TAU * self.radius / self.length_per_turn);
        self.frame.local_to_world_dir([
            -radial * sin,
            radial * cos,
            self.pitch / self.length_per_turn,
        ])
    }

    pub fn arc_length_mm(&self) -> f64 {
        self.turns * self.length_per_turn
    }

    pub fn sample_points(&self) -> Vec<[f64; 3]> {
        (0..=self.segments)
            .map(|i| self.point_at(i as f64 / self.segments as f64))
            .collect()
    }
}

impl SweepSpine3D {
    pub fn helix_geometry(&self) -> Result<Helix3D, String> {
        let Self::Helix {
            radius_mm,
            pitch_mm,
            turns,
            origin_mm,
            axis,
            x_dir,
            left_handed,
            samples_per_turn,
        } = *self
        else {
            return Err("sweep spine is not a helix".into());
        };
        if !radius_mm.is_finite() || radius_mm <= 0.0 {
            return Err(format!(
                "helix curve requires positive radius, found {radius_mm}"
            ));
        }
        if !pitch_mm.is_finite() || pitch_mm <= 0.0 {
            return Err(format!(
                "helix curve requires positive pitch, found {pitch_mm}"
            ));
        }
        if !turns.is_finite() || turns <= 0.0 {
            return Err(format!(
                "helix curve requires positive turns, found {turns}"
            ));
        }
        let length_per_turn = (TAU * radius_mm).hypot(pitch_mm);
        if !(turns * length_per_turn).is_finite() || !(turns * TAU).is_finite() {
            return Err("helix curve dimensions overflow".into());
        }
        let frame = CoordFrame3D::from_origin_z_x(origin_mm, axis, Some(x_dir))
            .map_err(|error| format!("invalid helix frame: {error}"))?;
        let samples = if samples_per_turn == 0 {
            24
        } else {
            samples_per_turn.clamp(8, 96)
        };
        Ok(Helix3D {
            frame,
            radius: radius_mm,
            pitch: pitch_mm,
            turns,
            direction: if left_handed { -1.0 } else { 1.0 },
            length_per_turn,
            segments: ((turns * samples as f64).ceil() as usize).clamp(8, 2048),
        })
    }

    pub(crate) fn sampled(&self) -> Result<SampledSweepSpine, String> {
        Ok(match self {
            Self::Polyline { points, closed } => SampledSweepSpine::Polyline {
                points: points.clone(),
                closed: *closed,
            },
            Self::BSplineInterpolate {
                points,
                closed,
                start_tangent,
                end_tangent,
                samples_per_span,
            } => SampledSweepSpine::BSplineInterpolate {
                points: points.clone(),
                closed: *closed,
                start_tangent: *start_tangent,
                end_tangent: *end_tangent,
                samples_per_span: *samples_per_span,
            },
            Self::Helix { .. } => SampledSweepSpine::Polyline {
                points: self.helix_geometry()?.sample_points(),
                closed: false,
            },
        })
    }
}

/// Input sections for a B-spline loft. Each section contains XYZ vertices in
/// millimetres and is closed by the native bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct BsplineLoftSpec {
    pub sections: Vec<Vec<[f64; 3]>>,
    pub make_solid: bool,
    pub ruled: bool,
}

/// Parameters for drafting planar side faces of a native solid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DraftFacesSpec {
    pub draft_angle_deg: f64,
    pub pull_dir: [f64; 3],
    pub neutral_origin_mm: [f64; 3],
    pub neutral_normal: [f64; 3],
}

/// Start and end radii for a variable-radius fillet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VariableFilletSpec {
    pub r_start_mm: f64,
    pub r_end_mm: f64,
}

/// A rectangular U-major grid fitted to a B-spline surface.
#[derive(Debug, Clone, PartialEq)]
pub struct QuadGridSurfaceSpec {
    pub nu: usize,
    pub nv: usize,
    pub xyz_grid: Vec<[f64; 3]>,
    /// Extrusion thickness for a single fitted grid. Sewing requires zero.
    pub thickness_mm: f64,
}

const MAX_LOFT_POINTS: usize = isize::MAX as usize / std::mem::size_of::<[f64; 3]>();
const MAX_GRID_POINTS: usize = i32::MAX as usize;

fn invalid(message: impl Into<String>) -> KernelError {
    KernelError::OperationFailed(format!("freeform input invalid: {}", message.into()))
}

fn finite_point(point: &[f64; 3]) -> bool {
    point.iter().all(|value| value.is_finite())
}

fn non_zero_vector(vector: &[f64; 3]) -> bool {
    finite_point(vector) && vector.iter().any(|value| *value != 0.0)
}

fn validate_loft(spec: &BsplineLoftSpec) -> Result<(), KernelError> {
    if spec.sections.len() < 2 {
        return Err(invalid("loft requires at least two sections"));
    }
    i32::try_from(spec.sections.len())
        .map_err(|_| invalid("section count exceeds the native ABI limit"))?;
    let mut total_points = 0usize;
    for (index, section) in spec.sections.iter().enumerate() {
        if section.len() < 3 {
            return Err(invalid(format!(
                "section {index} requires at least three points"
            )));
        }
        i32::try_from(section.len())
            .map_err(|_| invalid(format!("section {index} exceeds the native ABI limit")))?;
        total_points = total_points
            .checked_add(section.len())
            .ok_or_else(|| invalid("point count overflows the native ABI limit"))?;
        for point in section {
            if !finite_point(point) {
                return Err(invalid(format!(
                    "section {index} contains non-finite coordinates"
                )));
            }
        }
    }
    if total_points > MAX_LOFT_POINTS {
        return Err(invalid("point count exceeds the native ABI limit"));
    }
    Ok(())
}

fn validate_draft(spec: &DraftFacesSpec) -> Result<(), KernelError> {
    if !spec.draft_angle_deg.is_finite()
        || spec.draft_angle_deg == 0.0
        || spec.draft_angle_deg.abs() >= 90.0
    {
        return Err(invalid(
            "draft angle must be finite and have a magnitude between 0 and 90 degrees (exclusive)",
        ));
    }
    if !non_zero_vector(&spec.pull_dir) {
        return Err(invalid("pull direction must be finite and non-zero"));
    }
    if !finite_point(&spec.neutral_origin_mm) {
        return Err(invalid("neutral origin must contain finite coordinates"));
    }
    if !non_zero_vector(&spec.neutral_normal) {
        return Err(invalid("neutral normal must be finite and non-zero"));
    }
    Ok(())
}

fn validate_fillet(spec: &VariableFilletSpec) -> Result<(), KernelError> {
    if !spec.r_start_mm.is_finite() || spec.r_start_mm <= 0.0 {
        return Err(invalid("radius r_start_mm must be finite and positive"));
    }
    if !spec.r_end_mm.is_finite() || spec.r_end_mm <= 0.0 {
        return Err(invalid("radius r_end_mm must be finite and positive"));
    }
    Ok(())
}

fn validate_grid(spec: &QuadGridSurfaceSpec) -> Result<(), KernelError> {
    if spec.nu < 2 || spec.nv < 2 {
        return Err(invalid("nu and nv must each be at least two"));
    }
    let expected = spec
        .nu
        .checked_mul(spec.nv)
        .ok_or_else(|| invalid("grid dimensions overflow"))?;
    if expected != spec.xyz_grid.len() {
        return Err(invalid("xyz_grid length must equal nu * nv"));
    }
    if expected > MAX_GRID_POINTS {
        return Err(invalid("grid point count exceeds the native ABI limit"));
    }
    if !spec.thickness_mm.is_finite() || spec.thickness_mm < 0.0 {
        return Err(invalid("thickness_mm must be finite and non-negative"));
    }
    if spec.xyz_grid.iter().any(|point| !finite_point(point)) {
        return Err(invalid("xyz_grid contains non-finite coordinates"));
    }
    Ok(())
}

#[cfg(feature = "occt-ffi")]
pub(crate) fn validate_sewing(
    patches: &[QuadGridSurfaceSpec],
    sewing_tol_mm: f64,
) -> Result<(), KernelError> {
    if patches.is_empty() || !sewing_tol_mm.is_finite() || sewing_tol_mm <= 0.0 {
        return Err(invalid(
            "sewing requires patches and a finite positive tolerance",
        ));
    }
    for patch in patches {
        validate_grid(patch)?;
        if patch.thickness_mm != 0.0 {
            return Err(invalid("sewn patches must have zero thickness"));
        }
    }
    Ok(())
}

/// Build a B-spline loft from closed polygonal sections.
pub fn make_bspline_loft(spec: &BsplineLoftSpec, span: Span) -> Result<SolidShape, KernelError> {
    validate_loft(spec)?;
    #[cfg(feature = "occt-ffi")]
    {
        crate::occt_ffi::make_bspline_loft(spec, span)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = span;
        Err(KernelError::BackendUnavailable)
    }
}

/// Draft the eligible planar faces of a native solid.
pub fn draft_solid_faces(
    shape: &SolidShape,
    spec: &DraftFacesSpec,
    span: Span,
) -> Result<SolidShape, KernelError> {
    validate_draft(spec)?;
    #[cfg(feature = "occt-ffi")]
    {
        crate::occt_ffi::draft_solid_faces(shape, spec, span)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (shape, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Draft only the selected planar faces (zero-based indices) of a native solid.
pub fn draft_solid_selected_faces(
    shape: &SolidShape,
    spec: &DraftFacesSpec,
    face_indices: &[usize],
    span: Span,
) -> Result<SolidShape, KernelError> {
    validate_draft(spec)?;
    if face_indices.is_empty() {
        return Err(invalid("face_indices must contain at least one face index"));
    }
    i32::try_from(face_indices.len())
        .map_err(|_| invalid("face_indices length exceeds the native ABI limit"))?;
    let mut seen = std::collections::BTreeSet::new();
    for &idx in face_indices {
        i32::try_from(idx).map_err(|_| invalid("face index exceeds the native ABI limit"))?;
        if !seen.insert(idx) {
            return Err(invalid("face_indices must not contain duplicate indices"));
        }
    }
    #[cfg(feature = "occt-ffi")]
    {
        crate::occt_ffi::draft_solid_selected_faces(shape, spec, face_indices, span)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (shape, face_indices, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Apply a linearly varying fillet radius to eligible edges of a native solid.
pub fn variable_fillet_solid(
    shape: &SolidShape,
    spec: &VariableFilletSpec,
    span: Span,
) -> Result<SolidShape, KernelError> {
    validate_fillet(spec)?;
    #[cfg(feature = "occt-ffi")]
    {
        crate::occt_ffi::variable_fillet_solid(shape, spec, span)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = (shape, span);
        Err(KernelError::BackendUnavailable)
    }
}

/// Fit a B-spline surface through a rectangular point grid and optionally
/// extrude it along the fitted normal. Zero thickness returns a face.
pub fn quad_grid_to_bspline_solid(
    spec: &QuadGridSurfaceSpec,
    span: Span,
) -> Result<SolidShape, KernelError> {
    validate_grid(spec)?;
    #[cfg(feature = "occt-ffi")]
    {
        crate::occt_ffi::quad_grid_to_bspline_solid(spec, span)
    }
    #[cfg(not(feature = "occt-ffi"))]
    {
        let _ = span;
        Err(KernelError::BackendUnavailable)
    }
}
