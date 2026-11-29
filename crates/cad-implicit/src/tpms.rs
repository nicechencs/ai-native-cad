//! Triply periodic minimal surfaces and thickness-modulated sheet lattices.

use std::f64::consts::{PI, TAU};

pub use cad_ir::TpmsFamily;

use crate::field::ScalarField;
use crate::hybrid::HybridTpmsField;
use crate::primitives::{BoxSdf, CylinderSdf};

/// The dimensionless level-set function of a TPMS family, with per-axis periods in millimeters.
#[derive(Debug, Clone, Copy)]
pub struct TpmsField {
    family: TpmsFamily,
    period_mm: [f64; 3],
    wave_numbers: [f64; 3],
}

impl TpmsField {
    /// Panics if any period or resulting wave number is non-finite or non-positive.
    pub fn new(family: TpmsFamily, period_mm: [f64; 3]) -> Self {
        assert!(
            period_mm
                .into_iter()
                .all(|period| period.is_finite() && period > 0.0)
        );
        let wave_numbers = period_mm.map(|period| TAU / period);
        assert!(wave_numbers.into_iter().all(f64::is_finite));
        Self {
            family,
            period_mm,
            wave_numbers,
        }
    }

    /// Returns the TPMS family.
    #[must_use]
    pub fn family(&self) -> TpmsFamily {
        self.family
    }

    /// Returns the per-axis period in millimeters.
    #[must_use]
    pub fn period_mm(&self) -> [f64; 3] {
        self.period_mm
    }

    /// Returns the per-axis wave numbers (`2π / period_mm`) in rad/mm.
    #[must_use]
    pub fn wave_numbers(&self) -> [f64; 3] {
        self.wave_numbers
    }

    fn phase(&self, p: [f64; 3]) -> [f64; 3] {
        // Keep the angles small enough for the sheet's phase differences to remain distinct.
        std::array::from_fn(|axis| (p[axis] % self.period_mm[axis]) * self.wave_numbers[axis])
    }

    /// Evaluates the dimensionless TPMS value and its phase-space gradient at phase `[x, y, z]`.
    #[must_use]
    pub fn eval_phase_and_grad(&self, [x, y, z]: [f64; 3]) -> (f64, [f64; 3]) {
        let (sx, cx) = x.sin_cos();
        let (sy, cy) = y.sin_cos();
        let (sz, cz) = z.sin_cos();
        match self.family {
            TpmsFamily::Gyroid => (
                sx * cy + sy * cz + sz * cx,
                [cx * cy - sz * sx, cy * cz - sx * sy, cz * cx - sy * sz],
            ),
            TpmsFamily::SchwarzP => (cx + cy + cz, [-sx, -sy, -sz]),
            TpmsFamily::Diamond => (
                sx * sy * sz + sx * cy * cz + cx * sy * cz + cx * cy * sz,
                [
                    cx * sy * sz + cx * cy * cz - sx * sy * cz - sx * cy * sz,
                    sx * cy * sz - sx * sy * cz + cx * cy * cz - cx * sy * sz,
                    sx * sy * cz - sx * cy * sz - cx * sy * sz + cx * cy * cz,
                ],
            ),
            TpmsFamily::Lidinoid => {
                let (s2x, c2x) = (2.0 * x).sin_cos();
                let (s2y, c2y) = (2.0 * y).sin_cos();
                let (s2z, c2z) = (2.0 * z).sin_cos();
                let val = 0.5 * (s2x * cy * sz + s2y * cz * sx + s2z * cx * sy)
                    - 0.5 * (c2x * c2y + c2y * c2z + c2z * c2x)
                    + 0.15;
                let dfdx =
                    c2x * cy * sz + 0.5 * (s2y * cz * cx - s2z * sx * sy) + s2x * (c2y + c2z);
                let dfdy =
                    c2y * cz * sx + 0.5 * (s2z * cx * cy - s2x * sy * sz) + s2y * (c2z + c2x);
                let dfdz =
                    c2z * cx * sy + 0.5 * (s2x * cy * cz - s2y * sz * sx) + s2z * (c2x + c2y);
                (val, [dfdx, dfdy, dfdz])
            }
        }
    }

    /// Evaluates the dimensionless TPMS value and its spatial gradient in `1/mm` at `p`.
    #[must_use]
    pub fn eval_and_grad(&self, p: [f64; 3]) -> (f64, [f64; 3]) {
        let (val, phase_grad) = self.eval_phase_and_grad(self.phase(p));
        let grad = std::array::from_fn(|axis| phase_grad[axis] * self.wave_numbers[axis]);
        (val, grad)
    }

