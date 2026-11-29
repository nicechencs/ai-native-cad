//! Structural assertions on evaluated solids, in millimetres and newtons.

use std::collections::BTreeMap;

use cad_gpu_compute::{
    FeaGateVerdict, FeaMaterial, FeaRegion, FixedConstraint, ForceLoad, TriRef, VoxelFeaConfig,
    solve_mesh_voxel_fea_auto,
};
use cad_ir::{
    DesignAssertionKind, FeatureSpec, IrNode, IrType, IrValue, NodeErrorDetail, NodeId, NodeState,
    Quantity,
};
use cad_kernel_occt::{GeometryKernel, SolidShape, SurfaceType};
use cad_math::{normalize3, scale3};
use cad_topo::TopoSnapshot;
use serde::Deserialize;
use serde_json::Value;

use crate::graph_eval::{NodeInputs, check_watertight};

const OPERATION: &str = "assert::physics";
const VOXELS_PER_AXIS: usize = 16;
const SUPPORTS: &[&str] = &[
    "fixed",
    "constraints",
    "fixed_constraints",
    "fixed_supports",
    "boundary_conditions",
];
const LOADS: &[&str] = &["loads", "force_loads"];

pub(super) fn cache_dependencies<'a>(
    inputs: &NodeInputs<'a>,
) -> Option<impl serde::Serialize + 'a> {
    let IrValue::String(raw) = inputs.raw(&[cad_ir::FEATURE_SPEC_PORT])? else {
        return None;
    };
    let FeatureSpec::DesignAssertion {
        target,
        kind: DesignAssertionKind::Custom { expression, .. },
        ..
    } = serde_json::from_str(raw).ok()?
    else {
        return None;
    };
    if expression != OPERATION {
        return None;
    }
    let target = target_id(inputs, target.as_ref());
    let metadata = target
        .and_then(|id| inputs.graph.nodes.get(&id.0))
        .map(|node| &node.metadata);
    let hash = target
        .and_then(|id| inputs.cache.get(id))
        .map(|snap| &snap.input_hash);
    Some((&inputs.node.metadata, metadata, hash, contract_json(inputs)))
}

pub(super) fn evaluate_physics_assertion(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
    target: Option<&NodeId>,
    params: &BTreeMap<String, String>,
) -> Result<Vec<NodeErrorDetail>, NodeErrorDetail> {
    let report = (|| {
        let target = target_id(inputs, target).ok_or("Missing target solid")?;
        let snapshot = inputs
            .cache
            .get(target)
            .ok_or("Missing evaluated target solid")?;
        let target = &inputs.graph.nodes[&target.0];
        if target.output_type != IrType::Solid || snapshot.state != NodeState::Valid {
            return Err("Target must be a valid evaluated solid".to_owned());
        }
        let solid = snapshot
            .solid
            .as_ref()
            .ok_or("Missing evaluated target solid")?;
        let config = physics_config(
            inputs,
            params,
            target,
            solid,
            snapshot.topo_snapshot.as_ref(),
        )?;
        check_watertight(kernel, solid)?;
        let triangles = solid_triangles(solid).ok_or("Target solid has incomplete tessellation")?;
        Ok(solve_mesh_voxel_fea_auto(
            &triangles,
            VOXELS_PER_AXIS,
            &config,
        ))
    })();

    let reason = match report {
        Ok(report) => match report.verdict {
            FeaGateVerdict::Pass => return Ok(Vec::new()),
            FeaGateVerdict::Fail => return Err(detail("E_PHYSICS_ASSERT_FAILED", report.reason)),
            FeaGateVerdict::Unknown => report.reason,
        },
        Err(reason) => reason,
    };
    Ok(vec![detail("W_PHYSICS_UNVERIFIED", reason)])
}

fn detail(code: &str, message: String) -> NodeErrorDetail {
    NodeErrorDetail {
        code: code.to_owned(),
        operation: Some(OPERATION.to_owned()),
        native_status: None,
        message,
    }
}

fn target_id<'a>(inputs: &NodeInputs<'a>, target: Option<&'a NodeId>) -> Option<&'a NodeId> {
    match inputs.raw(&["target", "solid"]) {
        Some(IrValue::NodeRef { node_id, .. }) => Some(node_id),
        _ => target,
    }
}

fn contract_json<'a>(inputs: &NodeInputs<'a>) -> Option<&'a str> {
    let contract = inputs.graph.nodes.get("__design_contract")?;
    if let Some(raw) = contract.metadata.get("contract_json") {
        return Some(raw);
    }
    match contract.inputs.get(cad_ir::FEATURE_SPEC_PORT) {
        Some(IrValue::String(spec)) => Some(spec),
        _ => None,
    }
}

