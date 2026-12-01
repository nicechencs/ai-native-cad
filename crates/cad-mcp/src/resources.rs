//! Progressive-disclosure `aicad://` resources.
//!
//! Catalog numbers come from `cad-stdlib` lookups. Feature examples are real
//! `SemanticCommand` values. Neither list is inlined into `tools/list`.

use std::collections::BTreeMap;

use cad_api::{
    AddDesignAssertion, AddMate, AddSheetMetalCurl, AddSheetMetalFlange, BooleanOpKind,
    BooleanSolids, ChamferEdges, ComponentSourceSpec, CreateCurve3D, CreateDatumFrame,
    CreateDatumPlane, CreateDatumPoint, CreateHelicalGear, CreateHelicalSpring, CreateHole,
    CreateKeywayBore, CreatePrimitiveBox, CreatePrimitiveCylinder, CreatePrimitiveSphere,
    CreatePrimitiveTorus, CreateSheetMetalBaseFlange, CreateSketch, CreateSpurGear, Curve3DDef,
    DatumFrameDef, DatumPlane, DatumPlaneDef, DeleteNode, DesignAssertionKind, DesignContract,
    DimInput, DirectFaceEditCommand, DirectFaceEditOp, DraftFaces, ExtrudeSketch,
    FastenerClearance, FastenerHoleStandard, FeatureBodyOp, FilletEdges, FlangeHoleSpec,
    HoleDefinition, HoleDepthSpec, HoleProfileSpec, InsertComponent, IntInput, LoftSections,
    MateKindSpec, MirrorFeature, PatternDefinition, PatternFeature, RemoveParameter, RenameNode,
    ReorderFeature, RevolveSketch, SemanticCommand, SetDesignContract, SetFeatureInput,
    SetNodeSuppressed, SheetMetalBendPosition, SheetMetalBendSide, SheetMetalReliefKind,
    SheetMetalReliefSpec, ShellSolid, SketchDimValue, SketchEntity2D, SketchPattern2D,
    SketchPlaneSpec, SplitBody, SweepPathInput, SweepProfile, TagTopologyCommand, TransformSolid,
    TransformSpec, UpsertParameter, UpsertSketchConstraints, UpsertSketchEntities,
};
use cad_stdlib::{
    ClearanceClass, build_extrusion_cross_section, compute_bend_allowance, default_k_factor,
    list_extrusion_profiles, list_materials, lookup_bearing, lookup_iso10642_csink, lookup_iso286,
    lookup_iso4762_cbore, lookup_metric_tap_drill,
};
use serde_json::{Value, json};

use crate::error::GatewayError;

const FASTENER_SIZES: &[&str] = &["M2", "M2.5", "M3", "M4", "M5", "M6", "M8", "M10", "M12"];
const BEARINGS: &[&str] = &[
    "608ZZ", "6000", "6001", "6002", "6004", "6200", "6201", "6202", "6204", "6804", "6805",
];
const ISO_BANDS: &[&str] = &[
    "H6", "H7", "H8", "H9", "H11", "J7", "JS7", "g6", "f7", "h6", "h7", "js5", "k5", "m6", "p6",
];
const ISO_STEPS_MM: [f64; 10] = [3.0, 6.0, 10.0, 18.0, 30.0, 50.0, 80.0, 120.0, 180.0, 250.0];

// Keep the base list stable for clients that read the original command index.
const COMMANDS: &[&str] = &[
    "upsert_parameter",
    "set_feature_input",
    "remove_parameter",
    "set_design_contract",
    "create_sketch",
    "upsert_sketch_entities",
    "upsert_sketch_constraints",
    "create_primitive_box",
    "create_primitive_cylinder",
    "create_datum_point",
    "create_datum_frame",
    "create_datum_plane",
    "create_curve_3d",
    "transform_solid",
    "extrude_sketch",
    "revolve_sketch",
    "sweep_profile",
    "loft_sections",
    "create_hole",
    "fillet_edges",
    "chamfer_edges",
    "shell_solid",
    "draft_faces",
    "pattern_feature",
    "mirror_feature",
    "boolean_solids",
    "direct_face_edit",
    "insert_component",
    "add_mate",
    "rename_node",
    "set_node_suppressed",
    "delete_node",
    "reorder_feature",
    "tag_topology",
    "add_design_assertion",
    "create_sheet_metal_base_flange",
    "add_sheet_metal_flange",
    "add_sheet_metal_curl",
];

const ADR21_COMMANDS: &[&str] = &[
    "create_spur_gear",
    "create_helical_gear",
    "create_keyway_bore",
    "create_helical_spring",
    "create_primitive_sphere",
    "create_primitive_torus",
    "split_body",
];

