//! Strongly typed semantic commands.
//!
//! JSON is adjacent-tagged: `{"command":"extrude_sketch","args":{...}}`.
//! The compiler turns these values into [`cad_ir::FeatureSpec`] nodes. It does
//! not splice or parse `.kcl` source.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, de};

use cad_ir::{
    AngleUnit, BooleanOpKind, ComponentSourceSpec, Curve3DDef, DatumFrameDef, DatumPlaneDef,
    DesignAssertionKind, DimInput, DirectFaceEditOp, FastenerHoleStandard, FeatureBodyOp,
    FlangeHoleSpec, HoleDepthSpec, HoleProfileSpec, IntInput, IrType, IrValue, LengthUnit,
    LinearPatternAxisSpec, MateKindSpec, NodeId, Quantity, SheetMetalBendPosition,
    SheetMetalBendSide, SheetMetalReliefSpec, SketchConstraint2D, SketchEntity2D, SketchPlaneSpec,
    SketchProfileLoop, SweepPathSpec, TransformSpec,
};

use crate::error::SemanticApiError;

fn default_z_axis() -> [f64; 3] {
    [0.0, 0.0, 1.0]
}

fn default_neg_z_axis() -> [f64; 3] {
    [0.0, 0.0, -1.0]
}

const fn default_true() -> bool {
    true
}

/// Structured engineering material payload accepted by [`DesignContract::material`],
/// matching `schemas/design-contract.schema.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignContractMaterial {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yield_strength_mpa: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elastic_modulus_gpa: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density_g_cm3: Option<f64>,
}

fn validate_positive_material_prop(value: Option<f64>, field: &str) -> Result<(), String> {
    if let Some(num) = value
        && (!num.is_finite() || num <= 0.0)
    {
        return Err(format!("material.{field} must be a finite number > 0"));
    }
    Ok(())
}

fn normalize_material_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("design contract material name cannot be empty".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn deserialize_contract_material<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct MaterialVisitor;

    impl<'de> de::Visitor<'de> for MaterialVisitor {
        type Value = Option<String>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("null, a non-empty material string, or a material object with `name`")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            normalize_material_name(value)
                .map(Some)
                .map_err(de::Error::custom)
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            self.visit_str(&value)
        }

        fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
        where
            A: de::MapAccess<'de>,
        {
            let spec =
                DesignContractMaterial::deserialize(de::value::MapAccessDeserializer::new(map))?;
            let name = normalize_material_name(&spec.name).map_err(de::Error::custom)?;
            validate_positive_material_prop(spec.yield_strength_mpa, "yield_strength_mpa")
                .map_err(de::Error::custom)?;
            validate_positive_material_prop(spec.elastic_modulus_gpa, "elastic_modulus_gpa")
                .map_err(de::Error::custom)?;
            validate_positive_material_prop(spec.density_g_cm3, "density_g_cm3")
                .map_err(de::Error::custom)?;
            Ok(Some(name))
        }
    }

    deserializer.deserialize_any(MaterialVisitor)
}

/// Engineering contract stored on the document.
///
/// `CanonicalGraph` has no document-level metadata map, so the compiler keeps
/// this value on a reserved design-assertion node. See `walk::CONTRACT_NODE_ID`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesignContract {
    pub part_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_contract_material"
    )]
    pub material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturing_method: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
}

impl DesignContract {
    /// Returns the trimmed material designation/name if set and non-empty.
    pub fn material_name(&self) -> Option<&str> {
        self.material
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }
}

/// Clearance fit passed to `cad-stdlib` for standard fastener holes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FastenerClearance {
    Close,
    Normal,
    Loose,
}

/// Generic hole geometry, or a catalog fastener hole resolved through `cad-stdlib`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "hole", rename_all = "snake_case")]
pub enum HoleDefinition {
    Generic {
        diameter: DimInput,
        depth: HoleDepthSpec,
        profile: HoleProfileSpec,
    },
    Standard {
        standard: FastenerHoleStandard,
        designation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clearance_class: Option<FastenerClearance>,
        depth: HoleDepthSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_depth: Option<DimInput>,
    },
}

/// Linear or polar pattern of an existing feature.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "pattern", rename_all = "snake_case")]
pub enum PatternDefinition {
    Linear {
        direction: [f64; 3],
        count: IntInput,
        spacing: DimInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        second_direction: Option<LinearPatternAxisSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<NodeId>,
    },
    Polar {
        #[serde(default)]
        axis_origin_mm: [f64; 3],
        #[serde(default = "default_z_axis")]
        axis_direction: [f64; 3],
        count: IntInput,
        total_angle: DimInput,
        /// Optional placement radius in millimetres.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius: Option<f64>,
        /// Optional start angle in degrees.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_angle: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<NodeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axis_point: Option<NodeId>,
    },
}

