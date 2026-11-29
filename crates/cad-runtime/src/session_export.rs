use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

use cad_api::{CanonicalGraph, NodeId};
use cad_evaluator::{consumed_solid_ids, select_terminal_solid_ids, terminal_descendant_solid_ids};
use cad_kernel_occt::{
    BBox3, ComponentMeta, CsgNode, GeometryKernel, KernelPayload, SolidShape, StepExportPolicy,
    check_step_export_policy, export_step_with_policy,
};
use cad_mesh_io::Mesh;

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

    let (exported_node_id, bytes, is_exact) = match format {
        "3mf" => (
            export_scope_ids(&selected),
            mesh_bytes(&selected, label.unwrap_or(&session.project_name))?,
            false,
        ),
        "dxf" => {
            let (ids, bytes) = export_drawing_bytes(&selected, label, kernel, drawing_dxf)?;
            (ids, bytes, false)
        }
        "svg" => export_drawing_bytes_with_exact(&selected, label, kernel, drawing_svg)?,
        _ => {
            let (ids, bytes) = export_step_bytes(
                &selected,
                label.unwrap_or(&session.project_name),
                kernel,
                step_policy,
            )?;
            (ids, bytes, authoritative)
        }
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
        sha256: crate::discovery::sha256_hex(&bytes),
        kernel_backend: session.kernel_backend_name().to_owned(),
        kernel_authoritative: authoritative,
        geometry_bytes: geometry_bytes.to_owned(),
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
        _ => Err(RuntimeError::Invalid(
            "format must be step_ap242, 3mf, dxf, or svg".into(),
        )),
    }
}

fn fidelity(
    format: &str,
    exact: bool,
) -> (&'static str, &'static [&'static str], &'static [&'static str]) {
    match format {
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
                "polyline_discretized_deflection_0.05mm",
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

type DrawingRenderFn = fn(&dyn GeometryKernel, (&NodeId, &SolidShape)) -> Result<String, RuntimeError>;
type ExactDrawingRenderFn =
    fn(&dyn GeometryKernel, (&NodeId, &SolidShape)) -> Result<(String, bool), RuntimeError>;

fn export_drawing_bytes(
    selected: &[(&NodeId, &SolidShape)],
    label: Option<&str>,
    kernel: &dyn GeometryKernel,
    render: DrawingRenderFn,
) -> Result<(Option<String>, Vec<u8>), RuntimeError> {
    let ids = export_scope_ids(selected);
    if selected.len() == 1 {
        return Ok((ids, text_bytes(&render(kernel, selected[0])?)));
    }
    let name = label.unwrap_or("export");
    let group = grouped_finished_solid(selected, name);
    let group_id = NodeId::from(name);
    Ok((ids, text_bytes(&render(kernel, (&group_id, &group))?)))
}

fn export_drawing_bytes_with_exact(
    selected: &[(&NodeId, &SolidShape)],
    label: Option<&str>,
    kernel: &dyn GeometryKernel,
    render: ExactDrawingRenderFn,
) -> Result<(Option<String>, Vec<u8>, bool), RuntimeError> {
    let ids = export_scope_ids(selected);
    if selected.len() == 1 {
        let (text, exact) = render(kernel, selected[0])?;
        return Ok((ids, text_bytes(&text), exact));
    }
    let name = label.unwrap_or("export");
    let group = grouped_finished_solid(selected, name);
    let group_id = NodeId::from(name);
    let (text, exact) = render(kernel, (&group_id, &group))?;
    Ok((ids, text_bytes(&text), exact))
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
) -> Result<String, RuntimeError> {
    let check = kernel.check_solid(solid.1);
    cad_render::render_dxf(solid.1, &check).map_err(RuntimeError::Eval)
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