fn read_contract(raw: Option<&str>) -> Result<Value, String> {
    let Some(raw) = raw else {
        return Ok(Value::Null);
    };
    if let Ok(FeatureSpec::DesignAssertion {
        kind: DesignAssertionKind::Custom { expression, .. },
        ..
    }) = serde_json::from_str(raw)
    {
        return json_value(&expression, "DesignContract");
    }
    json_value(raw, "DesignContract")
}

fn json_value(raw: &str, name: &str) -> Result<Value, String> {
    serde_json::from_str(raw).map_err(|err| format!("Invalid {name} JSON: {err}"))
}

fn physics_config(
    inputs: &NodeInputs<'_>,
    params: &BTreeMap<String, String>,
    target: &IrNode,
    solid: &SolidShape,
    topology: Option<&TopoSnapshot>,
) -> Result<VoxelFeaConfig, String> {
    let contract = read_contract(contract_json(inputs))?;
    let attrs = &contract["attributes"];
    let structured = match attrs
        .get("fea_config")
        .or_else(|| attrs.get("structural_fea"))
    {
        Some(Value::String(raw)) => json_value(raw, "DesignContract FEA configuration")?,
        Some(value) => value.clone(),
        None => Value::Null,
    };
    let local = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| inputs.node.metadata.get(*key).or_else(|| params.get(*key)))
            .map(String::as_str)
    };
    let inherited = |keys: &[&str]| {
        [attrs, &structured, &contract]
            .into_iter()
            .find_map(|source| keys.iter().find_map(|key| source.get(*key)))
    };
    let material_id = match inputs.input(&["material"]) {
        Some(IrValue::String(material)) => Some(material.as_str()),
        Some(_) => return Err("Material input must be a library material name".into()),
        None => local(&["material", "material_id"])
            .or_else(|| target.metadata.get("material").or_else(|| target.metadata.get("material_id")).map(String::as_str))
            .or_else(|| inherited(&["material_id", "material"]).and_then(Value::as_str)),
    }.ok_or("Missing library material. Automatic inference of missing FEA inputs is not yet implemented.")?;
    let material = cad_stdlib::lookup_material(material_id).map_err(|err| err.to_string())?;
    let material = FeaMaterial {
        youngs_modulus_mpa: material.youngs_modulus_gpa * 1000.0,
        poissons_ratio: material.poissons_ratio,
        yield_strength_mpa: material.yield_strength_mpa,
    };
    let mut conditions = BoundaryConditions::default();
    let mut inherited_conditions = BoundaryConditions::default();
    let fixed = inputs.input(SUPPORTS);
    let fixed_metadata = local(SUPPORTS);
    let loads = inputs.input(LOADS);
    let load_metadata = local(LOADS);
    let inherit_fixed = fixed.is_none() && fixed_metadata.is_none();
    let inherit_loads = loads.is_none() && load_metadata.is_none();

    match fixed {
        Some(IrValue::List(selectors)) => {
            for selector in selectors {
                conditions.fixed.extend(
                    face_regions(inputs, inputs.literal(selector), target, solid, topology)?
                        .into_iter()
                        .map(FixedConstraint::all),
                );
            }
        }
        Some(IrValue::String(raw)) => {
            conditions.read(&json_value(raw, "fixed constraints")?, true)?
        }
        Some(_) => return Err("Fixed constraints require face selectors or a JSON array".into()),
        None => {
            if let Some(raw) = fixed_metadata {
                conditions.read(&json_value(raw, "fixed constraints")?, true)?;
            } else if let Some(value) = inherited(SUPPORTS) {
                inherited_conditions.read(value, true)?;
            }
        }
    }
    match loads {
        Some(IrValue::List(items)) => {
            for item in items {
                conditions
                    .loads
                    .push(distributed_force(inputs, item, target, solid, topology)?);
            }
        }
        Some(IrValue::String(raw)) => conditions.read(&json_value(raw, "loads")?, false)?,
        Some(_) => {
            return Err("Loads require force::distributed references or a JSON array".into());
        }
        None => {
            if let Some(raw) = load_metadata {
                conditions.read(&json_value(raw, "loads")?, false)?;
            }
        }
    }
    if (inherit_fixed || inherit_loads)
        && let Some(value) = inherited(LOADS)
    {
        inherited_conditions.read(value, false)?;
    }
    if inherit_fixed {
        conditions.fixed.extend(inherited_conditions.fixed);
    }
    if inherit_loads {
        conditions.loads.extend(inherited_conditions.loads);
    }
    if conditions.fixed.is_empty() || conditions.loads.is_empty() {
        return Err(
            "Structural FEA requires at least one fixed constraint and one force load".into(),
        );
    }
    let mut config = VoxelFeaConfig::new(material, conditions.fixed, conditions.loads);
    let sf_key = "min_safety_factor";
    let invalid_sf = "Minimum safety factor must be finite and positive";
    let safety_factor = match inputs.input(&[sf_key]) {
        Some(IrValue::Scalar(value)) => *value,
        Some(IrValue::Int(value)) => *value as f64,
        Some(_) => return Err(invalid_sf.into()),
        None => match local(&[sf_key]) {
            Some(raw) => raw.parse().map_err(|_| invalid_sf)?,
            None => match inherited(&[sf_key]) {
                Some(value) => value
                    .as_f64()
                    .or_else(|| value.as_str()?.parse().ok())
                    .ok_or(invalid_sf)?,
                None => config.min_safety_factor,
            },
        },
    };
    if !safety_factor.is_finite() || safety_factor <= 0.0 {
        return Err(invalid_sf.into());
    }
    config.min_safety_factor = safety_factor;
    Ok(config)
}

