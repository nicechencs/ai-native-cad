//! Strongly-typed V2.0 mechanical feature specifications (`FeatureSpec`) and
//! deterministic lossless conversion to/from [`IrNode`].

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use cad_math::{CoordFrame3D, Mat3, Mat4, SpatialError};
use serde::{Deserialize, Serialize};

use crate::sketch::{collect_curve_params, default_curve_param, validate_parametric_curve};
use crate::{
    AngleUnit, BlobHandle, DatumPlane, ExternalRefId, FlangeHoleSpec, IrError, IrNode, IrType,
    IrValue, LengthUnit, NodeId, NodeKind, NodeState, OUTPUT_PORT, ParamId, Quantity,
    SheetMetalBendPosition, SheetMetalBendSide, SheetMetalReliefSpec, SketchDimValue,
    SketchPlaneSpec, StructuredSketch2D, TopoRefExpr, wire,
};

/// Canonical input key carrying the deterministic serialized [`FeatureSpec`] payload
/// on nodes constructed via [`IrNode::from_feature_spec`].
pub const FEATURE_SPEC_PORT: &str = "feature_spec";

fn default_output_port() -> String {
    OUTPUT_PORT.to_owned()
}

/// A dimensional feature input bound either to a literal physical [`Quantity`],
/// a graph parameter [`ParamId`], or an upstream node output port.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum DimInput {
    Literal(Quantity),
    Param {
        param_id: ParamId,
    },
    NodeOutput {
        node_id: NodeId,
        #[serde(default = "default_output_port")]
        port: String,
    },
}

impl DimInput {
    pub fn mm(value: f64) -> Result<Self, IrError> {
        Ok(Self::Literal(Quantity::length(value, LengthUnit::Mm)?))
    }

    pub fn deg(value: f64) -> Result<Self, IrError> {
        Ok(Self::Literal(Quantity::angle(value, AngleUnit::Deg)?))
    }

    pub const fn quantity(q: Quantity) -> Self {
        Self::Literal(q)
    }

    pub fn param(param_id: impl Into<ParamId>) -> Self {
        Self::Param {
            param_id: param_id.into(),
        }
    }

    pub fn node(node_id: impl Into<NodeId>) -> Self {
        Self::NodeOutput {
            node_id: node_id.into(),
            port: OUTPUT_PORT.to_owned(),
        }
    }

    fn to_port_value(&self) -> Option<IrValue> {
        match self {
            Self::Literal(q) => Some(IrValue::Quantity(*q)),
            Self::Param { .. } => None,
            Self::NodeOutput { node_id, port } => Some(IrValue::NodeRef {
                node_id: node_id.clone(),
                port: port.clone(),
            }),
        }
    }

    fn from_port_value(value: &IrValue) -> Option<Self> {
        match value {
            IrValue::Quantity(q) => Some(Self::Literal(*q)),
            IrValue::NodeRef { node_id, port } => Some(Self::NodeOutput {
                node_id: node_id.clone(),
                port: port.clone(),
            }),
            _ => None,
        }
    }

    fn collect_param(&self, out: &mut BTreeSet<ParamId>) {
        if let Self::Param { param_id } = self {
            out.insert(param_id.clone());
        }
    }

    fn validate_expected(&self, node_id: &NodeId, expected: IrType, field: &str) -> Result<(), IrError> {
        match self {
            Self::Literal(q) => {
                if !q.canonical_value().is_finite() {
                    return Err(IrError::NonFiniteNumber);
                }
                if q.ir_type() != expected {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: format!("field `{field}` expects {:?}, got {:?}", expected, q.ir_type()),
                    });
                }
                Ok(())
            }
            Self::Param { param_id } => {
                if param_id.0.trim().is_empty() {
                    return Err(IrError::EmptyId { entity: "parameter" });
                }
                Ok(())
            }
            Self::NodeOutput { node_id: target, .. } => {
                if target.0.trim().is_empty() {
                    return Err(IrError::EmptyId { entity: "node" });
                }
                Ok(())
            }
        }
    }
}

/// An integer count feature input bound to a literal integer, a [`ParamId`],
/// or an upstream node output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum IntInput {
    Literal {
        value: i64,
    },
    Param {
        param_id: ParamId,
    },
    NodeOutput {
        node_id: NodeId,
        #[serde(default = "default_output_port")]
        port: String,
    },
}

impl IntInput {
    pub const fn literal(value: i64) -> Self {
        Self::Literal { value }
    }

    pub fn param(param_id: impl Into<ParamId>) -> Self {
        Self::Param {
            param_id: param_id.into(),
        }
    }

    pub fn node(node_id: impl Into<NodeId>) -> Self {
        Self::NodeOutput {
            node_id: node_id.into(),
            port: OUTPUT_PORT.to_owned(),
        }
    }

    fn to_port_value(&self) -> Option<IrValue> {
        match self {
            Self::Literal { value } => Some(IrValue::Int(*value)),
            Self::Param { .. } => None,
            Self::NodeOutput { node_id, port } => Some(IrValue::NodeRef {
                node_id: node_id.clone(),
                port: port.clone(),
            }),
        }
    }

    fn from_port_value(value: &IrValue) -> Option<Self> {
        match value {
            IrValue::Int(v) => Some(Self::Literal { value: *v }),
            IrValue::NodeRef { node_id, port } => Some(Self::NodeOutput {
                node_id: node_id.clone(),
                port: port.clone(),
            }),
            _ => None,
        }
    }

    pub(crate) fn collect_param(&self, out: &mut BTreeSet<ParamId>) {
        if let Self::Param { param_id } = self {
            out.insert(param_id.clone());
        }
    }

    pub(crate) fn validate_range(
        &self,
        node_id: &NodeId,
        field: &str,
        range: RangeInclusive<i64>,
    ) -> Result<(), IrError> {
        match self {
            Self::Literal { value } if !range.contains(value) => Err(IrError::InvalidFeatureSpec {
                node_id: node_id.clone(),
                message: format!("field `{field}` must be in {range:?}"),
            }),
            Self::Param { param_id } if param_id.0.trim().is_empty() => Err(IrError::EmptyId {
                entity: "parameter",
            }),
            Self::NodeOutput { node_id, .. } => check_node_id(node_id, "node"),
            _ => Ok(()),
        }
    }
}

/// Boolean combination behavior for sketch-based solid features (`Extrude` / `Revolve`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureBodyOp {
    #[default]
    NewBody,
    Join,
    Cut,
    Intersect,
}

/// A 3D point input bound either to literal millimeter coordinates or to an
/// upstream `DatumPoint` node output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum Point3Input {
    Literal {
        #[serde(serialize_with = "wire::vec3")]
        position_mm: [f64; 3],
    },
    DatumPoint {
        node_id: NodeId,
    },
}

impl Point3Input {
    pub const fn literal(position_mm: [f64; 3]) -> Self {
        Self::Literal { position_mm }
    }

    pub fn datum_point(node_id: impl Into<NodeId>) -> Self {
        Self::DatumPoint {
            node_id: node_id.into(),
        }
    }

    pub fn validate(&self) -> Result<(), IrError> {
        match self {
            Self::Literal { position_mm } => check_finite_vec3(position_mm),
            Self::DatumPoint { node_id } => check_node_id(node_id, "datum_point"),
        }
    }

    pub fn referenced_node(&self) -> Option<&NodeId> {
        match self {
            Self::Literal { .. } => None,
            Self::DatumPoint { node_id } => Some(node_id),
        }
    }
}

/// Path source for a `Sweep` feature.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SweepPathSpec {
    Sketch { node_id: NodeId },
    Polyline { points_mm: Vec<[f64; 3]> },
    #[serde(rename = "curve_3d")]
    Curve3D {
        node_id: NodeId,
    },
}

/// How an extrusion terminates when an explicit depth mode is provided.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExtrudeDepthSpec {
    Blind { distance: DimInput },
    ThroughAll,
    UpToNext,
    UpToFace { face: TopoRefExpr },
}

impl ExtrudeDepthSpec {
    fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        match self {
            Self::Blind { distance } => {
                distance.validate_expected(node_id, IrType::Length, "depth_spec.distance")
            }
            Self::UpToFace { face } if face.trim().is_empty() => Err(IrError::InvalidFeatureSpec {
                node_id: node_id.clone(),
                message: "extrude up_to_face reference cannot be empty".to_owned(),
            }),
            _ => Ok(()),
        }
    }
}

/// Depth specification for `Hole`, `StdFastenerHole`, and `KeywayBore`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HoleDepthSpec {
    ThroughAll,
    Blind { depth: DimInput },
}

/// Hole cross-section geometry for generic `Hole` features.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HoleProfileSpec {
    Simple,
    Counterbore {
        bore_diameter: DimInput,
        bore_depth: DimInput,
    },
    Countersink {
        sink_diameter: DimInput,
        sink_angle: DimInput,
    },
}

/// Standardized fastener hole families backed by `cad-stdlib`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FastenerHoleStandard {
    Iso4762Counterbore,
    Iso10642Countersink,
    MetricTapDrill,
    MetricClearance,
}

/// Secondary linear pattern axis definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearPatternAxisSpec {
    #[serde(serialize_with = "wire::vec3")]
    pub direction: [f64; 3],
    pub count: IntInput,
    pub spacing: DimInput,
}

/// Boolean operation mode for `FeatureSpec::Boolean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanOpKind {
    Union,
    Subtract,
    Intersect,
}

/// Direct B-Rep face modification operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DirectFaceEditOp {
    Offset {
        distance: DimInput,
    },
    Move {
        #[serde(serialize_with = "wire::vec3")]
        delta_mm: [f64; 3],
    },
    DeleteAndHeal,
}

/// Geometry source for an assembly `ComponentInstance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ComponentSourceSpec {
    LocalNode { node_id: NodeId },
    ExternalRef { ref_id: ExternalRefId },
}

/// Rigid-body 3D assembly mate constraint kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MateKindSpec {
    Coincident,
    Concentric,
    Distance {
        value: DimInput,
    },
    Angle {
        value: DimInput,
    },
    Parallel,
    Perpendicular,
    Gear {
        #[serde(serialize_with = "wire::number")]
        ratio: f64,
    },
}

/// Declarative engineering assertion rule checked during verification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignAssertionKind {
    VolumeBounds {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_mm3: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_mm3: Option<f64>,
    },
    MinWallThickness {
        min: DimInput,
    },
    BooleanCondition {
        condition: NodeId,
    },
    Custom {
        expression: String,
        #[serde(default)]
        params: BTreeMap<String, String>,
    },
}

/// Geometry defining a datum coordinate frame in its parent coordinate system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum DatumFrameDef {
    OriginNormalX {
        #[serde(serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        normal: [f64; 3],
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_vec3"
        )]
        x_axis: Option<[f64; 3]>,
    },
    OriginXY {
        #[serde(serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        x_axis: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        y_hint: [f64; 3],
    },
    ThreePoints {
        #[serde(serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        x_point_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        xy_point_mm: [f64; 3],
    },
    ThreePointRefs {
        origin: Point3Input,
        x_point: Point3Input,
        xy_point: Point3Input,
    },
    OnCurve {
        curve: NodeId,
        #[serde(default, serialize_with = "wire::number")]
        parameter: f64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_vec3"
        )]
        up_hint: Option<[f64; 3]>,
    },
    Pose {
        #[serde(default, serialize_with = "wire::vec3")]
        translation_mm: [f64; 3],
        #[serde(default, serialize_with = "wire::vec3")]
        rotation_deg: [f64; 3],
    },
    FromMatrix {
        #[serde(serialize_with = "serialize_mat4")]
        matrix: [[f64; 4]; 4],
    },
}

