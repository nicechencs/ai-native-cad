//! First-class strongly-typed 2D parametric sketch model (`StructuredSketch2D`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::feature_spec::serialize_opt_number;
use crate::formula::parse_formula;
use crate::{BlobHandle, IntInput, IrError, IrType, NodeId, ParamId, Quantity, TopoRefExpr, wire};

/// Maximum literal copy count for each axis of a sketch pattern.
pub const MAX_SKETCH_PATTERN_COPIES: u32 = 256;
/// Maximum sample budget for a 2D or 3D parametric curve.
pub const MAX_PARAMETRIC_CURVE_SAMPLES: u32 = 1024;

pub(crate) fn default_curve_param() -> String {
    "t".to_owned()
}

pub(crate) fn collect_curve_params(
    t_param: &str,
    expressions: &[&str],
    out: &mut BTreeSet<ParamId>,
) {
    let local = ParamId::from(t_param);
    for source in expressions {
        if let Ok(expr) = parse_formula(&local, source) {
            out.extend(expr.referenced_params_excluding(t_param));
        }
    }
}

pub(crate) fn validate_parametric_curve(
    node_id: &NodeId,
    t_param: &str,
    expressions: &[(&str, &str)],
    chord_tolerance_mm: Option<f64>,
    max_samples: Option<u32>,
) -> Result<(), IrError> {
    let invalid = |message| IrError::InvalidFeatureSpec {
        node_id: node_id.clone(),
        message,
    };
    if t_param.trim().is_empty() {
        return Err(invalid(
            "parametric curve t_param cannot be empty".to_owned(),
        ));
    }
    if let Some(tolerance) = chord_tolerance_mm {
        if !tolerance.is_finite() {
            return Err(IrError::NonFiniteNumber);
        }
        if !(1e-5..=1.0).contains(&tolerance) {
            return Err(invalid(
                "parametric curve chord_tolerance_mm must be in 1e-5..=1.0".to_owned(),
            ));
        }
    }
    if max_samples.is_some_and(|samples| !(4..=MAX_PARAMETRIC_CURVE_SAMPLES).contains(&samples)) {
        return Err(invalid(format!(
            "parametric curve max_samples must be in 4..={MAX_PARAMETRIC_CURVE_SAMPLES}"
        )));
    }
    let local = ParamId::from(t_param);
    for (field, source) in expressions {
        parse_formula(&local, source)
            .map_err(|err| invalid(format!("parametric curve {field}: {err}")))?;
    }
    Ok(())
}

/// Stable entity identifier inside a [`StructuredSketch2D`].
pub type SketchEntityId = String;

/// Standard orthogonal datum planes for sketching.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DatumPlane {
    #[default]
    Xy,
    Xz,
    Yz,
}

/// A dimensional value inside a sketch (plane offset or dimensional constraint)
/// expressed either as an inline physical [`Quantity`] or as a [`ParamId`] binding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "binding", rename_all = "snake_case", deny_unknown_fields)]
pub enum SketchDimValue {
    Literal(Quantity),
    Param { param_id: ParamId },
    /// A reference dimension measures the solution instead of applying a target.
    /// Its retained nominal value is serialized by the owning constraint.
    #[serde(skip)]
    Driven(Box<SketchDimValue>),
}

impl SketchDimValue {
    pub fn mm(value: f64) -> Result<Self, IrError> {
        Ok(Self::Literal(Quantity::length(value, crate::LengthUnit::Mm)?))
    }

    pub fn deg(value: f64) -> Result<Self, IrError> {
        Ok(Self::Literal(Quantity::angle(value, crate::AngleUnit::Deg)?))
    }

    pub const fn quantity(quantity: Quantity) -> Self {
        Self::Literal(quantity)
    }

    pub fn param(param_id: impl Into<ParamId>) -> Self {
        Self::Param {
            param_id: param_id.into(),
        }
    }

    /// Set the role of a dimensional constraint without changing its nominal value.
    pub fn with_driven(self, driven: bool) -> Self {
        match (self, driven) {
            (Self::Driven(value), false) => value.with_driven(false),
            (value @ Self::Driven(_), true) | (value, false) => value,
            (value, true) => Self::Driven(Box::new(value)),
        }
    }

