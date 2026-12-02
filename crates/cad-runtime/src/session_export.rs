use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use cad_api::{
    CanonicalGraph, ComponentSourceSpec, FeatureSpec, MateKindSpec, NodeId, NodeState,
    try_read_design_contract,
};
use cad_evaluator::{
    Mat4, consumed_solid_ids, extract_terminal_flat_pattern, select_terminal_solid_ids,
    snapshot_topology_from_solid, terminal_descendant_solid_ids,
};
use cad_ir::NodeKind;
use cad_kernel_occt::{
    BBox3, ComponentMeta, CsgNode, GeometryKernel, KernelPayload, SolidShape, StepExportPolicy,
    check_step_export_policy, export_step_with_policy,
};
use cad_mesh_io::{
    Mesh, SimJointKind, SimJointSpec, SimLinkSpec, SimRobotSpec, compute_mesh_inertial,
    write_binary_stl_bytes, write_urdf_package, write_usda_text,
};
use cad_topo::{MatchTolerances, ResolveResult, TopoRef, resolve_topo_ref};

use crate::ai_geometry_queries::cylindrical_interface;

use crate::error::{RuntimeError, log_runtime_error};
use crate::sandbox::resolve_in_workspace;
use crate::session::DocumentSession;
use crate::types::ExportArtifactReport;

pub(crate) fn export_artifact(
    session: &DocumentSession,
    format: &str,
    target_path: &Path,
    part_label: Option<&str>,
    node_id: Option<&str>,
) -> Result<ExportArtifactReport, RuntimeError> {
    export_artifact_with_step_policy(
        session,
        format,
        target_path,
        part_label,
        node_id,
        StepExportPolicy::RequireAuthoritative,
    )
}

pub(crate) fn export_artifact_with_step_policy(
    session: &DocumentSession,
    format: &str,
    target_path: &Path,
    part_label: Option<&str>,
    node_id: Option<&str>,
    step_policy: StepExportPolicy,
) -> Result<ExportArtifactReport, RuntimeError> {
    let started = Instant::now();
    let res = export_artifact_with_step_policy_inner(
        session,
        format,
        target_path,
        part_label,
        node_id,
        step_policy,
    );
    let duration_ms = started.elapsed().as_millis() as u64;
    match &res {
        Ok(report) => cad_observe::tracing::info!(
            component = "cad-runtime.export",
            operation = "export_artifact",
            path = %target_path.display(),
            duration_ms,
            "exported {} ({} bytes)",
            report.format,
            report.bytes_written
        ),
        Err(err) => log_runtime_error(
            "cad-runtime.export",
            "export_artifact",
            Some(target_path),
            duration_ms,
            err,
        ),
    }
    res
}

fn export_artifact_with_step_policy_inner(
    session: &DocumentSession,
    format: &str,
    target_path: &Path,
    part_label: Option<&str>,
    node_id: Option<&str>,
    step_policy: StepExportPolicy,
) -> Result<ExportArtifactReport, RuntimeError> {
    let format = canonical_format(format)?;
    let requested_path = target_path.display().to_string();
    let resolved = resolve_in_workspace(&session.workspace_root, target_path)?;
    let label = part_label.map(str::trim).filter(|label| !label.is_empty());
    let node = node_id.map(str::trim).filter(|node| !node.is_empty());
    let selected = select_solids(&session.graph, &session.output_solids, label, node)?;
    let selected = order_selected_by_graph_outputs(&session.graph, selected);
    let kernel = session.kernel.as_ref();

    let authoritative = if format == "step_ap242" {
        let mut all_authoritative = true;
        for (_, solid) in &selected {
            let is_auth = check_step_export_policy(kernel, solid, step_policy)
                .map_err(RuntimeError::ValidationFailed)?;
            all_authoritative &= is_auth;
        }
        all_authoritative
    } else {
        session.is_authoritative_occt()
    };

    let name = label.unwrap_or(&session.project_name);
    let mut companion_files = Vec::new();
    let (exported_node_id, bytes, is_exact, deflection_mm) = match format {
        "3mf" => (
            export_scope_ids(&selected),
            mesh_bytes(&selected, label.unwrap_or(&session.project_name))?,
            false,
            None,
        ),
        "dxf" => {
            let (ids, bytes, deflection) =
                export_drawing_bytes(&selected, label, kernel, drawing_dxf)?;
            (ids, bytes, false, Some(deflection))
        }
        "svg" => {
            let (ids, bytes, exact) = export_drawing_bytes(&selected, label, kernel, drawing_svg)?;
            (ids, bytes, exact, None)
        }
        "iges" => (
            export_scope_ids(&selected),
            export_iges_bytes(kernel, &selected, &resolved)?,
            true,
            None,
        ),
        "urdf" | "usda" => {
            let robot_name = if format == "urdf" {
                resolved
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .ok_or_else(|| {
                        RuntimeError::Invalid("URDF output requires a UTF-8 filename".into())
                    })?
            } else {
                name
            };
            let mut robot = simulation_robot(session, &selected, robot_name)?;
            let bytes = if format == "urdf" {
                let (bytes, assets) =
                    export_urdf_package(&session.workspace_root, &resolved, &mut robot)?;
                companion_files = assets;
                bytes
            } else {
                write_usda_text(&robot)
                    .map_err(|err| RuntimeError::Eval(err.to_string()))?
                    .into_bytes()
            };
            (export_scope_ids(&selected), bytes, false, None)
        }
        "step_ap242" => {
            let (ids, bytes) = export_step_bytes(&selected, name, kernel, step_policy)?;
            (ids, bytes, authoritative, None)
        }
        _ => unreachable!("canonical export format"),
    };
    let (geometry_bytes, preserved, not_preserved) = fidelity(format, is_exact);
    crate::write_file_atomic(&resolved, &bytes)?;
    Ok(ExportArtifactReport {
        format: format.to_owned(),
        requested_path,
        resolved_path: resolved.display().to_string(),
        project_path: session.path.display().to_string(),
        revision: session.revision,
        branch: session.active_branch.clone(),
        bytes_written: bytes.len() as u64,
        companion_files,
        sha256: crate::discovery::sha256_hex(&bytes),
        kernel_backend: session.kernel_backend_name().to_owned(),
        kernel_authoritative: authoritative,
        geometry_bytes: geometry_bytes.to_owned(),
        deflection_mm,
        preserved: owned_words(preserved),
        not_preserved: owned_words(not_preserved),
        exported_node_id,
        part_label: label.map(str::to_owned),
    })
}