const FEATURE_ALIASES: &[(&str, &str)] = &[
    ("StdFastenerHole", "std_fastener_hole"),
    ("std_fastener_hole", "std_fastener_hole"),
    ("StructuredSketch2D", "structured_sketch"),
    ("structured_sketch_2d", "structured_sketch"),
    ("Sweep", "sweep_profile"),
    ("DatumPoint", "create_datum_point"),
    ("datum_point", "create_datum_point"),
    ("DatumFrame", "create_datum_frame"),
    ("datum_frame", "create_datum_frame"),
    ("DatumPlane", "create_datum_plane"),
    ("datum_plane", "create_datum_plane"),
    ("Curve3D", "create_curve_3d"),
    ("curve_3d", "create_curve_3d"),
    ("Transform", "transform_solid"),
    ("transform", "transform_solid"),
    ("MateConstraint", "add_mate"),
    ("mate_constraint", "add_mate"),
    // Aliases for boolean feature schema lookups.
    ("boolean", "boolean_solids"),
    ("Boolean", "boolean_solids"),
    ("BooleanSolids", "boolean_solids"),
    ("SheetMetalBaseFlange", "create_sheet_metal_base_flange"),
    ("sheet_metal_base_flange", "create_sheet_metal_base_flange"),
    ("SheetMetalEdgeFlange", "add_sheet_metal_flange"),
    ("sheet_metal_edge_flange", "add_sheet_metal_flange"),
    ("SheetMetalCurl", "add_sheet_metal_curl"),
    ("sheet_metal_curl", "add_sheet_metal_curl"),
    ("sheet_metal", "create_sheet_metal_base_flange"),
    ("SpurGear", "create_spur_gear"),
    ("spur_gear", "create_spur_gear"),
    ("HelicalGear", "create_helical_gear"),
    ("helical_gear", "create_helical_gear"),
    ("KeywayBore", "create_keyway_bore"),
    ("keyway_bore", "create_keyway_bore"),
    ("HelicalSpring", "create_helical_spring"),
    ("helical_spring", "create_helical_spring"),
    ("PrimitiveSphere", "create_primitive_sphere"),
    ("primitive_sphere", "create_primitive_sphere"),
    ("PrimitiveTorus", "create_primitive_torus"),
    ("primitive_torus", "create_primitive_torus"),
    ("SplitBody", "split_body"),
];

fn gears() -> Result<Value, cad_stdlib::StdLibError> {
    use cad_stdlib::gears::{SpurGearInput, compute_spur_gear};
    let pinion = SpurGearInput {
        module_mm: 2.0,
        teeth: 20,
        ..SpurGearInput::default()
    };
    let wheel = SpurGearInput {
        teeth: 40,
        ..pinion
    };
    Ok(json!({
        "commands": ["create_spur_gear", "create_helical_gear"],
        "guidance": "Use equal normal module and pressure angle. Parallel-axis helical gears require opposite hands with equal helix angle magnitude.",
        "pinion": compute_spur_gear(&pinion)?,
        "wheel": compute_spur_gear(&wheel)?,
    }))
}

fn keyways() -> Result<Value, cad_stdlib::StdLibError> {
    let examples = [12.0, 20.0, 30.0]
        .into_iter()
        .map(cad_stdlib::keyways::lookup_din6885_keyway)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({
        "command": "create_keyway_bore",
        "standard": "DIN 6885",
        "examples": examples,
    }))
}

fn springs() -> Result<Value, cad_stdlib::StdLibError> {
    use cad_stdlib::springs::{HelicalSpringInput, SpringEndStyle, compute_helical_spring};
    let input = HelicalSpringInput {
        wire_diameter_mm: 2.0,
        mean_diameter_mm: 16.0,
        active_coils: 6.0,
        free_length_mm: 36.0,
        end_style: SpringEndStyle::ClosedGround,
    };
    Ok(json!({
        "command": "create_helical_spring",
        "end_styles": [SpringEndStyle::Open, SpringEndStyle::Closed, SpringEndStyle::ClosedGround],
        "example_input": input,
        "nominal_geometry": compute_helical_spring(&input)?,
    }))
}

fn feature_commands() -> impl Iterator<Item = &'static str> {
    COMMANDS.iter().chain(ADR21_COMMANDS).copied()
}

pub fn list_resources() -> Value {
    let mut resources = vec![
        resource(
            "aicad://schema/semantic-commands",
            "semantic-commands",
            "SemanticCommand wire format. Open aicad://schema/feature/<kind> for one command.",
        ),
        resource(
            "aicad://stdlib/fasteners",
            "fasteners",
            "ISO fastener hole sizes from cad-stdlib.",
        ),
        resource(
            "aicad://stdlib/bearings",
            "bearings",
            "Bearing seat table from cad-stdlib.",
        ),
        resource(
            "aicad://stdlib/iso286",
            "iso286",
            "ISO 286 limit deviations from cad-stdlib.",
        ),
        resource(
            "aicad://stdlib/materials",
            "materials",
            "Material constants from cad-stdlib.",
        ),
        resource(
            "aicad://stdlib/profiles",
            "profiles",
            "Standard GB/EU T-slot and V-slot aluminum extrusion profiles from cad-stdlib.",
        ),
        resource(
            "aicad://stdlib/sheet-metal",
            "sheet-metal",
            "Sheet-metal bend allowance, bend deduction, and air-bend K-factor guidance from cad-stdlib.",
        ),
        resource(
            "aicad://stdlib/gears",
            "gears",
            "ISO 53 normal-system gear geometry and mesh audits.",
        ),
        resource(
            "aicad://stdlib/keyways",
            "keyways",
            "DIN 6885 key and hub keyseat dimensions.",
        ),
        resource(
            "aicad://stdlib/springs",
            "springs",
            "Nominal helical compression spring geometry.",
        ),
        resource(
            "aicad://diagnostics/catalog",
            "diagnostics",
            "Recovery playbook for stable error codes.",
        ),
        resource(
            "aicad://schema/drawing-auto-dim",
            "drawing-auto-dim",
            "Auto-dimensioned GB/T drawing export options, quality audit report, and associative refresh contract.",
        ),
    ];
    for kind in feature_commands() {
        resources.push(resource(
            &format!("aicad://schema/feature/{kind}"),
            kind,
            "One SemanticCommand example.",
        ));
    }
    for (alias, _) in FEATURE_ALIASES {
        resources.push(resource(
            &format!("aicad://schema/feature/{alias}"),
            alias,
            "Feature alias. The example uses the SemanticCommand wire name.",
        ));
    }
    json!({ "resources": resources })
}

