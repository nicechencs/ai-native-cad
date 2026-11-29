use serde::{Deserialize, Serialize};

/// The kernel implementation and version that produced a geometry result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelFingerprint {
    pub kernel_id: String,
    pub kernel_version: String,
}

impl KernelFingerprint {
    pub fn new(kernel_id: impl Into<String>, kernel_version: impl Into<String>) -> Self {
        Self {
            kernel_id: kernel_id.into(),
            kernel_version: kernel_version.into(),
        }
    }
}

/// Static types carried by graph node ports and values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IrType {
    Scalar,
    Int,
    Bool,
    String,
    Length,
    Angle,
    Force,
    Pressure,
    Mass,
    Density,
    Vec2Length,
    Vec3Length,
    Vec3Dir,
    Solid,
    Surface,
    #[serde(rename = "subd")]
    SubD,
    ScalarField,
    VectorField,
    Sketch,
    Assembly,
    Component,
    TopoRef,
    BlobRef,
    ExternalRef,
    Point3,
    Frame,
    Plane,
    #[serde(rename = "curve_3d")]
    Curve3D,
}