    pub const fn is_driven(&self) -> bool {
        matches!(self, Self::Driven(_))
    }

    pub fn nominal_value(&self) -> &Self {
        match self {
            Self::Driven(value) => value.nominal_value(),
            value => value,
        }
    }

    pub fn referenced_param(&self) -> Option<&ParamId> {
        match self {
            Self::Literal(_) | Self::Driven(_) => None,
            Self::Param { param_id } => Some(param_id),
        }
    }

    pub(crate) fn validate_expected_type(
        &self,
        node_id: &NodeId,
        expected: IrType,
        context: &str,
    ) -> Result<(), IrError> {
        match self {
            Self::Literal(q) => {
                if !q.canonical_value().is_finite() {
                    return Err(IrError::NonFiniteNumber);
                }
                if q.ir_type() != expected {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: format!(
                            "{context} expects {:?}, got {:?}",
                            expected,
                            q.ir_type()
                        ),
                    });
                }
                Ok(())
            }
            Self::Driven(value) => value.validate_expected_type(node_id, expected, context),
            Self::Param { param_id } => {
                if param_id.0.trim().is_empty() {
                    return Err(IrError::EmptyId { entity: "parameter" });
                }
                Ok(())
            }
        }
    }
}

/// Sketch plane specification: a datum plane with optional normal offset,
/// a persistent topological face reference, a datum frame reference, or a custom 3D frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SketchPlaneSpec {
    Datum {
        plane: DatumPlane,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<SketchDimValue>,
    },
    FaceRef {
        face: TopoRefExpr,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<SketchDimValue>,
    },
    FrameRef {
        frame: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<SketchDimValue>,
    },
    PlaneRef {
        plane: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<SketchDimValue>,
    },
    Custom {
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
}

impl SketchPlaneSpec {
    pub const fn datum(plane: DatumPlane) -> Self {
        Self::Datum {
            plane,
            offset: None,
        }
    }

    pub const fn datum_with_offset(plane: DatumPlane, offset: SketchDimValue) -> Self {
        Self::Datum {
            plane,
            offset: Some(offset),
        }
    }

    pub fn face_ref(face: impl Into<TopoRefExpr>) -> Self {
        Self::FaceRef {
            face: face.into(),
            offset: None,
        }
    }

    pub fn frame_ref(frame: impl Into<NodeId>) -> Self {
        Self::FrameRef {
            frame: frame.into(),
            offset: None,
        }
    }

    pub fn frame_ref_with_offset(frame: impl Into<NodeId>, offset: SketchDimValue) -> Self {
        Self::FrameRef {
            frame: frame.into(),
            offset: Some(offset),
        }
    }

    pub fn plane_ref(plane: impl Into<NodeId>) -> Self {
        Self::PlaneRef {
            plane: plane.into(),
            offset: None,
        }
    }

    pub fn plane_ref_with_offset(plane: impl Into<NodeId>, offset: SketchDimValue) -> Self {
        Self::PlaneRef {
            plane: plane.into(),
            offset: Some(offset),
        }
    }

    pub(crate) fn referenced_param(&self) -> Option<&ParamId> {
        match self {
            Self::Datum { offset, .. }
            | Self::FaceRef { offset, .. }
            | Self::FrameRef { offset, .. }
            | Self::PlaneRef { offset, .. } => offset.as_ref()?.referenced_param(),
            Self::Custom { .. } => None,
        }
    }