pub fn read_resource(uri: &str) -> Result<Value, GatewayError> {
    let body = match uri {
        "aicad://schema/semantic-commands" => semantic_commands(),
        "aicad://stdlib/fasteners" => fasteners().map_err(GatewayError::from)?,
        "aicad://stdlib/bearings" => bearings().map_err(GatewayError::from)?,
        "aicad://stdlib/iso286" => iso286().map_err(GatewayError::from)?,
        "aicad://stdlib/materials" => materials().map_err(GatewayError::from)?,
        "aicad://stdlib/profiles" => profiles().map_err(GatewayError::from)?,
        "aicad://stdlib/sheet-metal" => sheet_metal().map_err(GatewayError::from)?,
        "aicad://stdlib/gears" => gears().map_err(GatewayError::from)?,
        "aicad://stdlib/keyways" => keyways().map_err(GatewayError::from)?,
        "aicad://stdlib/springs" => springs().map_err(GatewayError::from)?,
        "aicad://diagnostics/catalog" => diagnostics(),
        "aicad://schema/drawing-auto-dim" => drawing_auto_dim(),
        other => feature_resource(other)?,
    };
    let text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_owned());
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": text,
        }]
    }))
}

fn resource(uri: &str, name: &str, description: &str) -> Value {
    json!({
        "uri": uri,
        "name": name,
        "description": description,
        "mimeType": "application/json",
    })
}

fn semantic_commands() -> Value {
    json!({
        "wire": "Adjacent tag: {\"command\":\"<kind>\",\"args\":{...}}.",
        "dim_input": {
            "literal_mm": {"source": "literal", "dimension": "length", "value": 1.0, "unit": "mm"},
            "param": {"source": "param", "param_id": "width"},
        },
        "commands": COMMANDS,
        "extensions": { "adr21": { "commands": ADR21_COMMANDS } },
        "aliases": FEATURE_ALIASES.iter().map(|(alias, _)| alias).collect::<Vec<_>>(),
        "example_uri": "aicad://schema/feature/create_primitive_box",
        "minimal_example": serde_json::to_value(example_command("create_primitive_box")).ok(),
    })
}

fn feature_resource(uri: &str) -> Result<Value, GatewayError> {
    let kind = uri
        .strip_prefix("aicad://schema/feature/")
        .filter(|kind| !kind.is_empty() && !kind.contains('/'))
        .ok_or_else(|| GatewayError::invalid(format!("unknown resource `{uri}`")))?;
    let resolved = resolve_kind(kind).ok_or_else(|| {
        GatewayError::invalid(format!(
            "unknown feature `{kind}`. Read aicad://schema/semantic-commands."
        ))
    })?;
    let example = example_command(resolved);
    let command = example.command_name();
    let note = match command {
        "create_sketch" => {
            "Use kind: parametric_curve for a formula-driven 2D entity. Use patterns with kind: linear or kind: polar to repeat source entity IDs. Ellipses accept rotation_deg and paired start_angle_deg/end_angle_deg for an arc. Omit both angles for a full ellipse."
        }
        "extrude_sketch" => {
            r#"Keep the required distance field. depth_spec overrides that legacy blind distance and accepts {"mode":"blind","distance":<DimInput>}, {"mode":"through_all"}, {"mode":"up_to_next"}, or {"mode":"up_to_face","face":<topology reference>}. Supply the target solid for through_all or up_to_next."#
        }
        "fillet_edges" => {
            "Supply a length in end_radius for a radius that varies from radius at the start of the edge. Omit end_radius for a constant radius. Variable-radius fillets require native OCCT."
        }
        "create_curve_3d" => {
            "Kind parametric evaluates x_expr, y_expr, and z_expr over t_min to t_max using t_param. Coordinates accept lengths or scalar values in millimeters. chord_tolerance_mm and max_samples control sampling. Other kinds are spline_interpolate, polyline, and helix."
        }
        _ => {
            "Copy the example into cad_apply_commands.commands. Read aicad://stdlib/ for catalog values."
        }
    };
    Ok(json!({
        "kind": kind,
        "command": command,
        "example": example,
        "note": note,
    }))
}

fn resolve_kind(kind: &str) -> Option<&'static str> {
    if let Some(found) = feature_commands().find(|item| *item == kind) {
        return Some(found);
    }
    FEATURE_ALIASES
        .iter()
        .find(|(alias, _)| *alias == kind)
        .map(|(_, target)| *target)
}

