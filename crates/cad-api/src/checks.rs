//! Preconditions checked before a command is turned into patch operations.

use cad_ir::{
    CanonicalGraph, Curve3DDef, DatumFrameDef, DatumPlaneDef, DimInput, IntInput, IrNode, IrType,
    IrValue, NodeId, NodeKind, ParamId, ParameterDef, Point3Input, Quantity, SketchConstraint2D,
    SketchDimValue, SketchEntity2D, SketchPattern2D, SketchPlaneSpec, StructuredSketch2D,
};

use crate::error::SemanticApiError;
use crate::walk::CONTRACT_NODE_ID;

pub(crate) fn require_name(name: &str, what: &str) -> Result<(), SemanticApiError> {
    if name.trim().is_empty() {
        Err(SemanticApiError::invalid(format!(
            "{what} name cannot be empty"
        )))
    } else {
        Ok(())
    }
}

pub(crate) fn require_node<'a>(
    graph: &'a CanonicalGraph,
    id: &NodeId,
) -> Result<&'a IrNode, SemanticApiError> {
    graph
        .nodes
        .get(&id.0)
        .ok_or_else(|| SemanticApiError::not_found(format!("node `{id}` was not found")))
}

pub(crate) fn require_node_type<'a>(
    graph: &'a CanonicalGraph,
    id: &NodeId,
    expected: &[IrType],
    role: &str,
) -> Result<&'a IrNode, SemanticApiError> {
    let node = require_node(graph, id)?;
    if !expected.contains(&node.output_type) {
        return Err(SemanticApiError::invalid(format!(
            "{role} `{id}` has output {:?}; expected {expected:?}",
            node.output_type
        )));
    }
    Ok(node)
}

pub(crate) fn require_param<'a>(
    graph: &'a CanonicalGraph,
    id: &ParamId,
) -> Result<&'a ParameterDef, SemanticApiError> {
    if id.0.trim().is_empty() {
        return Err(SemanticApiError::invalid("parameter name cannot be empty"));
    }
    graph
        .parameters
        .get(&id.0)
        .ok_or_else(|| SemanticApiError::not_found(format!("parameter `{}` was not found", id.0)))
}

pub(crate) fn require_param_type<'a>(
    graph: &'a CanonicalGraph,
    id: &ParamId,
    expected: IrType,
    field: &str,
) -> Result<&'a ParameterDef, SemanticApiError> {
    let def = require_param(graph, id)?;
    if def.ir_type != expected {
        let message = format!(
            "{field} expects {expected:?}, but parameter `{}` is {:?}",
            id.0, def.ir_type
        );
        if is_quantity_type(expected) && is_quantity_type(def.ir_type) {
            return Err(SemanticApiError::unit_mismatch(message));
        }
        return Err(SemanticApiError::invalid(message));
    }
    Ok(def)
}

fn is_quantity_type(ty: IrType) -> bool {
    matches!(
        ty,
        IrType::Length
            | IrType::Angle
            | IrType::Force
            | IrType::Pressure
            | IrType::Mass
            | IrType::Density
    )
}

pub(crate) fn require_dim(
    graph: &CanonicalGraph,
    dim: &DimInput,
    expected: IrType,
    field: &str,
) -> Result<(), SemanticApiError> {
    match dim {
        DimInput::Literal(quantity) => check_quantity(quantity, expected, field),
        DimInput::Param { param_id } => {
            require_param_type(graph, param_id, expected, field)?;
            Ok(())
        }
        DimInput::NodeOutput { node_id, .. } => {
            require_node_type(graph, node_id, &[expected], field)?;
            Ok(())
        }
    }
}

fn check_quantity(
    quantity: &Quantity,
    expected: IrType,
    field: &str,
) -> Result<(), SemanticApiError> {
    if !quantity.canonical_value().is_finite() {
        return Err(SemanticApiError::invalid(format!(
            "{field} must be a finite number"
        )));
    }
    if quantity.ir_type() != expected {
        let message = format!("{field} expects {expected:?}, got {:?}", quantity.ir_type());
        if is_quantity_type(expected) && is_quantity_type(quantity.ir_type()) {
            return Err(SemanticApiError::unit_mismatch(message));
        }
        return Err(SemanticApiError::invalid(message));
    }
    Ok(())
}