impl DatumFrameDef {
    fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        match self {
            Self::ThreePointRefs {
                origin,
                x_point,
                xy_point,
            } => {
                origin.validate()?;
                x_point.validate()?;
                xy_point.validate()?;
                Ok(())
            }
            Self::OnCurve {
                curve,
                parameter,
                up_hint,
            } => validate_curve_ref_and_param(
                node_id,
                curve,
                *parameter,
                up_hint,
                "datum frame on_curve",
            ),
            _ => {
                let frame = match self {
                    Self::OriginNormalX {
                        origin_mm,
                        normal,
                        x_axis,
                    } => CoordFrame3D::from_origin_z_x(*origin_mm, *normal, *x_axis),
                    Self::OriginXY {
                        origin_mm,
                        x_axis,
                        y_hint,
                    } => CoordFrame3D::from_origin_x_y(*origin_mm, *x_axis, *y_hint),
                    Self::ThreePoints {
                        origin_mm,
                        x_point_mm,
                        xy_point_mm,
                    } => CoordFrame3D::from_three_points(*origin_mm, *x_point_mm, *xy_point_mm),
                    Self::Pose {
                        translation_mm,
                        rotation_deg,
                    } => {
                        check_finite_vec3(translation_mm)?;
                        check_finite_vec3(rotation_deg)?;
                        Ok(CoordFrame3D::from_pose(*translation_mm, *rotation_deg))
                    }
                    Self::FromMatrix { matrix } => {
                        CoordFrame3D::from_mat4(Mat4::from_rows(*matrix))
                    }
                    Self::ThreePointRefs { .. } | Self::OnCurve { .. } => unreachable!(),
                };
                frame
                    .map(|_| ())
                    .map_err(|err| spatial_error(node_id, "datum frame", err))
            }
        }
    }
}

/// Geometry defining a datum plane in 3D space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum DatumPlaneDef {
    FromFrame {
        frame: NodeId,
        #[serde(default)]
        plane: DatumPlane,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<SketchDimValue>,
    },
    OffsetDatum {
        plane: DatumPlane,
        offset: SketchDimValue,
    },
    ThroughThreePoints {
        origin: Point3Input,
        x_point: Point3Input,
        xy_point: Point3Input,
    },
    NormalToCurve {
        curve: NodeId,
        #[serde(default, serialize_with = "wire::number")]
        parameter: f64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_vec3"
        )]
        up_hint: Option<[f64; 3]>,
    },
}

impl DatumPlaneDef {
    fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        match self {
            Self::FromFrame { frame, offset, .. } => {
                check_node_id(frame, "frame")?;
                if let Some(dim) = offset {
                    dim.validate_expected_type(node_id, IrType::Length, "datum plane offset")?;
                }
                Ok(())
            }
            Self::OffsetDatum { offset, .. } => {
                offset.validate_expected_type(node_id, IrType::Length, "datum plane offset")
            }
            Self::ThroughThreePoints {
                origin,
                x_point,
                xy_point,
            } => {
                origin.validate()?;
                x_point.validate()?;
                xy_point.validate()?;
                Ok(())
            }
            Self::NormalToCurve {
                curve,
                parameter,
                up_hint,
            } => validate_curve_ref_and_param(
                node_id,
                curve,
                *parameter,
                up_hint,
                "datum plane normal_to_curve",
            ),
        }
    }

    fn collect_params(&self, out: &mut BTreeSet<ParamId>) {
        match self {
            Self::FromFrame {
                offset: Some(dim), ..
            }
            | Self::OffsetDatum { offset: dim, .. } => {
                if let Some(param_id) = dim.referenced_param() {
                    out.insert(param_id.clone());
                }
            }
            _ => {}
        }
    }
}

/// Parametric 3D curve specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Curve3DDef {
    SplineInterpolate {
        points: Vec<Point3Input>,
        #[serde(default)]
        closed: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_vec3"
        )]
        start_tangent: Option<[f64; 3]>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_vec3"
        )]
        end_tangent: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        samples_per_span: Option<u32>,
    },
    Polyline {
        points: Vec<Point3Input>,
        #[serde(default)]
        closed: bool,
    },
    Helix {
        radius: DimInput,
        pitch: DimInput,
        #[serde(serialize_with = "wire::number")]
        turns: f64,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default)]
        left_handed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        samples_per_turn: Option<u32>,
    },
    Parametric {
        #[serde(default = "default_curve_param")]
        t_param: String,
        t_min: String,
        t_max: String,
        x_expr: String,
        y_expr: String,
        z_expr: String,
        #[serde(default)]
        closed: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        chord_tolerance_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_samples: Option<u32>,
    },
}

impl Curve3DDef {
    fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        match self {
            Self::SplineInterpolate {
                points,
                closed,
                start_tangent,
                end_tangent,
                samples_per_span,
            } => {
                let min_pts = if *closed { 3 } else { 2 };
                if points.len() < min_pts {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: format!(
                            "curve_3d spline_interpolate requires at least {min_pts} points"
                        ),
                    });
                }
                for pt in points {
                    pt.validate()?;
                }
                if let Some(t) = start_tangent {
                    check_nonzero_dir(node_id, t, "start_tangent")?;
                }
                if let Some(t) = end_tangent {
                    check_nonzero_dir(node_id, t, "end_tangent")?;
                }
                if let Some(0) = samples_per_span {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "curve_3d samples_per_span must be >= 1".to_owned(),
                    });
                }
                Ok(())
            }
            Self::Polyline { points, closed } => {
                let min_pts = if *closed { 3 } else { 2 };
                if points.len() < min_pts {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: format!("curve_3d polyline requires at least {min_pts} points"),
                    });
                }
                for pt in points {
                    pt.validate()?;
                }
                Ok(())
            }
            Self::Helix {
                radius,
                pitch,
                turns,
                origin_mm,
                samples_per_turn,
                ..
            } => {
                radius.validate_expected(node_id, IrType::Length, "radius")?;
                if let DimInput::Literal(q) = radius
                    && q.canonical_value() <= 0.0
                {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "curve_3d helix radius must be positive".to_owned(),
                    });
                }
                pitch.validate_expected(node_id, IrType::Length, "pitch")?;
                if let DimInput::Literal(q) = pitch
                    && q.canonical_value() <= 0.0
                {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "curve_3d helix pitch must be positive".to_owned(),
                    });
                }
                if !turns.is_finite() {
                    return Err(IrError::NonFiniteNumber);
                }
                if *turns <= 0.0 {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "curve_3d helix turns must be positive".to_owned(),
                    });
                }
                check_finite_vec3(origin_mm)?;
                if let Some(0) = samples_per_turn {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "curve_3d helix samples_per_turn must be >= 1".to_owned(),
                    });
                }
                Ok(())
            }
            Self::Parametric {
                t_param,
                t_min,
                t_max,
                x_expr,
                y_expr,
                z_expr,
                chord_tolerance_mm,
                max_samples,
                ..
            } => validate_parametric_curve(
                node_id,
                t_param,
                &[
                    ("t_min", t_min),
                    ("t_max", t_max),
                    ("x_expr", x_expr),
                    ("y_expr", y_expr),
                    ("z_expr", z_expr),
                ],
                *chord_tolerance_mm,
                *max_samples,
            ),
        }
    }

    fn collect_params(&self, out: &mut BTreeSet<ParamId>) {
        match self {
            Self::Helix { radius, pitch, .. } => {
                radius.collect_param(out);
                pitch.collect_param(out);
            }
            Self::Parametric {
                t_param,
                t_min,
                t_max,
                x_expr,
                y_expr,
                z_expr,
                ..
            } => {
                collect_curve_params(t_param, &[t_min, t_max, x_expr, y_expr, z_expr], out);
            }
            Self::SplineInterpolate { .. } | Self::Polyline { .. } => {}
        }
    }
}

/// A rigid motion for a solid. An omitted source frame uses world coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransformSpec {
    TranslateRotate {
        #[serde(default, serialize_with = "wire::vec3")]
        translation_mm: [f64; 3],
        #[serde(default, serialize_with = "wire::vec3")]
        rotation_deg: [f64; 3],
    },
    RotateAxis {
        #[serde(default, serialize_with = "wire::vec3")]
        axis_origin_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        axis_direction: [f64; 3],
        angle: DimInput,
    },
    Matrix {
        #[serde(serialize_with = "serialize_mat4")]
        matrix: [[f64; 4]; 4],
    },
    FrameToFrame {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_frame: Option<NodeId>,
        to_frame: NodeId,
    },
}

impl TransformSpec {
    fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        match self {
            Self::TranslateRotate {
                translation_mm,
                rotation_deg,
            } => {
                check_finite_vec3(translation_mm)?;
                check_finite_vec3(rotation_deg)
            }
            Self::RotateAxis {
                axis_origin_mm,
                axis_direction,
                angle,
            } => {
                check_finite_vec3(axis_origin_mm)?;
                Mat3::from_axis_angle(*axis_direction, 0.0)
                    .map_err(|err| spatial_error(node_id, "rotation axis", err))?;
                angle.validate_expected(node_id, IrType::Angle, "angle")
            }
            Self::Matrix { matrix } => {
                check_finite_mat4(matrix)?;
                if !Mat4::from_rows(*matrix).is_rigid(1e-4) {
                    return Err(spatial_error(
                        node_id,
                        "transform matrix",
                        SpatialError::NotRigidTransform,
                    ));
                }
                Ok(())
            }
            Self::FrameToFrame {
                from_frame,
                to_frame,
            } => {
                if let Some(frame) = from_frame {
                    check_node_id(frame, "from_frame")?;
                }
                check_node_id(to_frame, "to_frame")
            }
        }
    }
}

