//! Shared numerical tolerances and spatial geometry for CAD crates.
//!
//! Spatial coordinates use a right-handed, Z-up system and millimetres.
//! Euler angles use degrees in `[rx, ry, rz]` order with `Rz * Ry * Rx`.
//! Axis-angle and rotation-vector operations use radians.

#![forbid(unsafe_code)]

pub mod aabb;
pub mod distance;
pub mod frame;
pub mod geometry;
pub mod spline;
pub mod tolerance;
pub mod transform;
pub mod vec;

pub use frame::CoordFrame3D;
pub use geometry::{
    Line3D, LineClosestPoints, Plane3D, RigidFitResult, SymmetricEigen3, align_point_sets_rigid,
    symmetric_eigen_3x3,
};
pub use spline::{BSpline2D, BSpline3D, CurveParameterization};
pub use transform::{Mat3, Mat4, Quat};
pub use vec::{
    add2, add3, angle_between3, cross2, cross3, dist3, dot2, dot3, finite2, finite3, lerp3,
    norm_sq2, norm_sq3, norm2, norm3, normalize2, normalize3, orthonormal_basis, project3, reject3,
    scale2, scale3, signed_angle_about3, sub2, sub3,
};

/// Failure to construct or solve a spatial operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialError {
    NonFiniteNumber,
    ZeroLengthVector,
    CollinearPoints,
    ParallelVectors,
    SingularMatrix,
    NotRigidTransform,
    InsufficientPoints,
    InvalidChordTolerance,
    SampleLimitExceeded,
}

impl std::fmt::Display for SpatialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NonFiniteNumber => "non-finite number",
            Self::ZeroLengthVector => "zero-length vector",
            Self::CollinearPoints => "collinear points",
            Self::ParallelVectors => "parallel vectors",
            Self::SingularMatrix => "singular matrix",
            Self::NotRigidTransform => "not a proper rigid transform",
            Self::InsufficientPoints => {
                "rigid fitting requires equal point counts of at least three"
            }
            Self::InvalidChordTolerance => "chord tolerance must be finite and positive",
            Self::SampleLimitExceeded => "adaptive sampling needs a larger sample limit",
        })
    }
}

impl std::error::Error for SpatialError {}