    pub(crate) fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        match self {
            SketchPlaneSpec::Datum { offset, .. } => {
                if let Some(dim) = offset {
                    dim.validate_expected_type(node_id, IrType::Length, "sketch plane offset")?;
                }
            }
            SketchPlaneSpec::FaceRef { face, offset } => {
                if face.trim().is_empty() {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "sketch face_ref cannot be empty".to_owned(),
                    });
                }
                if let Some(dim) = offset {
                    dim.validate_expected_type(node_id, IrType::Length, "sketch plane offset")?;
                }
            }
            SketchPlaneSpec::FrameRef { .. } | SketchPlaneSpec::PlaneRef { .. } => {
                self.validate_frame_ref(node_id)?
            }
            SketchPlaneSpec::Custom {
                origin_mm,
                normal,
                x_axis,
            } => {
                check_finite_vec3(origin_mm)?;
                check_finite_vec3(normal)?;
                if normal.iter().all(|v| *v == 0.0) {
                    return Err(IrError::InvalidFeatureSpec {
                        node_id: node_id.clone(),
                        message: "sketch custom plane normal cannot be zero".to_owned(),
                    });
                }
                if let Some(x) = x_axis {
                    check_finite_vec3(x)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn validate_frame_ref(&self, node_id: &NodeId) -> Result<(), IrError> {
        match self {
            Self::FrameRef { frame, offset } => {
                if frame.0.trim().is_empty() {
                    return Err(IrError::EmptyId { entity: "frame" });
                }
                if let Some(dim) = offset {
                    dim.validate_expected_type(node_id, IrType::Length, "sketch plane offset")?;
                }
            }
            Self::PlaneRef { plane, offset } => {
                if plane.0.trim().is_empty() {
                    return Err(IrError::EmptyId { entity: "plane" });
                }
                if let Some(dim) = offset {
                    dim.validate_expected_type(node_id, IrType::Length, "sketch plane offset")?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Ordered 2D sketch geometry entities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SketchEntity2D {
    Point {
        id: SketchEntityId,
        #[serde(serialize_with = "serialize_vec2")]
        position_mm: [f64; 2],
        #[serde(default)]
        fixed: bool,
        #[serde(default)]
        construction: bool,
    },
    Line {
        id: SketchEntityId,
        #[serde(serialize_with = "serialize_vec2")]
        start_mm: [f64; 2],
        #[serde(serialize_with = "serialize_vec2")]
        end_mm: [f64; 2],
        #[serde(default)]
        construction: bool,
    },
    Arc {
        id: SketchEntityId,
        #[serde(serialize_with = "serialize_vec2")]
        center_mm: [f64; 2],
        #[serde(serialize_with = "serialize_vec2")]
        start_mm: [f64; 2],
        #[serde(serialize_with = "serialize_vec2")]
        end_mm: [f64; 2],
        #[serde(default)]
        ccw: bool,
        #[serde(default)]
        construction: bool,
    },
    Circle {
        id: SketchEntityId,
        #[serde(serialize_with = "serialize_vec2")]
        center_mm: [f64; 2],
        #[serde(serialize_with = "wire::number")]
        radius_mm: f64,
        #[serde(default)]
        construction: bool,
    },
    Rectangle {
        id: SketchEntityId,
        #[serde(serialize_with = "serialize_vec2")]
        origin_mm: [f64; 2],
        #[serde(serialize_with = "wire::number")]
        width_mm: f64,
        #[serde(serialize_with = "wire::number")]
        height_mm: f64,
        #[serde(default)]
        centered: bool,
        #[serde(default)]
        construction: bool,
    },
    SplineBlob {
        id: SketchEntityId,
        blob: BlobHandle,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        construction: bool,
    },
    Ellipse {
        id: SketchEntityId,
        #[serde(serialize_with = "serialize_vec2")]
        center_mm: [f64; 2],
        #[serde(serialize_with = "wire::number")]
        rx_mm: f64,
        #[serde(serialize_with = "wire::number")]
        ry_mm: f64,
        #[serde(default, serialize_with = "wire::number")]
        rotation_deg: f64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        start_angle_deg: Option<f64>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_opt_number"
        )]
        end_angle_deg: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        segments: Option<u32>,
        #[serde(default)]
        construction: bool,
    },
    Spline {
        id: SketchEntityId,
        #[serde(serialize_with = "serialize_vec2_list")]
        control_points_mm: Vec<[f64; 2]>,
        #[serde(default)]
        closed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        segments_per_span: Option<u32>,
        #[serde(default)]
        construction: bool,
    },
    ParametricCurve {
        id: SketchEntityId,
        #[serde(default = "default_curve_param")]
        t_param: String,
        t_min: String,
        t_max: String,
        x_expr: String,
        y_expr: String,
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
        #[serde(default)]
        construction: bool,
    },
}

impl SketchEntity2D {
    pub fn id(&self) -> &str {
        match self {
            Self::Point { id, .. }
            | Self::Line { id, .. }
            | Self::Arc { id, .. }
            | Self::Circle { id, .. }
            | Self::Rectangle { id, .. }
            | Self::SplineBlob { id, .. }
            | Self::Ellipse { id, .. }
            | Self::Spline { id, .. }
            | Self::ParametricCurve { id, .. } => id,
        }
    }
}

/// A closed 2D profile loop formed by an ordered sequence of sketch entity IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SketchProfileLoop {
    pub id: String,
    pub entity_ids: Vec<SketchEntityId>,
    #[serde(default)]
    pub is_outer: bool,
}

/// Specific anchor point on a 2D sketch entity referenced by a constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SketchAnchor {
    #[default]
    Point,
    Start,
    End,
    Center,
    Midpoint,
}

/// Reference to a point or entity anchor inside a [`StructuredSketch2D`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SketchPointRef {
    pub entity_id: SketchEntityId,
    #[serde(default)]
    pub anchor: SketchAnchor,
}

impl SketchPointRef {
    pub fn point(entity_id: impl Into<SketchEntityId>) -> Self {
        Self {
            entity_id: entity_id.into(),
            anchor: SketchAnchor::Point,
        }
    }

    pub fn anchor(entity_id: impl Into<SketchEntityId>, anchor: SketchAnchor) -> Self {
        Self {
            entity_id: entity_id.into(),
            anchor,
        }
    }
}

/// Strongly-typed geometric and dimensional 2D sketch constraints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SketchConstraint2D {
    Coincident {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchPointRef,
        b: SketchPointRef,
    },
    PointOnLine {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        point: SketchPointRef,
        line: SketchEntityId,
    },
    PointOnCircle {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        point: SketchPointRef,
        circle: SketchEntityId,
    },
    Horizontal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        entity: SketchEntityId,
    },
    Vertical {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        entity: SketchEntityId,
    },
    Parallel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchEntityId,
        b: SketchEntityId,
    },
    Collinear {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchEntityId,
        b: SketchEntityId,
    },
    Perpendicular {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchEntityId,
        b: SketchEntityId,
    },
    Tangent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchEntityId,
        b: SketchEntityId,
        /// Optional contact point for a line–arc tangent constraint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<SketchPointRef>,
    },
    Concentric {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchEntityId,
        b: SketchEntityId,
    },
    Equal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchEntityId,
        b: SketchEntityId,
    },
    Symmetric {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchPointRef,
        b: SketchPointRef,
        axis_line: SketchEntityId,
    },
    Distance {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchPointRef,
        b: SketchPointRef,
        #[serde(flatten, with = "constraint_dimension")]
        value: SketchDimValue,
    },
    Radius {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        entity: SketchEntityId,
        #[serde(flatten, with = "constraint_dimension")]
        value: SketchDimValue,
    },
    Diameter {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        entity: SketchEntityId,
        #[serde(flatten, with = "constraint_dimension")]
        value: SketchDimValue,
    },
    Angle {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        a: SketchEntityId,
        b: SketchEntityId,
        #[serde(flatten, with = "constraint_dimension")]
        value: SketchDimValue,
    },
}

