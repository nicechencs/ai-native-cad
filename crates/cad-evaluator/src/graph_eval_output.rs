use std::collections::HashMap;

use cad_hir::{Diagnostic, Severity};
use cad_ir::{CanonicalGraph, IrNode, NodeId, NodeKind, NodeState};
use cad_kernel_occt::{
    BBox3, CheckReport, ComponentMeta, CsgNode, GeometryKernel, KernelPayload, SolidShape,
};
#[cfg(any(feature = "implicit", feature = "subd"))]
use cad_kernel_occt::{BRepFace, SurfaceType};
use cad_scene_mesh::{
    Curve3DOverlay, DatumFrameOverlay, DatumOverlay3D, DatumPlaneOverlay, DatumPointOverlay,
    SceneMeshPayload, build_scene_mesh, build_scene_mesh_with_pmi,
};
use cad_syntax::Span;

use crate::{
    EvaluationOutput,
    graph_eval::GraphEvalReport,
    handles::hole_offset_handles,
    is_imported_preview,
};

struct MeshTrackOutput {
    node_id: NodeId,
    solid: SolidShape,
    check_report: CheckReport,
}

#[cfg(any(feature = "implicit", feature = "subd"))]
fn mesh_triangle_stats(vertices: &[[f64; 3]], triangles: &[[u32; 3]]) -> (f64, bool, usize, f64) {
    let mut area_mm2 = 0.0;
    let mut signed_volume_6 = 0.0;
    let mut edge_counts: HashMap<(u32, u32), [usize; 2]> = HashMap::new();

    for &[i0, i1, i2] in triangles {
        let (Some(&a), Some(&b), Some(&c)) = (
            vertices.get(i0 as usize),
            vertices.get(i1 as usize),
            vertices.get(i2 as usize),
        ) else {
            continue;
        };
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cr = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        area_mm2 += 0.5 * (cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2]).sqrt();
        let bc = [
            b[1] * c[2] - b[2] * c[1],
            b[2] * c[0] - b[0] * c[2],
            b[0] * c[1] - b[1] * c[0],
        ];
        signed_volume_6 += a[0] * bc[0] + a[1] * bc[1] + a[2] * bc[2];
        for (u, v) in [(i0, i1), (i1, i2), (i2, i0)] {
            if u < v {
                edge_counts.entry((u, v)).or_default()[0] += 1;
            } else if v < u {
                edge_counts.entry((v, u)).or_default()[1] += 1;
            }
        }
    }

    let mut open_edge_count = 0usize;
    let mut non_manifold_edge_count = 0usize;
    for &[fwd, rev] in edge_counts.values() {
        open_edge_count += fwd.abs_diff(rev);
        if fwd > 1 || rev > 1 {
            non_manifold_edge_count += 1;
        }
    }
    let closed = !triangles.is_empty() && open_edge_count == 0 && non_manifold_edge_count == 0;
    (area_mm2, closed, open_edge_count, (signed_volume_6 / 6.0).abs())
}

#[cfg(any(feature = "implicit", feature = "subd"))]
#[allow(clippy::too_many_arguments)]
fn tri_mesh_solid_and_check(
    graph: &CanonicalGraph,
    report: &GraphEvalReport,
    node_id: &NodeId,
    vertices: &[[f64; 3]],
    normals: &[[f64; 3]],
    triangles: &[[u32; 3]],
    bbox_override: Option<BBox3>,
    volume_override: Option<f64>,
) -> (SolidShape, CheckReport) {
    let node = graph.nodes.get(&node_id.0);
    let part_name = node
        .map(|n| n.name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| node_id.0.clone());
    let ast_span = node.and_then(source_node_span).unwrap_or_default();

    let mut mesh_bbox = BBox3::empty();
    for &p in vertices {
        mesh_bbox.expand_point(p);
    }
    let bbox = bbox_override
        .filter(|b| b.is_valid())
        .unwrap_or(mesh_bbox);

    let (area_mm2, closed, open_edge_count, signed_volume) =
        mesh_triangle_stats(vertices, triangles);

    let (faces, csg) = if !triangles.is_empty() && !vertices.is_empty() {
        let mut flat_vertices = Vec::with_capacity(vertices.len() * 3);
        for &[x, y, z] in vertices {
            flat_vertices.extend_from_slice(&[x, y, z]);
        }
        let mut flat_normals = Vec::with_capacity(vertices.len() * 3);
        if normals.len() == vertices.len() {
            for &[nx, ny, nz] in normals {
                flat_normals.extend_from_slice(&[nx, ny, nz]);
            }
        } else {
            for _ in vertices {
                flat_normals.extend_from_slice(&[0.0, 0.0, 1.0]);
            }
        }
        let mut flat_indices = Vec::with_capacity(triangles.len() * 3);
        let mut csg_triangles = Vec::with_capacity(triangles.len());
        let v_len = vertices.len();
        for &[i0, i1, i2] in triangles {
            if (i0 as usize) < v_len && (i1 as usize) < v_len && (i2 as usize) < v_len {
                flat_indices.extend_from_slice(&[i0, i1, i2]);
                csg_triangles.push([
                    vertices[i0 as usize],
                    vertices[i1 as usize],
                    vertices[i2 as usize],
                ]);
            }
        }
        let center_hint = if bbox.is_valid() {
            [
                0.5 * (bbox.min[0] + bbox.max[0]),
                0.5 * (bbox.min[1] + bbox.max[1]),
                0.5 * (bbox.min[2] + bbox.max[2]),
            ]
        } else {
            [0.0; 3]
        };
        let face = BRepFace {
            face_id: format!("{}_mesh_0", node_id.0),
            surface_type: SurfaceType::Mesh,
            normal_hint: [0.0, 0.0, 1.0],
            center_hint,
            radius_hint: None,
            area_mm2,
            vertices: flat_vertices,
            normals: flat_normals,
            indices: flat_indices,
            outer_loop: Vec::new(),
            top_loop: None,
            inner_loops: Vec::new(),
            provenance_tags: Vec::new(),
            exact_interface: false,
            component_id: None,
            ast_span,
        };
        (
            vec![face],
            CsgNode::Mesh {
                bbox,
                triangles: csg_triangles,
                closed,
            },
        )
    } else {
        (Vec::new(), CsgNode::Empty)
    };

    let pmi = if graph.outputs.len() == 1 {
        report.pmi_records.clone()
    } else {
        Vec::new()
    };
    let face_count = faces.len();
    let solid = SolidShape {
        payload: KernelPayload::TriMesh,
        part_name,
        csg,
        faces,
        edges: Vec::new(),
        pmi,
        exact_brep: false,
        components: Vec::new(),
        mates: Vec::new(),
    };
    let volume_mm3 = volume_override
        .filter(|v| v.is_finite())
        .unwrap_or(if closed { signed_volume } else { 0.0 });
    let check_report = CheckReport {
        watertight: closed,
        volume_mm3,
        surface_area_mm2: area_mm2,
        bbox_mm: bbox,
        face_count,
        edge_count: 0,
        open_edge_count,
        issues: Vec::new(),
    };
    (solid, check_report)
}

