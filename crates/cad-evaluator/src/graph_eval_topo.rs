use std::collections::{BTreeMap, BTreeSet};

use cad_ir::{CanonicalGraph, FeatureSpec, IrNode, IrType, IrValue, NodeId, NodeKind, NodeState};
use cad_kernel_occt::{BRepEdge, BRepFace, CurveType, SolidShape, SurfaceType};
use cad_topo::{
    CurveClass, EntityKind, EvolutionOptions, GeometricFingerprint, SurfaceClass, TopoSnapshot,
    TopologySample, propagate_lineage,
};

pub(crate) const SOLID_PORTS: &[&str] = &["solid", "base", "target", "body"];
pub(crate) const BOOLEAN_BASE_PORTS: &[&str] = &["base", "target", "left", "a"];
pub(crate) const BOOLEAN_TOOL_PORTS: &[&str] = &["tool", "right", "b"];
const TAG_GEOMETRY_PORTS: &[&str] = &["solid", "surface", "geometry"];

pub(crate) fn face_samples(faces: &[BRepFace]) -> Vec<TopologySample> {
    faces.iter().map(face_sample).collect()
}

pub(crate) fn edge_samples(edges: &[BRepEdge]) -> Vec<TopologySample> {
    edges.iter().map(edge_sample).collect()
}

fn face_sample(face: &BRepFace) -> TopologySample {
    TopologySample {
        fingerprint: face_fingerprint(face),
        provenance_tags: face.provenance_tags.clone(),
        inner_loop_count: u32::try_from(face.inner_loops.len()).unwrap_or(u32::MAX),
        outer_loop: face.outer_loop.clone(),
        secondary_loop: face.top_loop.clone().unwrap_or_default(),
    }
}

fn edge_sample(edge: &BRepEdge) -> TopologySample {
    TopologySample {
        fingerprint: edge_fingerprint(edge),
        provenance_tags: edge.provenance_tags.clone(),
        inner_loop_count: 0,
        outer_loop: edge
            .polyline
            .chunks_exact(3)
            .map(|point| [point[0], point[1], point[2]])
            .collect(),
        secondary_loop: Vec::new(),
    }
}

pub fn snapshot_topology_from_solid(node_id: &NodeId, solid: &SolidShape) -> TopoSnapshot {
    propagate_lineage(
        &node_id.0,
        &[],
        &face_samples(&solid.faces),
        &edge_samples(&solid.edges),
        &EvolutionOptions::default(),
    )
}

fn face_fingerprint(face: &BRepFace) -> GeometricFingerprint {
    let is_axial = matches!(face.surface_type, SurfaceType::Cylinder | SurfaceType::Cone);
    let normal_or_axis = if is_axial {
        face.axis_dir()
    } else {
        Some(face.normal_hint)
    };
    let axis_span_mm = face
        .axis_origin()
        .zip(normal_or_axis)
        .and_then(|(origin, direction)| face_axis_span(face, origin, direction));
    let centroid_mm = axis_span_mm.map_or(face.center_hint, |[start, end]| {
        std::array::from_fn(|i| start[i].midpoint(end[i]))
    });
    GeometricFingerprint {
        entity_kind: EntityKind::Face,
        surface_class: Some(match face.surface_type {
            SurfaceType::Plane => SurfaceClass::Plane,
            SurfaceType::Cylinder => SurfaceClass::Cylinder,
            SurfaceType::Cone => SurfaceClass::Cone,
            SurfaceType::Sphere => SurfaceClass::Sphere,
            SurfaceType::Torus => SurfaceClass::Torus,
            SurfaceType::Bspline => SurfaceClass::BSpline,
            SurfaceType::Mesh => SurfaceClass::Other,
        }),
        curve_class: None,
        centroid_mm,
        normal_or_axis,
        axis_span_mm,
        area_or_length_mm: face.area_mm2,
        radius_mm: face.radius_hint,
        min_curvature: None,
        max_curvature: None,
        adjacent_signature: Vec::new(),
    }
}

