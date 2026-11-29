//! Region-of-interest (ROI) centroid rebasing and double-float (`df32`) precision helpers.
//!
//! Subtracting an `f64` ROI anchor before running LBVH, ray-beam, interference,
//! or `f32` GPU passes eliminates catastrophic cancellation when parts are placed
//! far from the world origin (for example `[100_000mm, -50_000mm, 25_000mm]`).

use serde::{Deserialize, Serialize};

use crate::lbvh::{Aabb3, TriRef};

/// Double-float (`hi + lo`) for high-precision `f32` GPU arithmetic.
///
/// Arithmetic expects finite, normalized limbs, as produced by [`Self::from_f64`]
/// for values in `f32` range. The roughly 48-bit precision assumes intermediates
/// stay finite and rounding residuals do not underflow.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Df32 {
    pub hi: f32,
    pub lo: f32,
}

#[allow(
    clippy::should_implement_trait,
    reason = "Named operations mirror the shader API"
)]
impl Df32 {
    /// Splits a finite `f64` in `f32` range into two `f32` limbs.
    #[must_use]
    pub fn from_f64(value: f64) -> Self {
        let hi = value as f32;
        let lo = (value - f64::from(hi)) as f32;
        Self { hi, lo }
    }

    /// Reconstructs the `f64` value from the two `f32` limbs.
    #[must_use]
    pub fn to_f64(self) -> f64 {
        f64::from(self.hi) + f64::from(self.lo)
    }

    /// Splits a 3D `f64` vector into `Df32` components.
    #[must_use]
    pub fn from_vec3(point: [f64; 3]) -> [Self; 3] {
        [
            Self::from_f64(point[0]),
            Self::from_f64(point[1]),
            Self::from_f64(point[2]),
        ]
    }

    /// Restores a 3D `f64` vector from `Df32` components.
    #[must_use]
    pub fn to_vec3(point: [Self; 3]) -> [f64; 3] {
        [point[0].to_f64(), point[1].to_f64(), point[2].to_f64()]
    }

    /// Adds two double-floats and renormalizes the result.
    #[must_use]
    pub fn add(self, rhs: Self) -> Self {
        let (hi, hi_error) = two_sum(self.hi, rhs.hi);
        let (lo, lo_error) = two_sum(self.lo, rhs.lo);
        let (middle, middle_error) = two_sum(hi_error, lo);
        let (sum, sum_error) = two_sum(hi, middle);
        Self::renormalize(sum, sum_error + (middle_error + lo_error))
    }

    /// Subtracts two double-floats and renormalizes the result.
    #[must_use]
    pub fn sub(self, rhs: Self) -> Self {
        self.add(Self {
            hi: -rhs.hi,
            lo: -rhs.lo,
        })
    }

    /// Multiplies two double-floats and renormalizes the result.
    #[must_use]
    pub fn mul(self, rhs: Self) -> Self {
        let (leading, trailing) = self.product_parts(rhs);
        leading.add(trailing)
    }

    /// Computes `self * rhs + addend`, retaining the product's rounding residuals
    /// through the addition before combining the leading and trailing terms.
    #[must_use]
    pub fn fma(self, rhs: Self, addend: Self) -> Self {
        let (leading, trailing) = self.product_parts(rhs);
        leading.add(addend).add(trailing)
    }

    // Keep the leading product separate so a later cancellation can expose the
    // cross terms and low-limb product even when they trail a full two-limb value.
    fn product_parts(self, rhs: Self) -> (Self, Self) {
        let leading = Self::exact_product(self.hi, rhs.hi);
        let trailing = Self::exact_product(self.hi, rhs.lo)
            .add(Self::exact_product(self.lo, rhs.hi))
            .add(Self::exact_product(self.lo, rhs.lo));
        (leading, trailing)
    }

    fn exact_product(a: f32, b: f32) -> Self {
        let (hi, lo) = two_prod(a, b);
        Self { hi, lo }
    }

    fn renormalize(hi: f32, lo: f32) -> Self {
        let (hi, lo) = two_sum(hi, lo);
        Self { hi, lo }
    }
}

/// Knuth TwoSum. Returns the rounded sum and its exact residual for finite
/// `f32` inputs when the sum stays finite. Either operand can be larger.
#[must_use]
pub fn two_sum(a: f32, b: f32) -> (f32, f32) {
    let sum = a + b;
    let b_rounded = sum - a;
    if b_rounded.is_infinite() && sum.is_finite() {
        // Near f32::MAX, reconstructing the larger operand can overflow.
        // The swapped calculation recovers the smaller operand instead.
        return (sum, a - (sum - b));
    }
    let a_rounded = sum - b_rounded;
    let error = (a - a_rounded) + (b - b_rounded);
    (sum, error)
}