#[derive(Deserialize)]
struct Support {
    region: FeaRegion,
    fix_x: Option<bool>,
    fix_y: Option<bool>,
    fix_z: Option<bool>,
}

#[derive(Deserialize)]
struct Load {
    region: FeaRegion,
    #[serde(alias = "vector")]
    total_force_n: [f64; 3],
    unit: Option<String>,
}

#[derive(Default)]
struct BoundaryConditions {
    fixed: Vec<FixedConstraint>,
    loads: Vec<ForceLoad>,
}

impl BoundaryConditions {
    fn read(&mut self, value: &Value, supports_only: bool) -> Result<(), String> {
        let parsed;
        let value = if let Value::String(raw) = value {
            parsed = json_value(raw, "structural boundary conditions")?;
            &parsed
        } else {
            value
        };
        for item in value
            .as_array()
            .ok_or("Structural boundary conditions must be a JSON array")?
        {
            let default_kind = if supports_only {
                "fixed_support"
            } else {
                "force"
            };
            match item
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or(default_kind)
            {
                "fixed_support" | "fixed" | "constraint" => {
                    let support: Support = serde_json::from_value(item.clone())
                        .map_err(|err| format!("Invalid fixed constraint: {err}"))?;
                    self.fixed.push(FixedConstraint {
                        region: support.region,
                        fix_x: support.fix_x.unwrap_or(true),
                        fix_y: support.fix_y.unwrap_or(true),
                        fix_z: support.fix_z.unwrap_or(true),
                    });
                }
                "force" if !supports_only => {
                    let load: Load = serde_json::from_value(item.clone())
                        .map_err(|err| format!("Invalid force load: {err}"))?;
                    let scale = match load.unit.as_deref() {
                        None | Some("N") => 1.0,
                        Some("kN" | "kn") => 1000.0,
                        Some(unit) => return Err(format!("Unsupported force unit `{unit}`")),
                    };
                    self.loads.push(ForceLoad {
                        region: load.region,
                        total_force_n: scale3(load.total_force_n, scale),
                    });
                }
                kind => {
                    return Err(format!(
                        "Unsupported structural boundary condition `{kind}`"
                    ));
                }
            }
        }
        Ok(())
    }
}

fn distributed_force(
    inputs: &NodeInputs<'_>,
    value: &IrValue,
    target: &IrNode,
    solid: &SolidShape,
    topology: Option<&TopoSnapshot>,
) -> Result<ForceLoad, String> {
    let IrValue::NodeRef { node_id, .. } = value else {
        return Err("Force load requires a face region and a direction".into());
    };
    let node = &inputs.graph.nodes[&node_id.0];
    if !matches!(node.inputs.get("function"), Some(IrValue::String(name)) if name == "force::distributed")
        || !inputs
            .cache
            .get(node_id)
            .is_some_and(|snapshot| snapshot.state == NodeState::Valid)
    {
        return Err("Load must reference a valid force::distributed node".into());
    }
    let Some(IrValue::Map(args)) = node.inputs.get("arguments") else {
        return Err("Missing distributed force arguments".into());
    };
    let argument = |key| args.get(key).map(|value| inputs.literal(value));
    let Some(IrValue::Quantity(force @ Quantity::Force { .. })) = argument("magnitude") else {
        return Err("Distributed force requires a force magnitude".into());
    };
    let magnitude = force.canonical_value();
    if !magnitude.is_finite() || magnitude <= 0.0 {
        return Err("Distributed force magnitude must be finite and positive".into());
    }
    let Some(IrValue::Vec3(dir)) = argument("dir") else {
        return Err("Distributed force requires a direction".into());
    };
    let direction = normalize3(*dir).map_err(|err| err.to_string())?;
    let regions = face_regions(
        inputs,
        argument("faces").ok_or("Distributed force requires a face selector")?,
        target,
        solid,
        topology,
    )?;
    let [region] = regions.try_into().map_err(|_| "Distributed force requires exactly one supported face; use explicit spatial loads for multiple faces")?;
    Ok(ForceLoad {
        region,
        total_force_n: scale3(direction, magnitude),
    })
}