fn face_axis_span(face: &BRepFace, origin: [f64; 3], direction: [f64; 3]) -> Option<[[f64; 3]; 2]> {
    use cad_math::vec::{add3, dot3, scale3, sub3};

    // The boundary polylines can sample oblique rims between their B-Rep vertices.
    // Include the face mesh as well to cover faces without explicit loops.
    let vertices = face.vertices.as_chunks::<3>().0;
    let points = vertices
        .iter()
        .chain(&face.outer_loop)
        .chain(face.top_loop.iter().flatten())
        .chain(face.inner_loops.iter().flatten());
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for point in points {
        let t = dot3(sub3(*point, origin), direction);
        if t.is_finite() {
            min = min.min(t);
            max = max.max(t);
        }
    }
    if min > max {
        return None;
    }
    let span = [min, max].map(|t| add3(origin, scale3(direction, t)));
    span.iter().flatten().all(|x| x.is_finite()).then_some(span)
}

fn edge_fingerprint(edge: &BRepEdge) -> GeometricFingerprint {
    let points = edge.polyline.as_chunks::<3>().0;
    let point_count = points.len().max(1) as f64;
    let mut centroid = [0.0; 3];
    let mut length = 0.0;
    let mut previous: Option<&[f64; 3]> = None;
    for point in points {
        for (center, coordinate) in centroid.iter_mut().zip(point) {
            *center += coordinate / point_count;
        }
        if let Some(previous) = previous {
            length += previous
                .iter()
                .zip(point)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f64>()
                .sqrt();
        }
        previous = Some(point);
    }
    GeometricFingerprint {
        entity_kind: EntityKind::Edge,
        surface_class: None,
        curve_class: Some(match edge.curve_type {
            CurveType::Line => CurveClass::Line,
            CurveType::Circle | CurveType::Arc => CurveClass::Circle,
            CurveType::Ellipse => CurveClass::Ellipse,
            CurveType::Bspline => CurveClass::BSpline,
            CurveType::Polyline => CurveClass::Other,
        }),
        centroid_mm: centroid,
        normal_or_axis: None,
        axis_span_mm: None,
        area_or_length_mm: length,
        radius_mm: None,
        min_curvature: None,
        max_curvature: None,
        adjacent_signature: Vec::new(),
    }
}