    /// Returns the number of unit cells spanned along each axis of `[bbox_min, bbox_max]`.
    #[must_use]
    pub fn cell_counts_in_bbox(&self, bbox_min: [f64; 3], bbox_max: [f64; 3]) -> [u64; 3] {
        std::array::from_fn(|axis| {
            let span = (bbox_max[axis] - bbox_min[axis]).max(0.0);
            if span == 0.0 || !span.is_finite() {
                0
            } else {
                let cells = (span / self.period_mm[axis]).ceil();
                if cells.is_finite() && cells < u64::MAX as f64 {
                    (cells as u64).max(1)
                } else {
                    u64::MAX
                }
            }
        })
    }

    /// Returns the saturating total unit-cell count within `[bbox_min, bbox_max]`.
    #[must_use]
    pub fn total_cells_in_bbox(&self, bbox_min: [f64; 3], bbox_max: [f64; 3]) -> u64 {
        let [nx, ny, nz] = self.cell_counts_in_bbox(bbox_min, bbox_max);
        nx.saturating_mul(ny).saturating_mul(nz)
    }
}

impl ScalarField for TpmsField {
    fn eval(&self, p: [f64; 3]) -> f64 {
        self.eval_phase_and_grad(self.phase(p)).0
    }
}

/// A sheet surrounding the zero level set of a TPMS field.
///
/// Dividing the level-set magnitude by the spatial gradient magnitude gives a first-order
/// distance in millimeters near the surface. This approximation is best for sheets thin
/// relative to their periods. The thickness field controls the distance on each side.
pub struct TpmsSheetField {
    base: TpmsField,
    half_thickness_mm: Box<dyn ScalarField>,
}

impl TpmsSheetField {
    pub fn new(base: TpmsField, half_thickness_mm: Box<dyn ScalarField>) -> Self {
        Self {
            base,
            half_thickness_mm,
        }
    }
}

impl ScalarField for TpmsSheetField {
    fn eval(&self, p: [f64; 3]) -> f64 {
        let (value, [dx, dy, dz]) = self.base.eval_and_grad(p);
        // Regularize stationary points using the longest period's wave number.
        let min_wave_number = self
            .base
            .wave_numbers
            .into_iter()
            .fold(f64::INFINITY, f64::min);
        let magnitude = dx.hypot(dy).hypot(dz).max(min_wave_number * 1e-6);
        value.abs() / magnitude - self.half_thickness_mm.eval(p)
    }
}

/// Outer envelope shape for a procedural [`TpmsArraySpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TpmsDomainKind {
    Box,
    CylinderZ,
}

/// O(1)-memory procedural specification for massive multi-million-cell TPMS lattice arrays.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TpmsArraySpec {
    pub family: TpmsFamily,
    pub origin_mm: [f64; 3],
    pub period_mm: [f64; 3],
    pub cell_counts: [u32; 3],
    pub wall_thickness_mm: f64,
    pub skin_thickness_mm: f64,
    pub domain: TpmsDomainKind,
}

impl TpmsArraySpec {
    /// Creates and validates an O(1) procedural TPMS lattice array specification.
    pub fn new(
        family: TpmsFamily,
        origin_mm: [f64; 3],
        period_mm: [f64; 3],
        cell_counts: [u32; 3],
        wall_thickness_mm: f64,
        skin_thickness_mm: f64,
        domain: TpmsDomainKind,
    ) -> Result<Self, String> {
        if !origin_mm.into_iter().all(f64::is_finite) {
            return Err("origin_mm must be finite".to_string());
        }
        if !period_mm
            .into_iter()
            .all(|period| period.is_finite() && period > 0.0)
        {
            return Err("period_mm must be finite and positive".to_string());
        }
        if cell_counts.contains(&0) {
            return Err("cell_counts must be non-zero on all axes".to_string());
        }
        if !wall_thickness_mm.is_finite() || wall_thickness_mm <= 0.0 {
            return Err("wall_thickness_mm must be finite and positive".to_string());
        }
        if !skin_thickness_mm.is_finite() || skin_thickness_mm < 0.0 {
            return Err("skin_thickness_mm must be finite and non-negative".to_string());
        }
        let spec = Self {
            family,
            origin_mm,
            period_mm,
            cell_counts,
            wall_thickness_mm,
            skin_thickness_mm,
            domain,
        };
        let (_, max) = spec.bbox_mm();
        if !max.into_iter().all(f64::is_finite) {
            return Err("resulting bounding box must be finite".to_string());
        }
        Ok(spec)
    }

