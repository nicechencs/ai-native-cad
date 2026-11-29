//! Right-handed, orthonormal coordinate frames.

use crate::{
    Mat3, Mat4, Plane3D, Quat, SpatialError, add3, cross3, finite3, normalize3, orthonormal_basis,
    sub3,
};

const RIGID_TOLERANCE: f64 = 1e-5;

/// The axes are unit vectors expressed in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoordFrame3D {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
}

impl Default for CoordFrame3D {
    fn default() -> Self {
        Self::world()
    }
}

impl CoordFrame3D {
    pub const fn world() -> Self {
        Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }
    }

    pub fn from_origin_normal(origin: [f64; 3], normal: [f64; 3]) -> Result<Self, SpatialError> {
        Self::from_origin_z_x(origin, normal, None)
    }

    /// Set the local Z axis and optionally choose X by projecting an X hint.
    pub fn from_origin_z_x(
        origin: [f64; 3],
        z_axis: [f64; 3],
        x_hint: Option<[f64; 3]>,
    ) -> Result<Self, SpatialError> {
        if !finite3(origin) {
            return Err(SpatialError::NonFiniteNumber);
        }
        let z_axis = normalize3(z_axis)?;
        let (x_axis, y_axis) = if let Some(hint) = x_hint {
            let y = normalize3(cross3(z_axis, normalize3(hint)?)).map_err(|err| match err {
                SpatialError::ZeroLengthVector => SpatialError::ParallelVectors,
                _ => err,
            })?;
            (cross3(y, z_axis), y)
        } else {
            orthonormal_basis(z_axis)?
        };
        Ok(Self {
            origin,
            x_axis,
            y_axis,
            z_axis,
        })
    }

    pub fn from_origin_x_y(
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_hint: [f64; 3],
    ) -> Result<Self, SpatialError> {
        if !finite3(origin) {
            return Err(SpatialError::NonFiniteNumber);
        }
        let rotation = Mat3::from_cols([x_axis, y_hint, [0.0; 3]]).orthonormalize()?;
        Ok(Self::from_rotation(origin, rotation))
    }

    pub fn from_three_points(
        origin: [f64; 3],
        x_point: [f64; 3],
        xy_point: [f64; 3],
    ) -> Result<Self, SpatialError> {
        Self::from_origin_x_y(origin, sub3(x_point, origin), sub3(xy_point, origin)).map_err(
            |err| match err {
                SpatialError::ZeroLengthVector | SpatialError::ParallelVectors => {
                    SpatialError::CollinearPoints
                }
                _ => err,
            },
        )
    }

    pub fn from_pose(translation_mm: [f64; 3], rotation_deg: [f64; 3]) -> Self {
        Self::from_rotation(translation_mm, Mat3::from_euler_zyx_deg(rotation_deg))
    }

    /// Import a proper rigid transform, correcting accepted roundoff in its axes.
    pub fn from_mat4(mat: Mat4) -> Result<Self, SpatialError> {
        if !mat.is_finite() {
            return Err(SpatialError::NonFiniteNumber);
        }
        if !mat.is_rigid(RIGID_TOLERANCE) {
            return Err(SpatialError::NotRigidTransform);
        }
        let rotation = mat.linear_mat3().orthonormalize()?;
        Ok(Self::from_rotation(mat.translation(), rotation))
    }

    fn from_rotation(origin: [f64; 3], rot: Mat3) -> Self {
        let [x_axis, y_axis, z_axis] = rot.transpose().m;
        Self {
            origin,
            x_axis,
            y_axis,
            z_axis,
        }
    }

    pub fn rotation_mat3(&self) -> Mat3 {
        Mat3::from_cols([self.x_axis, self.y_axis, self.z_axis])
    }

    pub fn to_world_matrix(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.rotation_mat3(), self.origin)
    }

    pub fn from_world_matrix(&self) -> Mat4 {
        self.to_world_matrix().inverse_rigid()
    }

    pub fn local_to_world_point(&self, point: [f64; 3]) -> [f64; 3] {
        add3(self.local_to_world_dir(point), self.origin)
    }

    pub fn world_to_local_point(&self, point: [f64; 3]) -> [f64; 3] {
        self.world_to_local_dir(sub3(point, self.origin))
    }

    /// Rotate a vector into world coordinates, preserving its length.
    pub fn local_to_world_dir(&self, dir: [f64; 3]) -> [f64; 3] {
        self.rotation_mat3().mul_vec(dir)
    }

    /// Rotate a vector into local coordinates, preserving its length.
    pub fn world_to_local_dir(&self, dir: [f64; 3]) -> [f64; 3] {
        self.rotation_mat3().transpose().mul_vec(dir)
    }

    pub fn compose(&self, local_child: &Self) -> Self {
        Self::from_rotation(
            self.local_to_world_point(local_child.origin),
            self.rotation_mat3().mul_mat(local_child.rotation_mat3()),
        )
    }

    pub fn relative_to(&self, reference: &Self) -> Self {
        Self::from_rotation(
            reference.world_to_local_point(self.origin),
            reference
                .rotation_mat3()
                .transpose()
                .mul_mat(self.rotation_mat3()),
        )
    }

    /// Move world-space geometry from this frame's placement to `target`.
    pub fn transform_to(&self, target: &Self) -> Mat4 {
        target.to_world_matrix().mul_mat(self.from_world_matrix())
    }

    pub fn offset_local(&self, delta_mm: [f64; 3]) -> Self {
        Self {
            origin: self.local_to_world_point(delta_mm),
            ..*self
        }
    }

    pub fn rotate_local_axis(&self, axis: [f64; 3], angle_rad: f64) -> Result<Self, SpatialError> {
        let local = Mat3::from_axis_angle(axis, angle_rad)?;
        Ok(Self::from_rotation(
            self.origin,
            self.rotation_mat3().mul_mat(local),
        ))
    }

    pub fn rotate_local_euler_deg(&self, rotation_deg: [f64; 3]) -> Self {
        Self::from_rotation(
            self.origin,
            self.rotation_mat3()
                .mul_mat(Mat3::from_euler_zyx_deg(rotation_deg)),
        )
    }

    pub fn to_euler_zyx_deg(&self) -> [f64; 3] {
        self.rotation_mat3().to_euler_zyx_deg()
    }

    pub fn to_quat(&self) -> Quat {
        Quat::from_mat3(self.rotation_mat3())
    }

    pub fn xy_plane(&self) -> Plane3D {
        Plane3D {
            origin: self.origin,
            normal: self.z_axis,
        }
    }

    /// The XZ plane faces +Y, matching the CAD sketch-plane offset convention.
    pub fn xz_plane(&self) -> Plane3D {
        Plane3D {
            origin: self.origin,
            normal: self.y_axis,
        }
    }

    pub fn yz_plane(&self) -> Plane3D {
        Plane3D {
            origin: self.origin,
            normal: self.x_axis,
        }
    }
}