fn collect_mesh_track_outputs(
    graph: &CanonicalGraph,
    report: &GraphEvalReport,
) -> Vec<MeshTrackOutput> {
    #[cfg(not(any(feature = "implicit", feature = "subd")))]
    {
        let _ = (graph, report);
        Vec::new()
    }
    #[cfg(any(feature = "implicit", feature = "subd"))]
    {
        let mut ordered_ids: Vec<NodeId> = Vec::new();
        let mut push_if_present = |id: &NodeId| {
            if ordered_ids.contains(id) {
                return;
            }
            let has_implicit = {
                #[cfg(feature = "implicit")]
                {
                    report.output_implicit_meshes.contains_key(id)
                }
                #[cfg(not(feature = "implicit"))]
                {
                    false
                }
            };
            let has_subd = {
                #[cfg(feature = "subd")]
                {
                    report.output_subd_meshes.contains_key(id)
                }
                #[cfg(not(feature = "subd"))]
                {
                    false
                }
            };
            if has_implicit || has_subd {
                ordered_ids.push(id.clone());
            }
        };

        for id in &graph.outputs {
            push_if_present(id);
        }
        #[cfg(feature = "implicit")]
        for id in report.output_implicit_meshes.keys() {
            push_if_present(id);
        }
        #[cfg(feature = "subd")]
        for id in report.output_subd_meshes.keys() {
            push_if_present(id);
        }

        let mut out = Vec::with_capacity(ordered_ids.len());
        for id in ordered_ids {
            #[cfg(feature = "implicit")]
            if let Some(imp) = report.output_implicit_meshes.get(&id) {
                let (tri_chunks, rem) = imp.mesh.indices.as_chunks::<3>();
                let triangles: &[[u32; 3]] = if imp.materialized && rem.is_empty() {
                    tri_chunks
                } else {
                    &[]
                };
                let vertices: &[[f64; 3]] = if imp.materialized {
                    &imp.mesh.vertices
                } else {
                    &[]
                };
                let normals: &[[f64; 3]] = if imp.materialized {
                    &imp.mesh.normals
                } else {
                    &[]
                };
                let clamped_bbox = imp.clamped_bbox_mm();
                let (solid, check_report) = tri_mesh_solid_and_check(
                    graph,
                    report,
                    &id,
                    vertices,
                    normals,
                    triangles,
                    clamped_bbox.is_valid().then_some(clamped_bbox),
                    Some(imp.estimated_volume_mm3),
                );
                out.push(MeshTrackOutput {
                    node_id: id,
                    solid,
                    check_report,
                });
                continue;
            }
            #[cfg(feature = "subd")]
            if let Some(subd) = report.output_subd_meshes.get(&id) {
                let subd_bbox = BBox3 {
                    min: subd.bbox_min,
                    max: subd.bbox_max,
                };
                let (solid, check_report) = tri_mesh_solid_and_check(
                    graph,
                    report,
                    &id,
                    &subd.vertices,
                    &subd.normals,
                    &subd.triangles,
                    subd_bbox.is_valid().then_some(subd_bbox),
                    None,
                );
                out.push(MeshTrackOutput {
                    node_id: id,
                    solid,
                    check_report,
                });
            }
        }
        out
    }
}