fn canonical_format(raw: &str) -> Result<&'static str, RuntimeError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "step_ap242" | "step" | "step ap242" | "step-ap242" | "stp" => Ok("step_ap242"),
        "3mf" | "three_mf" => Ok("3mf"),
        "dxf" => Ok("dxf"),
        "svg" | "hlr_svg" => Ok("svg"),
        "iges" | "igs" => Ok("iges"),
        "urdf" => Ok("urdf"),
        "usda" | "usd" | "openusd" => Ok("usda"),
        _ => Err(RuntimeError::Invalid(
            "format must be step_ap242, 3mf, dxf, svg, iges, urdf, or usda".into(),
        )),
    }
}

fn fidelity(
    format: &str,
    exact: bool,
) -> (&'static str, &'static [&'static str], &'static [&'static str]) {
    match format {
        "iges" => (
            "EXACT",
            &["exact_surfaces", "units_mm"],
            &[
                "solid_topology_ids",
                "pmi",
                "materials",
                "assembly_mates",
                "design_contract",
            ],
        ),
        "urdf" | "usda" => (
            "MESH",
            &[
                "triangle_mesh",
                "units_m",
                "mass",
                "center_of_mass",
                "inertia",
                "joint_tree",
            ],
            &[
                "exact_brep",
                "pmi",
                "material_definitions",
                "topology_ids",
                "assembly_mates",
                "gear_coupling",
            ],
        ),
        "3mf" => (
            "MESH",
            &["triangle_mesh", "units_mm"],
            &["exact_brep", "pmi", "materials", "colors", "topology_ids"],
        ),
        "dxf" => (
            "APPROXIMATE",
            &["drawing_views", "units_mm"],
            &[
                "exact_brep",
                "exact_curves",
                "solid_brep",
                "pmi",
                "materials",
                "colors",
                "assembly_mates",
            ],
        ),
        "svg" if exact => (
            "EXACT",
            &["drawing_views", "exact_hlr_visibility", "units_mm"],
            &["solid_brep", "pmi", "materials", "colors", "assembly_mates"],
        ),
        "svg" => (
            "APPROXIMATE",
            &["drawing_views", "units_mm"],
            &[
                "exact_brep",
                "exact_hlr",
                "solid_brep",
                "pmi",
                "materials",
                "colors",
                "assembly_mates",
            ],
        ),
        _ if exact => (
            "EXACT",
            &["exact_brep", "topology", "units_mm", "part_name"],
            &[
                "pmi",
                "materials",
                "colors",
                "assembly_mates",
                "design_contract",
            ],
        ),
        _ => (
            "APPROXIMATE",
            &["topology", "units_mm", "part_name"],
            &[
                "exact_brep",
                "pmi",
                "materials",
                "colors",
                "assembly_mates",
                "design_contract",
            ],
        ),
    }
}

fn owned_words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

pub(crate) fn select_solids<'a>(
    graph: &CanonicalGraph,
    solids: &'a BTreeMap<NodeId, SolidShape>,
    label: Option<&str>,
    node_id: Option<&str>,
) -> Result<Vec<(&'a NodeId, &'a SolidShape)>, RuntimeError> {
    if solids.is_empty() {
        return Err(RuntimeError::ValidationFailed(
            "document has no evaluated solid".into(),
        ));
    }
    let Some(node_id) = node_id else {
        return select_by_part_label(graph, solids, label);
    };
    let explicit = select_explicit_node(solids, node_id)?;
    if let Some(label) = label {
        let by_name = select_by_part_label(graph, solids, Some(label))?;
        if by_name[0].0 != explicit[0].0 {
            return Err(RuntimeError::ValidationFailed(format!(
                "part_label `{label}` resolves to finished solid `{}`, but node_id `{node_id}` is `{}`. Pass only one.",
                by_name[0].0, explicit[0].0
            )));
        }
    }
    Ok(explicit)
}

fn select_by_part_label<'a>(
    graph: &CanonicalGraph,
    solids: &'a BTreeMap<NodeId, SolidShape>,
    label: Option<&str>,
) -> Result<Vec<(&'a NodeId, &'a SolidShape)>, RuntimeError> {
    let Some(label) = label else {
        return Ok(select_terminal_solid_ids(graph, solids)
            .into_iter()
            .filter_map(|id| solids.get_key_value(&id))
            .collect());
    };
    let consumed = consumed_solid_ids(graph, solids);
    let hits: Vec<NodeId> = solids
        .iter()
        .filter(|(id, solid)| label_matches(graph, id, solid, label))
        .map(|(id, _)| (*id).clone())
        .collect();
    if hits.is_empty() {
        return Err(RuntimeError::ValidationFailed(format!(
            "no evaluated solid matches part label `{label}`"
        )));
    }
    let mut finished = BTreeSet::new();
    let mut stuck = Vec::new();
    for id in &hits {
        if !consumed.contains(id) {
            finished.insert(id.clone());
            continue;
        }
        let downstream = terminal_descendant_solid_ids(graph, solids, [id]);
        if downstream.is_empty() {
            stuck.push(id.0.clone());
        } else {
            finished.extend(downstream);
        }
    }
    if finished.is_empty() {
        return Err(RuntimeError::ValidationFailed(format!(
            "part label `{label}` matches upstream feature {} but no finished solid. Pass node_id to export that feature explicitly.",
            stuck.join(", ")
        )));
    }
    if finished.len() > 1 {
        let listed = finished
            .iter()
            .map(|id| match solids.get(id).map(|solid| solid.part_name.as_str()) {
                Some(name) if !name.is_empty() => format!("{} (name {name})", id.0),
                _ => id.0.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        return Err(RuntimeError::ValidationFailed(format!(
            "part label `{label}` matches more than one finished solid: {listed}. Pass node_id to choose one."
        )));
    }
    let id = finished.iter().next().expect("one finished solid");
    let (id, solid) = solids.get_key_value(id).expect("finished solid is evaluated");
    Ok(vec![(id, solid)])
}

fn label_matches(
    graph: &CanonicalGraph,
    id: &NodeId,
    solid: &SolidShape,
    label: &str,
) -> bool {
    if id.0 == label {
        return true;
    }
    if !solid.part_name.is_empty() && solid.part_name.eq_ignore_ascii_case(label) {
        return true;
    }
    graph
        .nodes
        .get(id.0.as_str())
        .is_some_and(|node| !node.name.is_empty() && node.name.eq_ignore_ascii_case(label))
}

fn select_explicit_node<'a>(
    solids: &'a BTreeMap<NodeId, SolidShape>,
    node_id: &str,
) -> Result<Vec<(&'a NodeId, &'a SolidShape)>, RuntimeError> {
    if let Some((id, solid)) = solids.iter().find(|(id, _)| id.0 == node_id) {
        return Ok(vec![(id, solid)]);
    }
    let matches: Vec<_> = solids
        .iter()
        .filter(|(id, _)| id.0.eq_ignore_ascii_case(node_id))
        .collect();
    if matches.len() == 1 {
        return Ok(matches);
    }
    if matches.len() > 1 {
        let ids = matches
            .iter()
            .map(|(id, _)| id.0.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(RuntimeError::ValidationFailed(format!(
            "node_id `{node_id}` matches more than one node: {ids}"
        )));
    }
    Err(RuntimeError::ValidationFailed(format!(
        "no evaluated solid has node_id `{node_id}`"
    )))
}

fn order_selected_by_graph_outputs<'a>(
    graph: &CanonicalGraph,
    mut selected: Vec<(&'a NodeId, &'a SolidShape)>,
) -> Vec<(&'a NodeId, &'a SolidShape)> {
    selected.sort_by_key(|(id, _)| {
        graph
            .outputs
            .iter()
            .position(|out| out == *id)
            .unwrap_or(usize::MAX)
    });
    selected
}

fn export_scope_ids(selected: &[(&NodeId, &SolidShape)]) -> Option<String> {
    if selected.is_empty() {
        return None;
    }
    Some(
        selected
            .iter()
            .map(|(id, _)| id.0.as_str())
            .collect::<Vec<_>>()
            .join(","),
    )
}

fn grouped_finished_solid(selected: &[(&NodeId, &SolidShape)], name: &str) -> SolidShape {
    if let [(_, solid)] = selected {
        return (*solid).clone();
    }
    let mut group = SolidShape::empty(name);
    group.exact_brep = !selected.is_empty();
    let mut csg_items = Vec::with_capacity(selected.len());
    for (id, solid) in selected {
        let mut placed = (*solid).clone();
        let cid = id.0.clone();
        let part_name = if placed.part_name.is_empty() {
            cid.clone()
        } else {
            placed.part_name.clone()
        };
        placed.part_name = part_name.clone();
        for face in &mut placed.faces {
            face.component_id = Some(cid.clone());
            face.face_id = format!("{cid}_{}", face.face_id);
        }
        for edge in &mut placed.edges {
            edge.component_id = Some(cid.clone());
            edge.edge_id = format!("{cid}_{}", edge.edge_id);
        }
        group.components.push(ComponentMeta {
            component_id: cid,
            part_name,
            origin_mm: [0.0; 3],
            rotation_deg: [0.0; 3],
            volume_mm3: 0.0,
            bbox_mm: BBox3::default(),
        });
        group.exact_brep &= placed.exact_brep && !matches!(placed.payload, KernelPayload::TriMesh);
        csg_items.push(placed.csg);
        group.faces.extend(placed.faces);
        group.edges.extend(placed.edges);
        group.pmi.extend(placed.pmi);
    }
    group.csg = CsgNode::Union(csg_items);
    group.payload = KernelPayload::Analytic;
    group.part_name = name.to_owned();
    group
}

fn export_step_bytes(
    selected: &[(&NodeId, &SolidShape)],
    name: &str,
    kernel: &dyn GeometryKernel,
    policy: StepExportPolicy,
) -> Result<(Option<String>, Vec<u8>), RuntimeError> {
    let ids = export_scope_ids(selected);
    let outcome = if selected.len() == 1 {
        export_step_with_policy(kernel, selected[0].1, name, true, policy)
            .map_err(RuntimeError::Eval)?
    } else {
        let group = grouped_finished_solid(selected, name);
        export_step_with_policy(kernel, &group, name, true, policy)
            .map_err(RuntimeError::Eval)?
    };
    Ok((ids, text_bytes(&outcome.step_text)))
}

struct ExportStage(PathBuf);

impl ExportStage {
    fn beside(target: &Path) -> Result<Self, RuntimeError> {
        let parent = target
            .parent()
            .filter(|_| !target.is_dir())
            .ok_or_else(|| RuntimeError::Invalid("export target must be a file".into()))?;
        fs::create_dir_all(parent)?;
        let mut nonce = [0; 16];
        crate::discovery::fill_random(&mut nonce)?;
        let path = parent.join(format!(".aicad-export-{:032x}", u128::from_ne_bytes(nonce)));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for ExportStage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn export_iges_bytes(
    kernel: &dyn GeometryKernel,
    selected: &[(&NodeId, &SolidShape)],
    target: &Path,
) -> Result<Vec<u8>, RuntimeError> {
    let [(_, solid)] = selected else {
        return Err(RuntimeError::ValidationFailed(
            "IGES requires one native solid or assembly. Select a part_label or node_id.".into(),
        ));
    };
    let stage = ExportStage::beside(target)?;
    let path = stage.0.join("artifact.igs");
    kernel
        .try_export_iges(solid, &path)
        .map_err(|err| RuntimeError::Eval(err.to_string()))?;
    let bytes = fs::read(path)?;
    if bytes.is_empty() {
        return Err(RuntimeError::Eval(
            "IGES exporter produced an empty artifact".into(),
        ));
    }
    Ok(bytes)
}

fn export_urdf_package(
    workspace: &Path,
    target: &Path,
    robot: &mut SimRobotSpec,
) -> Result<(Vec<u8>, Vec<String>), RuntimeError> {
    for (index, link) in robot.links.iter_mut().enumerate() {
        let stl = write_binary_stl_bytes(&link.mesh, 0.001)
            .map_err(|err| RuntimeError::Eval(err.to_string()))?;
        let hash = crate::discovery::sha256_hex(&stl);
        link.mesh_filename = Some(format!("link_{index}_{hash}.stl"));
    }
    let stage = ExportStage::beside(target)?;
    let path =
        write_urdf_package(&stage.0, robot).map_err(|err| RuntimeError::Eval(err.to_string()))?;
    let bytes = fs::read(path)?;
    let parent = target.parent().expect("staged beside target file");
    let paths = robot
        .links
        .iter()
        .map(|link| {
            let file = link
                .mesh_filename
                .as_deref()
                .expect("runtime assigns URDF mesh filenames");
            let relative = format!("meshes/{file}");
            let resolved = resolve_in_workspace(workspace, &parent.join(&relative))?;
            if resolved == target || resolved.is_dir() {
                return Err(RuntimeError::ValidationFailed(
                    "URDF companion mesh requires a separate file".into(),
                ));
            }
            let staged = stage.0.join(&relative);
            let pending = match fs::read(&resolved) {
                Ok(existing) if existing == fs::read(&staged)? => None,
                Ok(_) => {
                    return Err(RuntimeError::ValidationFailed(format!(
                        "URDF companion mesh `{relative}` already exists with different content"
                    )));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(staged),
                Err(err) => return Err(err.into()),
            };
            Ok((relative, resolved, pending))
        })
        .collect::<Result<Vec<_>, RuntimeError>>()?;
    // Publish content-addressed meshes before the XML that references them. An older
    // package keeps its geometry even if this export fails midway or is retried.
    for (_, resolved, pending) in &paths {
        if let Some(staged) = pending {
            crate::write_file_atomic(resolved, &fs::read(staged)?)?;
        }
    }
    Ok((
        bytes,
        paths.into_iter().map(|(relative, _, _)| relative).collect(),
    ))
}

struct SimulationBody<'a> {
    id: &'a NodeId,
    solid: &'a SolidShape,
    pose: Mat4,
    grounded: bool,
}

fn simulation_robot(
    session: &DocumentSession,
    selected: &[(&NodeId, &SolidShape)],
    name: &str,
) -> Result<SimRobotSpec, RuntimeError> {
    let graph = &session.graph;
    let bodies: Vec<_> = selected
        .iter()
        .map(|&(id, solid)| SimulationBody {
            id,
            solid: session.local_component_solids.get(id).unwrap_or(solid),
            pose: session
                .eval_facts
                .component_poses
                .get(id)
                .copied()
                .unwrap_or_else(Mat4::identity),
            grounded: graph.nodes.get(&id.0).is_some_and(|node| {
                matches!(
                    node.try_feature_spec(),
                    Ok(FeatureSpec::ComponentInstance { grounded: true, .. })
                )
            }),
        })
        .collect();
    if bodies.is_empty() {
        return Err(RuntimeError::ValidationFailed(
            "simulation export needs an evaluated solid".into(),
        ));
    }
    let (frames, joints) = simulation_joint_tree(graph, &bodies);
    let contract = try_read_design_contract(graph)
        .map_err(|err| RuntimeError::ValidationFailed(err.to_string()))?;
    let mut links = Vec::with_capacity(bodies.len());
    for (body, frame) in bodies.iter().zip(frames) {
        let mut mesh = Mesh::default();
        append_solid_mesh(&mut mesh, body.solid);
        let to_link = frame.inverse_rigid().mul_mat(body.pose);
        for point in &mut mesh.vertices {
            *point = to_link.transform_point(*point);
        }
        mesh.weld_vertices(1e-6);
        mesh.strip_degenerate_triangles();
        let density = simulation_density(graph, body.id, contract.as_ref())?;
        let inertial = compute_mesh_inertial(&mesh, density).map_err(|err| {
            RuntimeError::ValidationFailed(format!("simulation link `{}`: {err}", body.id))
        })?;
        links.push(SimLinkSpec {
            name: body.id.0.clone(),
            mesh,
            density_kg_m3: density,
            color_rgba: None,
            mesh_filename: None,
            inertial_override: Some(inertial),
        });
    }
    Ok(SimRobotSpec {
        name: name.into(),
        links,
        joints,
    })
}

fn simulation_density(
    graph: &CanonicalGraph,
    id: &NodeId,
    contract: Option<&cad_api::DesignContract>,
) -> Result<f64, RuntimeError> {
    let mut node = graph.nodes.get(&id.0);
    let mut visited = BTreeSet::new();
    while let Some(current) = node.filter(|node| visited.insert(&node.id)) {
        if let Some(material) = current
            .metadata
            .get("material")
            .or_else(|| current.metadata.get("material_id"))
        {
            return material_density(material);
        }
        node = match current.try_feature_spec() {
            Ok(FeatureSpec::ComponentInstance {
                source: ComponentSourceSpec::LocalNode { node_id },
                ..
            })
            | Ok(FeatureSpec::KeywayBore { solid: node_id, .. }) => graph.nodes.get(&node_id.0),
            _ => None,
        };
    }
    if let Some(density) = contract
        .and_then(|contract| contract.material_spec.as_ref())
        .and_then(|material| material.density_g_cm3)
    {
        return Ok(density * 1000.0);
    }
    material_density(
        contract
            .and_then(cad_api::DesignContract::material_name)
            .unwrap_or("Steel-45"),
    )
}

fn material_density(name: &str) -> Result<f64, RuntimeError> {
    cad_stdlib::lookup_material(name)
        .map(|material| material.density_kg_m3)
        .map_err(|err| RuntimeError::ValidationFailed(format!("simulation material: {err}")))
}

fn simulation_joint_tree(
    graph: &CanonicalGraph,
    bodies: &[SimulationBody<'_>],
) -> (Vec<Mat4>, Vec<SimJointSpec>) {
    let indices: BTreeMap<_, _> = bodies
        .iter()
        .enumerate()
        .map(|(i, body)| (body.id, i))
        .collect();
    let mut neighbors = vec![Vec::new(); bodies.len()];
    for node in graph
        .nodes
        .values()
        .filter(|node| node.kind == NodeKind::AssemblyMate && node.state != NodeState::Suppressed)
    {
        let Ok(FeatureSpec::MateConstraint {
            left,
            right,
            left_ref,
            right_ref,
            mate_kind,
            ..
        }) = node.try_feature_spec()
        else {
            continue;
        };
        let (Some(&a), Some(&b)) = (indices.get(&left), indices.get(&right)) else {
            continue;
        };
        let concentric = matches!(mate_kind, MateKindSpec::Concentric);
        if matches!(mate_kind, MateKindSpec::Gear { .. }) {
            continue;
        }
        neighbors[a].push((b, &node.id.0, concentric, right_ref));
        neighbors[b].push((a, &node.id.0, concentric, left_ref));
    }
    for edges in &mut neighbors {
        edges.sort_by_key(|(_, _, concentric, _)| !concentric);
    }

    let root = bodies.iter().position(|body| body.grounded).unwrap_or(0);
    // URDF and USDA assume an identity root. Bake its solved placement into its mesh.
    let mut frames = vec![Mat4::identity(); bodies.len()];
    let mut visited = BTreeSet::from([root]);
    let mut queue = VecDeque::from([root]);
    let mut joints = Vec::with_capacity(bodies.len() - 1);
    for start in std::iter::once(root).chain(0..bodies.len()) {
        if visited.insert(start) {
            // Disconnected solids remain at their evaluated pose via a fixed joint.
            frames[start] = bodies[start].pose;
            joints.push(simulation_joint(
                bodies,
                &frames,
                root,
                start,
                SimJointKind::Fixed,
                "rest_pose",
            ));
            queue.push_back(start);
        }
        while let Some(parent) = queue.pop_front() {
            for (child, name, concentric, reference) in &neighbors[parent] {
                let child = *child;
                if !visited.insert(child) {
                    continue;
                }
                let body = &bodies[child];
                let mut frame = body.pose;
                let mut kind = SimJointKind::Fixed;
                if *concentric
                    && !body.grounded
                    && let Some((origin, axis)) =
                        simulation_mate_anchor(body.solid, body.id, reference)
                {
                    frame = body.pose.mul_mat(Mat4::from_translation(origin));
                    kind = SimJointKind::Continuous { axis };
                }
                frames[child] = frame;
                joints.push(simulation_joint(bodies, &frames, parent, child, kind, name));
                queue.push_back(child);
            }
        }
    }
    (frames, joints)
}

fn simulation_joint(
    bodies: &[SimulationBody<'_>],
    frames: &[Mat4],
    parent: usize,
    child: usize,
    kind: SimJointKind,
    name: &str,
) -> SimJointSpec {
    let relative = frames[parent].inverse_rigid().mul_mat(frames[child]);
    SimJointSpec {
        name: format!("joint_{child}_{name}"),
        kind,
        parent_link: bodies[parent].id.0.clone(),
        child_link: bodies[child].id.0.clone(),
        origin_xyz_m: relative.translation().map(|mm| mm * 0.001),
        origin_rpy_rad: relative
            .linear_mat3()
            .to_euler_zyx_deg()
            .map(f64::to_radians),
    }
}

fn simulation_mate_anchor(
    solid: &SolidShape,
    id: &NodeId,
    reference: &str,
) -> Option<([f64; 3], [f64; 3])> {
    let reference = reference.trim();
    let snapshot = snapshot_topology_from_solid(id, solid);
    let face = if reference.starts_with('{') {
        let topo_ref: TopoRef = serde_json::from_str(reference).ok()?;
        let ResolveResult::Unique(id) =
            resolve_topo_ref(&topo_ref, &snapshot, &MatchTolerances::default()).ok()?
        else {
            return None;
        };
        let index = snapshot
            .candidates
            .iter()
            .position(|candidate| candidate.entity_id == id)?;
        solid.faces.get(index)?
    } else {
        let mut matches =
            solid
                .faces
                .iter()
                .zip(&snapshot.candidates)
                .filter(|(face, candidate)| {
                    face.face_id == reference
                        || face.provenance_tags.iter().any(|tag| tag == reference)
                        || candidate.entity_id.0 == reference
                        || candidate.local_output_slot == reference
                });
        if let Some((face, _)) = matches.next() {
            if matches.next().is_some() {
                return None;
            }
            face
        } else {
            let [coordinate, sign] = match reference.strip_prefix("face:").unwrap_or(reference) {
                "right" | "+x" => [0, 1],
                "left" | "-x" => [0, -1],
                "back" | "+y" => [1, 1],
                "front" | "-y" => [1, -1],
                "top" | "+z" => [2, 1],
                "bottom" | "-z" => [2, -1],
                _ => return None,
            };
            let coordinate = usize::try_from(coordinate).ok()?;
            let sign = f64::from(sign);
            solid
                .faces
                .iter()
                .filter(|face| {
                    face.surface_type == cad_kernel_occt::SurfaceType::Plane
                        && sign * face.normal_hint[coordinate] >= 1.0 - 1e-8
                })
                .max_by(|a, b| {
                    (sign * a.center_hint[coordinate])
                        .total_cmp(&(sign * b.center_hint[coordinate]))
                })?
        }
    };
    if let Some(cylinder) = cylindrical_interface(face) {
        return Some((cylinder.origin_mm, cylinder.axis));
    }
    (face.surface_type == cad_kernel_occt::SurfaceType::Plane)
        .then_some((face.center_hint, face.normal_hint))
}

fn export_drawing_bytes<T>(
    selected: &[(&NodeId, &SolidShape)],
    label: Option<&str>,
    kernel: &dyn GeometryKernel,
    render: impl FnOnce(
        &dyn GeometryKernel,
        (&NodeId, &SolidShape),
    ) -> Result<(String, T), RuntimeError>,
) -> Result<(Option<String>, Vec<u8>, T), RuntimeError> {
    let ids = export_scope_ids(selected);
    let (text, metadata) = if let [solid] = selected {
        render(kernel, *solid)?
    } else {
        let name = label.unwrap_or("export");
        let group = grouped_finished_solid(selected, name);
        render(kernel, (&NodeId::from(name), &group))?
    };
    Ok((ids, text_bytes(&text), metadata))
}

pub(crate) fn primary_solid<'a>(
    graph: &CanonicalGraph,
    kernel: &dyn GeometryKernel,
    solids: &[(&'a NodeId, &'a SolidShape)],
) -> Result<(&'a NodeId, &'a SolidShape), RuntimeError> {
    if solids.is_empty() {
        return Err(RuntimeError::ValidationFailed(
            "document has no evaluated solid".into(),
        ));
    }
    let output_rank = |id: &NodeId| -> usize {
        graph
            .outputs
            .iter()
            .position(|out| out == id)
            .unwrap_or(usize::MAX)
    };
    let mut best = 0usize;
    let mut best_key: (bool, usize, f64) = (false, 0, f64::NEG_INFINITY);
    for (index, (id, solid)) in solids.iter().enumerate() {
        let volume = kernel.check_solid(solid).volume_mm3;
        let positive = volume.is_finite() && volume > 0.0;
        let rank = output_rank(id);
        let key = (
            positive,
            rank,
            if positive { volume } else { f64::NEG_INFINITY },
        );
        if key >= best_key {
            best_key = key;
            best = index;
        }
    }
    Ok(solids[best])
}

fn drawing_dxf(
    kernel: &dyn GeometryKernel,
    solid: (&NodeId, &SolidShape),
) -> Result<(String, f64), RuntimeError> {
    let check = kernel.check_solid(solid.1);
    let output =
        cad_render::render_dxf_with_metadata(solid.1, &check).map_err(RuntimeError::Eval)?;
    Ok((output.dxf, output.metadata.deflection_mm))
}

fn drawing_svg(
    kernel: &dyn GeometryKernel,
    solid: (&NodeId, &SolidShape),
) -> Result<(String, bool), RuntimeError> {
    let check = kernel.check_solid(solid.1);
    let svg = cad_render::try_render_drawing_svg_with_kernel(
        kernel,
        solid.1,
        &check,
        cad_render::DrawingOptions::default(),
    )
    .map_err(RuntimeError::Eval)?;
    let used_exact_hlr = kernel.supports_authoritative_delivery()
        && svg.matches("<g class=\"hlr-visible\">").count() == 4
        && !svg.contains("class=\"edge\"");
    Ok((svg, used_exact_hlr))
}

fn text_bytes(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

/// Options for auto-dimensioned GB/T drawing export or associative refresh via
/// `cad-runtime` / MCP / Desktop.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionDrawingExportOptions {
    pub paper_size: Option<String>,
    pub standard: Option<String>,
    pub projection: Option<String>,
    pub locale: Option<String>,
    pub pdf_font_mode: Option<String>,
    pub scale: Option<f64>,
    pub title: Option<String>,
    pub drawing_number: Option<String>,
    pub material: Option<String>,
    pub dim_level: Option<cad_ir::AutoDimDetailLevel>,
    pub dim_style: Option<cad_ir::AutoDimStyle>,
    pub auto_section: Option<bool>,
    pub allow_hidden_dims: Option<bool>,
    pub group_patterns: Option<bool>,
    pub flat_pattern_mode: Option<cad_ir::FlatPatternDrawingMode>,
    pub include_bend_table: Option<bool>,
    pub assembly_balloons: Option<bool>,
    pub include_bom_table: Option<bool>,
    /// Existing workspace-relative `GbtDrawingDocument` JSON to refresh instead
    /// of drafting from scratch.
    pub refresh_drawing_path: Option<String>,
}

/// Structured report returned by [`export_auto_drawing_artifact`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionDrawingExportResult {
    pub artifact: ExportArtifactReport,
    pub scale: f64,
    pub scale_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_dim_report: Option<cad_ir::AutoDimReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_report: Option<cad_render::RefreshReport>,
}

/// Canonicalize auto-dimensioned GB/T drawing export formats, returning `None`
/// for non-GB/T formats (`step_ap242`, `3mf`, `dxf`, `svg`).
pub fn canonical_gbt_drawing_format(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "gbt_svg" | "drawing_svg" => Some("gbt_svg"),
        "gbt_dxf" | "drawing_dxf" => Some("gbt_dxf"),
        "gbt_pdf" | "drawing_pdf" => Some("gbt_pdf"),
        "gbt_drawing_json" | "drawing_json" => Some("gbt_drawing_json"),
        _ => None,
    }
}

/// Export an auto-dimensioned GB/T engineering drawing (`gbt_svg`, `gbt_dxf`,
/// `gbt_pdf`, or `gbt_drawing_json`) inside the session workspace, or refresh
/// an existing drawing JSON when `options.refresh_drawing_path` is provided.
pub fn export_auto_drawing_artifact(
    session: &DocumentSession,
    format: &str,
    target_path: &Path,
    part_label: Option<&str>,
    node_id: Option<&str>,
    options: &SessionDrawingExportOptions,
) -> Result<SessionDrawingExportResult, RuntimeError> {
    let fmt = canonical_gbt_drawing_format(format).ok_or_else(|| {
        RuntimeError::Invalid(
            "drawing format must be gbt_svg, gbt_dxf, gbt_pdf, or gbt_drawing_json".into(),
        )
    })?;
    let requested_path = target_path.display().to_string();
    let resolved = resolve_in_workspace(&session.workspace_root, target_path)?;
    let label = part_label.map(str::trim).filter(|l| !l.is_empty());
    let node = node_id.map(str::trim).filter(|n| !n.is_empty());
    let selected = select_solids(&session.graph, &session.output_solids, label, node)?;
    let selected = order_selected_by_graph_outputs(&session.graph, selected);
    let (exported_node_id, solid) = primary_solid(&session.graph, session.kernel.as_ref(), &selected)?;
    let kernel = session.kernel.as_ref();

    let requested_locale = options
        .locale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| cad_observe::i18n_catalog::normalize_locale(s).to_owned());
    let pdf_font_mode = match options
        .pdf_font_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => cad_render::PdfFontMode::default(),
        Some(raw) => cad_render::PdfFontMode::parse_loose(raw)
            .ok_or_else(|| RuntimeError::Invalid(format!("unknown pdf_font_mode `{raw}`")))?,
    };
    let pdf_options = cad_render::PdfRenderOptions {
        font_mode: pdf_font_mode,
        locale: requested_locale.clone(),
    };

    let (doc, scale, scale_label, auto_dim_report, refresh_report) =
        if let Some(ref_path_str) = options.refresh_drawing_path.as_deref() {
            let ref_resolved = resolve_in_workspace(&session.workspace_root, Path::new(ref_path_str))?;
            let raw = std::fs::read_to_string(&ref_resolved)
                .map_err(|err| RuntimeError::Invalid(format!("failed to read drawing JSON: {err}")))?;
            let mut doc: cad_render::drawing_sheet::GbtDrawingDocument =
                serde_json::from_str(&raw)
                    .map_err(|err| RuntimeError::Invalid(format!("invalid drawing JSON: {err}")))?;
            let refresh = cad_render::refresh_drawing_document(
                &mut doc,
                solid,
                session.topo_snapshot(),
                kernel,
            )
            .map_err(RuntimeError::Eval)?;
            let view_scale = doc
                .sheet
                .base
                .views
                .first()
                .map(|v| v.scale)
                .unwrap_or(1.0);
            let scale_label = doc
                .gbt_title_block
                .as_ref()
                .map(|tb| tb.scale.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{view_scale}:1"));
            (doc, view_scale, scale_label, None, Some(refresh))
        } else {
            let mut policy = cad_ir::AutoDimPolicy::default();
            if let Some(level) = options.dim_level {
                policy.detail_level = level;
            }
            if let Some(style) = options.dim_style {
                policy.style = style;
            }
            if let Some(auto_sec) = options.auto_section {
                policy.auto_add_section = auto_sec;
            }
            if let Some(allow_hidden) = options.allow_hidden_dims {
                policy.allow_hidden_line_dims = allow_hidden;
            }
            if let Some(group) = options.group_patterns {
                policy.group_patterns = group;
            }
            if let Some(fp_mode) = options.flat_pattern_mode {
                policy.flat_pattern_mode = fp_mode;
            }
            if let Some(include_bend) = options.include_bend_table {
                policy.include_bend_table = include_bend;
            }
            if let Some(balloons) = options.assembly_balloons {
                policy.assembly_balloons = balloons;
            }
            if let Some(include_bom) = options.include_bom_table {
                policy.include_bom_table = include_bom;
            }
            let flat_pattern = if policy.flat_pattern_mode == cad_ir::FlatPatternDrawingMode::Disabled {
                None
            } else {
                let allow_brep = matches!(
                    policy.flat_pattern_mode,
                    cad_ir::FlatPatternDrawingMode::Combined
                        | cad_ir::FlatPatternDrawingMode::FlatOnly
                );
                extract_terminal_flat_pattern(
                    &session.graph,
                    &session.sheet_metal_states,
                    solid,
                    allow_brep,
                )
            };
            let standard = match options
                .standard
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                None => cad_render::DrawingStandard::default(),
                Some(raw) => cad_render::DrawingStandard::parse_loose(raw).ok_or_else(|| {
                    RuntimeError::Invalid(format!("unknown drawing standard `{raw}`"))
                })?,
            };
            let projection = match options
                .projection
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                None => None,
                Some(raw) => match raw.to_ascii_lowercase().replace('-', "_").as_str() {
                    "first_angle" | "first" => Some(cad_render::ProjectionStandard::FirstAngle),
                    "third_angle" | "third" => Some(cad_render::ProjectionStandard::ThirdAngle),
                    _ => {
                        return Err(RuntimeError::Invalid(format!(
                            "unknown drawing projection `{raw}`"
                        )));
                    }
                },
            };
            let paper_size = options
                .paper_size
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| standard.default_paper_size().to_owned());
            let draft_opts = cad_render::AutoDraftOptions {
                paper_size,
                standard,
                projection,
                locale: requested_locale,
                requested_scale: options.scale,
                title: options
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| label.unwrap_or(&session.project_name).to_owned()),
                drawing_number: options.drawing_number.clone().unwrap_or_default(),
                material: options.material.clone().unwrap_or_default(),
                policy,
                flat_pattern,
                ..cad_render::AutoDraftOptions::default()
            };
            let output = cad_render::auto_draft_drawing_sheet(
                Some(&session.graph),
                solid,
                Some(session.topo_snapshot()),
                None,
                kernel,
                &draft_opts,
            )
            .map_err(RuntimeError::Eval)?;
            (
                output.document,
                output.scale,
                output.scale_label,
                Some(output.report),
                None,
            )
        };

    let bytes: Vec<u8> = match fmt {
        "gbt_drawing_json" => serde_json::to_vec_pretty(&doc)
            .map_err(|err| RuntimeError::Eval(format!("serialize drawing json: {err}")))?,
        "gbt_svg" | "gbt_dxf" | "gbt_pdf" => {
            let bundle = cad_render::render_drawing_bundle_with_options(
                &doc,
                solid,
                Some(session.topo_snapshot()),
                kernel,
                &pdf_options,
            )
            .map_err(|err| RuntimeError::Eval(err.to_string()))?;
            match fmt {
                "gbt_svg" => bundle.svg.into_bytes(),
                "gbt_dxf" => bundle.dxf.into_bytes(),
                "gbt_pdf" => bundle.pdf,
                _ => unreachable!(),
            }
        }
        _ => unreachable!(),
    };
    crate::write_file_atomic(&resolved, &bytes)?;

    let authoritative = session.is_authoritative_occt();
    let artifact = ExportArtifactReport {
        format: fmt.to_owned(),
        requested_path,
        resolved_path: resolved.display().to_string(),
        project_path: session.path.display().to_string(),
        revision: session.revision,
        branch: session.active_branch.clone(),
        bytes_written: bytes.len() as u64,
        companion_files: Vec::new(),
        sha256: crate::discovery::sha256_hex(&bytes),
        kernel_backend: session.kernel_backend_name().to_owned(),
        kernel_authoritative: authoritative,
        geometry_bytes: if authoritative {
            "exact_hlr_gbt_drawing".to_owned()
        } else {
            "analytic_gbt_drawing".to_owned()
        },
        deflection_mm: None,
        preserved: owned_words(&[
            "views",
            "dimensions",
            "associative_bindings",
            "title_block",
        ]),
        not_preserved: owned_words(&["3d_brep"]),
        exported_node_id: Some(exported_node_id.0.clone()),
        part_label: label.map(str::to_owned),
    };

    Ok(SessionDrawingExportResult {
        artifact,
        scale,
        scale_label,
        auto_dim_report,
        refresh_report,
    })
}