fn example_command(kind: &str) -> SemanticCommand {
    let mm = |value: f64| DimInput::mm(value).expect("mm");
    let deg = |value: f64| DimInput::deg(value).expect("deg");
    match kind {
        "upsert_parameter" => SemanticCommand::UpsertParameter(
            UpsertParameter::length_mm("width", 80.0, None).expect("parameter"),
        ),
        "set_feature_input" => SemanticCommand::SetFeatureInput(SetFeatureInput {
            node_id: "plate".into(),
            input: "width".into(),
            length_mm: Some(24.0),
            vector_mm: None,
        }),
        "remove_parameter" => {
            SemanticCommand::RemoveParameter(RemoveParameter { name: "width".into() })
        }
        "set_design_contract" => SemanticCommand::SetDesignContract(SetDesignContract {
            contract: DesignContract {
                part_name: "bracket".into(),
                summary: None,
                material: Some("Al-6061-T6".into()),
                material_spec: None,
                manufacturing_method: None,
                attributes: BTreeMap::new(),
            },
        }),
        "structured_sketch" | "create_sketch" => SemanticCommand::CreateSketch(CreateSketch {
            node_id: Some("plate_sketch".into()),
            name: "Plate sketch".into(),
            plane: SketchPlaneSpec::datum(DatumPlane::Xy),
            entities: vec![
                SketchEntity2D::Rectangle {
                    id: "plate_outline".into(),
                    origin_mm: [0.0, 0.0],
                    width_mm: 80.0,
                    height_mm: 40.0,
                    centered: false,
                    construction: false,
                },
                SketchEntity2D::Ellipse {
                    id: "layout_arc".into(),
                    center_mm: [10.0, 10.0],
                    rx_mm: 5.0,
                    ry_mm: 3.0,
                    rotation_deg: 30.0,
                    start_angle_deg: Some(0.0),
                    end_angle_deg: Some(90.0),
                    segments: None,
                    construction: true,
                },
                SketchEntity2D::ParametricCurve {
                    id: "layout_curve".into(),
                    t_param: "t".into(),
                    t_min: "0".into(),
                    t_max: "1".into(),
                    x_expr: "10 mm * t".into(),
                    y_expr: "5 mm * t * t".into(),
                    closed: false,
                    chord_tolerance_mm: Some(0.05),
                    max_samples: None,
                    construction: true,
                },
            ],
            profiles: Vec::new(),
            constraints: Vec::new(),
            patterns: vec![SketchPattern2D::Linear {
                id: "layout_array".into(),
                source_entity_ids: vec!["layout_arc".into()],
                direction: [1.0, 0.0],
                count: IntInput::Literal { value: 3 },
                spacing: SketchDimValue::mm(15.0).expect("spacing"),
                second_direction: None,
            }],
        }),
        "upsert_sketch_entities" => {
            SemanticCommand::UpsertSketchEntities(UpsertSketchEntities {
                node_id: "plate_sketch".into(),
                entities: Vec::new(),
                replace: false,
            })
        }
        "upsert_sketch_constraints" => {
            SemanticCommand::UpsertSketchConstraints(UpsertSketchConstraints {
                node_id: "plate_sketch".into(),
                constraints: Vec::new(),
                replace: false,
            })
        }
        "create_primitive_box" => SemanticCommand::CreatePrimitiveBox(CreatePrimitiveBox {
            node_id: Some("plate".into()),
            name: "Plate".into(),
            width: mm(80.0),
            depth: mm(40.0),
            height: mm(8.0),
            origin_mm: [0.0, 0.0, 0.0],
        }),
        "create_primitive_cylinder" => {
            SemanticCommand::CreatePrimitiveCylinder(CreatePrimitiveCylinder {
                node_id: Some("hole_a".into()),
                name: "Hole A".into(),
                radius: mm(3.3),
                height: mm(16.0),
                origin_mm: [16.0, 20.0, -4.0],
                axis: [0.0, 0.0, 1.0],
            })
        }
        "create_spur_gear" => SemanticCommand::CreateSpurGear(CreateSpurGear {
            node_id: Some("pinion".into()),
            name: "Pinion".into(),
            module: mm(2.0),
            teeth: IntInput::Literal { value: 20 },
            face_width: mm(10.0),
            pressure_angle: Some(deg(20.0)),
            profile_shift_x: None,
            backlash: None,
            bore_diameter: None,
            keyway: false,
            hub_diameter: None,
            hub_length: None,
            origin_mm: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
        }),
        "create_helical_gear" => SemanticCommand::CreateHelicalGear(CreateHelicalGear {
            node_id: Some("helical_gear".into()),
            name: "Helical gear".into(),
            module: mm(2.0),
            teeth: IntInput::Literal { value: 40 },
            face_width: mm(12.0),
            helix_angle: deg(15.0),
            pressure_angle: Some(deg(20.0)),
            profile_shift_x: None,
            backlash: None,
            bore_diameter: None,
            keyway: false,
            origin_mm: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
        }),
        "create_keyway_bore" => SemanticCommand::CreateKeywayBore(CreateKeywayBore {
            node_id: Some("keyed_pinion".into()),
            name: "Keyed pinion".into(),
            solid: "pinion".into(),
            origin_mm: [0.0, 0.0, 10.0],
            axis: [0.0, 0.0, -1.0],
            key_direction: [1.0, 0.0, 0.0],
            shaft_diameter: mm(12.0),
            depth: HoleDepthSpec::ThroughAll,
            standard_din6885: true,
            custom_width: None,
            custom_depth: None,
        }),
        "create_helical_spring" => SemanticCommand::CreateHelicalSpring(CreateHelicalSpring {
            node_id: Some("spring".into()),
            name: "Compression spring".into(),
            wire_diameter: mm(2.0),
            mean_diameter: mm(16.0),
            active_coils: 6.0,
            free_length: mm(36.0),
            end_style: "closed_ground".into(),
            left_handed: false,
            origin_mm: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
        }),
        "create_primitive_sphere" => {
            SemanticCommand::CreatePrimitiveSphere(CreatePrimitiveSphere {
                node_id: Some("ball".into()),
                name: "Ball".into(),
                radius: mm(10.0),
                origin_mm: [0.0; 3],
            })
        }
        "create_primitive_torus" => SemanticCommand::CreatePrimitiveTorus(CreatePrimitiveTorus {
            node_id: Some("ring".into()),
            name: "Ring".into(),
            major_radius: mm(20.0),
            minor_radius: mm(3.0),
            origin_mm: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
        }),
        "split_body" => SemanticCommand::SplitBody(SplitBody {
            node_id: Some("hemisphere".into()),
            name: "Hemisphere".into(),
            solid: "ball".into(),
            plane: Some(SketchPlaneSpec::datum(DatumPlane::Xy)),
            tool_solid: None,
            keep_positive: true,
        }),
        "create_datum_point" => SemanticCommand::CreateDatumPoint(CreateDatumPoint {
            node_id: Some("datum_point_a".into()),
            name: "Datum point A".into(),
            position_mm: [2.0, 3.0, 4.0],
            parent_frame: None,
        }),
        "create_datum_frame" => SemanticCommand::CreateDatumFrame(CreateDatumFrame {
            node_id: Some("datum_frame_a".into()),
            name: "Datum frame A".into(),
            definition: DatumFrameDef::Pose {
                translation_mm: [10.0, 0.0, 0.0],
                rotation_deg: [0.0, 0.0, 90.0],
            },
            parent_frame: None,
        }),
        "create_datum_plane" => SemanticCommand::CreateDatumPlane(CreateDatumPlane {
            node_id: Some("datum_plane_a".into()),
            name: "Datum plane A".into(),
            definition: DatumPlaneDef::OffsetDatum {
                plane: DatumPlane::Xy,
                offset: cad_api::SketchDimValue::mm(10.0).expect("mm"),
            },
        }),
        "create_curve_3d" => SemanticCommand::CreateCurve3D(CreateCurve3D {
            node_id: Some("curve_3d_a".into()),
            name: "Curve 3D A".into(),
            definition: Curve3DDef::Parametric {
                t_param: "t".into(),
                t_min: "0".into(),
                t_max: "1".into(),
                x_expr: "20 mm * t".into(),
                y_expr: "5 mm * t * t".into(),
                z_expr: "10 mm * t".into(),
                closed: false,
                chord_tolerance_mm: Some(0.05),
                max_samples: None,
            },
            parent_frame: None,
        }),
        "transform_solid" => SemanticCommand::TransformSolid(TransformSolid {
            node_id: Some("placed_plate".into()),
            name: "Placed plate".into(),
            solid: "plate".into(),
            transform: TransformSpec::FrameToFrame {
                from_frame: None,
                to_frame: "datum_frame_a".into(),
            },
            copy: false,
        }),
        "extrude_sketch" => SemanticCommand::ExtrudeSketch(ExtrudeSketch {
            node_id: Some("plate".into()),
            name: "Plate".into(),
            sketch: "plate_sketch".into(),
            distance: mm(8.0),
            depth_spec: Some(cad_api::ExtrudeDepthSpec::Blind { distance: mm(8.0) }),
            direction: None,
            symmetric: false,
            operation: FeatureBodyOp::NewBody,
            target: None,
        }),
        "revolve_sketch" => SemanticCommand::RevolveSketch(RevolveSketch {
            node_id: Some("hub".into()),
            name: "Hub".into(),
            sketch: "plate_sketch".into(),
            axis_origin_mm: [0.0, 0.0, 0.0],
            axis_direction: [0.0, 0.0, 1.0],
            axis_frame: None,
            axis_point: None,
            angle: deg(360.0),
            operation: FeatureBodyOp::NewBody,
            target: None,
        }),
        "sweep_profile" => SemanticCommand::SweepProfile(SweepProfile {
            node_id: Some("sweep".into()),
            name: "Sweep".into(),
            profile: "plate_sketch".into(),
            path: SweepPathInput::Polyline {
                points_mm: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 20.0]],
            },
            keep_normal: true,
            twist_angle: None,
            end_scale: None,
        }),
        "loft_sections" => SemanticCommand::LoftSections(LoftSections {
            node_id: Some("loft".into()),
            name: "Loft".into(),
            sections: vec!["section_a".into(), "section_b".into()],
            guides: Vec::new(),
            closed: false,
            as_surface: false,
        }),
        "std_fastener_hole" => SemanticCommand::CreateHole(CreateHole {
            node_id: Some("mount".into()),
            name: "M6 counterbore".into(),
            solid: "plate".into(),
            target_face: None,
            origin_mm: [20.0, 20.0, 8.0],
            axis: [0.0, 0.0, -1.0],
            definition: HoleDefinition::Standard {
                standard: FastenerHoleStandard::Iso4762Counterbore,
                designation: "M6".into(),
                clearance_class: Some(FastenerClearance::Normal),
                depth: HoleDepthSpec::ThroughAll,
                thread_depth: None,
            },
        }),
        "create_hole" => SemanticCommand::CreateHole(CreateHole {
            node_id: Some("hole_a".into()),
            name: "Hole A".into(),
            solid: "plate".into(),
            target_face: None,
            origin_mm: [16.0, 20.0, 8.0],
            axis: [0.0, 0.0, -1.0],
            definition: HoleDefinition::Generic {
                diameter: mm(6.6),
                depth: HoleDepthSpec::ThroughAll,
                profile: HoleProfileSpec::Simple,
            },
        }),
        "fillet_edges" => SemanticCommand::FilletEdges(FilletEdges {
            node_id: Some("fillet".into()),
            name: "Fillet".into(),
            solid: "plate".into(),
            edges: Vec::new(),
            radius: mm(1.0),
            end_radius: Some(mm(2.0)),
        }),
        "chamfer_edges" => SemanticCommand::ChamferEdges(ChamferEdges {
            node_id: Some("chamfer".into()),
            name: "Chamfer".into(),
            solid: "plate".into(),
            edges: Vec::new(),
            distance: mm(1.0),
            distance2: None,
            angle: None,
        }),
        "shell_solid" => SemanticCommand::ShellSolid(ShellSolid {
            node_id: Some("shell".into()),
            name: "Shell".into(),
            solid: "plate".into(),
            open_faces: Vec::new(),
            thickness: mm(2.0),
            inward: true,
        }),
        "draft_faces" => SemanticCommand::DraftFaces(DraftFaces {
            node_id: Some("draft".into()),
            name: "Draft".into(),
            solid: "plate".into(),
            faces: vec!["face:side".into()],
            pull_direction: [0.0, 0.0, 1.0],
            neutral_plane: SketchPlaneSpec::datum(DatumPlane::Xy),
            angle: deg(2.0),
        }),
        "pattern_feature" => SemanticCommand::PatternFeature(PatternFeature {
            node_id: Some("pattern".into()),
            name: "Pattern".into(),
            solid: "hole_a".into(),
            definition: PatternDefinition::Linear {
                direction: [1.0, 0.0, 0.0],
                count: IntInput::literal(2),
                spacing: mm(40.0),
                second_direction: None,
                frame: None,
            },
        }),
        "mirror_feature" => SemanticCommand::MirrorFeature(MirrorFeature {
            node_id: Some("mirror".into()),
            name: "Mirror".into(),
            solid: "plate".into(),
            plane: SketchPlaneSpec::datum(DatumPlane::Yz),
            keep_original: true,
        }),
        "boolean_solids" => SemanticCommand::BooleanSolids(BooleanSolids {
            node_id: Some("bracket".into()),
            name: "Bracket".into(),
            op: BooleanOpKind::Subtract,
            target: "plate".into(),
            tools: vec!["hole_a".into(), "hole_b".into()],
        }),
        "direct_face_edit" => SemanticCommand::DirectFaceEdit(DirectFaceEditCommand {
            node_id: Some("move_face".into()),
            name: "Move face".into(),
            solid: "plate".into(),
            face: "face:top".into(),
            edit: DirectFaceEditOp::DeleteAndHeal,
        }),
        "insert_component" => SemanticCommand::InsertComponent(InsertComponent {
            node_id: Some("part".into()),
            name: "Part".into(),
            source: ComponentSourceSpec::LocalNode {
                node_id: "plate".into(),
            },
            translation_mm: [0.0, 0.0, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
            grounded: true,
            placeholder_envelope: false,
            placeholder_note: None,
        }),
        "add_mate" => SemanticCommand::AddMate(AddMate {
            node_id: Some("mate".into()),
            name: "Mate".into(),
            left: "plate".into(),
            right: "part".into(),
            left_ref: "face:top".into(),
            right_ref: "face:bottom".into(),
            mate_kind: MateKindSpec::Coincident,
            flip: false,
        }),
        "rename_node" => SemanticCommand::RenameNode(RenameNode {
            node_id: "plate".into(),
            name: "Bracket plate".into(),
        }),
        "set_node_suppressed" => SemanticCommand::SetNodeSuppressed(SetNodeSuppressed {
            node_id: "hole_a".into(),
            suppressed: false,
        }),
        "delete_node" => SemanticCommand::DeleteNode(DeleteNode {
            node_id: "hole_b".into(),
        }),
        "reorder_feature" => SemanticCommand::ReorderFeature(ReorderFeature {
            node_id: "hole_a".into(),
            before: None,
        }),
        "tag_topology" => SemanticCommand::TagTopology(TagTopologyCommand {
            node_id: Some("tag".into()),
            name: "Tag top".into(),
            solid: "plate".into(),
            tag: "top".into(),
            targets: Vec::new(),
        }),
        "add_design_assertion" => SemanticCommand::AddDesignAssertion(AddDesignAssertion {
            node_id: Some("assert_volume".into()),
            name: "Volume".into(),
            target: Some("bracket".into()),
            assertion_id: "volume".into(),
            kind: DesignAssertionKind::VolumeBounds {
                min_mm3: Some(1.0),
                max_mm3: Some(100_000.0),
            },
        }),
        "create_sheet_metal_base_flange" => {
            SemanticCommand::CreateSheetMetalBaseFlange(CreateSheetMetalBaseFlange {
                node_id: Some("base_flange".into()),
                name: "Base Flange".into(),
                sketch: "plate_sketch".into(),
                thickness: mm(1.5),
                default_bend_radius: mm(1.5),
                k_factor: Some(0.42),
                relief: SheetMetalReliefSpec {
                    kind: SheetMetalReliefKind::Rectangular,
                    width_mm: Some(1.5),
                    depth_mm: Some(2.0),
                },
            })
        }
        "add_sheet_metal_flange" => SemanticCommand::AddSheetMetalFlange(AddSheetMetalFlange {
            node_id: Some("edge_flange".into()),
            name: "Edge Flange".into(),
            solid: "base_flange".into(),
            edge_ref: Some("edge:x_max".into()),
            bend_line_start_mm: [80.0, 0.0, 1.5],
            bend_line_end_mm: [80.0, 40.0, 1.5],
            sheet_normal: [0.0, 0.0, 1.0],
            outward_dir: [1.0, 0.0, 0.0],
            bend_side: SheetMetalBendSide::Up,
            bend_position: SheetMetalBendPosition::MaterialInside,
            angle: deg(90.0),
            flange_length: mm(25.0),
            inner_radius: Some(mm(1.5)),
            k_factor: Some(0.42),
            start_offset: Some(mm(2.0)),
            end_offset: None,
            relief: Some(SheetMetalReliefSpec {
                kind: SheetMetalReliefKind::Obround,
                width_mm: Some(1.5),
                depth_mm: Some(2.5),
            }),
            holes: vec![FlangeHoleSpec {
                u_along_edge_mm: 20.0,
                v_from_bend_mm: 12.0,
                diameter_mm: 4.5,
                slot_length_mm: None,
                slot_axis_along_edge: false,
            }],
            profile_2d: None,
        }),
        "add_sheet_metal_curl" => SemanticCommand::AddSheetMetalCurl(AddSheetMetalCurl {
            node_id: Some("top_curl".into()),
            name: "Top Curl".into(),
            solid: "edge_flange".into(),
            edge_start_mm: [80.0, 2.0, 25.0],
            edge_end_mm: [80.0, 40.0, 25.0],
            sheet_normal: [-1.0, 0.0, 0.0],
            outward_dir: [0.0, 0.0, 1.0],
            bend_side: SheetMetalBendSide::Down,
            inner_radius: mm(2.0),
            sweep_angle: deg(270.0),
            lead_in: Some(mm(1.5)),
            symmetric_u_crimp: false,
            k_factor: Some(0.42),
            relief: None,
        }),
        _ => SemanticCommand::RenameNode(RenameNode {
            node_id: "plate".into(),
            name: "Plate".into(),
        }),
    }
}