fn face_regions(
    inputs: &NodeInputs<'_>,
    selector: &IrValue,
    target: &IrNode,
    solid: &SolidShape,
    topology: Option<&TopoSnapshot>,
) -> Result<Vec<FeaRegion>, String> {
    let selector = match selector {
        IrValue::Map(query) if query.get("dsl_topo_query") == Some(&IrValue::Bool(true)) => {
            if !matches!(query.get("root"), Some(IrValue::NodeRef { node_id, .. }) if *node_id == target.id)
            {
                return Err("Physics face selector belongs to a different solid".into());
            }
            query.get("expr").ok_or("Missing physics face selector")?
        }
        value => value,
    };
    let IrValue::TopoRefExpr(expr) = selector else {
        return Err("Expected a physics face selector".into());
    };
    let indices = inputs.physics_face_indices(
        topology.ok_or("Missing topology for physics face selection")?,
        solid,
        expr,
    )?;
    if indices.is_empty() {
        return Err("Physics selector matched no faces".into());
    }
    let bbox = solid.csg.bbox();
    let largest_extent = (0..3)
        .map(|axis| bbox.max[axis] - bbox.min[axis])
        .fold(0.0, f64::max);
    indices.into_iter().map(|index| {
        let face = &solid.faces[index];
        let normal = normalize3(face.normal_hint).map_err(|err| err.to_string())?;
        let axis = (0..3).find(|&axis| normal[axis].abs() >= 1.0 - 1e-12);
        let Some(axis) = axis.filter(|_| face.surface_type == SurfaceType::Plane && face.inner_loops.is_empty() && face.outer_loop.len() >= 4) else {
            return Err("Physics face selection requires an axis-aligned rectangular face; use an explicit spatial region".into());
        };
        let mut min_mm = face.outer_loop[0];
        let mut max_mm = min_mm;
        for point in &face.outer_loop {
            for dim in 0..3 {
                min_mm[dim] = min_mm[dim].min(point[dim]);
                max_mm[dim] = max_mm[dim].max(point[dim]);
            }
        }
        let box_area = (0..3).filter(|&dim| dim != axis).map(|dim| max_mm[dim] - min_mm[dim]).product::<f64>();
        if box_area <= 0.0 || (box_area - face.area_mm2).abs() > 1e-6 * box_area {
            return Err("Physics face selection requires a rectangular footprint; use an explicit spatial region".into());
        }
        // Allow the nearest voxel node layer to represent the selected plane.
        let half_cell = largest_extent / (2.0 * VOXELS_PER_AXIS as f64);
        min_mm[axis] -= half_cell;
        max_mm[axis] += half_cell;
        Ok(FeaRegion::BoxRegion { min_mm, max_mm })
    }).collect()
}

fn solid_triangles(solid: &SolidShape) -> Option<Vec<TriRef>> {
    let mut triangles = Vec::new();
    for (slot, face) in solid.faces.iter().enumerate() {
        if face.indices.is_empty() || face.indices.len() % 3 != 0 || face.vertices.len() % 3 != 0 {
            return None;
        }
        let point = |index: u32| {
            let offset = (index as usize).checked_mul(3)?;
            let point: [f64; 3] = face
                .vertices
                .get(offset..offset.checked_add(3)?)?
                .try_into()
                .ok()?;
            point.iter().all(|value| value.is_finite()).then_some(point)
        };
        let face_slot_id = u32::try_from(slot).ok()?;
        for indices in face.indices.chunks_exact(3) {
            triangles.push(TriRef {
                instance_id: 0,
                face_slot_id,
                a: point(indices[0])?,
                b: point(indices[1])?,
                c: point(indices[2])?,
            });
        }
    }
    Some(triangles)
}