/// Generate an auto-dimensioned GB/T drawing sheet from the session's active solid.
pub fn auto_draft_session_drawing(
    session: &DocumentSession,
    options: &cad_render::AutoDraftOptions,
) -> Result<cad_render::AutoDraftOutput, RuntimeError> {
    let selected = select_solids(&session.graph, &session.output_solids, None, None)?;
    let selected = order_selected_by_graph_outputs(&session.graph, selected);
    let (_, solid) = primary_solid(&session.graph, session.kernel.as_ref(), &selected)?;
    let mut resolved_options = options.clone();
    if resolved_options.title.trim().is_empty() {
        resolved_options.title = session.project_name.clone();
    }
    cad_render::auto_draft_drawing_sheet(
        Some(&session.graph),
        solid,
        Some(session.topo_snapshot()),
        None,
        session.kernel.as_ref(),
        &resolved_options,
    )
    .map_err(RuntimeError::Eval)
}

/// Refresh associative dimensions on an existing GB/T drawing sheet against the
/// session's current evaluated solid and topology snapshot.
pub fn refresh_session_drawing(
    session: &DocumentSession,
    doc: &mut cad_render::drawing_sheet::GbtDrawingDocument,
) -> Result<cad_render::RefreshReport, RuntimeError> {
    let selected = select_solids(&session.graph, &session.output_solids, None, None)?;
    let selected = order_selected_by_graph_outputs(&session.graph, selected);
    let (_, solid) = primary_solid(&session.graph, session.kernel.as_ref(), &selected)?;
    cad_render::refresh_drawing_document(
        doc,
        solid,
        session.topo_snapshot(),
        session.kernel.as_ref(),
    )
    .map_err(RuntimeError::Eval)
}