    /// Creates a [`TpmsArraySpec`] covering `[bbox_min, bbox_max]` at the given cell period.
    pub fn from_bbox_and_period(
        family: TpmsFamily,
        bbox_min: [f64; 3],
        bbox_max: [f64; 3],
        period_mm: [f64; 3],
        wall_thickness_mm: f64,
        skin_thickness_mm: f64,
        domain: TpmsDomainKind,
    ) -> Result<Self, String> {
        if !bbox_min.into_iter().all(f64::is_finite) || !bbox_max.into_iter().all(f64::is_finite) {
            return Err("bounding box coordinates must be finite".to_string());
        }
        if !period_mm
            .into_iter()
            .all(|period| period.is_finite() && period > 0.0)
        {
            return Err("period_mm must be finite and positive".to_string());
        }
        let mut cell_counts = [0u32; 3];
        for axis in 0..3 {
            let span = bbox_max[axis] - bbox_min[axis];
            if !span.is_finite() || span <= 0.0 {
                return Err("bbox_max must be strictly greater than bbox_min".to_string());
            }
            let cells = (span / period_mm[axis]).ceil().max(1.0);
            if !cells.is_finite() || cells > u32::MAX as f64 {
                return Err("cell count exceeds u32 capacity".to_string());
            }
            cell_counts[axis] = cells as u32;
        }
        Self::new(
            family,
            bbox_min,
            period_mm,
            cell_counts,
            wall_thickness_mm,
            skin_thickness_mm,
            domain,
        )
    }

    /// Returns `(min_mm, max_mm)` of the array bounding box.
    #[must_use]
    pub fn bbox_mm(&self) -> ([f64; 3], [f64; 3]) {
        let max = std::array::from_fn(|axis| {
            self.origin_mm[axis] + self.period_mm[axis] * f64::from(self.cell_counts[axis])
        });
        (self.origin_mm, max)
    }

    /// Returns the total unit-cell count (saturating on overflow).
    #[must_use]
    pub fn total_cells(&self) -> u64 {
        u64::from(self.cell_counts[0])
            .saturating_mul(u64::from(self.cell_counts[1]))
            .saturating_mul(u64::from(self.cell_counts[2]))
    }

    /// Returns the outer envelope volume in cubic millimeters.
    #[must_use]
    pub fn domain_volume_mm3(&self) -> f64 {
        let (min, max) = self.bbox_mm();
        let extents = std::array::from_fn::<_, 3, _>(|axis| max[axis] - min[axis]);
        match self.domain {
            TpmsDomainKind::Box => extents[0] * extents[1] * extents[2],
            TpmsDomainKind::CylinderZ => {
                let radius = 0.5 * extents[0].min(extents[1]);
                PI * radius * radius * extents[2]
            }
        }
    }

    /// Analytically estimates the relative solid density in `[0.0, 1.0]`.
    #[must_use]
    pub fn estimated_relative_density(&self) -> f64 {
        let area_factor = match self.family {
            TpmsFamily::Gyroid => 3.091,
            TpmsFamily::SchwarzP => 2.345,
            TpmsFamily::Diamond => 3.838,
            TpmsFamily::Lidinoid => 3.40,
        };
        let mean_period = (self.period_mm[0] * self.period_mm[1] * self.period_mm[2]).cbrt();
        let core_density = (self.wall_thickness_mm * area_factor / mean_period).clamp(0.0, 1.0);
        if self.skin_thickness_mm <= 0.0 {
            return core_density;
        }
        let domain_vol = self.domain_volume_mm3();
        if domain_vol <= 0.0 {
            return core_density;
        }
        let (min, max) = self.bbox_mm();
        let extents = std::array::from_fn::<_, 3, _>(|axis| max[axis] - min[axis]);
        let s = self.skin_thickness_mm;
        let inner_vol = match self.domain {
            TpmsDomainKind::Box => {
                (extents[0] - 2.0 * s).max(0.0)
                    * (extents[1] - 2.0 * s).max(0.0)
                    * (extents[2] - 2.0 * s).max(0.0)
            }
            TpmsDomainKind::CylinderZ => {
                let r = (0.5 * extents[0].min(extents[1]) - s).max(0.0);
                let h = (extents[2] - 2.0 * s).max(0.0);
                PI * r * r * h
            }
        };
        let inner_frac = (inner_vol / domain_vol).clamp(0.0, 1.0);
        (1.0 - inner_frac * (1.0 - core_density)).clamp(0.0, 1.0)
    }

    /// Analytically estimates the solid volume in cubic millimeters.
    #[must_use]
    pub fn estimated_volume_mm3(&self) -> f64 {
        self.domain_volume_mm3() * self.estimated_relative_density()
    }

    /// Materializes the O(1) specification into a [`HybridTpmsField`].
    #[must_use]
    pub fn to_hybrid_field(&self) -> HybridTpmsField {
        let (min, max) = self.bbox_mm();
        let center = std::array::from_fn(|axis| 0.5 * (min[axis] + max[axis]));
        let half = std::array::from_fn(|axis| 0.5 * (max[axis] - min[axis]));
        let domain: Box<dyn ScalarField> = match self.domain {
            TpmsDomainKind::Box => Box::new(BoxSdf::new(center, half)),
            TpmsDomainKind::CylinderZ => {
                Box::new(CylinderSdf::new(center, half[0].min(half[1]), half[2]))
            }
        };
        let field = HybridTpmsField::new(domain, self.family, self.period_mm, self.wall_thickness_mm);
        if self.skin_thickness_mm > 0.0 {
            field.with_skin(self.skin_thickness_mm, 0.0)
        } else {
            field
        }
    }
}