/// Complete V2.0 strongly-typed mechanical feature & assembly specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "feature", rename_all = "snake_case", deny_unknown_fields)]
pub enum FeatureSpec {
    DatumPoint {
        #[serde(serialize_with = "wire::vec3")]
        position_mm: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_frame: Option<NodeId>,
    },
    DatumFrame {
        definition: DatumFrameDef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_frame: Option<NodeId>,
    },
    DatumPlane {
        definition: DatumPlaneDef,
    },
    #[serde(rename = "curve_3d")]
    Curve3D {
        definition: Curve3DDef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_frame: Option<NodeId>,
    },
    Transform {
        solid: NodeId,
        transform: TransformSpec,
        #[serde(default)]
        copy: bool,
    },
    PrimitiveBox {
        width: DimInput,
        depth: DimInput,
        height: DimInput,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
    },
    PrimitiveCylinder {
        radius: DimInput,
        height: DimInput,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
    },
    #[serde(rename = "sketch_2d")]
    Sketch2D(StructuredSketch2D),
    Extrude {
        sketch: NodeId,
        distance: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth_spec: Option<ExtrudeDepthSpec>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_vec3"
        )]
        direction: Option<[f64; 3]>,
        #[serde(default)]
        symmetric: bool,
        #[serde(default)]
        operation: FeatureBodyOp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<NodeId>,
    },
    Revolve {
        sketch: NodeId,
        #[serde(default, serialize_with = "wire::vec3")]
        axis_origin_mm: [f64; 3],
        #[serde(default = "default_z_axis", serialize_with = "wire::vec3")]
        axis_direction: [f64; 3],
        angle: DimInput,
        #[serde(default)]
        operation: FeatureBodyOp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<NodeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axis_frame: Option<NodeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axis_point: Option<NodeId>,
    },
    Sweep {
        profile: NodeId,
        path: SweepPathSpec,
        #[serde(default)]
        keep_normal: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        twist_angle: Option<DimInput>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        end_scale: Option<f64>,
    },
    Loft {
        sections: Vec<NodeId>,
        #[serde(default)]
        guides: Vec<NodeId>,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        as_surface: bool,
    },
    Hole {
        solid: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_face: Option<TopoRefExpr>,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_neg_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
        diameter: DimInput,
        depth: HoleDepthSpec,
        profile: HoleProfileSpec,
    },
    StdFastenerHole {
        solid: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_face: Option<TopoRefExpr>,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_neg_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
        standard: FastenerHoleStandard,
        designation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clearance_class: Option<String>,
        depth: HoleDepthSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_depth: Option<DimInput>,
    },
    Fillet {
        solid: NodeId,
        edges: Vec<TopoRefExpr>,
        radius: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_radius: Option<DimInput>,
    },
    Chamfer {
        solid: NodeId,
        edges: Vec<TopoRefExpr>,
        distance: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        distance2: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle: Option<DimInput>,
    },
    Shell {
        solid: NodeId,
        open_faces: Vec<TopoRefExpr>,
        thickness: DimInput,
        #[serde(default = "default_true")]
        inward: bool,
    },
    Draft {
        solid: NodeId,
        faces: Vec<TopoRefExpr>,
        #[serde(serialize_with = "wire::vec3")]
        pull_direction: [f64; 3],
        neutral_plane: SketchPlaneSpec,
        angle: DimInput,
    },
    LinearPattern {
        solid: NodeId,
        #[serde(serialize_with = "wire::vec3")]
        direction: [f64; 3],
        count: IntInput,
        spacing: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        second_direction: Option<LinearPatternAxisSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<NodeId>,
    },
    PolarPattern {
        solid: NodeId,
        #[serde(default, serialize_with = "wire::vec3")]
        axis_origin_mm: [f64; 3],
        #[serde(default = "default_z_axis", serialize_with = "wire::vec3")]
        axis_direction: [f64; 3],
        count: IntInput,
        total_angle: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_angle: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<NodeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axis_point: Option<NodeId>,
    },
    Mirror {
        solid: NodeId,
        plane: SketchPlaneSpec,
        #[serde(default = "default_true")]
        keep_original: bool,
    },
    Boolean {
        op: BooleanOpKind,
        target: NodeId,
        tools: Vec<NodeId>,
    },
    DirectFaceEdit {
        solid: NodeId,
        face: TopoRefExpr,
        edit: DirectFaceEditOp,
    },
    ImportStep {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blob: Option<BlobHandle>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default = "default_one", serialize_with = "wire::number")]
        scale: f64,
        #[serde(default)]
        as_reference_only: bool,
    },
    ComponentInstance {
        source: ComponentSourceSpec,
        #[serde(default, serialize_with = "wire::vec3")]
        translation_mm: [f64; 3],
        #[serde(default, serialize_with = "wire::vec3")]
        rotation_deg: [f64; 3],
        #[serde(default)]
        grounded: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        placeholder_envelope: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder_note: Option<String>,
    },
    MateConstraint {
        left: NodeId,
        right: NodeId,
        left_ref: TopoRefExpr,
        right_ref: TopoRefExpr,
        mate_kind: MateKindSpec,
        #[serde(default)]
        flip: bool,
    },
    TagTopology {
        solid: NodeId,
        tag: String,
        targets: Vec<TopoRefExpr>,
    },
    DesignAssertion {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<NodeId>,
        assertion_id: String,
        kind: DesignAssertionKind,
    },
    SpurGear {
        module: DimInput,
        teeth: IntInput,
        face_width: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pressure_angle: Option<DimInput>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        profile_shift_x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backlash: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bore_diameter: Option<DimInput>,
        #[serde(default)]
        keyway: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub_diameter: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub_length: Option<DimInput>,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
    },
    HelicalGear {
        module: DimInput,
        teeth: IntInput,
        face_width: DimInput,
        helix_angle: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pressure_angle: Option<DimInput>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        profile_shift_x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backlash: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bore_diameter: Option<DimInput>,
        #[serde(default)]
        keyway: bool,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
    },
    KeywayBore {
        solid: NodeId,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_neg_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
        #[serde(default = "default_x_axis", serialize_with = "wire::vec3")]
        key_direction: [f64; 3],
        shaft_diameter: DimInput,
        depth: HoleDepthSpec,
        #[serde(default = "default_true")]
        standard_din6885: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_width: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_depth: Option<DimInput>,
    },
    HelicalSpring {
        wire_diameter: DimInput,
        mean_diameter: DimInput,
        #[serde(serialize_with = "wire::number")]
        active_coils: f64,
        free_length: DimInput,
        #[serde(default = "default_spring_end_style")]
        end_style: String,
        #[serde(default)]
        left_handed: bool,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
    },
    PrimitiveSphere {
        radius: DimInput,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
    },
    PrimitiveTorus {
        major_radius: DimInput,
        minor_radius: DimInput,
        #[serde(default, serialize_with = "wire::vec3")]
        origin_mm: [f64; 3],
        #[serde(default = "default_z_axis", serialize_with = "wire::vec3")]
        axis: [f64; 3],
    },
    SplitBody {
        solid: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plane: Option<SketchPlaneSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_solid: Option<NodeId>,
        #[serde(default = "default_true")]
        keep_positive: bool,
    },
    SheetMetalBaseFlange {
        sketch: NodeId,
        thickness: DimInput,
        default_bend_radius: DimInput,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        k_factor: Option<f64>,
        #[serde(default)]
        relief: SheetMetalReliefSpec,
    },
    SheetMetalEdgeFlange {
        solid: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edge_ref: Option<TopoRefExpr>,
        #[serde(serialize_with = "wire::vec3")]
        bend_line_start_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        bend_line_end_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        sheet_normal: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        outward_dir: [f64; 3],
        #[serde(default)]
        bend_side: SheetMetalBendSide,
        #[serde(default)]
        bend_position: SheetMetalBendPosition,
        angle: DimInput,
        flange_length: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inner_radius: Option<DimInput>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        k_factor: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_offset: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_offset: Option<DimInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relief: Option<SheetMetalReliefSpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        holes: Vec<FlangeHoleSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_2d: Option<Vec<[f64; 2]>>,
    },
    SheetMetalCurl {
        solid: NodeId,
        #[serde(serialize_with = "wire::vec3")]
        edge_start_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        edge_end_mm: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        sheet_normal: [f64; 3],
        #[serde(serialize_with = "wire::vec3")]
        outward_dir: [f64; 3],
        #[serde(default)]
        bend_side: SheetMetalBendSide,
        inner_radius: DimInput,
        sweep_angle: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lead_in: Option<DimInput>,
        #[serde(default)]
        symmetric_u_crimp: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        k_factor: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relief: Option<SheetMetalReliefSpec>,
    },
}

const fn default_x_axis() -> [f64; 3] {
    [1.0, 0.0, 0.0]
}

fn default_spring_end_style() -> String {
    "closed_ground".to_owned()
}

const fn default_z_axis() -> [f64; 3] {
    [0.0, 0.0, 1.0]
}

const fn default_neg_z_axis() -> [f64; 3] {
    [0.0, 0.0, -1.0]
}

const fn default_true() -> bool {
    true
}

const fn is_false(v: &bool) -> bool {
    !*v
}

const fn default_one() -> f64 {
    1.0
}

fn serialize_mat4<S: serde::Serializer>(
    matrix: &[[f64; 4]; 4],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    check_finite_mat4(matrix).map_err(serde::ser::Error::custom)?;
    matrix
        .map(|row| row.map(wire::canonical_zero))
        .serialize(serializer)
}

fn check_finite_mat4(matrix: &[[f64; 4]; 4]) -> Result<(), IrError> {
    if matrix.iter().flatten().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err(IrError::NonFiniteNumber)
    }
}

fn spatial_error(node_id: &NodeId, field: &str, error: SpatialError) -> IrError {
    match error {
        SpatialError::NonFiniteNumber => IrError::NonFiniteNumber,
        _ => IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message: format!("{field}: {error}"),
        },
    }
}

fn check_node_id(id: &NodeId, entity: &'static str) -> Result<(), IrError> {
    if id.0.trim().is_empty() {
        return Err(IrError::EmptyId { entity });
    }
    Ok(())
}

fn serialize_opt_vec3<S: serde::Serializer>(
    v: &Option<[f64; 3]>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match v {
        Some(arr) => wire::vec3(arr, serializer),
        None => serializer.serialize_none(),
    }
}

pub(crate) fn serialize_opt_number<S: serde::Serializer>(
    v: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match v {
        Some(n) => wire::number(n, serializer),
        None => serializer.serialize_none(),
    }
}

fn node_ref(node_id: &NodeId) -> IrValue {
    IrValue::NodeRef {
        node_id: node_id.clone(),
        port: OUTPUT_PORT.to_owned(),
    }
}

fn check_finite_vec3(v: &[f64; 3]) -> Result<(), IrError> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(IrError::NonFiniteNumber)
    }
}

fn check_nonzero_dir(node_id: &NodeId, dir: &[f64; 3], field: &str) -> Result<(), IrError> {
    check_finite_vec3(dir)?;
    if dir.iter().all(|x| *x == 0.0) {
        return Err(IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message: format!("direction `{field}` cannot be the zero vector"),
        });
    }
    Ok(())
}

fn check_norm_dir(node_id: &NodeId, dir: &[f64; 3], field: &str) -> Result<(), IrError> {
    check_finite_vec3(dir)?;
    let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if norm <= 1e-9 {
        return Err(IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message: format!("vector `{field}` must have norm > 1e-9"),
        });
    }
    Ok(())
}

fn validate_curve_ref_and_param(
    node_id: &NodeId,
    curve: &NodeId,
    parameter: f64,
    up_hint: &Option<[f64; 3]>,
    context: &str,
) -> Result<(), IrError> {
    check_node_id(curve, "curve")?;
    if !parameter.is_finite() {
        return Err(IrError::NonFiniteNumber);
    }
    if !(0.0..=1.0).contains(&parameter) {
        return Err(IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message: format!("{context} parameter must be in 0.0..=1.0"),
        });
    }
    if let Some(up) = up_hint {
        check_nonzero_dir(node_id, up, "up_hint")?;
    }
    Ok(())
}

fn check_k_factor(node_id: &NodeId, k_factor: Option<f64>) -> Result<(), IrError> {
    if let Some(k) = k_factor {
        if !k.is_finite() {
            return Err(IrError::NonFiniteNumber);
        }
        if k <= 0.0 || k >= 1.0 {
            return Err(IrError::InvalidFeatureSpec {
                node_id: node_id.clone(),
                message: "k_factor must be strictly between 0.0 and 1.0".to_owned(),
            });
        }
    }
    Ok(())
}

impl FeatureSpec {
    /// Return the corresponding legacy-compatible [`NodeKind`] for this feature.
    pub const fn node_kind(&self) -> NodeKind {
        match self {
            Self::PrimitiveBox { .. } => NodeKind::PrimitiveBox,
            Self::PrimitiveCylinder { .. } => NodeKind::PrimitiveCylinder,
            Self::Sketch2D(_) => NodeKind::Sketch2D,
            Self::DatumPoint { .. } => NodeKind::DatumPoint,
            Self::DatumFrame { .. } => NodeKind::DatumFrame,
            Self::DatumPlane { .. } => NodeKind::DatumPlane,
            Self::Curve3D { .. } => NodeKind::Curve3D,
            Self::Transform { .. } => NodeKind::Transform,
            Self::Extrude { .. } => NodeKind::Extrude,
            Self::Revolve { .. } => NodeKind::Revolve,
            Self::Sweep { .. } => NodeKind::Sweep,
            Self::Loft { .. } => NodeKind::LoftGuided,
            Self::Hole { .. } => NodeKind::Hole,
            Self::StdFastenerHole { .. }
            | Self::SpurGear { .. }
            | Self::HelicalGear { .. }
            | Self::KeywayBore { .. }
            | Self::HelicalSpring { .. }
            | Self::PrimitiveSphere { .. }
            | Self::PrimitiveTorus { .. }
            | Self::SplitBody { .. } => NodeKind::StdLibCall,
            Self::Fillet { .. } => NodeKind::Fillet,
            Self::Chamfer { .. } => NodeKind::Chamfer,
            Self::Shell { .. } => NodeKind::Shell,
            Self::Draft { .. } => NodeKind::Draft,
            Self::LinearPattern { .. } => NodeKind::PatternLinear,
            Self::PolarPattern { .. } => NodeKind::PatternPolar,
            Self::Mirror { .. } => NodeKind::Mirror,
            Self::Boolean { op, .. } => match op {
                BooleanOpKind::Union => NodeKind::BooleanUnion,
                BooleanOpKind::Subtract => NodeKind::BooleanSubtract,
                BooleanOpKind::Intersect => NodeKind::BooleanIntersect,
            },
            Self::DirectFaceEdit { .. } => NodeKind::DirectFaceEdit,
            Self::ImportStep { .. } => NodeKind::ImportAsset,
            Self::ComponentInstance { .. } => NodeKind::AssemblyComponent,
            Self::MateConstraint { .. } => NodeKind::AssemblyMate,
            Self::TagTopology { .. } => NodeKind::TagFaces,
            Self::DesignAssertion { .. } => NodeKind::AssertGate,
            Self::SheetMetalBaseFlange { .. } => NodeKind::SheetMetalBaseFlange,
            Self::SheetMetalEdgeFlange { .. } => NodeKind::SheetMetalEdgeFlange,
            Self::SheetMetalCurl { .. } => NodeKind::SheetMetalCurl,
        }
    }

