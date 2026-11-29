//! Vector operations for two- and three-dimensional CAD coordinates.

use crate::{SpatialError, tolerance::ZERO_LENGTH_EPSILON_MM};

pub fn finite2(v: [f64; 2]) -> bool {
    v.into_iter().all(f64::is_finite)
}

pub fn finite3(v: [f64; 3]) -> bool {
    v.into_iter().all(f64::is_finite)
}

pub fn add2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] + b[0], a[1] + b[1]]
}

pub fn sub2(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

pub fn scale2(v: [f64; 2], s: f64) -> [f64; 2] {
    v.map(|x| x * s)
}

pub fn dot2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

pub fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

pub fn norm_sq2(v: [f64; 2]) -> f64 {
    dot2(v, v)
}

pub fn norm2(v: [f64; 2]) -> f64 {
    v[0].hypot(v[1])
}

pub fn normalize2(v: [f64; 2]) -> Result<[f64; 2], SpatialError> {
    normalize(v, norm2)
}

pub fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn scale3(v: [f64; 3], s: f64) -> [f64; 3] {
    v.map(|x| x * s)
}

pub fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn norm_sq3(v: [f64; 3]) -> f64 {
    dot3(v, v)
}

pub fn norm3(v: [f64; 3]) -> f64 {
    v[0].hypot(v[1]).hypot(v[2])
}

pub fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm3(sub3(a, b))
}

pub fn normalize3(v: [f64; 3]) -> Result<[f64; 3], SpatialError> {
    normalize(v, norm3)
}

pub(crate) fn normalize<const N: usize>(
    v: [f64; N],
    norm: impl Fn([f64; N]) -> f64,
) -> Result<[f64; N], SpatialError> {
    if !v.into_iter().all(f64::is_finite) {
        return Err(SpatialError::NonFiniteNumber);
    }
    let len = norm(v);
    if len <= ZERO_LENGTH_EPSILON_MM {
        return Err(SpatialError::ZeroLengthVector);
    }
    if len.is_finite() {
        return Ok(v.map(|x| x / len));
    }
    let max = v.into_iter().map(f64::abs).fold(0.0, f64::max);
    let scaled = v.map(|x| x / max);
    let len = norm(scaled);
    Ok(scaled.map(|x| x / len))
}

/// Project `v` onto a possibly non-unit direction.
pub fn project3(v: [f64; 3], onto: [f64; 3]) -> Result<[f64; 3], SpatialError> {
    if !finite3(v) {
        return Err(SpatialError::NonFiniteNumber);
    }
    let axis = normalize3(onto)?;
    let projected = scale3(axis, dot3(v, axis));
    if !finite3(projected) {
        return Err(SpatialError::NonFiniteNumber);
    }
    Ok(projected)
}

pub fn reject3(v: [f64; 3], onto: [f64; 3]) -> Result<[f64; 3], SpatialError> {
    let rejected = sub3(v, project3(v, onto)?);
    if !finite3(rejected) {
        return Err(SpatialError::NonFiniteNumber);
    }
    Ok(rejected)
}

pub fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    add3(scale3(a, 1.0 - t), scale3(b, t))
}

/// Unsigned angle in radians, in `[0, π]`.
pub fn angle_between3(a: [f64; 3], b: [f64; 3]) -> Result<f64, SpatialError> {
    let a = normalize3(a)?;
    let b = normalize3(b)?;
    Ok(norm3(cross3(a, b)).atan2(dot3(a, b)))
}

/// Signed angle in radians between the projections onto the plane normal to `axis`.
pub fn signed_angle_about3(
    from: [f64; 3],
    to: [f64; 3],
    axis: [f64; 3],
) -> Result<f64, SpatialError> {
    let axis = normalize3(axis)?;
    let in_plane = |v| {
        let tangent = cross3(axis, normalize3(v)?);
        normalize3(cross3(tangent, axis)).map_err(|err| match err {
            SpatialError::ZeroLengthVector => SpatialError::ParallelVectors,
            _ => err,
        })
    };
    let from = in_plane(from)?;
    let to = in_plane(to)?;
    Ok(dot3(axis, cross3(from, to)).atan2(dot3(from, to)))
}

/// Complete a Z direction to a right-handed basis. The XY plane with +Z
/// normal uses the world X and Y axes.
pub fn orthonormal_basis(z_unit: [f64; 3]) -> Result<([f64; 3], [f64; 3]), SpatialError> {
    let z = normalize3(z_unit)?;
    let seed = if z[0].abs() <= z[1].abs() && z[0].abs() <= z[2].abs() {
        [1.0, 0.0, 0.0]
    } else if z[1].abs() <= z[2].abs() {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let y = normalize3(cross3(z, seed))?;
    Ok((cross3(y, z), y))
}