impl SketchConstraint2D {
    /// The dimensional value and its driving or driven role, if any.
    pub fn dimension(&self) -> Option<&SketchDimValue> {
        match self {
            Self::Distance { value, .. }
            | Self::Radius { value, .. }
            | Self::Diameter { value, .. }
            | Self::Angle { value, .. } => Some(value),
            _ => None,
        }
    }
}

// The role lives with the value in Rust, but remains a sibling field on the wire.
mod constraint_dimension {
    use super::{Deserialize, Serialize, SketchDimValue, is_false};
    use serde::{Deserializer, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Fields<T> {
        value: T,
        #[serde(default, skip_serializing_if = "is_false")]
        driven: bool,
    }

    pub(super) fn serialize<S: Serializer>(
        value: &SketchDimValue,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Fields {
            value: value.nominal_value(),
            driven: value.is_driven(),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SketchDimValue, D::Error> {
        let fields = Fields::<SketchDimValue>::deserialize(deserializer)?;
        Ok(fields.value.with_driven(fields.driven))
    }
}

/// Secondary axis of a linear sketch pattern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SketchLinearPatternAxis2D {
    #[serde(serialize_with = "serialize_vec2")]
    pub direction: [f64; 2],
    pub count: IntInput,
    pub spacing: SketchDimValue,
}

/// A repeated set of sketch entities defined by a polar or linear array.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SketchPattern2D {
    Polar {
        id: String,
        source_entity_ids: Vec<SketchEntityId>,
        #[serde(serialize_with = "serialize_vec2")]
        center_mm: [f64; 2],
        count: IntInput,
        total_angle: SketchDimValue,
        #[serde(default)]
        include_end: bool,
        #[serde(default)]
        join_into_closed_loop: bool,
    },
    Linear {
        id: String,
        source_entity_ids: Vec<SketchEntityId>,
        #[serde(serialize_with = "serialize_vec2")]
        direction: [f64; 2],
        count: IntInput,
        spacing: SketchDimValue,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        second_direction: Option<SketchLinearPatternAxis2D>,
    },
}

impl SketchPattern2D {
    fn sources(&self) -> (&str, &[SketchEntityId]) {
        match self {
            Self::Polar {
                id,
                source_entity_ids,
                ..
            }
            | Self::Linear {
                id,
                source_entity_ids,
                ..
            } => (id, source_entity_ids),
        }
    }