pub(crate) fn require_int(
    graph: &CanonicalGraph,
    input: &IntInput,
    field: &str,
) -> Result<(), SemanticApiError> {
    match input {
        IntInput::Literal { value } => {
            if *value < 1 {
                return Err(SemanticApiError::invalid(format!(
                    "{field} count must be at least 1"
                )));
            }
            Ok(())
        }
        IntInput::Param { param_id } => {
            require_param_type(graph, param_id, IrType::Int, field)?;
            Ok(())
        }
        IntInput::NodeOutput { node_id, .. } => {
            require_node_type(graph, node_id, &[IrType::Int], field)?;
            Ok(())
        }
    }
}

pub(crate) fn require_sketch_dim(
    graph: &CanonicalGraph,
    dim: &SketchDimValue,
    expected: IrType,
    field: &str,
) -> Result<(), SemanticApiError> {
    match dim {
        SketchDimValue::Literal(quantity) => check_quantity(quantity, expected, field),
        SketchDimValue::Driven(_) => Err(SemanticApiError::invalid(format!(
            "{field} needs a driving value"
        ))),
        SketchDimValue::Param { param_id } => {
            require_param_type(graph, param_id, expected, field)?;
            Ok(())
        }
    }
}

pub(crate) fn check_parameter_value(
    ir_type: IrType,
    value: &IrValue,
) -> Result<(), SemanticApiError> {
    match (ir_type, value) {
        (
            IrType::Length
            | IrType::Angle
            | IrType::Force
            | IrType::Pressure
            | IrType::Mass
            | IrType::Density,
            IrValue::Quantity(quantity),
        ) => check_quantity(quantity, ir_type, "parameter value"),
        (IrType::Scalar, IrValue::Scalar(number)) => {
            if number.is_finite() {
                Ok(())
            } else {
                Err(SemanticApiError::invalid("parameter value must be finite"))
            }
        }
        (IrType::Vec3Length | IrType::Vec3Dir, IrValue::Vec3(vector)) => {
            if vector.iter().all(|component| component.is_finite()) {
                Ok(())
            } else {
                Err(SemanticApiError::invalid("parameter value must be finite"))
            }
        }
        (IrType::Int, IrValue::Int(_))
        | (IrType::Bool, IrValue::Bool(_))
        | (IrType::String, IrValue::String(_)) => Ok(()),
        _ => Err(SemanticApiError::invalid(format!(
            "parameter value does not match declared type {ir_type:?}"
        ))),
    }
}

pub(crate) fn allocate_node_id(
    graph: &CanonicalGraph,
    explicit: &Option<NodeId>,
    prefix: &str,
) -> Result<NodeId, SemanticApiError> {
    if let Some(id) = explicit {
        if id.0.trim().is_empty() {
            return Err(SemanticApiError::invalid("node id cannot be empty"));
        }
        if id.0 == CONTRACT_NODE_ID {
            return Err(SemanticApiError::invalid(format!(
                "node id `{CONTRACT_NODE_ID}` is reserved for the design contract"
            )));
        }
        if graph.nodes.contains_key(&id.0) {
            return Err(SemanticApiError::invalid(format!(
                "node id `{}` already exists",
                id.0
            )));
        }
        return Ok(id.clone());
    }

    for number in 1..=1_000_000 {
        let candidate = format!("{prefix}_{number}");
        if !graph.nodes.contains_key(&candidate) {
            return Ok(NodeId::from(candidate));
        }
    }
    Err(SemanticApiError::invalid(format!(
        "could not allocate a free id with prefix `{prefix}`"
    )))
}

pub(crate) fn load_sketch<'a>(
    graph: &'a CanonicalGraph,
    id: &NodeId,
) -> Result<(&'a IrNode, StructuredSketch2D), SemanticApiError> {
    let node = require_node(graph, id)?;
    if node.kind != NodeKind::Sketch2D {
        return Err(SemanticApiError::invalid(format!(
            "node `{id}` is not a sketch"
        )));
    }
    let spec = node.try_feature_spec().map_err(SemanticApiError::from_ir)?;
    match spec {
        cad_ir::FeatureSpec::Sketch2D(sketch) => Ok((node, sketch)),
        _ => Err(SemanticApiError::invalid(format!(
            "node `{id}` does not carry a sketch payload"
        ))),
    }
}