fn fasteners() -> Result<Value, cad_stdlib::StdLibError> {
    let mut rows = Vec::new();
    for size in FASTENER_SIZES {
        let counterbore = lookup_iso4762_cbore(size)?;
        let countersink = lookup_iso10642_csink(size)?;
        let tap_drill_mm = lookup_metric_tap_drill(size)?;
        rows.push(json!({
            "size": size,
            "counterbore": counterbore,
            "countersink": countersink,
            "tap_drill_mm": tap_drill_mm,
            "clearance_normal_mm": counterbore.clearance_mm(ClearanceClass::Normal),
        }));
    }
    Ok(json!({
        "source": "cad-stdlib",
        "fasteners": rows,
    }))
}

fn bearings() -> Result<Value, cad_stdlib::StdLibError> {
    let mut rows = Vec::new();
    for designation in BEARINGS {
        rows.push(serde_json::to_value(lookup_bearing(designation)?).unwrap_or(Value::Null));
    }
    Ok(json!({ "source": "cad-stdlib", "bearings": rows }))
}

fn iso286() -> Result<Value, cad_stdlib::StdLibError> {
    let mut rows = Vec::new();
    for band in ISO_BANDS {
        for nominal in ISO_STEPS_MM {
            rows.push(serde_json::to_value(lookup_iso286(nominal, band)?).unwrap_or(Value::Null));
        }
    }
    Ok(json!({
        "source": "cad-stdlib",
        "nominal_range_mm": [1.0, 250.0],
        "bands": ISO_BANDS,
        "step_edge_mm": ISO_STEPS_MM,
        "deviations": rows,
    }))
}