    fn dimensions(
        &self,
    ) -> impl Iterator<Item = (&IntInput, &SketchDimValue, IrType, &'static str)> {
        let (primary, secondary) = match self {
            Self::Polar {
                count, total_angle, ..
            } => ((count, total_angle, IrType::Angle, "total_angle"), None),
            Self::Linear {
                count,
                spacing,
                second_direction,
                ..
            } => (
                (count, spacing, IrType::Length, "spacing"),
                second_direction.as_ref().map(|axis| {
                    (
                        &axis.count,
                        &axis.spacing,
                        IrType::Length,
                        "second_direction.spacing",
                    )
                }),
            ),
        };
        std::iter::once(primary).chain(secondary)
    }

    fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        let (id, _) = self.sources();
        match self {
            Self::Polar { center_mm, .. } => check_finite_vec2(center_mm)?,
            Self::Linear {
                direction,
                second_direction,
                ..
            } => {
                check_pattern_direction(node_id, direction)?;
                if let Some(axis) = second_direction {
                    check_pattern_direction(node_id, &axis.direction)?;
                }
            }
        }
        for (count, dim, expected, field) in self.dimensions() {
            count.validate_range(
                node_id,
                "sketch pattern count",
                1..=i64::from(MAX_SKETCH_PATTERN_COPIES),
            )?;
            if dim.is_driven() {
                return Err(IrError::InvalidFeatureSpec {
                    node_id: node_id.clone(),
                    message: format!(
                        "sketch pattern `{id}` {field} must be a literal or parameter binding"
                    ),
                });
            }
            dim.validate_expected_type(node_id, expected, field)?;
        }
        Ok(())
    }
}

/// First-class 2D parametric sketch document payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuredSketch2D {
    pub plane: SketchPlaneSpec,
    #[serde(default)]
    pub entities: Vec<SketchEntity2D>,
    #[serde(default)]
    pub profiles: Vec<SketchProfileLoop>,
    #[serde(default)]
    pub constraints: Vec<SketchConstraint2D>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_dof: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<SketchPattern2D>,
}

impl StructuredSketch2D {
    /// Create an empty sketch on `plane`.
    pub const fn new(plane: SketchPlaneSpec) -> Self {
        Self {
            plane,
            entities: Vec::new(),
            profiles: Vec::new(),
            constraints: Vec::new(),
            remaining_dof: None,
            patterns: Vec::new(),
        }
    }

