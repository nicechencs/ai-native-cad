//! 6-DOF rigid pose and assembly component state.
//!
//! `rotation_deg` is `[rx, ry, rz]` in degrees. The rotation matrix is the
//! ZYX Tait-Bryan product `Rz(rz) * Ry(ry) * Rx(rx)`.

use cad_math::{Mat3, Mat4, norm_sq3};
use serde::{Deserialize, Serialize};

pub(crate) use cad_math::{
    add3 as add, cross3 as cross, dot3 as dot, finite3, scale3 as scale, sub3 as sub,
};

/// Rigid transform of one assembly component, in millimetres and degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RigidPose {
    /// Component origin in the assembly frame, in millimetres.
    pub translation_mm: [f64; 3],
    /// ZYX Euler angles `[rx, ry, rz]` in degrees.
    pub rotation_deg: [f64; 3],
}

impl RigidPose {
    /// Identity pose: origin, with no rotation.
    pub fn identity() -> Self {
        Self {
            translation_mm: [0.0, 0.0, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
        }
    }

    /// Construct a pose from a row-major, proper orthonormal rotation matrix.
    /// At gimbal lock, the equivalent Euler representation uses zero roll.
    pub fn from_matrix(translation_mm: [f64; 3], rot: [[f64; 3]; 3]) -> Self {
        Self {
            translation_mm,
            rotation_deg: mat3_to_zyx_deg(rot),
        }
    }

    /// `Rz(rz) * Ry(ry) * Rx(rx)`, row-major.
    ///
    /// Column `i` is the image of the corresponding local basis vector.
    pub fn rotation_matrix(&self) -> [[f64; 3]; 3] {
        Mat3::from_euler_zyx_deg(self.rotation_deg).m
    }

    /// Map a point from the component frame into the assembly frame.
    pub fn transform_point(&self, local: [f64; 3]) -> [f64; 3] {
        Mat4::from_rotation_translation(
            Mat3::from_rows(self.rotation_matrix()),
            self.translation_mm,
        )
        .transform_point(local)
    }

    /// Map a free vector by the rotation only. Length is preserved.
    pub fn transform_dir(&self, local: [f64; 3]) -> [f64; 3] {
        Mat3::from_rows(self.rotation_matrix()).mul_vec(local)
    }
}

impl Default for RigidPose {
    fn default() -> Self {
        Self::identity()
    }
}

/// One rigid body in an assembly.
///
/// A grounded component keeps its pose. Its six degrees of freedom are left
/// out of the solver variable vector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssemblyComponent {
    pub id: String,
    pub pose: RigidPose,
    /// When true, the pose is fixed and excluded from the free variables.
    pub grounded: bool,
}

/// Rodrigues' formula for an assembly-frame rotation vector in radians.
pub(crate) fn so3_exp(omega_rad: [f64; 3]) -> [[f64; 3]; 3] {
    Mat3::so3_exp(omega_rad).m
}

pub(crate) fn mat3_mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    Mat3::from_rows(a).mul_mat(Mat3::from_rows(b)).m
}

/// Correct roundoff in a near-rotation using its first two columns.
pub(crate) fn orthonormalize_mat3(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mat = Mat3::from_rows(m);
    if let Ok(rot) = mat.orthonormalize() {
        return rot.m;
    }
    // Preserve the solver's near-zero fallback for degenerate inputs.
    let [x, y, _] = mat.transpose().m;
    let x = unit(x);
    let z = unit(cross(x, y));
    Mat3::from_cols([x, cross(z, x), z]).m
}

pub(crate) fn mat3_to_zyx_deg(r: [[f64; 3]; 3]) -> [f64; 3] {
    Mat3::from_rows(r).to_euler_zyx_deg()
}

pub(crate) fn length(a: [f64; 3]) -> f64 {
    norm_sq3(a).sqrt()
}

/// Unit vector. A near-zero input returns zero so callers can detect it.
pub(crate) fn unit(a: [f64; 3]) -> [f64; 3] {
    let len = length(a);
    if len < 1e-15 {
        [0.0, 0.0, 0.0]
    } else {
        scale(a, 1.0 / len)
    }
}