    /// Return the static [`IrType`] produced by this feature.
    pub const fn output_type(&self) -> IrType {
        match self {
            Self::Sketch2D(_) => IrType::Sketch,
            Self::DatumPoint { .. } => IrType::Point3,
            Self::DatumFrame { .. } => IrType::Frame,
            Self::DatumPlane { .. } => IrType::Plane,
            Self::Curve3D { .. } => IrType::Curve3D,
            Self::Loft { as_surface: true, .. } => IrType::Surface,
            Self::ComponentInstance { .. } => IrType::Component,
            Self::MateConstraint { .. } => IrType::Assembly,
            Self::DesignAssertion { .. } => IrType::Bool,
            _ => IrType::Solid,
        }
    }

    /// Return `true` when `output_type` is a valid runtime output for this feature.
    ///
    /// Pattern features inherit `Point3` or `Frame` when their upstream target is a
    /// datum point/frame instead of a solid body.
    pub fn accepts_output_type(&self, output_type: IrType) -> bool {
        match self {
            Self::LinearPattern { .. } | Self::PolarPattern { .. } => {
                matches!(output_type, IrType::Solid | IrType::Point3 | IrType::Frame)
            }
            _ => self.output_type() == output_type,
        }
    }

    // Share field names and types across validation and both dependency projections.
    fn mechanical_dimensions(&self) -> impl Iterator<Item = (&'static str, &DimInput, IrType)> {
        use IrType::{Angle, Length};
        let fields = match self {
            Self::SpurGear {
                module,
                face_width,
                pressure_angle,
                backlash,
                bore_diameter,
                ..
            }
            | Self::HelicalGear {
                module,
                face_width,
                pressure_angle,
                backlash,
                bore_diameter,
                ..
            } => {
                let mut fields = vec![
                    ("module", Some(module), Length),
                    ("face_width", Some(face_width), Length),
                    ("pressure_angle", pressure_angle.as_ref(), Angle),
                    ("backlash", backlash.as_ref(), Length),
                    ("bore_diameter", bore_diameter.as_ref(), Length),
                ];
                match self {
                    Self::SpurGear {
                        hub_diameter,
                        hub_length,
                        ..
                    } => fields.extend([
                        ("hub_diameter", hub_diameter.as_ref(), Length),
                        ("hub_length", hub_length.as_ref(), Length),
                    ]),
                    Self::HelicalGear { helix_angle, .. } => {
                        fields.push(("helix_angle", Some(helix_angle), Angle))
                    }
                    _ => unreachable!(),
                }
                fields
            }
            Self::KeywayBore {
                shaft_diameter,
                custom_width,
                custom_depth,
                depth,
                ..
            } => vec![
                ("shaft_diameter", Some(shaft_diameter), Length),
                ("custom_width", custom_width.as_ref(), Length),
                ("custom_depth", custom_depth.as_ref(), Length),
                (
                    "depth",
                    match depth {
                        HoleDepthSpec::Blind { depth } => Some(depth),
                        HoleDepthSpec::ThroughAll => None,
                    },
                    Length,
                ),
            ],
            Self::HelicalSpring {
                wire_diameter,
                mean_diameter,
                free_length,
                ..
            } => vec![
                ("wire_diameter", Some(wire_diameter), Length),
                ("mean_diameter", Some(mean_diameter), Length),
                ("free_length", Some(free_length), Length),
            ],
            Self::PrimitiveSphere { radius, .. } => vec![("radius", Some(radius), Length)],
            Self::PrimitiveTorus {
                major_radius,
                minor_radius,
                ..
            } => vec![
                ("major_radius", Some(major_radius), Length),
                ("minor_radius", Some(minor_radius), Length),
            ],
            _ => Vec::new(),
        };
        fields
            .into_iter()
            .filter_map(|(name, dim, ty)| Some((name, dim?, ty)))
    }

    /// Collect all [`NodeId`]s directly referenced by this feature's inputs.
    pub fn referenced_nodes(&self) -> BTreeSet<NodeId> {
        let mut inputs = BTreeMap::new();
        self.populate_canonical_inputs(&mut inputs);
        let mut pending: Vec<_> = inputs.into_values().collect();
        let mut nodes = BTreeSet::new();
        while let Some(value) = pending.pop() {
            match value {
                IrValue::NodeRef { node_id, .. } => {
                    nodes.insert(node_id);
                }
                IrValue::List(items) => pending.extend(items),
                IrValue::Map(entries) => pending.extend(entries.into_values()),
                _ => {}
            }
        }
        nodes
    }

    /// Collect all [`ParamId`]s directly bound inside this feature specification.
    pub fn referenced_params(&self) -> BTreeSet<ParamId> {
        let mut params = BTreeSet::new();
        for (_, dim, _) in self.mechanical_dimensions() {
            dim.collect_param(&mut params);
        }
        match self {
            Self::PrimitiveBox {
                width,
                depth,
                height,
                ..
            } => {
                width.collect_param(&mut params);
                depth.collect_param(&mut params);
                height.collect_param(&mut params);
            }
            Self::PrimitiveCylinder { radius, height, .. } => {
                radius.collect_param(&mut params);
                height.collect_param(&mut params);
            }
            Self::Sketch2D(sketch) => {
                params.extend(sketch.referenced_params());
            }
            Self::DatumPlane { definition } => definition.collect_params(&mut params),
            Self::Curve3D { definition, .. } => definition.collect_params(&mut params),
            Self::Transform {
                transform: TransformSpec::RotateAxis { angle, .. },
                ..
            } => {
                angle.collect_param(&mut params);
            }
            Self::Extrude {
                distance,
                depth_spec,
                ..
            } => {
                distance.collect_param(&mut params);
                if let Some(ExtrudeDepthSpec::Blind { distance }) = depth_spec {
                    distance.collect_param(&mut params);
                }
            }
            Self::SpurGear { teeth, .. } | Self::HelicalGear { teeth, .. } => {
                teeth.collect_param(&mut params)
            }
            Self::SplitBody {
                plane: Some(plane), ..
            } => params.extend(plane.referenced_param().cloned()),
            Self::Revolve { angle, .. } => angle.collect_param(&mut params),
            Self::Sweep {
                twist_angle: Some(tw),
                ..
            } => tw.collect_param(&mut params),
            Self::Hole {
                diameter,
                depth,
                profile,
                ..
            } => {
                diameter.collect_param(&mut params);
                if let HoleDepthSpec::Blind { depth } = depth {
                    depth.collect_param(&mut params);
                }
                match profile {
                    HoleProfileSpec::Simple => {}
                    HoleProfileSpec::Counterbore {
                        bore_diameter,
                        bore_depth,
                    } => {
                        bore_diameter.collect_param(&mut params);
                        bore_depth.collect_param(&mut params);
                    }
                    HoleProfileSpec::Countersink {
                        sink_diameter,
                        sink_angle,
                    } => {
                        sink_diameter.collect_param(&mut params);
                        sink_angle.collect_param(&mut params);
                    }
                }
            }
            Self::StdFastenerHole {
                depth,
                thread_depth,
                ..
            } => {
                if let HoleDepthSpec::Blind { depth } = depth {
                    depth.collect_param(&mut params);
                }
                if let Some(td) = thread_depth {
                    td.collect_param(&mut params);
                }
            }
            Self::Fillet {
                radius, end_radius, ..
            } => {
                radius.collect_param(&mut params);
                if let Some(end_radius) = end_radius {
                    end_radius.collect_param(&mut params);
                }
            }
            Self::Chamfer {
                distance,
                distance2,
                angle,
                ..
            } => {
                distance.collect_param(&mut params);
                if let Some(d2) = distance2 {
                    d2.collect_param(&mut params);
                }
                if let Some(a) = angle {
                    a.collect_param(&mut params);
                }
            }
            Self::Shell { thickness, .. } => thickness.collect_param(&mut params),
            Self::Draft {
                neutral_plane,
                angle,
                ..
            } => {
                params.extend(neutral_plane.referenced_param().cloned());
                angle.collect_param(&mut params);
            }
            Self::LinearPattern {
                count,
                spacing,
                second_direction,
                ..
            } => {
                count.collect_param(&mut params);
                spacing.collect_param(&mut params);
                if let Some(axis2) = second_direction {
                    axis2.count.collect_param(&mut params);
                    axis2.spacing.collect_param(&mut params);
                }
            }
            Self::PolarPattern {
                count,
                total_angle,
                radius,
                start_angle,
                ..
            } => {
                count.collect_param(&mut params);
                total_angle.collect_param(&mut params);
                if let Some(r) = radius {
                    r.collect_param(&mut params);
                }
                if let Some(a) = start_angle {
                    a.collect_param(&mut params);
                }
            }
            Self::Mirror { plane, .. } => params.extend(plane.referenced_param().cloned()),
            Self::DirectFaceEdit {
                edit: DirectFaceEditOp::Offset { distance },
                ..
            } => distance.collect_param(&mut params),
            Self::MateConstraint {
                mate_kind: MateKindSpec::Distance { value } | MateKindSpec::Angle { value },
                ..
            } => value.collect_param(&mut params),
            Self::DesignAssertion {
                kind: DesignAssertionKind::MinWallThickness { min },
                ..
            } => min.collect_param(&mut params),
            Self::SheetMetalBaseFlange {
                thickness,
                default_bend_radius,
                ..
            } => {
                thickness.collect_param(&mut params);
                default_bend_radius.collect_param(&mut params);
            }
            Self::SheetMetalEdgeFlange {
                angle,
                flange_length,
                inner_radius,
                start_offset,
                end_offset,
                ..
            } => {
                angle.collect_param(&mut params);
                flange_length.collect_param(&mut params);
                if let Some(r) = inner_radius {
                    r.collect_param(&mut params);
                }
                if let Some(s) = start_offset {
                    s.collect_param(&mut params);
                }
                if let Some(e) = end_offset {
                    e.collect_param(&mut params);
                }
            }
            Self::SheetMetalCurl {
                inner_radius,
                sweep_angle,
                lead_in,
                ..
            } => {
                inner_radius.collect_param(&mut params);
                sweep_angle.collect_param(&mut params);
                if let Some(l) = lead_in {
                    l.collect_param(&mut params);
                }
            }
            _ => {}
        }
        params
    }

