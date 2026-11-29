//! Row-major matrices and Hamilton quaternions for column-vector transforms.

use std::f64::consts::PI;

use crate::vec::normalize;
use crate::{
    SpatialError, add3, cross3, dot3, finite3, norm_sq3, norm3, normalize3, orthonormal_basis,
    scale3, sub3,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat3 {
    pub m: [[f64; 3]; 3],
}

impl Mat3 {
    pub const fn identity() -> Self {
        Self::from_rows([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]])
    }

    pub const fn from_rows(m: [[f64; 3]; 3]) -> Self {
        Self { m }
    }

    pub fn from_cols(cols: [[f64; 3]; 3]) -> Self {
        Self::from_rows(cols).transpose()
    }

    pub fn transpose(&self) -> Self {
        Self::from_rows(std::array::from_fn(|i| {
            std::array::from_fn(|j| self.m[j][i])
        }))
    }

    pub fn determinant(&self) -> f64 {
        let [a, b, c] = self.m;
        dot3(a, cross3(b, c))
    }

    pub fn try_inverse(&self) -> Result<Self, SpatialError> {
        invert(self.m).map(Self::from_rows)
    }

    pub fn mul_mat(&self, rhs: Self) -> Self {
        let cols = rhs.transpose().m;
        Self::from_rows(self.m.map(|row| cols.map(|col| dot3(row, col))))
    }

    pub fn mul_vec(&self, v: [f64; 3]) -> [f64; 3] {
        self.m.map(|row| dot3(row, v))
    }

    /// Build a proper rotation using the first two columns as axis hints.
    pub fn orthonormalize(&self) -> Result<Self, SpatialError> {
        if !self.m.into_iter().all(finite3) {
            return Err(SpatialError::NonFiniteNumber);
        }
        let [x, y, _] = self.transpose().m;
        let x = normalize3(x)?;
        let y = normalize3(y)?;
        let z = normalize3(cross3(x, y)).map_err(|err| match err {
            SpatialError::ZeroLengthVector => SpatialError::ParallelVectors,
            _ => err,
        })?;
        Ok(Self::from_cols([x, cross3(z, x), z]))
    }

    /// Exponential map from a rotation vector in radians.
    pub fn so3_exp(omega_rad: [f64; 3]) -> Self {
        let theta = norm3(omega_rad);
        if theta < 1e-4 {
            let theta_sq = norm_sq3(omega_rad);
            return Self::rodrigues(omega_rad, 1.0 - theta_sq / 6.0, 0.5 - theta_sq / 24.0);
        }
        let axis = omega_rad.map(|v| v / theta);
        Self::rodrigues(axis, theta.sin(), 2.0 * (theta * 0.5).sin().powi(2))
    }

    fn rodrigues(v: [f64; 3], skew_factor: f64, squared_factor: f64) -> Self {
        let [x, y, z] = v;
        let skew = [[0.0, -z, y], [z, 0.0, -x], [-y, x, 0.0]];
        let skew_squared = [
            [-y * y - z * z, x * y, x * z],
            [x * y, -x * x - z * z, y * z],
            [x * z, y * z, -x * x - y * y],
        ];
        Self::from_rows(std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                f64::from(i == j) + skew_factor * skew[i][j] + squared_factor * skew_squared[i][j]
            })
        }))
    }

    /// Principal rotation vector, in radians, for a proper rotation matrix.
    pub fn so3_log(&self) -> [f64; 3] {
        let r = self.m;
        let skew = scale3(
            [r[2][1] - r[1][2], r[0][2] - r[2][0], r[1][0] - r[0][1]],
            0.5,
        );
        let sin_theta = norm3(skew);
        let cos_theta = ((r[0][0] + r[1][1] + r[2][2] - 1.0) * 0.5).clamp(-1.0, 1.0);
        let theta = sin_theta.atan2(cos_theta);
        if theta < 1e-4 {
            return scale3(skew, 1.0 + theta * theta / 6.0);
        }
        if PI - theta < 1e-4 {
            // The symmetric part is cos(theta) I + (1 - cos(theta)) axis*axis^T.
            let i = (0..3)
                .max_by(|&i, &j| r[i][i].total_cmp(&r[j][j]))
                .expect("three diagonal entries");
            let factor = 1.0 - cos_theta;
            let largest = ((r[i][i] - cos_theta) / factor).sqrt();
            let axis = std::array::from_fn(|j| {
                if i == j {
                    largest
                } else {
                    (r[i][j] + r[j][i]) / (2.0 * factor * largest)
                }
            });
            let sign = if dot3(axis, skew) < 0.0 { -1.0 } else { 1.0 };
            return scale3(axis, sign * theta / norm3(axis));
        }
        scale3(skew, theta / sin_theta)
    }

    pub fn from_axis_angle(axis: [f64; 3], angle_rad: f64) -> Result<Self, SpatialError> {
        if !angle_rad.is_finite() {
            return Err(SpatialError::NonFiniteNumber);
        }
        let axis = normalize3(axis)?;
        Ok(Self::rodrigues(
            axis,
            angle_rad.sin(),
            2.0 * (angle_rad * 0.5).sin().powi(2),
        ))
    }

    pub fn from_euler_zyx_deg([rx, ry, rz]: [f64; 3]) -> Self {
        let (sx, cx) = rx.to_radians().sin_cos();
        let (sy, cy) = ry.to_radians().sin_cos();
        let (sz, cz) = rz.to_radians().sin_cos();
        Self::from_rows([
            [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
            [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
            [-sy, cy * sx, cy * cx],
        ])
    }

    /// Recover `[rx, ry, rz]` in degrees. At gimbal lock roll is zero.
    pub fn to_euler_zyx_deg(&self) -> [f64; 3] {
        let r = self.m;
        let cos_y = r[2][1].hypot(r[2][2]).max(r[0][0].hypot(r[1][0]));
        let ry = (-r[2][0]).atan2(cos_y);
        let (rx, rz) = if r[2][0].abs() >= 1.0 - 1e-12 && cos_y < 1e-15 {
            (0.0, (-r[0][1]).atan2(r[1][1]))
        } else {
            let (cz_scaled, sz_scaled) = (r[0][0], r[1][0]);
            let rz = sz_scaled.atan2(cz_scaled);
            // Undo yaw on the second row. Both atan2 arguments share cos(y).
            let rx = (sz_scaled * r[0][2] - cz_scaled * r[1][2])
                .atan2(cz_scaled * r[1][1] - sz_scaled * r[0][1]);
            (rx, rz)
        };
        [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()]
    }

    pub fn is_orthonormal(&self, tol: f64) -> bool {
        tol.is_finite()
            && self.m.into_iter().all(finite3)
            && self
                .transpose()
                .mul_mat(*self)
                .m
                .iter()
                .enumerate()
                .all(|(i, row)| {
                    row.iter()
                        .enumerate()
                        .all(|(j, &v)| (v - f64::from(i == j)).abs() <= tol)
                })
    }

    pub fn is_proper_rotation(&self, tol: f64) -> bool {
        self.is_orthonormal(tol) && self.determinant() > 0.0
    }
}

/// Quaternion in XYZW order. Rotation operations expect a unit quaternion
/// or normalize it before use, as documented on the individual methods.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

impl Quat {
    pub const fn identity() -> Self {
        Self::from_xyzw(0.0, 0.0, 0.0, 1.0)
    }

    pub const fn from_xyzw(x: f64, y: f64, z: f64, w: f64) -> Self {
        Self { x, y, z, w }
    }

    fn xyzw(self) -> [f64; 4] {
        [self.x, self.y, self.z, self.w]
    }

    fn from_array([x, y, z, w]: [f64; 4]) -> Self {
        Self::from_xyzw(x, y, z, w)
    }

    pub fn from_axis_angle(axis: [f64; 3], angle_rad: f64) -> Result<Self, SpatialError> {
        if !angle_rad.is_finite() {
            return Err(SpatialError::NonFiniteNumber);
        }
        let (sin_half, cos_half) = (angle_rad * 0.5).sin_cos();
        let [x, y, z] = scale3(normalize3(axis)?, sin_half);
        Ok(Self::from_xyzw(x, y, z, cos_half))
    }

    pub fn from_euler_zyx_deg(rotation_deg: [f64; 3]) -> Self {
        Self::from_mat3(Mat3::from_euler_zyx_deg(rotation_deg))
    }

    /// Convert a proper rotation matrix using the largest quaternion component.
    pub fn from_mat3(mat: Mat3) -> Self {
        let r = mat.m;
        let candidates = [
            1.0 + r[0][0] - r[1][1] - r[2][2],
            1.0 - r[0][0] + r[1][1] - r[2][2],
            1.0 - r[0][0] - r[1][1] + r[2][2],
            1.0 + r[0][0] + r[1][1] + r[2][2],
        ];
        let index = (0..4)
            .max_by(|&i, &j| candidates[i].total_cmp(&candidates[j]))
            .expect("four components");
        let v = 0.5 * candidates[index].sqrt();
        let s = 0.25 / v;
        let xy = (r[0][1] + r[1][0]) * s;
        let xz = (r[0][2] + r[2][0]) * s;
        let yz = (r[1][2] + r[2][1]) * s;
        let wx = (r[2][1] - r[1][2]) * s;
        let wy = (r[0][2] - r[2][0]) * s;
        let wz = (r[1][0] - r[0][1]) * s;
        match index {
            0 => Self::from_xyzw(v, xy, xz, wx),
            1 => Self::from_xyzw(xy, v, yz, wy),
            2 => Self::from_xyzw(xz, yz, v, wz),
            _ => Self::from_xyzw(wx, wy, wz, v),
        }
    }

    /// Shortest rotation from one nonzero direction to another.
    pub fn from_rotation_arc(from: [f64; 3], to: [f64; 3]) -> Result<Self, SpatialError> {
        let from = normalize3(from)?;
        let to = normalize3(to)?;
        let cos = dot3(from, to);
        // Remove the component parallel to `from` before taking the cross
        // product so its direction stays accurate even near a half turn.
        let delta = if cos < 0.0 {
            add3(to, from)
        } else {
            sub3(to, from)
        };
        let cross = cross3(from, delta);
        let sin = norm3(cross);
        if sin <= f64::EPSILON {
            if cos >= 0.0 {
                return Ok(Self::identity());
            }
            let ([x, y, z], _) = orthonormal_basis(from)?;
            return Ok(Self::from_xyzw(x, y, z, 0.0));
        }
        let (sin_half, cos_half) = (0.5 * sin.atan2(cos)).sin_cos();
        let [x, y, z] = cross.map(|v| (v / sin) * sin_half);
        Ok(Self::from_xyzw(x, y, z, cos_half))
    }

    pub fn norm(&self) -> f64 {
        quat_norm(self.xyzw())
    }

    pub fn normalize(&self) -> Result<Self, SpatialError> {
        normalize(self.xyzw(), quat_norm).map(Self::from_array)
    }

    pub fn conjugate(&self) -> Self {
        Self::from_xyzw(-self.x, -self.y, -self.z, self.w)
    }

    pub fn inverse(&self) -> Result<Self, SpatialError> {
        let unit = self.normalize()?.conjugate();
        let norm = self.norm();
        if norm.is_finite() {
            return Ok(Self::from_array(unit.xyzw().map(|v| v / norm)));
        }
        let max = self.xyzw().map(f64::abs).into_iter().fold(0.0, f64::max);
        let norm_scaled = quat_norm(self.xyzw().map(|v| v / max));
        Ok(Self::from_array(
            unit.xyzw().map(|v| (v / norm_scaled) / max),
        ))
    }

    pub fn mul_quat(&self, rhs: Self) -> Self {
        let a = [self.x, self.y, self.z];
        let b = [rhs.x, rhs.y, rhs.z];
        let [x, y, z] = add3(add3(scale3(b, self.w), scale3(a, rhs.w)), cross3(a, b));
        Self::from_xyzw(x, y, z, self.w * rhs.w - dot3(a, b))
    }

    /// Rotate a vector using the corresponding rotation matrix.
    pub fn rotate_vec(&self, v: [f64; 3]) -> [f64; 3] {
        self.to_mat3().mul_vec(v)
    }

    /// Interpolate along the shortest arc. Both endpoints must be nonzero.
    pub fn slerp(self, other: Self, t: f64) -> Self {
        let a = self.rotation_components();
        let mut b = other.rotation_components();
        let mut dot: f64 = (0..4).map(|i| a[i] * b[i]).sum();
        if dot < 0.0 {
            b = b.map(|v| -v);
            dot = -dot;
        }
        let (wa, wb) = if dot > 0.9995 {
            (1.0 - t, t)
        } else {
            let angle = dot.acos();
            let sin = angle.sin();
            (((1.0 - t) * angle).sin() / sin, (t * angle).sin() / sin)
        };
        let q = Self::from_array(std::array::from_fn(|i| wa * a[i] + wb * b[i]));
        Self::from_array(q.rotation_components())
    }

    /// Convert a nonzero quaternion to its rotation, independent of its scale.
    pub fn to_mat3(&self) -> Mat3 {
        let [x, y, z, w] = self.rotation_components();
        Mat3::from_rows([
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - z * w),
                2.0 * (x * z + y * w),
            ],
            [
                2.0 * (x * y + z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - x * w),
            ],
            [
                2.0 * (x * z - y * w),
                2.0 * (y * z + x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ])
    }

    /// Axis and principal angle in radians. The identity uses the X axis.
    pub fn to_axis_angle(&self) -> ([f64; 3], f64) {
        let [x, y, z, w] = self.rotation_components();
        let v = if w < 0.0 { [-x, -y, -z] } else { [x, y, z] };
        let sin_half = norm3(v);
        if sin_half == 0.0 {
            return ([1.0, 0.0, 0.0], 0.0);
        }
        (v.map(|c| c / sin_half), 2.0 * sin_half.atan2(w.abs()))
    }

    pub fn to_euler_zyx_deg(&self) -> [f64; 3] {
        self.to_mat3().to_euler_zyx_deg()
    }

    // Infinitely many nonzero scalar multiples encode the same rotation.
    // Scaling first also keeps normalization in range at both float extremes.
    fn rotation_components(&self) -> [f64; 4] {
        let q = self.xyzw();
        let max = q.map(f64::abs).into_iter().fold(0.0, f64::max);
        let scaled = q.map(|v| v / max);
        let len = quat_norm(scaled);
        scaled.map(|v| v / len)
    }
}

fn quat_norm([x, y, z, w]: [f64; 4]) -> f64 {
    x.hypot(y).hypot(z.hypot(w))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4 {
    pub m: [[f64; 4]; 4],
}

impl Mat4 {
    pub const fn identity() -> Self {
        Self::from_rows([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    pub const fn from_rows(m: [[f64; 4]; 4]) -> Self {
        Self { m }
    }

    pub fn from_rotation_translation(rot: Mat3, t: [f64; 3]) -> Self {
        let [a, b, c] = rot.m;
        Self::from_rows([
            [a[0], a[1], a[2], t[0]],
            [b[0], b[1], b[2], t[1]],
            [c[0], c[1], c[2], t[2]],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    pub fn from_translation(t: [f64; 3]) -> Self {
        Self::from_rotation_translation(Mat3::identity(), t)
    }

    pub fn from_scale([sx, sy, sz]: [f64; 3]) -> Self {
        Self::from_rotation_translation(
            Mat3::from_rows([[sx, 0.0, 0.0], [0.0, sy, 0.0], [0.0, 0.0, sz]]),
            [0.0; 3],
        )
    }

    pub fn from_axis_angle(axis: [f64; 3], angle_rad: f64) -> Result<Self, SpatialError> {
        Ok(Self::from_rotation_translation(
            Mat3::from_axis_angle(axis, angle_rad)?,
            [0.0; 3],
        ))
    }

    /// Rotate about the axis through `origin`, leaving `origin` fixed.
    pub fn from_axis_angle_about(
        origin: [f64; 3],
        axis: [f64; 3],
        angle_rad: f64,
    ) -> Result<Self, SpatialError> {
        let rot = Mat3::from_axis_angle(axis, angle_rad)?;
        let t = sub3(origin, rot.mul_vec(origin));
        if !finite3(t) {
            return Err(SpatialError::NonFiniteNumber);
        }
        Ok(Self::from_rotation_translation(rot, t))
    }

    pub fn from_euler_zyx_deg(rotation_deg: [f64; 3]) -> Self {
        Self::from_pose([0.0; 3], rotation_deg)
    }

    pub fn from_pose(translation_mm: [f64; 3], rotation_deg: [f64; 3]) -> Self {
        Self::from_rotation_translation(Mat3::from_euler_zyx_deg(rotation_deg), translation_mm)
    }

    pub fn from_quat(q: Quat) -> Self {
        Self::from_rotation_translation(q.to_mat3(), [0.0; 3])
    }

    /// Apply local scale, followed by rotation and translation.
    pub fn from_trs(translation: [f64; 3], q: Quat, scale: [f64; 3]) -> Self {
        let rot = q.to_mat3();
        let linear = Mat3::from_rows(rot.m.map(|row| std::array::from_fn(|i| row[i] * scale[i])));
        Self::from_rotation_translation(linear, translation)
    }

    pub fn from_reflection(
        plane_origin: [f64; 3],
        plane_normal: [f64; 3],
    ) -> Result<Self, SpatialError> {
        let n = normalize3(plane_normal)?;
        let t = scale3(n, 2.0 * dot3(plane_origin, n));
        if !finite3(t) {
            return Err(SpatialError::NonFiniteNumber);
        }
        Ok(Self::reflection(n, t))
    }

    pub(crate) fn reflection(n: [f64; 3], translation: [f64; 3]) -> Self {
        let linear = Mat3::from_rows(std::array::from_fn(|i| {
            std::array::from_fn(|j| f64::from(i == j) - 2.0 * n[i] * n[j])
        }));
        Self::from_rotation_translation(linear, translation)
    }

    pub fn mul_mat(&self, rhs: Self) -> Self {
        Self::from_rows(std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..4).map(|k| self.m[i][k] * rhs.m[k][j]).sum())
        }))
    }

    /// Transform an affine point (homogeneous coordinate `w = 1`).
    pub fn transform_point(&self, p: [f64; 3]) -> [f64; 3] {
        add3(self.transform_vector(p), self.translation())
    }

    /// Apply the linear part, preserving the effect of scale and shear.
    pub fn transform_vector(&self, v: [f64; 3]) -> [f64; 3] {
        self.linear_mat3().mul_vec(v)
    }

    /// Apply the linear part and normalize a direction. A collapsed direction returns zero.
    pub fn transform_dir(&self, d: [f64; 3]) -> [f64; 3] {
        let v = self.transform_vector(d);
        match normalize3(v) {
            Ok(unit) => unit,
            Err(SpatialError::ZeroLengthVector) => [0.0; 3],
            Err(_) => [f64::NAN; 3],
        }
    }

    /// Transform a surface normal by the inverse transpose and normalize it.
    pub fn transform_normal(&self, n: [f64; 3]) -> Result<[f64; 3], SpatialError> {
        let n = normalize3(n)?;
        let normal = self.linear_mat3().try_inverse()?.transpose().mul_vec(n);
        // The inverse can shrink a valid normal below the input-length threshold.
        let max = normal.map(f64::abs).into_iter().fold(0.0, f64::max);
        if max == 0.0 || !finite3(normal) {
            return normalize3(normal);
        }
        normalize3(normal.map(|v| v / max))
    }

    pub fn linear_mat3(&self) -> Mat3 {
        Mat3::from_rows(std::array::from_fn(|i| {
            [self.m[i][0], self.m[i][1], self.m[i][2]]
        }))
    }

    pub fn translation(&self) -> [f64; 3] {
        [self.m[0][3], self.m[1][3], self.m[2][3]]
    }

    pub fn linear_determinant(&self) -> f64 {
        self.linear_mat3().determinant()
    }

    pub fn is_rigid(&self, tol: f64) -> bool {
        self.is_affine(tol) && self.linear_mat3().is_proper_rotation(tol)
    }

    /// Test for an orientation-reversing affine isometry.
    pub fn is_reflection(&self, tol: f64) -> bool {
        self.is_affine(tol)
            && self.linear_mat3().is_orthonormal(tol)
            && self.linear_determinant() < 0.0
    }

    fn is_affine(&self, tol: f64) -> bool {
        self.is_finite()
            && self.m[3]
                .iter()
                .zip([0.0, 0.0, 0.0, 1.0])
                .all(|(a, b)| (a - b).abs() <= tol)
    }

    pub(crate) fn is_finite(&self) -> bool {
        self.m.iter().flatten().all(|v| v.is_finite())
    }

    /// Fast inverse for an affine isometry, including a reflection.
    pub fn inverse_rigid(&self) -> Self {
        let inverse = self.linear_mat3().transpose();
        let t = scale3(inverse.mul_vec(self.translation()), -1.0);
        Self::from_rotation_translation(inverse, t)
    }

    /// General inverse, including matrices with a non-affine last row.
    pub fn try_inverse(&self) -> Result<Self, SpatialError> {
        invert(self.m).map(Self::from_rows)
    }
}

// Gauss-Jordan elimination with partial pivoting. An absolute pivot cutoff
// would incorrectly reject invertible matrices expressed at small scales.
fn invert<const N: usize>(mut a: [[f64; N]; N]) -> Result<[[f64; N]; N], SpatialError> {
    if !a.iter().flatten().all(|v| v.is_finite()) {
        return Err(SpatialError::NonFiniteNumber);
    }
    let mut inverse: [[f64; N]; N] =
        std::array::from_fn(|i| std::array::from_fn(|j| f64::from(i == j)));
    // Track the magnitude of the terms that formed each remaining entry.
    // A pivot left over from cancellation can be roundoff even if nonzero.
    let mut scale = a.map(|row| row.map(f64::abs));
    for col in 0..N {
        let pivot_row = (col..N)
            .max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))
            .expect("at least one pivot candidate");
        let pivot = a[pivot_row][col];
        if !pivot.is_finite() {
            return Err(SpatialError::NonFiniteNumber);
        }
        if pivot == 0.0 || pivot.abs() / scale[pivot_row][col] <= N as f64 * f64::EPSILON {
            return Err(SpatialError::SingularMatrix);
        }
        a.swap(pivot_row, col);
        scale.swap(pivot_row, col);
        inverse.swap(pivot_row, col);
        for value in &mut a[col][col + 1..] {
            *value /= pivot;
        }
        inverse[col] = inverse[col].map(|v| v / pivot);
        for row in 0..N {
            let factor = a[row][col];
            if row != col && factor != 0.0 {
                for j in col + 1..N {
                    let term = factor * a[col][j];
                    scale[row][j] = scale[row][j].max(term.abs());
                    a[row][j] -= term;
                }
                for j in 0..N {
                    inverse[row][j] -= factor * inverse[col][j];
                }
            }
        }
    }
    if !inverse.iter().flatten().all(|v| v.is_finite()) {
        return Err(SpatialError::NonFiniteNumber);
    }
    Ok(inverse)
}