/// Dekker TwoProd. Returns the rounded product and its exact residual when
/// the product is finite and the residual is representable in `f32`.
#[must_use]
pub fn two_prod(a: f32, b: f32) -> (f32, f32) {
    let product = a * b;
    // Leave room for the splitter's 12-bit shift and the smallest partial
    // product (up to 47 bits below the rounded product's exponent).
    const SPLIT_RANGE: std::ops::RangeInclusive<f32> =
        f32::from_bits(27 << 23)..=f32::from_bits(237 << 23); // 2^-100..=2^110
    const PRODUCT_RANGE: std::ops::RangeInclusive<f32> =
        f32::from_bits(49 << 23)..=f32::from_bits(247 << 23); // 2^-78..=2^120
    if !SPLIT_RANGE.contains(&a.abs())
        || !SPLIT_RANGE.contains(&b.abs())
        || !PRODUCT_RANGE.contains(&product.abs())
    {
        return (product, a.mul_add(b, -product));
    }

    let (a_hi, a_lo) = split(a);
    let (b_hi, b_lo) = split(b);
    let error = product - a_hi * b_hi;
    let error = error - a_lo * b_hi;
    let error = error - a_hi * b_lo;
    (product, a_lo * b_lo - error)
}

fn split(value: f32) -> (f32, f32) {
    const SPLITTER: f32 = 4097.0; // 2^12 + 1 for a 24-bit significand.
    let shifted = SPLITTER * value;
    let hi = shifted - (shifted - value);
    (hi, value - hi)
}

/// A 3D vector with double-float components.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Df32Vec3 {
    pub x: Df32,
    pub y: Df32,
    pub z: Df32,
}

#[allow(
    clippy::should_implement_trait,
    reason = "Named operations mirror the shader API"
)]
impl Df32Vec3 {
    /// Splits each component into two `f32` limbs.
    #[must_use]
    pub fn from_f64(point: [f64; 3]) -> Self {
        let [x, y, z] = Df32::from_vec3(point);
        Self { x, y, z }
    }

    /// Reconstructs the three components as `f64` values.
    #[must_use]
    pub fn to_f64(self) -> [f64; 3] {
        Df32::to_vec3([self.x, self.y, self.z])
    }

    /// Computes the dot product while preserving the lower product terms through
    /// cancellation of the leading products.
    #[must_use]
    pub fn dot(self, rhs: Self) -> Df32 {
        let (x_leading, x_trailing) = self.x.product_parts(rhs.x);
        let (y_leading, y_trailing) = self.y.product_parts(rhs.y);
        let (z_leading, z_trailing) = self.z.product_parts(rhs.z);
        let leading = x_leading.add(y_leading).add(z_leading);
        let trailing = x_trailing.add(y_trailing).add(z_trailing);
        leading.add(trailing)
    }

    /// Subtracts the corresponding components of two vectors.
    #[must_use]
    pub fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x.sub(rhs.x),
            y: self.y.sub(rhs.y),
            z: self.z.sub(rhs.z),
        }
    }

    /// Computes the right-handed cross product.
    #[must_use]
    pub fn cross(self, rhs: Self) -> Self {
        Self {
            x: Self::determinant(self.y, rhs.z, self.z, rhs.y),
            y: Self::determinant(self.z, rhs.x, self.x, rhs.z),
            z: Self::determinant(self.x, rhs.y, self.y, rhs.x),
        }
    }

    fn determinant(a: Df32, b: Df32, c: Df32, d: Df32) -> Df32 {
        let (ab_leading, ab_trailing) = a.product_parts(b);
        let (cd_leading, cd_trailing) = c.product_parts(d);
        ab_leading.sub(cd_leading).add(ab_trailing.sub(cd_trailing))
    }
}

/// Centroid-anchored local coordinate frame in millimeters (`f64`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoiAnchor {
    pub origin_mm: [f64; 3],
}

impl RoiAnchor {
    /// Creates an anchor at the specified world-space origin (in millimeters).
    #[must_use]
    pub const fn new(origin_mm: [f64; 3]) -> Self {
        Self { origin_mm }
    }