fn materials() -> Result<Value, cad_stdlib::StdLibError> {
    let rows: Vec<Value> = list_materials()
        .into_iter()
        .map(|spec| serde_json::to_value(spec).unwrap_or(Value::Null))
        .collect();
    Ok(json!({ "source": "cad-stdlib", "materials": rows }))
}

fn profiles() -> Result<Value, cad_stdlib::StdLibError> {
    let mut rows = Vec::new();
    for spec in list_extrusion_profiles() {
        let section = build_extrusion_cross_section(spec.code)?;
        rows.push(json!({
            "spec": spec,
            "loop_count": section.loops.len(),
            "entity_count": section.entities.len(),
            "enclosed_area_mm2": section.enclosed_area_mm2,
            "cross_section": section,
        }));
    }
    Ok(json!({ "source": "cad-stdlib", "profiles": rows }))
}

const SHEET_METAL_MATERIALS: &[&str] = &[
    "SPCC",
    "H65-Y2",
    "CuZn37-R350",
    "Al-6061-T6",
    "SS-304",
    "Ti-6Al-4V",
];
const SHEET_METAL_RT_RATIOS: &[f64] = &[0.5, 1.0, 1.5, 2.0, 3.0];

fn sheet_metal() -> Result<Value, cad_stdlib::StdLibError> {
    let reference_thickness_mm = 1.0;
    let reference_angle_deg = 90.0;
    let mut rows = Vec::with_capacity(SHEET_METAL_MATERIALS.len());
    for material in SHEET_METAL_MATERIALS {
        let mut bends = Vec::with_capacity(SHEET_METAL_RT_RATIOS.len());
        for &rt_ratio in SHEET_METAL_RT_RATIOS {
            let k = default_k_factor(material, rt_ratio);
            let allowance = compute_bend_allowance(
                reference_thickness_mm,
                rt_ratio * reference_thickness_mm,
                reference_angle_deg,
                k,
            )?;
            bends.push(json!({
                "r_over_t": rt_ratio,
                "k_factor": allowance.k_factor,
                "bend_allowance_mm": allowance.bend_allowance_mm,
                "bend_deduction_mm": allowance.bend_deduction_mm,
            }));
        }
        rows.push(json!({
            "material": material,
            "bends": bends,
        }));
    }
    Ok(json!({
        "source": "cad-stdlib",
        "reference_thickness_mm": reference_thickness_mm,
        "reference_angle_deg": reference_angle_deg,
        "r_over_t_ratios": SHEET_METAL_RT_RATIOS,
        "materials": rows,
        "formulas": {
            "bend_allowance_mm": "theta_rad * (R + K * T)",
            "bend_deduction_mm": "2 * (R + T) * tan(theta_rad / 2) - BA",
        },
        "guidance": "Air-bend starting K-factors and unit-thickness 90-degree bend allowances from cad-stdlib. Query aicad://stdlib/materials for material densities; prefer create_sheet_metal_base_flange -> add_sheet_metal_flange -> add_sheet_metal_curl with rectangular or obround reliefs.",
    }))
}