fn kernel_backend_for_finished_solids(
    solids: &[&SolidShape],
    kernel: &dyn GeometryKernel,
) -> String {
    let mut has_occt = false;
    let mut has_analytic = false;
    let mut has_mesh = false;
    for solid in solids {
        match &solid.payload {
            KernelPayload::Occt(_) => has_occt = true,
            KernelPayload::Analytic => has_analytic = true,
            KernelPayload::TriMesh => has_mesh = true,
        }
    }
    let distinct = usize::from(has_occt) + usize::from(has_analytic) + usize::from(has_mesh);
    if distinct > 1 {
        "mixed-multibody".to_owned()
    } else if has_occt {
        "occt-ffi".to_owned()
    } else {
        kernel.backend_name().to_owned()
    }
}

fn evaluation_output_from_instanced_patterns(
    graph: &CanonicalGraph,
    report: &GraphEvalReport,
    terminal_pattern_ids: &[NodeId],
    mut diagnostics: Vec<Diagnostic>,
    kernel: &dyn GeometryKernel,
    compile_time_ms: f64,
) -> EvaluationOutput {
    let mut grouped = CheckReport {
        watertight: !terminal_pattern_ids.is_empty(),
        volume_mm3: 0.0,
        surface_area_mm2: 0.0,
        bbox_mm: BBox3::empty(),
        face_count: 0,
        edge_count: 0,
        open_edge_count: 0,
        issues: Vec::new(),
    };
    let mut component_solids = HashMap::new();
    let mut primary_solid: Option<SolidShape> = None;
    let mut is_assembly = terminal_pattern_ids.len() > 1;
    let mut member_refs = Vec::with_capacity(terminal_pattern_ids.len());

    for pat_id in terminal_pattern_ids {
        let Some(pat) = report.output_instanced_patterns.get(pat_id) else {
            grouped.watertight = false;
            continue;
        };
        is_assembly |= pat.total_instances > 1;
        member_refs.push(pat.prototype.as_ref());
        let pat_vol = pat
            .total_volume_mm3
            .unwrap_or_else(|| pat.prototype_check.volume_mm3 * pat.total_instances as f64);
        let pat_area = pat.prototype_check.surface_area_mm2 * pat.total_instances as f64;
        grouped.watertight &= pat.prototype_check.watertight;
        grouped.volume_mm3 += pat_vol;
        grouped.surface_area_mm2 += pat_area;
        grouped.bbox_mm = grouped.bbox_mm.union(pat.total_bbox_mm);
        grouped.face_count += pat.prototype_check.face_count;
        grouped.edge_count += pat.prototype_check.edge_count;
        grouped.open_edge_count += pat.prototype_check.open_edge_count;
        grouped.issues.extend(
            pat.prototype_check
                .issues
                .iter()
                .map(|issue| format!("{}: {issue}", pat_id.0)),
        );
        if !pat.prototype_check.watertight && !is_imported_preview(&pat.prototype) {
            diagnostics.push(Diagnostic::new(
                "E301_NON_WATERTIGHT",
                Severity::Error,
                format!(
                    "instanced pattern `{}` failed watertight check: {:?}",
                    pat_id.0, pat.prototype_check.issues
                ),
                Span::default(),
            ));
        }
        let mut proto = (*pat.prototype).clone();
        proto.part_name = pat.part_name.clone();
        if primary_solid.is_none() {
            primary_solid = Some(proto.clone());
        }
        component_solids.insert(pat_id.0.clone(), proto);
    }

    let mut solid = primary_solid.unwrap_or_else(|| SolidShape::empty(&graph.graph_id));
    solid.part_name = graph.graph_id.clone();
    let status_ok = !diagnostics.iter().any(|d| d.severity == Severity::Error);
    let scene_mesh = build_graph_scene_mesh(graph, &solid, report, Some(&grouped.bbox_mm));
    let kernel_backend = if member_refs.is_empty() {
        kernel.backend_name().to_owned()
    } else {
        kernel_backend_for_finished_solids(&member_refs, kernel)
    };
    EvaluationOutput {
        status_ok,
        part_name: graph.graph_id.clone(),
        is_assembly,
        diagnostics,
        check_report: grouped,
        solid,
        component_solids,
        scene_mesh,
        compile_time_ms,
        kernel_backend,
    }
}