    /// Computes an ROI anchor at the bounding-box midpoint of `bounds`.
    #[must_use]
    pub fn from_bounds(bounds: Aabb3) -> Self {
        let origin_mm = std::array::from_fn(|axis| {
            let lo = bounds.min[axis];
            let hi = bounds.max[axis];
            if lo.is_finite() && hi.is_finite() {
                lo.midpoint(hi)
            } else {
                0.0
            }
        });
        Self { origin_mm }
    }

    /// Computes an ROI anchor at the bounding-box midpoint of all finite triangle vertices.
    #[must_use]
    pub fn from_triangles(triangles: &[TriRef]) -> Self {
        Self::from_triangles_and_aabbs(triangles, &[])
    }

    /// Computes a joint ROI anchor covering both triangles and auxiliary AABBs (such as keep-out zones).
    #[must_use]
    pub fn from_triangles_and_aabbs(triangles: &[TriRef], aabbs: &[Aabb3]) -> Self {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut saw_finite = false;

        let mut include = |point: [f64; 3]| {
            if point.into_iter().all(f64::is_finite) {
                saw_finite = true;
                for axis in 0..3 {
                    lo[axis] = lo[axis].min(point[axis]);
                    hi[axis] = hi[axis].max(point[axis]);
                }
            }
        };

        for tri in triangles {
            include(tri.a);
            include(tri.b);
            include(tri.c);
        }
        for bounds in aabbs {
            include(bounds.min);
            include(bounds.max);
        }

        if !saw_finite {
            return Self::default();
        }
        Self::from_bounds(Aabb3 { min: lo, max: hi })
    }

    /// Converts a world-space point into ROI-local `f64` coordinates.
    #[must_use]
    pub fn to_local_f64(&self, world: [f64; 3]) -> [f64; 3] {
        [
            world[0] - self.origin_mm[0],
            world[1] - self.origin_mm[1],
            world[2] - self.origin_mm[2],
        ]
    }

    /// Restores an ROI-local point back to world-space `f64` coordinates.
    #[must_use]
    pub fn to_world_f64(&self, local: [f64; 3]) -> [f64; 3] {
        [
            local[0] + self.origin_mm[0],
            local[1] + self.origin_mm[1],
            local[2] + self.origin_mm[2],
        ]
    }

    /// Subtracts the `f64` ROI anchor and casts the local coordinate to finite `f32`.
    #[must_use]
    pub fn to_local_f32(&self, world: [f64; 3]) -> Option<[f32; 3]> {
        let local = self.to_local_f64(world);
        let cast = [local[0] as f32, local[1] as f32, local[2] as f32];
        cast.into_iter().all(f32::is_finite).then_some(cast)
    }

    /// Rebases a single triangle into ROI-local `f64` coordinates.
    #[must_use]
    pub fn rebase_triangle(&self, tri: &TriRef) -> TriRef {
        TriRef {
            instance_id: tri.instance_id,
            face_slot_id: tri.face_slot_id,
            a: self.to_local_f64(tri.a),
            b: self.to_local_f64(tri.b),
            c: self.to_local_f64(tri.c),
        }
    }

    /// Rebases a slice of triangles into ROI-local `f64` coordinates.
    #[must_use]
    pub fn rebase_triangles(&self, triangles: &[TriRef]) -> Vec<TriRef> {
        triangles
            .iter()
            .map(|tri| self.rebase_triangle(tri))
            .collect()
    }

    /// Rebases an AABB into ROI-local `f64` coordinates.
    #[must_use]
    pub fn rebase_aabb(&self, bounds: &Aabb3) -> Aabb3 {
        Aabb3 {
            min: self.to_local_f64(bounds.min),
            max: self.to_local_f64(bounds.max),
        }
    }

    /// Restores an ROI-local AABB back into world `f64` coordinates.
    #[must_use]
    pub fn restore_aabb(&self, local_bounds: &Aabb3) -> Aabb3 {
        Aabb3 {
            min: self.to_world_f64(local_bounds.min),
            max: self.to_world_f64(local_bounds.max),
        }
    }

    /// Upper bound on `f32` ULP rounding error (in mm) for local coordinates within `local_bounds`.
    #[must_use]
    pub fn max_f32_ulp_mm(&self, local_bounds: &Aabb3) -> f64 {
        let max_abs = local_bounds
            .min
            .into_iter()
            .chain(local_bounds.max)
            .map(f64::abs)
            .filter(|v| v.is_finite())
            .fold(0.0_f64, f64::max);
        let val = max_abs as f32;
        if !val.is_finite() {
            return f64::INFINITY;
        }
        f64::from(val.next_up() - val).max(f64::from(f32::MIN_POSITIVE))
    }
}