/// Encode a single evaluated solid as a 3MF archive in memory.
pub fn encode_solid_3mf(solid: &SolidShape, model_name: &str) -> Result<Vec<u8>, RuntimeError> {
    let export_id = NodeId::from("export");
    mesh_bytes(&[(&export_id, solid)], model_name)
}

fn mesh_bytes(
    solids: &[(&NodeId, &SolidShape)],
    model_name: &str,
) -> Result<Vec<u8>, RuntimeError> {
    let mut mesh = Mesh::default();
    for (_, solid) in solids {
        append_solid_mesh(&mut mesh, solid);
    }
    mesh.strip_degenerate_triangles();
    mesh.weld_vertices(1.0e-6);
    if mesh.triangles.is_empty() {
        return Err(RuntimeError::ValidationFailed(
            "evaluated solid has no triangles to write as 3MF".into(),
        ));
    }
    cad_mesh_io::write_3mf_mesh_bytes(&mesh, &xml_model_name(model_name))
        .map_err(|err| RuntimeError::Eval(err.to_string()))
}

fn append_solid_mesh(mesh: &mut Mesh, solid: &SolidShape) {
    for face in &solid.faces {
        let base = mesh.vertices.len() as u32;
        let count = face.vertices.len() / 3;
        for point in face.vertices.chunks_exact(3) {
            mesh.vertices.push([point[0], point[1], point[2]]);
        }
        for tri in face.indices.chunks_exact(3) {
            if tri.iter().all(|index| (*index as usize) < count) {
                mesh.triangles
                    .push([base + tri[0], base + tri[1], base + tri[2]]);
            }
        }
    }
}

fn xml_model_name(raw: &str) -> String {
    let mut name = String::new();
    for character in raw.chars() {
        let code = character as u32;
        if (code < 0x20 && !matches!(character, '\t' | '\n' | '\r'))
            || code == 0xFFFE
            || code == 0xFFFF
        {
            continue;
        }
        name.push(character);
    }
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "part".to_owned()
    } else {
        trimmed.to_owned()
    }
}