    /// Validate local invariants of this feature specification (finite numbers,
    /// non-zero directions, matching dimensional kinds, and valid sketch structure).
    pub fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        let invalid = |message| IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message,
        };
        for (field, dim, expected) in self.mechanical_dimensions() {
            dim.validate_expected(node_id, expected, field)?;
            if let DimInput::Literal(q) = dim
                && expected == IrType::Length
                && (q.canonical_value() < 0.0
                    || (q.canonical_value() == 0.0 && field != "backlash"))
            {
                return Err(invalid(format!("field `{field}` has an invalid length")));
            }
        }
        match self {
            Self::PrimitiveBox {
                width,
                depth,
                height,
                origin_mm,
            } => {
                width.validate_expected(node_id, IrType::Length, "width")?;
                depth.validate_expected(node_id, IrType::Length, "depth")?;
                height.validate_expected(node_id, IrType::Length, "height")?;
                check_finite_vec3(origin_mm)?;
            }
            Self::PrimitiveCylinder {
                radius,
                height,
                origin_mm,
                axis,
            } => {
                radius.validate_expected(node_id, IrType::Length, "radius")?;
                height.validate_expected(node_id, IrType::Length, "height")?;
                check_finite_vec3(origin_mm)?;
                check_nonzero_dir(node_id, axis, "axis")?;
            }
            Self::Sketch2D(sketch) => sketch.validate(node_id)?,
            Self::DatumPoint {
                position_mm,
                parent_frame,
            } => {
                check_finite_vec3(position_mm)?;
                if let Some(parent) = parent_frame {
                    check_node_id(parent, "parent_frame")?;
                }
            }
            Self::DatumFrame {
                definition,
                parent_frame,
            } => {
                definition.validate(node_id)?;
                if let Some(parent) = parent_frame {
                    check_node_id(parent, "parent_frame")?;
                }
            }
            Self::DatumPlane { definition } => definition.validate(node_id)?,
            Self::Curve3D {
                definition,
                parent_frame,
            } => {
                definition.validate(node_id)?;
                if let Some(parent) = parent_frame {
                    check_node_id(parent, "parent_frame")?;
                }
            }
            Self::Transform {
                solid, transform, ..
            } => {
                check_node_id(solid, "solid")?;
                transform.validate(node_id)?;
            }
            Self::Extrude {
                distance,
                depth_spec,
                direction,
                ..
            } => {
                distance.validate_expected(node_id, IrType::Length, "distance")?;
                if let Some(depth_spec) = depth_spec {
                    depth_spec.validate(node_id)?;
                }
                if let Some(dir) = direction {
                    check_nonzero_dir(node_id, dir, "direction")?;
                }
            }
            Self::Revolve {
                axis_origin_mm,
                axis_direction,
                angle,
                axis_frame,
                axis_point,
                ..
            } => {
                check_finite_vec3(axis_origin_mm)?;
                check_nonzero_dir(node_id, axis_direction, "axis_direction")?;
                angle.validate_expected(node_id, IrType::Angle, "angle")?;
                if let Some(frame) = axis_frame {
                    check_node_id(frame, "axis_frame")?;
                }
                if let Some(point) = axis_point {
                    check_node_id(point, "axis_point")?;
                }
            }
            Self::Sweep {
                path,
                twist_angle,
                end_scale,
                ..
            } => {
                match path {
                    SweepPathSpec::Sketch { node_id: sketch_id } => {
                        check_node_id(sketch_id, "sketch")?;
                    }
                    SweepPathSpec::Curve3D { node_id: curve_id } => {
                        check_node_id(curve_id, "curve")?;
                    }
                    SweepPathSpec::Polyline { points_mm } => {
                        if points_mm.len() < 2 {
                            return Err(IrError::InvalidFeatureSpec {
                                node_id: node_id.clone(),
                                message: "sweep polyline path requires at least 2 points".to_owned(),
                            });
                        }
                        for pt in points_mm {
                            check_finite_vec3(pt)?;
                        }
                    }
                }
                if let Some(tw) = twist_angle {
                    tw.validate_expected(node_id, IrType::Angle, "twist_angle")?;
                }
                if let Some(scale) = end_scale {
                    if !scale.is_finite() {
                        return Err(IrError::NonFiniteNumber);
                    }
                    if *scale <= 0.0 {
                        return Err(IrError::InvalidFeatureSpec {
                            node_id: node_id.clone(),
                            message: "sweep end_scale must be positive".to_owned(),
                        });
                    }
                }
            }
            Self::Loft { sections, .. } => {
                if sections.len() < 2 {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "loft requires at least 2 section sketches".to_owned(),
                    });
                }
            }
            Self::Hole {
                origin_mm,
                axis,
                diameter,
                depth,
                profile,
                ..
            } => {
                check_finite_vec3(origin_mm)?;
                check_nonzero_dir(node_id, axis, "axis")?;
                diameter.validate_expected(node_id, IrType::Length, "diameter")?;
                if let HoleDepthSpec::Blind { depth } = depth {
                    depth.validate_expected(node_id, IrType::Length, "depth")?;
                }
                match profile {
                    HoleProfileSpec::Simple => {}
                    HoleProfileSpec::Counterbore {
                        bore_diameter,
                        bore_depth,
                    } => {
                        bore_diameter.validate_expected(node_id, IrType::Length, "bore_diameter")?;
                        bore_depth.validate_expected(node_id, IrType::Length, "bore_depth")?;
                    }
                    HoleProfileSpec::Countersink {
                        sink_diameter,
                        sink_angle,
                    } => {
                        sink_diameter.validate_expected(node_id, IrType::Length, "sink_diameter")?;
                        sink_angle.validate_expected(node_id, IrType::Angle, "sink_angle")?;
                    }
                }
            }
            Self::StdFastenerHole {
                origin_mm,
                axis,
                designation,
                depth,
                thread_depth,
                ..
            } => {
                check_finite_vec3(origin_mm)?;
                check_nonzero_dir(node_id, axis, "axis")?;
                if designation.trim().is_empty() {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "fastener designation cannot be empty".to_owned(),
                    });
                }
                if let HoleDepthSpec::Blind { depth } = depth {
                    depth.validate_expected(node_id, IrType::Length, "depth")?;
                }
                if let Some(td) = thread_depth {
                    td.validate_expected(node_id, IrType::Length, "thread_depth")?;
                }
            }
            Self::Fillet {
                radius, end_radius, ..
            } => {
                radius.validate_expected(node_id, IrType::Length, "radius")?;
                if let Some(end_radius) = end_radius {
                    end_radius.validate_expected(node_id, IrType::Length, "end_radius")?;
                }
            }
            Self::Chamfer {
                distance,
                distance2,
                angle,
                ..
            } => {
                distance.validate_expected(node_id, IrType::Length, "distance")?;
                if let Some(d2) = distance2 {
                    d2.validate_expected(node_id, IrType::Length, "distance2")?;
                }
                if let Some(a) = angle {
                    a.validate_expected(node_id, IrType::Angle, "angle")?;
                }
            }
            Self::Shell { thickness, .. } => {
                thickness.validate_expected(node_id, IrType::Length, "thickness")?;
            }
            Self::Draft {
                pull_direction,
                angle,
                neutral_plane,
                ..
            } => {
                neutral_plane.validate_frame_ref(node_id)?;
                check_nonzero_dir(node_id, pull_direction, "pull_direction")?;
                angle.validate_expected(node_id, IrType::Angle, "angle")?;
            }
            Self::LinearPattern {
                direction,
                spacing,
                second_direction,
                frame,
                ..
            } => {
                check_nonzero_dir(node_id, direction, "direction")?;
                spacing.validate_expected(node_id, IrType::Length, "spacing")?;
                if let Some(axis2) = second_direction {
                    check_nonzero_dir(node_id, &axis2.direction, "second_direction.direction")?;
                    axis2
                        .spacing
                        .validate_expected(node_id, IrType::Length, "second_direction.spacing")?;
                }
                if let Some(f) = frame {
                    check_node_id(f, "frame")?;
                }
            }
            Self::PolarPattern {
                axis_origin_mm,
                axis_direction,
                total_angle,
                radius,
                start_angle,
                frame,
                axis_point,
                ..
            } => {
                check_finite_vec3(axis_origin_mm)?;
                check_nonzero_dir(node_id, axis_direction, "axis_direction")?;
                total_angle.validate_expected(node_id, IrType::Angle, "total_angle")?;
                if let Some(r) = radius {
                    r.validate_expected(node_id, IrType::Length, "radius")?;
                }
                if let Some(a) = start_angle {
                    a.validate_expected(node_id, IrType::Angle, "start_angle")?;
                }
                if let Some(f) = frame {
                    check_node_id(f, "frame")?;
                }
                if let Some(p) = axis_point {
                    check_node_id(p, "axis_point")?;
                }
            }
            Self::Mirror { plane, .. } => plane.validate_frame_ref(node_id)?,
            Self::Boolean { tools, .. } => {
                if tools.is_empty() {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "boolean feature requires at least one tool solid".to_owned(),
                    });
                }
            }
            Self::DirectFaceEdit { face, edit, .. } => {
                if face.trim().is_empty() {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "direct_face_edit face reference cannot be empty".to_owned(),
                    });
                }
                match edit {
                    DirectFaceEditOp::Offset { distance } => {
                        distance.validate_expected(node_id, IrType::Length, "distance")?;
                    }
                    DirectFaceEditOp::Move { delta_mm } => check_finite_vec3(delta_mm)?,
                    DirectFaceEditOp::DeleteAndHeal => {}
                }
            }
            Self::ImportStep {
                blob, path, scale, ..
            } => {
                if blob.is_none() && path.as_deref().is_none_or(|p| p.trim().is_empty()) {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "import_step requires either `blob` or non-empty `path`".to_owned(),
                    });
                }
                if !scale.is_finite() {
                    return Err(IrError::NonFiniteNumber);
                }
                if *scale <= 0.0 {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "import_step scale must be positive".to_owned(),
                    });
                }
            }
            Self::ComponentInstance {
                translation_mm,
                rotation_deg,
                ..
            } => {
                check_finite_vec3(translation_mm)?;
                check_finite_vec3(rotation_deg)?;
            }
            Self::MateConstraint { mate_kind, .. } => match mate_kind {
                MateKindSpec::Distance { value } => {
                    value.validate_expected(node_id, IrType::Length, "mate distance")?;
                }
                MateKindSpec::Angle { value } => {
                    value.validate_expected(node_id, IrType::Angle, "mate angle")?;
                }
                MateKindSpec::Gear { ratio } => {
                    if !ratio.is_finite() {
                        return Err(IrError::NonFiniteNumber);
                    }
                    if *ratio == 0.0 {
                        return Err(IrError::InvalidFeatureSpec {
                            node_id: node_id.clone(),
                            message: "gear mate ratio cannot be zero".to_owned(),
                        });
                    }
                }
                _ => {}
            },
            Self::TagTopology { tag, .. } => {
                if tag.trim().is_empty() {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "tag_topology tag cannot be empty".to_owned(),
                    });
                }
            }
            Self::DesignAssertion {
                assertion_id, kind, ..
            } => {
                if assertion_id.trim().is_empty() {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "design_assertion assertion_id cannot be empty".to_owned(),
                    });
                }
                match kind {
                    DesignAssertionKind::VolumeBounds { min_mm3, max_mm3 } => {
                        if let Some(min) = min_mm3
                            && !min.is_finite()
                        {
                            return Err(IrError::NonFiniteNumber);
                        }
                        if let Some(max) = max_mm3
                            && !max.is_finite()
                        {
                            return Err(IrError::NonFiniteNumber);
                        }
                    }
                    DesignAssertionKind::MinWallThickness { min } => {
                        min.validate_expected(node_id, IrType::Length, "min_wall_thickness")?;
                    }
                    DesignAssertionKind::BooleanCondition { .. }
                    | DesignAssertionKind::Custom { .. } => {}
                }
            }
            Self::SpurGear {
                teeth,
                profile_shift_x,
                origin_mm,
                axis,
                ..
            }
            | Self::HelicalGear {
                teeth,
                profile_shift_x,
                origin_mm,
                axis,
                ..
            } => {
                teeth.validate_range(node_id, "teeth", 1..=i64::from(u32::MAX))?;
                if profile_shift_x.is_some_and(|shift| !shift.is_finite()) {
                    return Err(IrError::NonFiniteNumber);
                }
                check_finite_vec3(origin_mm)?;
                check_nonzero_dir(node_id, axis, "axis")?;
            }
            Self::KeywayBore {
                solid,
                origin_mm,
                axis,
                key_direction,
                standard_din6885,
                custom_width,
                custom_depth,
                ..
            } => {
                check_node_id(solid, "solid")?;
                check_finite_vec3(origin_mm)?;
                check_nonzero_dir(node_id, axis, "axis")?;
                check_nonzero_dir(node_id, key_direction, "key_direction")?;
                if !standard_din6885 && (custom_width.is_none() || custom_depth.is_none()) {
                    return Err(invalid(
                        "custom keyway requires custom_width and custom_depth".to_owned(),
                    ));
                }
            }
            Self::HelicalSpring {
                active_coils,
                end_style,
                origin_mm,
                axis,
                ..
            } => {
                if !active_coils.is_finite() {
                    return Err(IrError::NonFiniteNumber);
                }
                if *active_coils <= 0.0 {
                    return Err(invalid("spring active_coils must be positive".to_owned()));
                }
                if !matches!(end_style.as_str(), "open" | "closed" | "closed_ground") {
                    return Err(invalid(
                        "spring end_style must be open, closed, or closed_ground".to_owned(),
                    ));
                }
                check_finite_vec3(origin_mm)?;
                check_nonzero_dir(node_id, axis, "axis")?;
            }
            Self::PrimitiveSphere { origin_mm, .. } => check_finite_vec3(origin_mm)?,
            Self::PrimitiveTorus {
                major_radius,
                minor_radius,
                origin_mm,
                axis,
            } => {
                if let (DimInput::Literal(major), DimInput::Literal(minor)) =
                    (major_radius, minor_radius)
                    && major.canonical_value() <= minor.canonical_value()
                {
                    return Err(invalid(
                        "torus major_radius must exceed minor_radius".to_owned(),
                    ));
                }
                check_finite_vec3(origin_mm)?;
                check_nonzero_dir(node_id, axis, "axis")?;
            }
            Self::SplitBody {
                solid,
                plane,
                tool_solid,
                ..
            } => {
                check_node_id(solid, "solid")?;
                match (plane, tool_solid) {
                    (Some(plane), None) => plane.validate(node_id)?,
                    (None, Some(tool)) => {
                        check_node_id(tool, "tool_solid")?;
                        if tool == solid {
                            return Err(invalid(
                                "split body requires a distinct tool_solid".to_owned(),
                            ));
                        }
                    }
                    _ => {
                        return Err(invalid(
                            "split body requires exactly one of plane or tool_solid".to_owned(),
                        ));
                    }
                }
            }
            Self::SheetMetalBaseFlange {
                thickness,
                default_bend_radius,
                k_factor,
                relief,
                ..
            } => {
                thickness.validate_expected(node_id, IrType::Length, "thickness")?;
                default_bend_radius.validate_expected(
                    node_id,
                    IrType::Length,
                    "default_bend_radius",
                )?;
                check_k_factor(node_id, *k_factor)?;
                relief.validate(node_id)?;
            }
            Self::SheetMetalEdgeFlange {
                edge_ref,
                bend_line_start_mm,
                bend_line_end_mm,
                sheet_normal,
                outward_dir,
                angle,
                flange_length,
                inner_radius,
                k_factor,
                start_offset,
                end_offset,
                relief,
                holes,
                profile_2d,
                ..
            } => {
                if let Some(edge) = edge_ref
                    && edge.trim().is_empty()
                {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "sheet_metal_edge_flange edge_ref cannot be empty".to_owned(),
                    });
                }
                check_finite_vec3(bend_line_start_mm)?;
                check_finite_vec3(bend_line_end_mm)?;
                check_norm_dir(
                    node_id,
                    &[
                        bend_line_end_mm[0] - bend_line_start_mm[0],
                        bend_line_end_mm[1] - bend_line_start_mm[1],
                        bend_line_end_mm[2] - bend_line_start_mm[2],
                    ],
                    "bend_line",
                )?;
                check_norm_dir(node_id, sheet_normal, "sheet_normal")?;
                check_norm_dir(node_id, outward_dir, "outward_dir")?;
                angle.validate_expected(node_id, IrType::Angle, "angle")?;
                flange_length.validate_expected(node_id, IrType::Length, "flange_length")?;
                if let Some(r) = inner_radius {
                    r.validate_expected(node_id, IrType::Length, "inner_radius")?;
                }
                check_k_factor(node_id, *k_factor)?;
                if let Some(s) = start_offset {
                    s.validate_expected(node_id, IrType::Length, "start_offset")?;
                }
                if let Some(e) = end_offset {
                    e.validate_expected(node_id, IrType::Length, "end_offset")?;
                }
                if let Some(r) = relief {
                    r.validate(node_id)?;
                }
                for (index, hole) in holes.iter().enumerate() {
                    hole.validate(node_id, index)?;
                }
                if let Some(pts) = profile_2d {
                    if pts.len() < 3 {
                        return Err(IrError::InvalidFeatureSpec {
                            node_id: node_id.clone(),
                            message: "sheet_metal_edge_flange profile_2d requires at least 3 vertices".to_owned(),
                        });
                    }
                    for p in pts {
                        if !p[0].is_finite() || !p[1].is_finite() {
                            return Err(IrError::NonFiniteNumber);
                        }
                        if p[1] < -1e-6 {
                            return Err(IrError::InvalidFeatureSpec {
                                node_id: node_id.clone(),
                                message: format!(
                                    "sheet_metal_edge_flange profile_2d v coordinate ({:.3}) must be >= 0",
                                    p[1]
                                ),
                            });
                        }
                    }
                }
            }
            Self::SheetMetalCurl {
                edge_start_mm,
                edge_end_mm,
                sheet_normal,
                outward_dir,
                inner_radius,
                sweep_angle,
                lead_in,
                k_factor,
                relief,
                ..
            } => {
                check_finite_vec3(edge_start_mm)?;
                check_finite_vec3(edge_end_mm)?;
                check_norm_dir(
                    node_id,
                    &[
                        edge_end_mm[0] - edge_start_mm[0],
                        edge_end_mm[1] - edge_start_mm[1],
                        edge_end_mm[2] - edge_start_mm[2],
                    ],
                    "edge",
                )?;
                check_norm_dir(node_id, sheet_normal, "sheet_normal")?;
                check_norm_dir(node_id, outward_dir, "outward_dir")?;
                inner_radius.validate_expected(node_id, IrType::Length, "inner_radius")?;
                sweep_angle.validate_expected(node_id, IrType::Angle, "sweep_angle")?;
                if let Some(l) = lead_in {
                    l.validate_expected(node_id, IrType::Length, "lead_in")?;
                }
                check_k_factor(node_id, *k_factor)?;
                if let Some(r) = relief {
                    r.validate(node_id)?;
                }
            }
        }
        Ok(())
    }

    fn populate_canonical_inputs(&self, inputs: &mut BTreeMap<String, IrValue>) {
        for (field, dim, _) in self.mechanical_dimensions() {
            insert_dim(inputs, field, dim);
        }
        match self {
            Self::PrimitiveBox {
                width,
                depth,
                height,
                origin_mm,
            } => {
                insert_dim(inputs, "width", width);
                insert_dim(inputs, "depth", depth);
                insert_dim(inputs, "height", height);
                inputs.insert("origin".to_owned(), IrValue::Vec3(*origin_mm));
            }
            Self::PrimitiveCylinder {
                radius,
                height,
                origin_mm,
                axis,
            } => {
                insert_dim(inputs, "radius", radius);
                insert_dim(inputs, "height", height);
                inputs.insert("origin".to_owned(), IrValue::Vec3(*origin_mm));
                inputs.insert("axis".to_owned(), IrValue::Vec3(*axis));
            }
            Self::DatumPoint { parent_frame, .. } => {
                if let Some(parent) = parent_frame {
                    inputs.insert("parent_frame".to_owned(), node_ref(parent));
                }
            }
            Self::DatumFrame {
                definition,
                parent_frame,
            } => {
                if let Some(parent) = parent_frame {
                    inputs.insert("parent_frame".to_owned(), node_ref(parent));
                }
                match definition {
                    DatumFrameDef::ThreePointRefs {
                        origin,
                        x_point,
                        xy_point,
                    } => insert_point_refs(inputs, [origin, x_point, xy_point]),
                    DatumFrameDef::OnCurve { curve, .. } => {
                        inputs.insert("curve".to_owned(), node_ref(curve));
                    }
                    _ => {}
                }
            }
            Self::DatumPlane { definition } => match definition {
                DatumPlaneDef::FromFrame { frame, .. } => {
                    inputs.insert("frame".to_owned(), node_ref(frame));
                }
                DatumPlaneDef::OffsetDatum { .. } => {}
                DatumPlaneDef::ThroughThreePoints {
                    origin,
                    x_point,
                    xy_point,
                } => insert_point_refs(inputs, [origin, x_point, xy_point]),
                DatumPlaneDef::NormalToCurve { curve, .. } => {
                    inputs.insert("curve".to_owned(), node_ref(curve));
                }
            },
            Self::Curve3D {
                definition,
                parent_frame,
            } => {
                if let Some(parent) = parent_frame {
                    inputs.insert("parent_frame".to_owned(), node_ref(parent));
                }
                match definition {
                    Curve3DDef::SplineInterpolate { points, .. }
                    | Curve3DDef::Polyline { points, .. } => {
                        insert_point_refs(inputs, points.iter());
                    }
                    Curve3DDef::Helix { radius, pitch, .. } => {
                        insert_dim(inputs, "radius", radius);
                        insert_dim(inputs, "pitch", pitch);
                    }
                    Curve3DDef::Parametric { .. } => {}
                }
            }
            Self::Transform {
                solid, transform, ..
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                match transform {
                    TransformSpec::FrameToFrame {
                        from_frame,
                        to_frame,
                    } => {
                        if let Some(frame) = from_frame {
                            inputs.insert("from_frame".to_owned(), node_ref(frame));
                        }
                        inputs.insert("to_frame".to_owned(), node_ref(to_frame));
                    }
                    TransformSpec::RotateAxis { angle, .. } => insert_dim(inputs, "angle", angle),
                    _ => {}
                }
            }
            Self::Sketch2D(sketch) => {
                insert_plane_frame(inputs, &sketch.plane);
                let counts: Vec<_> = sketch
                    .pattern_counts()
                    .filter_map(|count| match count {
                        IntInput::NodeOutput { .. } => count.to_port_value(),
                        _ => None,
                    })
                    .collect();
                if !counts.is_empty() {
                    inputs.insert("pattern_counts".to_owned(), IrValue::List(counts));
                }
                let blobs: Vec<IrValue> = sketch
                    .referenced_blobs()
                    .into_iter()
                    .map(IrValue::BlobRef)
                    .collect();
                if !blobs.is_empty() {
                    inputs.insert("blobs".to_owned(), IrValue::List(blobs));
                }
            }
            Self::Extrude {
                sketch,
                distance,
                depth_spec,
                direction,
                target,
                ..
            } => {
                inputs.insert("sketch".to_owned(), node_ref(sketch));
                insert_dim(inputs, "distance", distance);
                if let Some(ExtrudeDepthSpec::Blind { distance }) = depth_spec {
                    insert_dim(inputs, "depth_distance", distance);
                }
                if let Some(dir) = direction {
                    inputs.insert("direction".to_owned(), IrValue::Vec3(*dir));
                }
                if let Some(t) = target {
                    inputs.insert("target".to_owned(), node_ref(t));
                }
            }
            Self::Revolve {
                sketch,
                axis_origin_mm,
                axis_direction,
                angle,
                target,
                axis_frame,
                axis_point,
                ..
            } => {
                inputs.insert("sketch".to_owned(), node_ref(sketch));
                inputs.insert("origin".to_owned(), IrValue::Vec3(*axis_origin_mm));
                inputs.insert("axis".to_owned(), IrValue::Vec3(*axis_direction));
                insert_dim(inputs, "angle", angle);
                if let Some(t) = target {
                    inputs.insert("target".to_owned(), node_ref(t));
                }
                if let Some(f) = axis_frame {
                    inputs.insert("axis_frame".to_owned(), node_ref(f));
                }
                if let Some(p) = axis_point {
                    inputs.insert("axis_point".to_owned(), node_ref(p));
                }
            }
            Self::Sweep {
                profile,
                path,
                twist_angle,
                ..
            } => {
                inputs.insert("profile".to_owned(), node_ref(profile));
                match path {
                    SweepPathSpec::Sketch { node_id } | SweepPathSpec::Curve3D { node_id } => {
                        inputs.insert("path".to_owned(), node_ref(node_id));
                    }
                    SweepPathSpec::Polyline { points_mm } => {
                        inputs.insert(
                            "path".to_owned(),
                            IrValue::List(points_mm.iter().copied().map(IrValue::Vec3).collect()),
                        );
                    }
                }
                if let Some(tw) = twist_angle {
                    insert_dim(inputs, "twist_angle", tw);
                }
            }
            Self::Loft {
                sections, guides, ..
            } => {
                inputs.insert(
                    "sections".to_owned(),
                    IrValue::List(sections.iter().map(node_ref).collect()),
                );
                if !guides.is_empty() {
                    inputs.insert(
                        "guides".to_owned(),
                        IrValue::List(guides.iter().map(node_ref).collect()),
                    );
                }
            }
            Self::Hole {
                solid,
                origin_mm,
                axis,
                diameter,
                depth,
                profile,
                ..
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert("origin".to_owned(), IrValue::Vec3(*origin_mm));
                inputs.insert("axis".to_owned(), IrValue::Vec3(*axis));
                insert_dim(inputs, "diameter", diameter);
                if let HoleDepthSpec::Blind { depth } = depth {
                    insert_dim(inputs, "depth", depth);
                }
                match profile {
                    HoleProfileSpec::Simple => {}
                    HoleProfileSpec::Counterbore {
                        bore_diameter,
                        bore_depth,
                    } => {
                        insert_dim(inputs, "bore_diameter", bore_diameter);
                        insert_dim(inputs, "bore_depth", bore_depth);
                    }
                    HoleProfileSpec::Countersink {
                        sink_diameter,
                        sink_angle,
                    } => {
                        insert_dim(inputs, "sink_diameter", sink_diameter);
                        insert_dim(inputs, "sink_angle", sink_angle);
                    }
                }
            }
            Self::StdFastenerHole {
                solid,
                origin_mm,
                axis,
                depth,
                thread_depth,
                ..
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert("origin".to_owned(), IrValue::Vec3(*origin_mm));
                inputs.insert("axis".to_owned(), IrValue::Vec3(*axis));
                if let HoleDepthSpec::Blind { depth } = depth {
                    insert_dim(inputs, "depth", depth);
                }
                if let Some(td) = thread_depth {
                    insert_dim(inputs, "thread_depth", td);
                }
            }
            Self::Fillet {
                solid,
                edges,
                radius,
                end_radius,
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert(
                    "edges".to_owned(),
                    IrValue::List(edges.iter().cloned().map(IrValue::TopoRefExpr).collect()),
                );
                insert_dim(inputs, "radius", radius);
                if let Some(end_radius) = end_radius {
                    insert_dim(inputs, "end_radius", end_radius);
                }
            }
            Self::Chamfer {
                solid,
                edges,
                distance,
                distance2,
                angle,
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert(
                    "edges".to_owned(),
                    IrValue::List(edges.iter().cloned().map(IrValue::TopoRefExpr).collect()),
                );
                insert_dim(inputs, "distance", distance);
                if let Some(d2) = distance2 {
                    insert_dim(inputs, "distance2", d2);
                }
                if let Some(a) = angle {
                    insert_dim(inputs, "angle", a);
                }
            }
            Self::Shell {
                solid,
                open_faces,
                thickness,
                ..
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert(
                    "open_faces".to_owned(),
                    IrValue::List(
                        open_faces
                            .iter()
                            .cloned()
                            .map(IrValue::TopoRefExpr)
                            .collect(),
                    ),
                );
                insert_dim(inputs, "thickness", thickness);
            }
            Self::Draft {
                solid,
                faces,
                pull_direction,
                angle,
                neutral_plane,
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                insert_plane_frame(inputs, neutral_plane);
                inputs.insert(
                    "faces".to_owned(),
                    IrValue::List(faces.iter().cloned().map(IrValue::TopoRefExpr).collect()),
                );
                inputs.insert("pull_direction".to_owned(), IrValue::Vec3(*pull_direction));
                insert_dim(inputs, "angle", angle);
            }
            Self::LinearPattern {
                solid,
                direction,
                count,
                spacing,
                second_direction,
                frame,
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert("direction".to_owned(), IrValue::Vec3(*direction));
                insert_int(inputs, "count", count);
                insert_dim(inputs, "spacing", spacing);
                if let Some(axis2) = second_direction {
                    inputs.insert("second_direction".to_owned(), IrValue::Vec3(axis2.direction));
                    insert_int(inputs, "second_count", &axis2.count);
                    insert_dim(inputs, "second_spacing", &axis2.spacing);
                }
                if let Some(f) = frame {
                    inputs.insert("frame".to_owned(), node_ref(f));
                }
            }
            Self::PolarPattern {
                solid,
                axis_origin_mm,
                axis_direction,
                count,
                total_angle,
                radius,
                start_angle,
                frame,
                axis_point,
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert("axis_origin".to_owned(), IrValue::Vec3(*axis_origin_mm));
                inputs.insert("axis".to_owned(), IrValue::Vec3(*axis_direction));
                insert_int(inputs, "count", count);
                insert_dim(inputs, "angle", total_angle);
                if let Some(r) = radius {
                    insert_dim(inputs, "radius", r);
                }
                if let Some(a) = start_angle {
                    insert_dim(inputs, "start_angle", a);
                }
                if let Some(f) = frame {
                    inputs.insert("frame".to_owned(), node_ref(f));
                }
                if let Some(p) = axis_point {
                    inputs.insert("axis_point".to_owned(), node_ref(p));
                }
            }
            Self::Mirror { solid, plane, .. } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                insert_plane_frame(inputs, plane);
            }
            Self::Boolean { target, tools, .. } => {
                inputs.insert("target".to_owned(), node_ref(target));
                inputs.insert(
                    "tools".to_owned(),
                    IrValue::List(tools.iter().map(node_ref).collect()),
                );
            }
            Self::DirectFaceEdit { solid, face, edit } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert("face".to_owned(), IrValue::TopoRefExpr(face.clone()));
                if let DirectFaceEditOp::Offset { distance } = edit {
                    insert_dim(inputs, "offset", distance);
                }
            }
            Self::ImportStep { blob, .. } => {
                if let Some(handle) = blob {
                    inputs.insert("blob".to_owned(), IrValue::BlobRef(handle.clone()));
                }
            }
            Self::ComponentInstance { source, .. } => match source {
                ComponentSourceSpec::LocalNode { node_id } => {
                    inputs.insert("geometry".to_owned(), node_ref(node_id));
                }
                ComponentSourceSpec::ExternalRef { ref_id } => {
                    inputs.insert("external_ref".to_owned(), IrValue::ExternalRef(ref_id.clone()));
                }
            },
            Self::MateConstraint {
                left,
                right,
                mate_kind,
                ..
            } => {
                inputs.insert("left".to_owned(), node_ref(left));
                inputs.insert("right".to_owned(), node_ref(right));
                match mate_kind {
                    MateKindSpec::Distance { value } => insert_dim(inputs, "distance", value),
                    MateKindSpec::Angle { value } => insert_dim(inputs, "angle", value),
                    _ => {}
                }
            }
            Self::TagTopology { solid, targets, .. } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert(
                    "faces".to_owned(),
                    IrValue::List(targets.iter().cloned().map(IrValue::TopoRefExpr).collect()),
                );
            }
            Self::DesignAssertion { target, kind, .. } => {
                if let Some(t) = target {
                    inputs.insert("target".to_owned(), node_ref(t));
                }
                match kind {
                    DesignAssertionKind::BooleanCondition { condition } => {
                        inputs.insert("condition".to_owned(), node_ref(condition));
                    }
                    DesignAssertionKind::MinWallThickness { min } => {
                        insert_dim(inputs, "min_wall_thickness", min);
                    }
                    _ => {}
                }
            }
            Self::SpurGear { teeth, .. } | Self::HelicalGear { teeth, .. } => {
                insert_int(inputs, "teeth", teeth);
            }
            Self::KeywayBore { solid, .. } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
            }
            Self::SplitBody {
                solid,
                plane,
                tool_solid,
                ..
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                if let Some(plane) = plane {
                    insert_plane_frame(inputs, plane);
                }
                if let Some(tool) = tool_solid {
                    inputs.insert("tool_solid".to_owned(), node_ref(tool));
                }
            }
            Self::HelicalSpring { .. }
            | Self::PrimitiveSphere { .. }
            | Self::PrimitiveTorus { .. } => {}
            Self::SheetMetalBaseFlange {
                sketch,
                thickness,
                default_bend_radius,
                ..
            } => {
                inputs.insert("sketch".to_owned(), node_ref(sketch));
                insert_dim(inputs, "thickness", thickness);
                insert_dim(inputs, "default_bend_radius", default_bend_radius);
            }
            Self::SheetMetalEdgeFlange {
                solid,
                edge_ref,
                bend_line_start_mm,
                bend_line_end_mm,
                sheet_normal,
                outward_dir,
                angle,
                flange_length,
                inner_radius,
                start_offset,
                end_offset,
                ..
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                if let Some(edge) = edge_ref {
                    inputs.insert("edge_ref".to_owned(), IrValue::TopoRefExpr(edge.clone()));
                }
                inputs.insert(
                    "bend_line_start".to_owned(),
                    IrValue::Vec3(*bend_line_start_mm),
                );
                inputs.insert("bend_line_end".to_owned(), IrValue::Vec3(*bend_line_end_mm));
                inputs.insert("sheet_normal".to_owned(), IrValue::Vec3(*sheet_normal));
                inputs.insert("outward_dir".to_owned(), IrValue::Vec3(*outward_dir));
                insert_dim(inputs, "angle", angle);
                insert_dim(inputs, "flange_length", flange_length);
                if let Some(r) = inner_radius {
                    insert_dim(inputs, "inner_radius", r);
                }
                if let Some(s) = start_offset {
                    insert_dim(inputs, "start_offset", s);
                }
                if let Some(e) = end_offset {
                    insert_dim(inputs, "end_offset", e);
                }
            }
            Self::SheetMetalCurl {
                solid,
                edge_start_mm,
                edge_end_mm,
                sheet_normal,
                outward_dir,
                inner_radius,
                sweep_angle,
                lead_in,
                ..
            } => {
                inputs.insert("solid".to_owned(), node_ref(solid));
                inputs.insert("edge_start".to_owned(), IrValue::Vec3(*edge_start_mm));
                inputs.insert("edge_end".to_owned(), IrValue::Vec3(*edge_end_mm));
                inputs.insert("sheet_normal".to_owned(), IrValue::Vec3(*sheet_normal));
                inputs.insert("outward_dir".to_owned(), IrValue::Vec3(*outward_dir));
                insert_dim(inputs, "inner_radius", inner_radius);
                insert_dim(inputs, "sweep_angle", sweep_angle);
                if let Some(l) = lead_in {
                    insert_dim(inputs, "lead_in", l);
                }
            }
        }
    }
}