    /// Collect all graph parameters driving the sketch.
    pub fn referenced_params(&self) -> BTreeSet<ParamId> {
        let mut params = BTreeSet::new();
        params.extend(self.plane.referenced_param().cloned());
        for constraint in &self.constraints {
            if let Some(id) = constraint.dimension().and_then(SketchDimValue::referenced_param) {
                params.insert(id.clone());
            }
        }
        for entity in &self.entities {
            if let SketchEntity2D::ParametricCurve {
                t_param,
                t_min,
                t_max,
                x_expr,
                y_expr,
                ..
            } = entity
            {
                collect_curve_params(t_param, &[t_min, t_max, x_expr, y_expr], &mut params);
            }
        }
        for (count, dim, _, _) in self.patterns.iter().flat_map(SketchPattern2D::dimensions) {
            count.collect_param(&mut params);
            params.extend(dim.referenced_param().cloned());
        }
        params
    }

    pub(crate) fn pattern_counts(&self) -> impl Iterator<Item = &IntInput> {
        self.patterns
            .iter()
            .flat_map(SketchPattern2D::dimensions)
            .map(|(count, _, _, _)| count)
    }

    /// Collect all [`BlobHandle`]s referenced by `SplineBlob` entities.
    pub fn referenced_blobs(&self) -> BTreeSet<BlobHandle> {
        let mut blobs = BTreeSet::new();
        for entity in &self.entities {
            if let SketchEntity2D::SplineBlob { blob, .. } = entity {
                blobs.insert(blob.clone());
            }
        }
        blobs
    }

    /// Validate structural integrity, finite coordinates, unique IDs, and
    /// constraint/profile references inside this sketch.
    pub fn validate(&self, node_id: &NodeId) -> Result<(), IrError> {
        self.plane.validate(node_id)?;

        let mut entity_ids = BTreeSet::new();
        for entity in &self.entities {
            let id = entity.id();
            if id.trim().is_empty() {
                return Err(IrError::EmptyId {
                    entity: "sketch_entity",
                });
            }
            if !entity_ids.insert(id) {
                return Err(IrError::DuplicateId {
                    entity: "sketch_entity",
                    id: id.to_owned(),
                });
            }
            match entity {
                SketchEntity2D::Point { position_mm, .. } => check_finite_vec2(position_mm)?,
                SketchEntity2D::Line {
                    start_mm, end_mm, ..
                } => {
                    check_finite_vec2(start_mm)?;
                    check_finite_vec2(end_mm)?;
                }
                SketchEntity2D::Arc {
                    center_mm,
                    start_mm,
                    end_mm,
                    ..
                } => {
                    check_finite_vec2(center_mm)?;
                    check_finite_vec2(start_mm)?;
                    check_finite_vec2(end_mm)?;
                }
                SketchEntity2D::Circle {
                    center_mm,
                    radius_mm,
                    ..
                } => {
                    check_finite_vec2(center_mm)?;
                    if !radius_mm.is_finite() {
                        return Err(IrError::NonFiniteNumber);
                    }
                    if *radius_mm <= 0.0 {
                        return Err(IrError::InvalidFeatureSpec {
                            node_id: node_id.clone(),
                            message: format!("circle `{id}` radius must be positive"),
                        });
                    }
                }
                SketchEntity2D::Rectangle {
                    origin_mm,
                    width_mm,
                    height_mm,
                    ..
                } => {
                    check_finite_vec2(origin_mm)?;
                    if !width_mm.is_finite() || !height_mm.is_finite() {
                        return Err(IrError::NonFiniteNumber);
                    }
                    if *width_mm <= 0.0 || *height_mm <= 0.0 {
                        return Err(IrError::InvalidFeatureSpec {
                            node_id: node_id.clone(),
                            message: format!("rectangle `{id}` width and height must be positive"),
                        });
                    }
                }
                SketchEntity2D::SplineBlob { blob, .. } => {
                    if blob.0.trim().is_empty() {
                        return Err(IrError::EmptyId { entity: "blob" });
                    }
                }
                SketchEntity2D::Ellipse {
                    center_mm,
                    rx_mm,
                    ry_mm,
                    rotation_deg,
                    start_angle_deg,
                    end_angle_deg,
                    ..
                } => {
                    check_finite_vec2(center_mm)?;
                    if !rx_mm.is_finite()
                        || !ry_mm.is_finite()
                        || !rotation_deg.is_finite()
                        || start_angle_deg.is_some_and(|angle| !angle.is_finite())
                        || end_angle_deg.is_some_and(|angle| !angle.is_finite())
                    {
                        return Err(IrError::NonFiniteNumber);
                    }
                    if *rx_mm <= 0.0 || *ry_mm <= 0.0 {
                        return Err(IrError::InvalidFeatureSpec {
                            node_id: node_id.clone(),
                            message: format!("ellipse `{id}` semi-axes must be positive"),
                        });
                    }
                    match (start_angle_deg, end_angle_deg) {
                        (None, None) => {}
                        (Some(start), Some(end)) if start != end => {}
                        _ => {
                            return Err(IrError::InvalidFeatureSpec {
                                node_id: node_id.clone(),
                                message: format!(
                                    "ellipse `{id}` requires two distinct arc angles when either is set"
                                ),
                            });
                        }
                    }
                }
                SketchEntity2D::ParametricCurve {
                    t_param,
                    t_min,
                    t_max,
                    x_expr,
                    y_expr,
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
                    ],
                    *chord_tolerance_mm,
                    *max_samples,
                )?,
                SketchEntity2D::Spline {
                    control_points_mm,
                    closed,
                    ..
                } => {
                    let min_pts = if *closed { 3 } else { 2 };
                    if control_points_mm.len() < min_pts {
                        return Err(IrError::InvalidFeatureSpec {
                            node_id: node_id.clone(),
                            message: format!(
                                "spline `{id}` requires at least {min_pts} control points"
                            ),
                        });
                    }
                    for pt in control_points_mm {
                        check_finite_vec2(pt)?;
                    }
                }
            }
        }