fn evaluation_output_from_finished_solids(
    graph: &CanonicalGraph,
    report: &GraphEvalReport,
    terminal_ids: &[NodeId],
    terminal_pattern_ids: &[NodeId],
    extra_meshes: &[MeshTrackOutput],
    diagnostics: Vec<Diagnostic>,
    kernel: &dyn GeometryKernel,
    compile_time_ms: f64,
) -> EvaluationOutput {
    let mut diagnostics = diagnostics;
    let mut group_solid = SolidShape::empty(&graph.graph_id);
    group_solid.exact_brep = !terminal_ids.is_empty() && extra_meshes.is_empty();
    let mut csg_items = Vec::with_capacity(terminal_ids.len() + extra_meshes.len());
    let mut component_solids = HashMap::new();
    let mut grouped = CheckReport {
        watertight: !terminal_ids.is_empty()
            || !terminal_pattern_ids.is_empty()
            || !extra_meshes.is_empty(),
        volume_mm3: 0.0,
        surface_area_mm2: 0.0,
        bbox_mm: BBox3::empty(),
        face_count: 0,
        edge_count: 0,
        open_edge_count: 0,
        issues: Vec::new(),
    };
    let mut member_refs: Vec<&SolidShape> =
        Vec::with_capacity(terminal_ids.len() + terminal_pattern_ids.len() + extra_meshes.len());
    let mut has_non_preview_failure = false;

    for out_id in terminal_ids {
        let Some(source) = report.output_solids.get(out_id) else {
            group_solid.exact_brep = false;
            continue;
        };
        member_refs.push(source);
        let mut placed = source.clone();
        let part_name = graph
            .nodes
            .get(&out_id.0)
            .map(|node| node.name.clone())
            .filter(|name| !name.is_empty())
            .or_else(|| (!source.part_name.is_empty()).then(|| source.part_name.clone()))
            .unwrap_or_else(|| out_id.0.clone());
        placed.part_name = part_name.clone();
        let cid = out_id.0.clone();
        for face in &mut placed.faces {
            face.component_id = Some(cid.clone());
            face.face_id = format!("{cid}_{}", face.face_id);
        }
        for edge in &mut placed.edges {
            edge.component_id = Some(cid.clone());
            edge.edge_id = format!("{cid}_{}", edge.edge_id);
        }
        let chk = report
            .output_checks
            .get(out_id)
            .cloned()
            .unwrap_or_else(|| kernel.check_solid(&placed));
        grouped.watertight &= chk.watertight;
        grouped.volume_mm3 += chk.volume_mm3;
        grouped.surface_area_mm2 += chk.surface_area_mm2;
        grouped.bbox_mm = grouped.bbox_mm.union(chk.bbox_mm);
        grouped.face_count += chk.face_count;
        grouped.edge_count += chk.edge_count;
        grouped.open_edge_count += chk.open_edge_count;
        grouped
            .issues
            .extend(chk.issues.iter().map(|issue| format!("{cid}: {issue}")));
        if !chk.watertight && !is_imported_preview(source) {
            has_non_preview_failure = true;
            diagnostics.push(Diagnostic::new(
                "E301_NON_WATERTIGHT",
                Severity::Error,
                format!(
                    "solid `{cid}` failed watertight check: {:?}",
                    chk.issues
                ),
                Span::default(),
            ));
        }
        group_solid.components.push(ComponentMeta {
            component_id: cid.clone(),
            part_name,
            origin_mm: [0.0; 3],
            rotation_deg: [0.0; 3],
            volume_mm3: chk.volume_mm3,
            bbox_mm: chk.bbox_mm,
        });
        component_solids.insert(cid, source.clone());
        group_solid.exact_brep &=
            placed.exact_brep && !matches!(placed.payload, KernelPayload::TriMesh);
        csg_items.push(placed.csg);
        group_solid.faces.extend(placed.faces);
        group_solid.edges.extend(placed.edges);
        group_solid.pmi.extend(placed.pmi);
    }
    for pat_id in terminal_pattern_ids {
        let Some(pat) = report.output_instanced_patterns.get(pat_id) else {
            group_solid.exact_brep = false;
            continue;
        };
        let mut proto_solid = (*pat.prototype).clone();
        proto_solid.part_name = pat.part_name.clone();
        member_refs.push(&pat.prototype);
        let pat_vol = pat
            .total_volume_mm3
            .unwrap_or_else(|| pat.prototype_check.volume_mm3 * pat.total_instances as f64);
        let pat_area = pat.prototype_check.surface_area_mm2 * pat.total_instances as f64;
        grouped.watertight &= pat.prototype_check.watertight;
        if !pat.prototype_check.watertight && !is_imported_preview(&pat.prototype) {
            has_non_preview_failure = true;
        }
        grouped.volume_mm3 += pat_vol;
        grouped.surface_area_mm2 += pat_area;
        grouped.bbox_mm = grouped.bbox_mm.union(pat.total_bbox_mm);
        grouped.face_count += pat.prototype_check.face_count;
        grouped.edge_count += pat.prototype_check.edge_count;
        grouped.open_edge_count += pat.prototype_check.open_edge_count;
        grouped.issues.extend(
            pat.prototype_check
                .issues
                .iter()
                .map(|issue| format!("{}: {issue}", pat_id.0)),
        );
        component_solids.insert(pat_id.0.clone(), proto_solid);
        group_solid.components.push(ComponentMeta {
            component_id: pat_id.0.clone(),
            part_name: pat.part_name.clone(),
            origin_mm: [0.0; 3],
            rotation_deg: [0.0; 3],
            volume_mm3: pat_vol,
            bbox_mm: pat.total_bbox_mm,
        });
    }
    for entry in extra_meshes {
        member_refs.push(&entry.solid);
        let mut placed = entry.solid.clone();
        let cid = entry.node_id.0.clone();
        let part_name = if placed.part_name.is_empty() {
            cid.clone()
        } else {
            placed.part_name.clone()
        };
        for face in &mut placed.faces {
            face.component_id = Some(cid.clone());
            face.face_id = format!("{cid}_{}", face.face_id);
        }
        let chk = &entry.check_report;
        grouped.watertight &= chk.watertight;
        grouped.volume_mm3 += chk.volume_mm3;
        grouped.surface_area_mm2 += chk.surface_area_mm2;
        grouped.bbox_mm = grouped.bbox_mm.union(chk.bbox_mm);
        grouped.face_count += chk.face_count;
        grouped.edge_count += chk.edge_count;
        grouped.open_edge_count += chk.open_edge_count;
        grouped
            .issues
            .extend(chk.issues.iter().map(|issue| format!("{cid}: {issue}")));
        group_solid.components.push(ComponentMeta {
            component_id: cid.clone(),
            part_name,
            origin_mm: [0.0; 3],
            rotation_deg: [0.0; 3],
            volume_mm3: chk.volume_mm3,
            bbox_mm: chk.bbox_mm,
        });
        component_solids.insert(cid, entry.solid.clone());
        group_solid.exact_brep = false;
        csg_items.push(placed.csg);
        group_solid.faces.extend(placed.faces);
        group_solid.edges.extend(placed.edges);
        group_solid.pmi.extend(placed.pmi);
    }
    group_solid.csg = CsgNode::Union(csg_items);
    group_solid.payload = KernelPayload::Analytic;
    group_solid.part_name = graph.graph_id.clone();

    if !grouped.watertight
        && has_non_preview_failure
        && !diagnostics.iter().any(|d| d.code == "E301_NON_WATERTIGHT")
    {
        diagnostics.push(Diagnostic::new(
            "E301_NON_WATERTIGHT",
            Severity::Error,
            format!(
                "solid `{}` failed watertight check: {:?}",
                graph.graph_id, grouped.issues
            ),
            Span::default(),
        ));
    }
    let status_ok = !diagnostics.iter().any(|d| d.severity == Severity::Error);
    let scene_mesh = build_graph_scene_mesh(graph, &group_solid, report, Some(&grouped.bbox_mm));
    let kernel_backend = kernel_backend_for_finished_solids(&member_refs, kernel);
    EvaluationOutput {
        status_ok,
        part_name: graph.graph_id.clone(),
        is_assembly: true,
        diagnostics,
        check_report: grouped,
        solid: group_solid,
        component_solids,
        scene_mesh,
        compile_time_ms,
        kernel_backend,
    }
}