pub(crate) fn check_sketch_bindings(
    graph: &CanonicalGraph,
    sketch: &StructuredSketch2D,
) -> Result<(), SemanticApiError> {
    check_plane_spec(graph, &sketch.plane, "sketch plane")?;
    for constraint in &sketch.constraints {
        let Some(value) = constraint.dimension().filter(|value| !value.is_driven()) else {
            continue;
        };
        if matches!(constraint, SketchConstraint2D::Angle { .. }) {
            require_sketch_dim(graph, value, IrType::Angle, "sketch angle constraint")?;
        } else {
            require_sketch_dim(graph, value, IrType::Length, "sketch constraint")?;
        }
    }
    for pattern in &sketch.patterns {
        match pattern {
            SketchPattern2D::Polar {
                count, total_angle, ..
            } => {
                require_int(graph, count, "sketch pattern count")?;
                require_sketch_dim(
                    graph,
                    total_angle,
                    IrType::Angle,
                    "sketch pattern total_angle",
                )?;
            }
            SketchPattern2D::Linear {
                count,
                spacing,
                second_direction,
                ..
            } => {
                require_int(graph, count, "sketch pattern count")?;
                require_sketch_dim(graph, spacing, IrType::Length, "sketch pattern spacing")?;
                if let Some(axis) = second_direction {
                    require_int(graph, &axis.count, "sketch pattern second count")?;
                    require_sketch_dim(
                        graph,
                        &axis.spacing,
                        IrType::Length,
                        "sketch pattern second spacing",
                    )?;
                }
            }
        }
    }
    for entity in &sketch.entities {
        if let SketchEntity2D::SplineBlob { blob, .. } = entity
            && !graph.blobs.contains_key(&blob.0)
        {
            return Err(SemanticApiError::not_found(format!(
                "blob `{}` was not found",
                blob.0
            )));
        }
    }
    Ok(())
}

pub(crate) fn check_plane_spec(
    graph: &CanonicalGraph,
    plane: &SketchPlaneSpec,
    context: &str,
) -> Result<(), SemanticApiError> {
    match plane {
        SketchPlaneSpec::FaceRef { face, .. } if face.trim().is_empty() => {
            return Err(SemanticApiError::invalid(format!(
                "{context} face reference cannot be empty"
            )));
        }
        SketchPlaneSpec::FrameRef { frame, .. } => {
            require_node_type(graph, frame, &[IrType::Frame], context)?;
        }
        SketchPlaneSpec::PlaneRef { plane, .. } => {
            require_node_type(graph, plane, &[IrType::Plane], context)?;
        }
        _ => {}
    }
    if let Some(dim) = plane_offset(plane) {
        require_sketch_dim(graph, dim, IrType::Length, &format!("{context} offset"))?;
    }
    Ok(())
}

fn plane_offset(plane: &SketchPlaneSpec) -> Option<&SketchDimValue> {
    match plane {
        SketchPlaneSpec::Datum { offset, .. }
        | SketchPlaneSpec::FaceRef { offset, .. }
        | SketchPlaneSpec::FrameRef { offset, .. }
        | SketchPlaneSpec::PlaneRef { offset, .. } => offset.as_ref(),
        SketchPlaneSpec::Custom { .. } => None,
    }
}

pub(crate) fn check_point3_input(
    graph: &CanonicalGraph,
    point: &Point3Input,
    context: &str,
) -> Result<(), SemanticApiError> {
    match point {
        Point3Input::Literal { position_mm } => {
            if position_mm.iter().all(|v| v.is_finite()) {
                Ok(())
            } else {
                Err(SemanticApiError::invalid(format!(
                    "{context} must be finite"
                )))
            }
        }
        Point3Input::DatumPoint { node_id } => {
            require_node_type(graph, node_id, &[IrType::Point3], context)?;
            Ok(())
        }
    }
}