        let mut pattern_ids = BTreeSet::new();
        for pattern in &self.patterns {
            let (id, source_entity_ids) = pattern.sources();
            if id.trim().is_empty() {
                return Err(IrError::EmptyId {
                    entity: "sketch_pattern",
                });
            }
            if !pattern_ids.insert(id) {
                return Err(IrError::DuplicateId {
                    entity: "sketch_pattern",
                    id: id.to_owned(),
                });
            }
            if source_entity_ids.is_empty() {
                return Err(IrError::InvalidFeatureSpec {
                    node_id: node_id.clone(),
                    message: format!("sketch pattern `{id}` requires at least one source entity"),
                });
            }
            for eid in source_entity_ids {
                check_entity_exists(node_id, &entity_ids, eid)?;
            }
            pattern.validate(node_id)?;
        }

        let mut profile_ids = BTreeSet::new();
        for profile in &self.profiles {
            if profile.id.trim().is_empty() {
                return Err(IrError::EmptyId {
                    entity: "sketch_profile",
                });
            }
            if !profile_ids.insert(profile.id.as_str()) {
                return Err(IrError::DuplicateId {
                    entity: "sketch_profile",
                    id: profile.id.clone(),
                });
            }
            if profile.entity_ids.is_empty() {
                return Err(IrError::InvalidFeatureSpec {
                    node_id: node_id.clone(),
                    message: format!("sketch profile `{}` cannot be empty", profile.id),
                });
            }
            for eid in &profile.entity_ids {
                check_entity_exists(node_id, &entity_ids, eid)?;
            }
        }