pub(crate) fn source_node_span(node: &IrNode) -> Option<Span> {
    let mut fields = node.metadata.get("dsl.ast_span")?.split(':');
    let mut next = || fields.next()?.parse::<usize>().ok();
    let span = Span::new(next()?, next()?, next()?, next()?, next()?, next()?);
    (fields.next().is_none() && span.start_line > 0 && span.end_byte > span.start_byte)
        .then_some(span)
}

fn datum_plane_half_extent(bbox: Option<&BBox3>) -> f64 {
    const DEFAULT_HALF_EXTENT_MM: f64 = 25.0;
    let Some(bbox) = bbox.filter(|b| b.is_valid()) else {
        return DEFAULT_HALF_EXTENT_MM;
    };
    let max_span = (0..3)
        .map(|i| (bbox.max[i] - bbox.min[i]).abs())
        .fold(0.0_f64, f64::max);
    if max_span.is_finite() && max_span > 1e-6 {
        (max_span * 0.65).clamp(10.0, 500.0)
    } else {
        DEFAULT_HALF_EXTENT_MM
    }
}

fn build_datum_overlay(
    graph: &CanonicalGraph,
    report: &GraphEvalReport,
    bbox: Option<&BBox3>,
) -> Option<DatumOverlay3D> {
    const MAX_DATUM_ARRAY_OVERLAY_MARKERS: usize = 2_048;

    let node_name = |node_id: &NodeId| {
        graph
            .nodes
            .get(&node_id.0)
            .map(|node| node.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| node_id.0.clone())
    };
    let half_extent_mm = datum_plane_half_extent(bbox);

    let mut frames: Vec<DatumFrameOverlay> = report
        .datum_frames
        .iter()
        .map(|(id, frame)| DatumFrameOverlay {
            node_id: id.0.clone(),
            name: node_name(id),
            origin_mm: frame.origin,
            x_axis: frame.x_axis,
            y_axis: frame.y_axis,
            z_axis: frame.z_axis,
        })
        .collect();
    let planes = report
        .datum_planes
        .iter()
        .map(|(id, plane)| DatumPlaneOverlay {
            node_id: id.0.clone(),
            name: node_name(id),
            origin_mm: plane.origin,
            x_axis: plane.x_axis,
            y_axis: plane.y_axis,
            normal: plane.z_axis,
            half_extent_mm,
        })
        .collect();
    let mut points: Vec<DatumPointOverlay> = report
        .datum_points
        .iter()
        .map(|(id, pos)| DatumPointOverlay {
            node_id: id.0.clone(),
            name: node_name(id),
            position_mm: *pos,
        })
        .collect();

    if !report.output_datum_arrays.is_empty() {
        let mut remaining_budget = MAX_DATUM_ARRAY_OVERLAY_MARKERS;
        let array_count = report.output_datum_arrays.len();
        for (idx_array, (id, array)) in report.output_datum_arrays.iter().enumerate() {
            if remaining_budget == 0 || array.total_count == 0 {
                break;
            }
            let share = (remaining_budget / (array_count - idx_array)).max(1);
            let total = array.total_count;
            let sample_count = (total.min(share as u64)) as usize;
            let base_name = node_name(id);
            for k in 0..sample_count {
                let sample_idx = if total <= share as u64 || sample_count <= 1 {
                    k as u64
                } else {
                    ((k as u128 * (total as u128 - 1)) / (sample_count as u128 - 1)) as u64
                };
                match &array.seed {
                    crate::instanced_pattern::DatumArraySeed::Point(_) => {
                        if let Some(pos) = array.point_at(sample_idx) {
                            points.push(DatumPointOverlay {
                                node_id: format!("{}#{sample_idx}", id.0),
                                name: format!("{base_name} [{sample_idx}]"),
                                position_mm: pos,
                            });
                        }
                    }
                    crate::instanced_pattern::DatumArraySeed::Frame(_) => {
                        if let Some(frame) = array.frame_at(sample_idx) {
                            frames.push(DatumFrameOverlay {
                                node_id: format!("{}#{sample_idx}", id.0),
                                name: format!("{base_name} [{sample_idx}]"),
                                origin_mm: frame.origin,
                                x_axis: frame.x_axis,
                                y_axis: frame.y_axis,
                                z_axis: frame.z_axis,
                            });
                        }
                    }
                }
            }
            remaining_budget = remaining_budget.saturating_sub(sample_count);
        }
    }

    let curves = report
        .curves_3d
        .iter()
        .map(|(id, curve)| Curve3DOverlay {
            node_id: id.0.clone(),
            name: node_name(id),
            closed: curve.is_closed(),
            points_mm: curve.sampled_points().to_vec(),
            start_tangent: curve.start_tangent(),
            arc_length_mm: curve.arc_length_mm(),
        })
        .collect();

    let overlay = DatumOverlay3D {
        frames,
        planes,
        points,
        curves,
    };
    (!overlay.is_empty()).then_some(overlay)
}