/// Collect node ids referenced by an IR value (including nested lists/maps).
fn collect_graph_node_refs(value: &IrValue, out: &mut BTreeSet<NodeId>) {
    match value {
        IrValue::NodeRef { node_id, .. } => {
            out.insert(node_id.clone());
        }
        IrValue::List(items) => {
            for item in items {
                collect_graph_node_refs(item, out);
            }
        }
        IrValue::Map(entries) => {
            for item in entries.values() {
                collect_graph_node_refs(item, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn primary_node_value(node: &IrNode) -> Option<&IrValue> {
    let raw = |ports: &[&str]| ports.iter().find_map(|port| node.inputs.get(*port));
    let list_head = |port| match raw(&[port]) {
        Some(IrValue::List(values)) => values.first(),
        _ => None,
    };
    let boolean_base = || raw(BOOLEAN_BASE_PORTS).or_else(|| list_head("solids"));
    match node.kind {
        NodeKind::BooleanUnion | NodeKind::ImplicitSmoothBlend => boolean_base()
            .or_else(|| list_head("tools"))
            .or_else(|| raw(BOOLEAN_TOOL_PORTS)),
        NodeKind::BooleanSubtract | NodeKind::BooleanIntersect => boolean_base(),
        NodeKind::TagFaces => raw(TAG_GEOMETRY_PORTS),
        NodeKind::AssertGate | NodeKind::StdLibCall => raw(&["solid"]),
        NodeKind::ImplicitLatticeInfill => raw(&["domain"]).or_else(|| raw(SOLID_PORTS)),
        _ => raw(SOLID_PORTS).or_else(|| raw(&["geometry"])),
    }
}

/// Collect the inputs consumed by a solid-producing node. A suppressed feature
/// passes its base solid through. A split tool is a reference and stays independent.
pub fn collect_consumed_node_ids(node: &IrNode, consumed: &mut BTreeSet<NodeId>) {
    if node.state == NodeState::Suppressed
        || (node.kind == NodeKind::StdLibCall
            && node.inputs.contains_key("tool_solid")
            && matches!(node.try_feature_spec(), Ok(FeatureSpec::SplitBody { .. })))
    {
        if let Some(IrValue::NodeRef { node_id, .. }) = primary_node_value(node) {
            consumed.insert(node_id.clone());
        }
    } else {
        for value in node.inputs.values() {
            collect_graph_node_refs(value, consumed);
        }
    }
}

fn is_solid_chain_node(
    node: &IrNode,
    output_solids: &BTreeMap<NodeId, SolidShape>,
    pattern_ids: &BTreeSet<NodeId>,
    implicit_ids: &BTreeSet<NodeId>,
) -> bool {
    output_solids.contains_key(&node.id)
        || pattern_ids.contains(&node.id)
        || implicit_ids.contains(&node.id)
        || matches!(node.output_type, IrType::Solid | IrType::Component)
}

fn build_solid_consumption(
    graph: &CanonicalGraph,
    output_solids: &BTreeMap<NodeId, SolidShape>,
    pattern_ids: &BTreeSet<NodeId>,
    implicit_ids: &BTreeSet<NodeId>,
) -> (BTreeSet<NodeId>, BTreeMap<NodeId, Vec<NodeId>>) {
    let mut consumed = BTreeSet::new();
    let mut consumers: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    let mut stack: Vec<NodeId> = output_solids
        .keys()
        .chain(pattern_ids.iter())
        .chain(implicit_ids.iter())
        .cloned()
        .collect();
    let mut visited = BTreeSet::new();

    while let Some(id) = stack.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        let Some(node) = graph.nodes.get(id.0.as_str()) else {
            continue;
        };
        if !is_solid_chain_node(node, output_solids, pattern_ids, implicit_ids) {
            continue;
        }
        let mut referenced = BTreeSet::new();
        collect_consumed_node_ids(node, &mut referenced);
        for source in referenced {
            let is_solid_source = output_solids.contains_key(&source)
                || pattern_ids.contains(&source)
                || implicit_ids.contains(&source)
                || graph.nodes.get(source.0.as_str()).is_some_and(|src| {
                    matches!(src.output_type, IrType::Solid | IrType::Component)
                });
            if !is_solid_source {
                continue;
            }
            consumers.entry(source.clone()).or_default().push(id.clone());
            if consumed.insert(source.clone()) {
                stack.push(source);
            }
        }
    }

    (consumed, consumers)
}

/// Collect upstream solid node IDs consumed by evaluated solid-producing nodes.
/// Walks backward through solid/component intermediates even when omitted from
/// `output_solids`, without crossing non-solid nodes (such as `AssertGate`,
/// `Sketch2D`, or `Datum`), so failed or non-solid nodes never falsely mark
/// unrelated upstream solids as consumed.
pub fn consumed_solid_ids(
    graph: &CanonicalGraph,
    output_solids: &BTreeMap<NodeId, SolidShape>,
) -> BTreeSet<NodeId> {
    let empty = BTreeSet::new();
    build_solid_consumption(graph, output_solids, &empty, &empty).0
}

fn terminal_descendants_from<'a>(
    consumed: &BTreeSet<NodeId>,
    consumers: &BTreeMap<NodeId, Vec<NodeId>>,
    output_solids: &BTreeMap<NodeId, SolidShape>,
    pattern_ids: &BTreeSet<NodeId>,
    starts: impl IntoIterator<Item = &'a NodeId>,
) -> BTreeSet<NodeId> {
    let mut descendants = BTreeSet::new();
    let mut stack: Vec<NodeId> = starts.into_iter().cloned().collect();
    let mut visited = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        if let Some(children) = consumers.get(&id) {
            for child in children {
                if consumed.contains(child) {
                    stack.push(child.clone());
                } else if output_solids.contains_key(child) || pattern_ids.contains(child) {
                    descendants.insert(child.clone());
                }
            }
        }
    }
    descendants
}

/// Walk downstream solid consumers from `starts` (crossing consumed solid
/// intermediates, including ones omitted from `output_solids`) and return the
/// unconsumed terminal solid IDs present in `output_solids`.
pub fn terminal_descendant_solid_ids<'a>(
    graph: &CanonicalGraph,
    output_solids: &BTreeMap<NodeId, SolidShape>,
    starts: impl IntoIterator<Item = &'a NodeId>,
) -> BTreeSet<NodeId> {
    let empty_patterns = BTreeSet::new();
    let (consumed, consumers) =
        build_solid_consumption(graph, output_solids, &empty_patterns, &empty_patterns);
    terminal_descendants_from(&consumed, &consumers, output_solids, &empty_patterns, starts)
}

/// Select finished (terminal) solid node IDs shared by `cad-evaluator` and `cad-runtime`.
pub fn select_terminal_solid_ids(
    graph: &CanonicalGraph,
    output_solids: &BTreeMap<NodeId, SolidShape>,
) -> Vec<NodeId> {
    let empty = BTreeSet::new();
    select_terminal_solid_and_pattern_ids(graph, output_solids, &empty, &empty).0
}

/// Select finished (terminal) solid IDs and instanced-pattern IDs together so an
/// instanced pattern properly consumes its upstream prototype solid / inner pattern,
/// and evaluated implicit infill nodes consume their upstream domain solids.
pub fn select_terminal_solid_and_pattern_ids(
    graph: &CanonicalGraph,
    output_solids: &BTreeMap<NodeId, SolidShape>,
    pattern_ids: &BTreeSet<NodeId>,
    implicit_ids: &BTreeSet<NodeId>,
) -> (Vec<NodeId>, Vec<NodeId>) {
    let (consumed, consumers) =
        build_solid_consumption(graph, output_solids, pattern_ids, implicit_ids);
    let has_terminal_candidate =
        |id: &NodeId| output_solids.contains_key(id) || pattern_ids.contains(id);
    let mut seen_declared = BTreeSet::new();
    let declared: Vec<NodeId> = graph
        .outputs
        .iter()
        .filter(|id| has_terminal_candidate(id) && seen_declared.insert((*id).clone()))
        .cloned()
        .collect();

    let selected = if !declared.is_empty() {
        let unconsumed: Vec<NodeId> = declared
            .iter()
            .filter(|id| !consumed.contains(*id))
            .cloned()
            .collect();
        if !unconsumed.is_empty() {
            unconsumed
        } else if declared.iter().all(|id| consumed.contains(id))
            && graph.outputs.iter().any(|id| implicit_ids.contains(id))
        {
            // Every declared solid/pattern output was consumed by an implicit infill output.
            Vec::new()
        } else {
            let descendants = terminal_descendants_from(
                &consumed,
                &consumers,
                output_solids,
                pattern_ids,
                declared.iter(),
            );
            if !descendants.is_empty() {
                let mut ordered: Vec<NodeId> = descendants.into_iter().collect();
                ordered.sort_by(|a, b| {
                    let pos_a = graph
                        .outputs
                        .iter()
                        .position(|out| out == a)
                        .unwrap_or(usize::MAX);
                    let pos_b = graph
                        .outputs
                        .iter()
                        .position(|out| out == b)
                        .unwrap_or(usize::MAX);
                    pos_a.cmp(&pos_b).then_with(|| a.cmp(b))
                });
                ordered
            } else {
                declared
            }
        }
    } else {
        let all_keys: BTreeSet<NodeId> = output_solids
            .keys()
            .chain(pattern_ids.iter())
            .cloned()
            .collect();
        let unconsumed: Vec<NodeId> = all_keys
            .iter()
            .filter(|id| !consumed.contains(*id))
            .cloned()
            .collect();
        if !unconsumed.is_empty() {
            unconsumed
        } else if !implicit_ids.is_empty() {
            Vec::new()
        } else {
            all_keys.into_iter().collect()
        }
    };

    let mut terminal_solids = Vec::new();
    let mut terminal_patterns = Vec::new();
    for id in selected {
        if pattern_ids.contains(&id) {
            terminal_patterns.push(id);
        } else if output_solids.contains_key(&id) {
            terminal_solids.push(id);
        }
    }
    (terminal_solids, terminal_patterns)
}