        for constraint in &self.constraints {
            match constraint {
                SketchConstraint2D::Coincident { a, b, .. } => {
                    check_entity_exists(node_id, &entity_ids, &a.entity_id)?;
                    check_entity_exists(node_id, &entity_ids, &b.entity_id)?;
                }
                SketchConstraint2D::PointOnLine {
                    point,
                    line: target,
                    ..
                }
                | SketchConstraint2D::PointOnCircle {
                    point,
                    circle: target,
                    ..
                } => {
                    check_entity_exists(node_id, &entity_ids, &point.entity_id)?;
                    check_entity_exists(node_id, &entity_ids, target)?;
                }
                SketchConstraint2D::Horizontal { entity, .. }
                | SketchConstraint2D::Vertical { entity, .. } => {
                    check_entity_exists(node_id, &entity_ids, entity)?;
                }
                SketchConstraint2D::Tangent { a, b, at, .. } => {
                    check_entity_exists(node_id, &entity_ids, a)?;
                    check_entity_exists(node_id, &entity_ids, b)?;
                    if let Some(point) = at {
                        check_entity_exists(node_id, &entity_ids, &point.entity_id)?;
                    }
                }
                SketchConstraint2D::Parallel { a, b, .. }
                | SketchConstraint2D::Collinear { a, b, .. }
                | SketchConstraint2D::Perpendicular { a, b, .. }
                | SketchConstraint2D::Concentric { a, b, .. }
                | SketchConstraint2D::Equal { a, b, .. } => {
                    check_entity_exists(node_id, &entity_ids, a)?;
                    check_entity_exists(node_id, &entity_ids, b)?;
                }
                SketchConstraint2D::Symmetric {
                    a, b, axis_line, ..
                } => {
                    check_entity_exists(node_id, &entity_ids, &a.entity_id)?;
                    check_entity_exists(node_id, &entity_ids, &b.entity_id)?;
                    check_entity_exists(node_id, &entity_ids, axis_line)?;
                }
                SketchConstraint2D::Distance { a, b, value, .. } => {
                    check_entity_exists(node_id, &entity_ids, &a.entity_id)?;
                    check_entity_exists(node_id, &entity_ids, &b.entity_id)?;
                    value.validate_expected_type(node_id, IrType::Length, "distance constraint")?;
                }
                SketchConstraint2D::Radius { entity, value, .. } => {
                    check_entity_exists(node_id, &entity_ids, entity)?;
                    value.validate_expected_type(node_id, IrType::Length, "radius constraint")?;
                }
                SketchConstraint2D::Diameter { entity, value, .. } => {
                    check_entity_exists(node_id, &entity_ids, entity)?;
                    value.validate_expected_type(node_id, IrType::Length, "diameter constraint")?;
                }
                SketchConstraint2D::Angle { a, b, value, .. } => {
                    check_entity_exists(node_id, &entity_ids, a)?;
                    check_entity_exists(node_id, &entity_ids, b)?;
                    value.validate_expected_type(node_id, IrType::Angle, "angle constraint")?;
                }
            }
        }

        Ok(())
    }
}

const fn is_false(value: &bool) -> bool {
    !*value
}

fn check_entity_exists(
    node_id: &NodeId,
    entity_ids: &BTreeSet<&str>,
    eid: &str,
) -> Result<(), IrError> {
    if !entity_ids.contains(eid) {
        return Err(IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message: format!("sketch references unknown entity `{eid}`"),
        });
    }
    Ok(())
}

fn check_finite_vec2(v: &[f64; 2]) -> Result<(), IrError> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(IrError::NonFiniteNumber)
    }
}

fn check_pattern_direction(node_id: &NodeId, direction: &[f64; 2]) -> Result<(), IrError> {
    check_finite_vec2(direction)?;
    if direction.iter().all(|v| *v == 0.0) {
        return Err(IrError::InvalidFeatureSpec {
            node_id: node_id.clone(),
            message: "sketch pattern direction cannot be zero".to_owned(),
        });
    }
    Ok(())
}

fn check_finite_vec3(v: &[f64; 3]) -> Result<(), IrError> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(IrError::NonFiniteNumber)
    }
}

fn serialize_vec2<S: serde::Serializer>(v: &[f64; 2], serializer: S) -> Result<S::Ok, S::Error> {
    if !v[0].is_finite() || !v[1].is_finite() {
        return Err(serde::ser::Error::custom("IR numbers must be finite"));
    }
    [wire::canonical_zero(v[0]), wire::canonical_zero(v[1])].serialize(serializer)
}

fn serialize_vec2_list<S: serde::Serializer>(
    points: &[[f64; 2]],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeSeq;
    let mut seq = serializer.serialize_seq(Some(points.len()))?;
    for v in points {
        if !v[0].is_finite() || !v[1].is_finite() {
            return Err(serde::ser::Error::custom("IR numbers must be finite"));
        }
        seq.serialize_element(&[wire::canonical_zero(v[0]), wire::canonical_zero(v[1])])?;
    }
    seq.end()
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