fn build_graph_scene_mesh(
    graph: &CanonicalGraph,
    solid: &SolidShape,
    report: &GraphEvalReport,
    bbox: Option<&BBox3>,
) -> SceneMeshPayload {
    let mut mesh = build_scene_mesh_with_pmi(solid, Vec::new(), report.pmi_3d.clone());
    let mut owners = HashMap::new();
    for node in graph.nodes.values() {
        if let Some(span) = source_node_span(node) {
            owners
                .entry(span)
                .and_modify(|owner| *owner = None)
                .or_insert(Some(&node.id.0));
        }
    }
    // Some part instances share a source span; never guess between those graph nodes.
    let entities = mesh
        .faces
        .iter()
        .map(|face| (&face.face_id, face.ast_span))
        .chain(mesh.edges.iter().map(|edge| (&edge.edge_id, edge.ast_span)));
    for (id, span) in entities {
        if let Some(Some(owner)) = owners.get(&span) {
            mesh.topo_node_ids.insert(id.clone(), (*owner).clone());
        }
    }
    mesh.datum_overlay = build_datum_overlay(graph, report, bbox);
    mesh
}

/// Convert a `GraphEvaluator` evaluation report into the standard `EvaluationOutput`
/// shared by `cad-cli` and the Tauri desktop host.
pub fn graph_report_to_evaluation_output(
    graph: &CanonicalGraph,
    report: GraphEvalReport,
    kernel: &dyn GeometryKernel,
    compile_time_ms: f64,
) -> EvaluationOutput {
    let mut diagnostics = Vec::new();
    for (node_id, nr) in &report.node_reports {
        if let NodeState::FailedWithRollback { reason, .. } = &nr.status {
            let code = nr
                .detail
                .as_ref()
                .map(|d| d.code.clone())
                .unwrap_or_else(|| "E207_INVALID_FEATURE".to_owned());
            let detail = nr.error.as_deref().unwrap_or(reason);
            let message = format!("node `{}`: {detail}", node_id.0);
            let kind = graph.nodes.get(&node_id.0).map(|node| &node.kind);
            let key = match (code.as_str(), kind) {
                ("E507_UNSUPPORTED_MIXED_BOOLEAN", _)
                | (_, Some(NodeKind::BooleanUnion | NodeKind::BooleanSubtract | NodeKind::BooleanIntersect)) => {
                    Some("diag.e201.boolean_failed")
                }
                (_, Some(NodeKind::ImportAsset)) => Some("diag.e203.import_failed"),
                ("R012_KERNEL_NATIVE", _) => Some("diag.e202.kernel_error"),
                _ => None,
            };
            let diagnostic = Diagnostic::new(code, Severity::Error, message, Span::default());
            diagnostics.push(match key {
                Some(key) => diagnostic.with_message_detail(key),
                None => diagnostic,
            });
        }
    }
    for warnings in report.warnings.values() {
        for warn in warnings {
            diagnostics.push(Diagnostic::new(
                warn.code.clone(),
                Severity::Warning,
                warn.message.clone(),
                Span::default(),
            ));
        }
    }

    let is_assembly = graph.outputs.iter().any(|id| {
        graph
            .nodes
            .get(&id.0)
            .is_some_and(|node| node.kind == NodeKind::AssemblyComponent)
    });

    if is_assembly {
        let mut asm_solid = SolidShape::empty(&graph.graph_id);
        asm_solid.exact_brep = !graph.outputs.is_empty();
        let mut csg_items = Vec::with_capacity(graph.outputs.len());
        let mut component_solids = HashMap::new();
        let mut has_non_analytic = false;
        let mut has_preview = false;
        let mut has_other_failure = false;
        let mut grouped = CheckReport {
            watertight: !graph.outputs.is_empty(),
            volume_mm3: 0.0,
            surface_area_mm2: 0.0,
            bbox_mm: BBox3::empty(),
            face_count: 0,
            edge_count: 0,
            open_edge_count: 0,
            issues: Vec::new(),
        };

        for (idx, out_id) in graph.outputs.iter().enumerate() {
            let (Some(mut local_solid), Some(mut placed)) = (
                report.local_component_solids.get(out_id).cloned(),
                report.component_solids.get(out_id).cloned(),
            ) else {
                has_other_failure = true;
                asm_solid.exact_brep = false;
                grouped.watertight = false;
                continue;
            };
            let part_name = report
                .component_part_names
                .get(out_id)
                .filter(|name| !name.is_empty())
                .cloned()
                .or_else(|| {
                    (!local_solid.part_name.is_empty()).then(|| local_solid.part_name.clone())
                })
                .unwrap_or_else(|| out_id.0.clone());
            let (origin, rotation_deg) = report
                .component_poses
                .get(out_id)
                .copied()
                .unwrap_or(([0.0; 3], [0.0; 3]));
            local_solid.part_name = part_name.clone();
            let cid = format!("comp_{idx}_{part_name}");
            let preview = is_imported_preview(&local_solid);
            has_non_analytic |= !matches!(local_solid.payload, KernelPayload::Analytic);
            has_preview |= preview;
            component_solids.insert(cid.clone(), local_solid);
            for f in &mut placed.faces {
                f.component_id = Some(cid.clone());
            }
            for e in &mut placed.edges {
                e.component_id = Some(cid.clone());
            }
            let mut chk = kernel.check_solid(&placed);
            if matches!(placed.payload, KernelPayload::TriMesh) {
                let mut bounds = BBox3::empty();
                for point in placed
                    .faces
                    .iter()
                    .flat_map(|f| f.vertices.as_chunks::<3>().0)
                {
                    bounds.expand_point(*point);
                }
                chk.bbox_mm = bounds;
            }
            grouped.watertight &= chk.watertight;
            grouped.volume_mm3 += chk.volume_mm3;
            grouped.surface_area_mm2 += chk.surface_area_mm2;
            grouped.bbox_mm = grouped.bbox_mm.union(chk.bbox_mm);
            grouped.face_count += chk.face_count;
            grouped.edge_count += chk.edge_count;
            grouped.open_edge_count += chk.open_edge_count;
            grouped
                .issues
                .extend(chk.issues.iter().map(|issue| format!("{cid}: {issue}")));
            if !chk.watertight && !preview {
                asm_solid.exact_brep = false;
                has_other_failure = true;
                diagnostics.push(Diagnostic::new(
                    "E301_NON_WATERTIGHT",
                    Severity::Error,
                    format!(
                        "component `{cid}` failed watertight check: {:?}",
                        chk.issues
                    ),
                    Span::default(),
                ));
            }
            asm_solid.components.push(ComponentMeta {
                component_id: cid,
                part_name,
                origin_mm: origin,
                rotation_deg,
                volume_mm3: chk.volume_mm3,
                bbox_mm: chk.bbox_mm,
            });
            for f in &mut placed.faces {
                f.face_id = format!("comp_{idx}_{}", f.face_id);
            }
            for e in &mut placed.edges {
                e.edge_id = format!("comp_{idx}_{}", e.edge_id);
            }
            csg_items.push(placed.csg);
            asm_solid.faces.extend(placed.faces);
            asm_solid.edges.extend(placed.edges);
            asm_solid.pmi.extend(placed.pmi);
            asm_solid.exact_brep &= placed.exact_brep
                && !preview
                && !matches!(placed.payload, KernelPayload::TriMesh);
        }
        asm_solid.csg = CsgNode::Union(csg_items);
        let (check_report, preview_only) = if has_non_analytic {
            (grouped, has_preview && !has_other_failure)
        } else {
            let chk = kernel.check_solid(&asm_solid);
            (chk, false)
        };
        if !check_report.watertight && !preview_only {
            diagnostics.push(Diagnostic::new(
                "E301_NON_WATERTIGHT",
                Severity::Error,
                format!(
                    "solid `{}` failed watertight check: {:?}",
                    graph.graph_id, check_report.issues
                ),
                Span::default(),
            ));
        }
        let status_ok = !diagnostics.iter().any(|d| d.severity == Severity::Error);
        let scene_mesh = build_graph_scene_mesh(graph, &asm_solid, &report, Some(&check_report.bbox_mm));
        let has_occt = component_solids
            .values()
            .any(|s| matches!(s.payload, KernelPayload::Occt(_)));
        let has_non_occt = component_solids
            .values()
            .any(|s| !matches!(s.payload, KernelPayload::Occt(_)));
        let kernel_backend = if has_occt && has_non_occt {
            "mixed-assembly"
        } else {
            kernel.backend_name()
        };
        return EvaluationOutput {
            status_ok,
            part_name: graph.graph_id.clone(),
            is_assembly: true,
            diagnostics,
            check_report,
            solid: asm_solid,
            component_solids,
            scene_mesh,
            compile_time_ms,
            kernel_backend: kernel_backend.to_owned(),
        };
    }

    let (terminal_ids, terminal_pattern_ids) = report.terminal_solid_and_pattern_ids(graph);
    let extra_meshes = collect_mesh_track_outputs(graph, &report);
    if !terminal_pattern_ids.is_empty() && terminal_ids.is_empty() && extra_meshes.is_empty() {
        return evaluation_output_from_instanced_patterns(
            graph,
            &report,
            &terminal_pattern_ids,
            diagnostics,
            kernel,
            compile_time_ms,
        );
    }
    let total_outputs = terminal_ids.len() + terminal_pattern_ids.len() + extra_meshes.len();
    if total_outputs > 1 {
        return evaluation_output_from_finished_solids(
            graph,
            &report,
            &terminal_ids,
            &terminal_pattern_ids,
            &extra_meshes,
            diagnostics,
            kernel,
            compile_time_ms,
        );
    }

    let (mut solid, check_report, is_mesh_track) = if let Some((out_id, solid)) = terminal_ids
        .first()
        .and_then(|id| report.output_solids.get(id).map(|s| (id, s.clone())))
    {
        let check_report = report
            .output_checks
            .get(out_id)
            .cloned()
            .unwrap_or_else(|| kernel.check_solid(&solid));
        (solid, check_report, false)
    } else if let Some(mesh_out) = extra_meshes.into_iter().next() {
        (mesh_out.solid, mesh_out.check_report, true)
    } else {
        if !diagnostics.iter().any(|d| d.severity == Severity::Error) {
            diagnostics.push(Diagnostic::new(
                "E207_INVALID_FEATURE",
                Severity::Error,
                format!(
                    "graph `{}` evaluation produced no output solid",
                    graph.graph_id
                ),
                Span::default(),
            ));
        }
        let empty = SolidShape::empty(&graph.graph_id);
        let chk = kernel.check_solid(&empty);
        let mut scene_mesh = build_scene_mesh(&empty, Vec::new());
        scene_mesh.datum_overlay = build_datum_overlay(graph, &report, None);
        return EvaluationOutput {
            status_ok: false,
            part_name: graph.graph_id.clone(),
            is_assembly: false,
            diagnostics,
            check_report: CheckReport {
                watertight: false,
                volume_mm3: 0.0,
                surface_area_mm2: 0.0,
                bbox_mm: BBox3::default(),
                face_count: 0,
                edge_count: 0,
                open_edge_count: 0,
                issues: chk.issues,
            },
            solid: empty,
            component_solids: HashMap::new(),
            scene_mesh,
            compile_time_ms,
            kernel_backend: kernel.backend_name().to_owned(),
        };
    };

    solid.part_name = graph.graph_id.clone();
    let preview_only = !check_report.watertight && (is_mesh_track || is_imported_preview(&solid));
    if !check_report.watertight
        && !preview_only
        && !diagnostics.iter().any(|d| d.code == "E301_NON_WATERTIGHT")
    {
        diagnostics.push(Diagnostic::new(
            "E301_NON_WATERTIGHT",
            Severity::Error,
            format!(
                "solid `{}` failed watertight check: {:?}",
                graph.graph_id, check_report.issues
            ),
            Span::default(),
        ));
    }
    let status_ok = !diagnostics.iter().any(|d| d.severity == Severity::Error);
    let mut scene_mesh = build_graph_scene_mesh(graph, &solid, &report, Some(&check_report.bbox_mm));
    if status_ok && check_report.watertight && !is_mesh_track {
        scene_mesh.hole_offsets = hole_offset_handles(kernel, &solid, Span::default());
    }
    let kernel_backend = match &solid.payload {
        KernelPayload::Occt(_) => "occt-ffi",
        KernelPayload::TriMesh => "triangle-mesh",
        KernelPayload::Analytic => kernel.backend_name(),
    };
    EvaluationOutput {
        status_ok,
        part_name: graph.graph_id.clone(),
        is_assembly: false,
        diagnostics,
        check_report,
        solid,
        component_solids: HashMap::new(),
        scene_mesh,
        compile_time_ms,
        kernel_backend: kernel_backend.to_owned(),
    }
}