fn insert_dim(inputs: &mut BTreeMap<String, IrValue>, key: &str, dim: &DimInput) {
    if let Some(val) = dim.to_port_value() {
        inputs.insert(key.to_owned(), val);
    }
}

fn insert_int(inputs: &mut BTreeMap<String, IrValue>, key: &str, count: &IntInput) {
    if let Some(val) = count.to_port_value() {
        inputs.insert(key.to_owned(), val);
    }
}

fn insert_plane_frame(inputs: &mut BTreeMap<String, IrValue>, plane: &SketchPlaneSpec) {
    match plane {
        SketchPlaneSpec::FrameRef { frame, .. } => {
            inputs.insert("plane_frame".to_owned(), node_ref(frame));
        }
        SketchPlaneSpec::PlaneRef { plane, .. } => {
            inputs.insert("plane_ref".to_owned(), node_ref(plane));
        }
        _ => {}
    }
}

fn insert_point_refs<'a>(
    inputs: &mut BTreeMap<String, IrValue>,
    points: impl IntoIterator<Item = &'a Point3Input>,
) {
    let refs: Vec<IrValue> = points
        .into_iter()
        .filter_map(Point3Input::referenced_node)
        .map(node_ref)
        .collect();
    if !refs.is_empty() {
        inputs.insert("points".to_owned(), IrValue::List(refs));
    }
}