pub(crate) fn check_datum_frame_def(
    graph: &CanonicalGraph,
    def: &DatumFrameDef,
) -> Result<(), SemanticApiError> {
    match def {
        DatumFrameDef::ThreePointRefs {
            origin,
            x_point,
            xy_point,
        } => {
            check_point3_input(graph, origin, "datum frame origin")?;
            check_point3_input(graph, x_point, "datum frame x_point")?;
            check_point3_input(graph, xy_point, "datum frame xy_point")?;
        }
        DatumFrameDef::OnCurve { curve, .. } => {
            require_node_type(graph, curve, &[IrType::Curve3D], "datum frame curve")?;
        }
        DatumFrameDef::OriginNormalX { .. }
        | DatumFrameDef::OriginXY { .. }
        | DatumFrameDef::ThreePoints { .. }
        | DatumFrameDef::Pose { .. }
        | DatumFrameDef::FromMatrix { .. } => {}
    }
    Ok(())
}

pub(crate) fn check_datum_plane_def(
    graph: &CanonicalGraph,
    def: &DatumPlaneDef,
) -> Result<(), SemanticApiError> {
    match def {
        DatumPlaneDef::FromFrame { frame, offset, .. } => {
            require_node_type(graph, frame, &[IrType::Frame], "datum plane frame")?;
            if let Some(dim) = offset {
                require_sketch_dim(graph, dim, IrType::Length, "datum plane offset")?;
            }
        }
        DatumPlaneDef::OffsetDatum { offset, .. } => {
            require_sketch_dim(graph, offset, IrType::Length, "datum plane offset")?;
        }
        DatumPlaneDef::ThroughThreePoints {
            origin,
            x_point,
            xy_point,
        } => {
            check_point3_input(graph, origin, "datum plane origin")?;
            check_point3_input(graph, x_point, "datum plane x_point")?;
            check_point3_input(graph, xy_point, "datum plane xy_point")?;
        }
        DatumPlaneDef::NormalToCurve { curve, .. } => {
            require_node_type(graph, curve, &[IrType::Curve3D], "datum plane curve")?;
        }
    }
    Ok(())
}

pub(crate) fn check_curve_3d_def(
    graph: &CanonicalGraph,
    def: &Curve3DDef,
) -> Result<(), SemanticApiError> {
    match def {
        Curve3DDef::SplineInterpolate { points, .. } | Curve3DDef::Polyline { points, .. } => {
            for (idx, point) in points.iter().enumerate() {
                check_point3_input(graph, point, &format!("curve_3d point[{idx}]"))?;
            }
        }
        Curve3DDef::Helix { radius, pitch, .. } => {
            require_dim(graph, radius, IrType::Length, "curve_3d helix radius")?;
            require_dim(graph, pitch, IrType::Length, "curve_3d helix pitch")?;
        }
        // The IR validates expression syntax and collects external parameters.
        Curve3DDef::Parametric { .. } => {}
    }
    Ok(())
}

impl crate::ContractTolerance {
    pub fn millimetres(&self) -> Result<f64, &'static str> {
        let tolerance = match self {
            Self::Millimetres(value) => *value,
            Self::Text(text) => {
                let text = text.trim();
                let text = text
                    .strip_prefix("±")
                    .or_else(|| text.strip_prefix("+/-"))
                    .unwrap_or(text)
                    .trim();
                text.strip_suffix("mm")
                    .unwrap_or(text)
                    .trim()
                    .parse()
                    .map_err(|_| "expected a numeric tolerance in millimetres, such as ±0.05 mm")?
            }
        };
        if tolerance.is_finite() && tolerance >= 0.0 {
            Ok(tolerance)
        } else {
            Err("tolerance must be finite and nonnegative")
        }
    }
}

impl crate::ContractDirection {
    pub fn unit_vector(&self) -> Result<[f64; 3], &'static str> {
        let [x, y, z] = match self {
            Self::Vector(vector) => *vector,
            Self::Axis(axis) => match axis.trim().to_ascii_uppercase().as_str() {
                "+X" | "X" | "X_AXIS" => [1.0, 0.0, 0.0],
                "-X" => [-1.0, 0.0, 0.0],
                "+Y" | "Y" | "Y_AXIS" => [0.0, 1.0, 0.0],
                "-Y" => [0.0, -1.0, 0.0],
                "+Z" | "Z" | "Z_AXIS" => [0.0, 0.0, 1.0],
                "-Z" => [0.0, 0.0, -1.0],
                _ => return Err("unrecognized axis name"),
            },
        };
        let norm = x.hypot(y).hypot(z);
        if !norm.is_finite() || norm <= 1.0e-12 {
            return Err("axis direction must be finite and non-zero");
        }
        Ok([x / norm, y / norm, z / norm])
    }
}