fn drawing_auto_dim() -> Value {
    json!({
        "tool": "cad_export_artifacts",
        "formats": ["gbt_svg", "gbt_dxf", "gbt_pdf", "gbt_drawing_json"],
        "drawing_options": {
            "paper_size": "A4 | A3 (default) | A2 | A1 | A0",
            "scale": "Optional paper_mm / model_mm override (auto-fit if omitted)",
            "title": "Optional title block part name",
            "drawing_number": "Optional drawing number",
            "material": "Optional material label",
            "dim_level": "envelope | essential (default) | full",
            "dim_style": "auto (default) | baseline | chain",
            "auto_section": "bool: convert front/right to Section A-A when internal features are occluded",
            "allow_hidden_dims": "bool: allow hidden-line dimensions if no visible view exists",
            "group_patterns": "bool (default true): fold repeated holes/fillets/chamfers into N× callouts",
            "flat_pattern_mode": "auto (default) | combined | flat_only | disabled (sheet-metal flat pattern + bend table)",
            "include_bend_table": "bool (default true): emit GB/T bend process table above title block for sheet metal",
            "assembly_balloons": "bool (default true): emit GB/T 4458.2 crossing-free balloons for multi-component assemblies",
            "include_bom_table": "bool (default true): emit GB/T 10609.2 BOM table above title block for assemblies",
            "refresh_drawing_path": "Optional workspace-relative GbtDrawingDocument JSON to refresh instead of re-drafting"
        },
        "example_auto_draft": {
            "format": "gbt_svg",
            "path": "out/part.gbt.svg",
            "drawing_options": {
                "paper_size": "A3",
                "dim_level": "essential",
                "auto_section": true
            }
        },
        "example_refresh": {
            "format": "gbt_drawing_json",
            "path": "out/part.drawing.json",
            "drawing_options": {
                "refresh_drawing_path": "out/part.drawing.json"
            }
        },
        "quality_audit_fields": [
            "auto_dim_report.overlap_count",
            "auto_dim_report.out_of_sheet_count",
            "auto_dim_report.dangling_count",
            "auto_dim_report.bend_line_dim_count",
            "auto_dim_report.bend_table_row_count",
            "auto_dim_report.bom_item_count",
            "auto_dim_report.balloon_count",
            "auto_dim_report.balloon_crossing_count",
            "auto_dim_report.occluded_component_count",
            "auto_dim_report.section_suggestions",
            "auto_dim_report.omitted_requirements"
        ]
    })
}