impl IrNode {
    /// Construct a validated [`IrNode`] deterministically from a strongly-typed
    /// [`FeatureSpec`], populating both canonical typed ports and the lossless
    /// `feature_spec` payload.
    pub fn from_feature_spec(
        id: impl Into<NodeId>,
        name: impl Into<String>,
        spec: FeatureSpec,
    ) -> Result<Self, IrError> {
        let id = id.into();
        spec.validate(&id)?;
        let kind = spec.node_kind();
        let output_type = spec.output_type();
        let mut inputs = BTreeMap::new();
        spec.populate_canonical_inputs(&mut inputs);
        let serialized_spec = serde_json::to_string(&spec)?;
        inputs.insert(FEATURE_SPEC_PORT.to_owned(), IrValue::String(serialized_spec));
        Ok(Self {
            id,
            name: name.into(),
            kind,
            inputs,
            output_type,
            state: NodeState::Valid,
            kernel_op_version: None,
            metadata: BTreeMap::new(),
        })
    }

    /// Decode a strongly-typed [`FeatureSpec`] from this [`IrNode`].
    ///
    /// When the node carries an explicit `feature_spec` payload, decodes it
    /// losslessly and verifies consistency with `self.kind` and `self.output_type`.
    /// Otherwise, attempts deterministic decoding from legacy canonical ports.
    pub fn to_feature_spec(&self) -> Result<FeatureSpec, IrError> {
        self.try_feature_spec()
    }