/// Sweep path: another sketch, a 3D curve node, or an explicit polyline in millimetres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "path", rename_all = "snake_case")]
pub enum SweepPathInput {
    Sketch { node_id: NodeId },
    #[serde(rename = "curve_3d")]
    Curve3D { node_id: NodeId },
    Polyline { points_mm: Vec<[f64; 3]> },
}

impl SweepPathInput {
    pub(crate) fn to_spec(&self) -> SweepPathSpec {
        match self {
            Self::Sketch { node_id } => SweepPathSpec::Sketch {
                node_id: node_id.clone(),
            },
            Self::Curve3D { node_id } => SweepPathSpec::Curve3D {
                node_id: node_id.clone(),
            },
            Self::Polyline { points_mm } => SweepPathSpec::Polyline {
                points_mm: points_mm.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertParameter {
    pub name: String,
    pub ir_type: IrType,
    pub value: IrValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
}

/// Change one literal input on an existing feature without deleting the node.
///
/// A parameter-bound or node-bound input is rejected. Change that binding with
/// `upsert_parameter` instead. `length_mm` is for `width`, `depth`, `height`,
/// or `diameter` on `primitive_box` / `hole`. `vector_mm` is for `origin_mm`
/// or `axis`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetFeatureInput {
    pub node_id: NodeId,
    pub input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_mm: Option<[f64; 3]>,
}

impl UpsertParameter {
    pub fn length_mm(
        name: impl Into<String>,
        millimeters: f64,
        formula: Option<String>,
    ) -> Result<Self, SemanticApiError> {
        let quantity =
            Quantity::length(millimeters, LengthUnit::Mm).map_err(SemanticApiError::from_ir)?;
        Ok(Self {
            name: name.into(),
            ir_type: IrType::Length,
            value: IrValue::Quantity(quantity),
            formula,
        })
    }

    pub fn angle_deg(
        name: impl Into<String>,
        degrees: f64,
        formula: Option<String>,
    ) -> Result<Self, SemanticApiError> {
        let quantity =
            Quantity::angle(degrees, AngleUnit::Deg).map_err(SemanticApiError::from_ir)?;
        Ok(Self {
            name: name.into(),
            ir_type: IrType::Angle,
            value: IrValue::Quantity(quantity),
            formula,
        })
    }

    pub fn integer(name: impl Into<String>, value: i64, formula: Option<String>) -> Self {
        Self {
            name: name.into(),
            ir_type: IrType::Int,
            value: IrValue::Int(value),
            formula,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveParameter {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetDesignContract {
    pub contract: DesignContract,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSketch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub plane: SketchPlaneSpec,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<SketchEntity2D>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<SketchProfileLoop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<SketchConstraint2D>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertSketchEntities {
    pub node_id: NodeId,
    pub entities: Vec<SketchEntity2D>,
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertSketchConstraints {
    pub node_id: NodeId,
    pub constraints: Vec<SketchConstraint2D>,
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePrimitiveBox {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub width: DimInput,
    pub depth: DimInput,
    pub height: DimInput,
    #[serde(default)]
    pub origin_mm: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePrimitiveCylinder {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub radius: DimInput,
    pub height: DimInput,
    #[serde(default)]
    pub origin_mm: [f64; 3],
    #[serde(default = "default_z_axis")]
    pub axis: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtrudeSketch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub sketch: NodeId,
    pub distance: DimInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<[f64; 3]>,
    #[serde(default)]
    pub symmetric: bool,
    #[serde(default)]
    pub operation: FeatureBodyOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevolveSketch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub sketch: NodeId,
    #[serde(default)]
    pub axis_origin_mm: [f64; 3],
    #[serde(default = "default_z_axis")]
    pub axis_direction: [f64; 3],
    pub angle: DimInput,
    #[serde(default)]
    pub operation: FeatureBodyOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_frame: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_point: Option<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub profile: NodeId,
    pub path: SweepPathInput,
    #[serde(default)]
    pub keep_normal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub twist_angle: Option<DimInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_scale: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoftSections {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub sections: Vec<NodeId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guides: Vec<NodeId>,
    #[serde(default)]
    pub closed: bool,
    #[serde(default)]
    pub as_surface: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateHole {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_face: Option<String>,
    #[serde(default)]
    pub origin_mm: [f64; 3],
    #[serde(default = "default_neg_z_axis")]
    pub axis: [f64; 3],
    pub definition: HoleDefinition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilletEdges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<String>,
    pub radius: DimInput,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChamferEdges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<String>,
    pub distance: DimInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance2: Option<DimInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<DimInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellSolid {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_faces: Vec<String>,
    pub thickness: DimInput,
    #[serde(default = "default_true")]
    pub inward: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftFaces {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    pub faces: Vec<String>,
    pub pull_direction: [f64; 3],
    pub neutral_plane: SketchPlaneSpec,
    pub angle: DimInput,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    pub definition: PatternDefinition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    pub plane: SketchPlaneSpec,
    #[serde(default = "default_true")]
    pub keep_original: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BooleanSolids {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    // Aliases catch common LLM/schema guesses from external callers without
    // loosening deny_unknown_fields for unrelated keys.
    #[serde(alias = "operation")]
    pub op: BooleanOpKind,
    #[serde(alias = "base")]
    pub target: NodeId,
    #[serde(alias = "solids")]
    pub tools: Vec<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectFaceEditCommand {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    pub face: String,
    pub edit: DirectFaceEditOp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsertComponent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub source: ComponentSourceSpec,
    #[serde(default)]
    pub translation_mm: [f64; 3],
    #[serde(default)]
    pub rotation_deg: [f64; 3],
    #[serde(default)]
    pub grounded: bool,
    #[serde(default)]
    pub placeholder_envelope: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddMate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub left: NodeId,
    pub right: NodeId,
    pub left_ref: String,
    pub right_ref: String,
    pub mate_kind: MateKindSpec,
    #[serde(default)]
    pub flip: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameNode {
    pub node_id: NodeId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetNodeSuppressed {
    pub node_id: NodeId,
    pub suppressed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteNode {
    pub node_id: NodeId,
}

/// Move `node_id` immediately before `before`. `None` moves it to the end of the feature tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReorderFeature {
    pub node_id: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagTopologyCommand {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    pub tag: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddDesignAssertion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<NodeId>,
    pub assertion_id: String,
    pub kind: DesignAssertionKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSheetMetalBaseFlange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub sketch: NodeId,
    pub thickness: DimInput,
    pub default_bend_radius: DimInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k_factor: Option<f64>,
    #[serde(default)]
    pub relief: SheetMetalReliefSpec,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddSheetMetalFlange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_ref: Option<String>,
    pub bend_line_start_mm: [f64; 3],
    pub bend_line_end_mm: [f64; 3],
    pub sheet_normal: [f64; 3],
    pub outward_dir: [f64; 3],
    #[serde(default)]
    pub bend_side: SheetMetalBendSide,
    #[serde(default)]
    pub bend_position: SheetMetalBendPosition,
    pub angle: DimInput,
    pub flange_length: DimInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inner_radius: Option<DimInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k_factor: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_offset: Option<DimInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_offset: Option<DimInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relief: Option<SheetMetalReliefSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holes: Vec<FlangeHoleSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_2d: Option<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddSheetMetalCurl {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    pub edge_start_mm: [f64; 3],
    pub edge_end_mm: [f64; 3],
    pub sheet_normal: [f64; 3],
    pub outward_dir: [f64; 3],
    #[serde(default)]
    pub bend_side: SheetMetalBendSide,
    pub inner_radius: DimInput,
    pub sweep_angle: DimInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_in: Option<DimInput>,
    #[serde(default)]
    pub symmetric_u_crimp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k_factor: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relief: Option<SheetMetalReliefSpec>,
}

/// Create a datum point in world coordinates or relative to a parent frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDatumPoint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub position_mm: [f64; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_frame: Option<NodeId>,
}

/// Create a datum frame in world coordinates or relative to a parent frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDatumFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub definition: DatumFrameDef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_frame: Option<NodeId>,
}

/// Create a datum plane in 3D space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDatumPlane {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub definition: DatumPlaneDef,
}

/// Create a parametric 3D curve in world coordinates or relative to a parent frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCurve3D {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub definition: Curve3DDef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_frame: Option<NodeId>,
}

/// Apply a rigid transform to a solid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformSolid {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub name: String,
    pub solid: NodeId,
    pub transform: TransformSpec,
    #[serde(default)]
    pub copy: bool,
}

/// One high-level CAD intent. A batch of these compiles into a single [`cad_ir::GraphPatch`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "command",
    content = "args",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SemanticCommand {
    UpsertParameter(UpsertParameter),
    SetFeatureInput(SetFeatureInput),
    RemoveParameter(RemoveParameter),
    SetDesignContract(SetDesignContract),
    CreateDatumPoint(CreateDatumPoint),
    CreateDatumFrame(CreateDatumFrame),
    CreateDatumPlane(CreateDatumPlane),
    #[serde(rename = "create_curve_3d")]
    CreateCurve3D(CreateCurve3D),
    TransformSolid(TransformSolid),
    CreateSketch(CreateSketch),
    UpsertSketchEntities(UpsertSketchEntities),
    UpsertSketchConstraints(UpsertSketchConstraints),
    CreatePrimitiveBox(CreatePrimitiveBox),
    CreatePrimitiveCylinder(CreatePrimitiveCylinder),
    ExtrudeSketch(ExtrudeSketch),
    RevolveSketch(RevolveSketch),
    SweepProfile(SweepProfile),
    LoftSections(LoftSections),
    CreateHole(CreateHole),
    FilletEdges(FilletEdges),
    ChamferEdges(ChamferEdges),
    ShellSolid(ShellSolid),
    DraftFaces(DraftFaces),
    PatternFeature(PatternFeature),
    MirrorFeature(MirrorFeature),
    BooleanSolids(BooleanSolids),
    DirectFaceEdit(DirectFaceEditCommand),
    InsertComponent(InsertComponent),
    AddMate(AddMate),
    RenameNode(RenameNode),
    SetNodeSuppressed(SetNodeSuppressed),
    DeleteNode(DeleteNode),
    ReorderFeature(ReorderFeature),
    TagTopology(TagTopologyCommand),
    AddDesignAssertion(AddDesignAssertion),
    CreateSheetMetalBaseFlange(CreateSheetMetalBaseFlange),
    AddSheetMetalFlange(AddSheetMetalFlange),
    AddSheetMetalCurl(AddSheetMetalCurl),
}

impl SemanticCommand {
    pub fn command_name(&self) -> &'static str {
        match self {
            Self::UpsertParameter(_) => "upsert_parameter",
            Self::SetFeatureInput(_) => "set_feature_input",
            Self::RemoveParameter(_) => "remove_parameter",
            Self::SetDesignContract(_) => "set_design_contract",
            Self::CreateDatumPoint(_) => "create_datum_point",
            Self::CreateDatumFrame(_) => "create_datum_frame",
            Self::CreateDatumPlane(_) => "create_datum_plane",
            Self::CreateCurve3D(_) => "create_curve_3d",
            Self::TransformSolid(_) => "transform_solid",
            Self::CreateSketch(_) => "create_sketch",
            Self::UpsertSketchEntities(_) => "upsert_sketch_entities",
            Self::UpsertSketchConstraints(_) => "upsert_sketch_constraints",
            Self::CreatePrimitiveBox(_) => "create_primitive_box",
            Self::CreatePrimitiveCylinder(_) => "create_primitive_cylinder",
            Self::ExtrudeSketch(_) => "extrude_sketch",
            Self::RevolveSketch(_) => "revolve_sketch",
            Self::SweepProfile(_) => "sweep_profile",
            Self::LoftSections(_) => "loft_sections",
            Self::CreateHole(_) => "create_hole",
            Self::FilletEdges(_) => "fillet_edges",
            Self::ChamferEdges(_) => "chamfer_edges",
            Self::ShellSolid(_) => "shell_solid",
            Self::DraftFaces(_) => "draft_faces",
            Self::PatternFeature(_) => "pattern_feature",
            Self::MirrorFeature(_) => "mirror_feature",
            Self::BooleanSolids(_) => "boolean_solids",
            Self::DirectFaceEdit(_) => "direct_face_edit",
            Self::InsertComponent(_) => "insert_component",
            Self::AddMate(_) => "add_mate",
            Self::RenameNode(_) => "rename_node",
            Self::SetNodeSuppressed(_) => "set_node_suppressed",
            Self::DeleteNode(_) => "delete_node",
            Self::ReorderFeature(_) => "reorder_feature",
            Self::TagTopology(_) => "tag_topology",
            Self::AddDesignAssertion(_) => "add_design_assertion",
            Self::CreateSheetMetalBaseFlange(_) => "create_sheet_metal_base_flange",
            Self::AddSheetMetalFlange(_) => "add_sheet_metal_flange",
            Self::AddSheetMetalCurl(_) => "add_sheet_metal_curl",
        }
    }
}