fn diagnostics() -> Value {
    json!({
        "source": "aicad-diagnostics",
        "entries": [
            play("E102_UNIT_MISMATCH", "A length, angle, or other quantity was mixed.", "Use a Length in mm for size fields. Read the feature example and resend the whole batch."),
            play("E201_AMBIGUOUS_TOPOLOGY", "A topology query matched more than one entity.", "Add a normal, bbox, radius, or tag. Do not take the first hit. Read recovery_hints."),
            play("E409_REVISION_CONFLICT", "expected_revision is stale.", "Call cad_session_context and retry with the new revision. Do not overwrite a newer edit."),
            play("E400_INVALID_COMMAND", "The command shape or catalog key was rejected.", "Read aicad://schema/feature/<kind> and aicad://stdlib/ before retrying."),
            play("E404_NODE_NOT_FOUND", "The command names a missing node or parameter.", "Call cad_inspect_and_slice and use a node id from the outline."),
            play("E422_VALIDATION_FAILED", "The batch compiled but the graph rules failed.", "Read the message, fix the batch, and resend. The document was not changed."),
            play("E_PATH_ESCAPE", "The output path leaves workspace_root.", "Use a relative path inside the workspace. `../` and outside absolute paths are rejected."),
            play("E409_PREVIEW_DIVERGED", "main moved after the preview was forked.", "Diff the preview, then discard or rebase. Do not commit over the newer main."),
            play("E_FILLET_DEGENERATE", "A fillet, chamfer, shell, or boolean could not be built.", "Shrink the radius or thickness. UNKNOWN means the check did not run. Do not replace the solid with a mesh."),
            play("E_EXPERIMENTAL_OPERATOR", "SubD, TPMS, implicit lattice, or FEA was requested.", "Return UNKNOWN. This gateway does not approximate those operators as exact B-Rep.")
        ]
    })
}

fn play(code: &str, summary: &str, recovery: &str) -> Value {
    json!({
        "code": code,
        "summary": summary,
        "recovery": recovery,
    })
}