    /// Decode and validate the typed feature specification, if available.
    pub fn try_feature_spec(&self) -> Result<FeatureSpec, IrError> {
        if let Some(raw) = self.inputs.get(FEATURE_SPEC_PORT) {
            let IrValue::String(spec_json) = raw else {
                return Err(IrError::InvalidFeatureSpec {
                    node_id: self.id.clone(),
                    message: format!("input `{FEATURE_SPEC_PORT}` must be a JSON string"),
                });
            };
            let spec: FeatureSpec = serde_json::from_str(spec_json).map_err(|err| {
                IrError::InvalidFeatureSpec {
                    node_id: self.id.clone(),
                    message: format!("failed to deserialize `{FEATURE_SPEC_PORT}`: {err}"),
                }
            })?;
            if spec.node_kind() != self.kind {
                return Err(IrError::InvalidFeatureSpec {
                    node_id: self.id.clone(),
                    message: format!(
                        "node kind {:?} does not match feature_spec kind {:?}",
                        self.kind,
                        spec.node_kind()
                    ),
                });
            }
            if !spec.accepts_output_type(self.output_type) {
                return Err(IrError::InvalidFeatureSpec {
                    node_id: self.id.clone(),
                    message: format!(
                        "node output_type {:?} is incompatible with feature_spec output_type {:?}",
                        self.output_type,
                        spec.output_type()
                    ),
                });
            }
            spec.validate(&self.id)?;
            return Ok(spec);
        }

        decode_legacy_ports(self)
    }
}

fn decode_legacy_ports(node: &IrNode) -> Result<FeatureSpec, IrError> {
    let spec = match &node.kind {
        NodeKind::PrimitiveBox => FeatureSpec::PrimitiveBox {
            width: required_dim(node, &["width", "length"])?,
            depth: required_dim(node, &["depth"])?,
            height: required_dim(node, &["height"])?,
            origin_mm: optional_vec3(node, "origin")?.unwrap_or([0.0, 0.0, 0.0]),
        },
        NodeKind::PrimitiveCylinder => FeatureSpec::PrimitiveCylinder {
            radius: required_dim(node, &["radius"])?,
            height: required_dim(node, &["height"])?,
            origin_mm: optional_vec3(node, "origin")?.unwrap_or([0.0, 0.0, 0.0]),
            axis: optional_vec3(node, "axis")?.unwrap_or([0.0, 0.0, 1.0]),
        },
        NodeKind::Extrude => FeatureSpec::Extrude {
            sketch: required_node_ref(node, &["sketch", "profile"])?,
            distance: required_dim(node, &["distance", "height", "depth", "thickness"])?,
            depth_spec: None,
            direction: optional_vec3(node, "direction")?,
            symmetric: optional_bool(node, "symmetric").unwrap_or(false),
            operation: FeatureBodyOp::NewBody,
            target: optional_node_ref(node, &["target", "solid", "base"]),
        },
        NodeKind::Revolve => FeatureSpec::Revolve {
            sketch: required_node_ref(node, &["sketch", "profile"])?,
            axis_origin_mm: optional_vec3(node, "origin")?.unwrap_or([0.0, 0.0, 0.0]),
            axis_direction: optional_vec3(node, "axis")?.unwrap_or([0.0, 0.0, 1.0]),
            angle: required_dim(node, &["angle"])?,
            operation: FeatureBodyOp::NewBody,
            target: optional_node_ref(node, &["target", "solid", "base"]),
            axis_frame: optional_node_ref(node, &["axis_frame"]),
            axis_point: optional_node_ref(node, &["axis_point"]),
        },
        NodeKind::Fillet => FeatureSpec::Fillet {
            solid: required_node_ref(node, &["solid", "base", "target", "body"])?,
            edges: optional_topo_list(node, "edges")?,
            end_radius: None,
            radius: required_dim(node, &["radius", "r"])?,
        },
        NodeKind::Chamfer => FeatureSpec::Chamfer {
            solid: required_node_ref(node, &["solid", "base", "target", "body"])?,
            edges: optional_topo_list(node, "edges")?,
            distance: required_dim(node, &["distance", "d"])?,
            distance2: optional_dim(node, &["distance2"]),
            angle: optional_dim(node, &["angle"]),
        },
        NodeKind::Shell => FeatureSpec::Shell {
            solid: required_node_ref(node, &["solid", "base", "target", "body"])?,
            open_faces: optional_topo_list(node, "open_faces")?,
            thickness: required_dim(node, &["thickness"])?,
            inward: optional_bool(node, "inward").unwrap_or(true),
        },
        NodeKind::Hole => FeatureSpec::Hole {
            solid: required_node_ref(node, &["solid", "base", "target", "body"])?,
            target_face: None,
            origin_mm: optional_vec3(node, "origin")?.unwrap_or([0.0, 0.0, 0.0]),
            axis: optional_vec3(node, "axis")?.unwrap_or([0.0, 0.0, -1.0]),
            diameter: required_dim(node, &["diameter"])?,
            depth: match optional_dim(node, &["depth"]) {
                Some(depth) => HoleDepthSpec::Blind { depth },
                None => HoleDepthSpec::ThroughAll,
            },
            profile: HoleProfileSpec::Simple,
        },
        NodeKind::PatternLinear => FeatureSpec::LinearPattern {
            solid: required_node_ref(node, &["solid", "base", "target", "body"])?,
            direction: optional_vec3(node, "direction")?.unwrap_or([1.0, 0.0, 0.0]),
            count: required_int(node, &["count"])?,
            spacing: required_dim(node, &["spacing", "step"])?,
            second_direction: None,
            frame: optional_node_ref(node, &["frame"]),
        },
        NodeKind::PatternPolar => FeatureSpec::PolarPattern {
            solid: required_node_ref(node, &["solid", "base", "target", "body"])?,
            axis_origin_mm: optional_vec3(node, "axis_origin")?.unwrap_or([0.0, 0.0, 0.0]),
            axis_direction: optional_vec3(node, "axis")?.unwrap_or([0.0, 0.0, 1.0]),
            count: required_int(node, &["count"])?,
            total_angle: required_dim(node, &["angle"])?,
            radius: optional_dim(node, &["radius"]),
            start_angle: optional_dim(node, &["start_angle"]),
            frame: optional_node_ref(node, &["frame"]),
            axis_point: optional_node_ref(node, &["axis_point"]),
        },
        NodeKind::BooleanUnion | NodeKind::BooleanSubtract | NodeKind::BooleanIntersect => {
            let op = match node.kind {
                NodeKind::BooleanUnion => BooleanOpKind::Union,
                NodeKind::BooleanSubtract => BooleanOpKind::Subtract,
                NodeKind::BooleanIntersect => BooleanOpKind::Intersect,
                _ => unreachable!(),
            };
            let target = required_node_ref(node, &["target", "base", "left", "a"])?;
            let tools = if let Some(IrValue::List(items)) =
                node.inputs.get("tools").or_else(|| node.inputs.get("solids"))
            {
                let mut ids = Vec::with_capacity(items.len());
                for item in items {
                    if let IrValue::NodeRef { node_id, .. } = item {
                        ids.push(node_id.clone());
                    }
                }
                ids
            } else {
                vec![required_node_ref(node, &["tool", "right", "b"])?]
            };
            FeatureSpec::Boolean { op, target, tools }
        }
        NodeKind::AssemblyComponent => {
            let source = if let Some(IrValue::ExternalRef(ref_id)) = node.inputs.get("external_ref") {
                ComponentSourceSpec::ExternalRef {
                    ref_id: ref_id.clone(),
                }
            } else {
                ComponentSourceSpec::LocalNode {
                    node_id: required_node_ref(node, &["geometry"])?,
                }
            };
            FeatureSpec::ComponentInstance {
                source,
                translation_mm: optional_vec3(node, "translation")?.unwrap_or([0.0, 0.0, 0.0]),
                rotation_deg: optional_vec3(node, "rotation")?.unwrap_or([0.0, 0.0, 0.0]),
                grounded: optional_bool(node, "grounded").unwrap_or(false),
                placeholder_envelope: optional_bool(node, "placeholder_envelope").unwrap_or(false),
                placeholder_note: None,
            }
        }
        NodeKind::TagFaces => FeatureSpec::TagTopology {
            solid: required_node_ref(node, &["solid", "surface", "geometry"])?,
            tag: match node.inputs.get("tag") {
                Some(IrValue::String(s)) => s.clone(),
                _ => node.name.clone(),
            },
            targets: optional_topo_list(node, "faces")?,
        },
        _ => {
            return Err(IrError::InvalidFeatureSpec {
                node_id: node.id.clone(),
                message: format!(
                    "node kind {:?} does not carry `{FEATURE_SPEC_PORT}` and cannot be decoded from legacy ports",
                    node.kind
                ),
            });
        }
    };
    spec.validate(&node.id)?;
    Ok(spec)
}

fn required_dim(node: &IrNode, names: &[&str]) -> Result<DimInput, IrError> {
    optional_dim(node, names).ok_or_else(|| IrError::InvalidFeatureSpec {
        node_id: node.id.clone(),
        message: format!("missing dimensional input `{}`", names[0]),
    })
}

fn optional_dim(node: &IrNode, names: &[&str]) -> Option<DimInput> {
    for name in names {
        if let Some(val) = node.inputs.get(*name)
            && let Some(dim) = DimInput::from_port_value(val)
        {
            return Some(dim);
        }
    }
    None
}

fn required_int(node: &IrNode, names: &[&str]) -> Result<IntInput, IrError> {
    for name in names {
        if let Some(val) = node.inputs.get(*name)
            && let Some(int_in) = IntInput::from_port_value(val)
        {
            return Ok(int_in);
        }
    }
    Err(IrError::InvalidFeatureSpec {
        node_id: node.id.clone(),
        message: format!("missing integer input `{}`", names[0]),
    })
}

fn required_node_ref(node: &IrNode, names: &[&str]) -> Result<NodeId, IrError> {
    optional_node_ref(node, names).ok_or_else(|| IrError::InvalidFeatureSpec {
        node_id: node.id.clone(),
        message: format!("missing node reference input `{}`", names[0]),
    })
}

fn optional_node_ref(node: &IrNode, names: &[&str]) -> Option<NodeId> {
    for name in names {
        if let Some(IrValue::NodeRef { node_id, .. }) = node.inputs.get(*name) {
            return Some(node_id.clone());
        }
    }
    None
}

fn optional_vec3(node: &IrNode, name: &str) -> Result<Option<[f64; 3]>, IrError> {
    match node.inputs.get(name) {
        None => Ok(None),
        Some(IrValue::Vec3(v)) => {
            check_finite_vec3(v)?;
            Ok(Some(*v))
        }
        Some(_) => Err(IrError::InvalidFeatureSpec {
            node_id: node.id.clone(),
            message: format!("input `{name}` must be a Vec3"),
        }),
    }
}

fn optional_bool(node: &IrNode, name: &str) -> Option<bool> {
    match node.inputs.get(name) {
        Some(IrValue::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn optional_topo_list(node: &IrNode, name: &str) -> Result<Vec<TopoRefExpr>, IrError> {
    let Some(val) = node.inputs.get(name) else {
        return Ok(Vec::new());
    };
    let IrValue::List(items) = val else {
        return Err(IrError::InvalidFeatureSpec {
            node_id: node.id.clone(),
            message: format!("input `{name}` must be a list of TopoRefExpr"),
        });
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let IrValue::TopoRefExpr(expr) = item else {
            return Err(IrError::InvalidFeatureSpec {
                node_id: node.id.clone(),
                message: format!("input `{name}` items must be TopoRefExpr"),
            });
        };
        out.push(expr.clone());
    }
    Ok(out)
}
