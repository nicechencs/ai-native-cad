use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use cad_api::{CanonicalGraph, NodeId, NodeRecoveryHint};
use cad_evaluator::{
    CoordFrame3D, EvaluatedCurve3D, GraphEvaluator, Mat4, MerkleEvalCache, ProjectEvalInput,
    SheetMetalBodyState, SolveStatus, snapshot_topology_from_solid,
};
use cad_ir::{ComponentSourceSpec, FeatureSpec, KernelFingerprint, NodeKind, NodeState};
use cad_kernel_occt::{BBox3, GeometryKernel, SolidShape};
use cad_topo::TopoSnapshot;

use crate::error::{RuntimeError, log_runtime_error};
use crate::types::SolidDigest;

pub(crate) struct EvalProduct {
    pub(crate) digest: SolidDigest,
    pub(crate) solids: BTreeMap<NodeId, SolidShape>,
    pub(crate) local_component_solids: BTreeMap<NodeId, SolidShape>,
    pub(crate) datum_points: BTreeMap<NodeId, [f64; 3]>,
    pub(crate) datum_frames: BTreeMap<NodeId, CoordFrame3D>,
    pub(crate) datum_planes: BTreeMap<NodeId, CoordFrame3D>,
    pub(crate) curves_3d: BTreeMap<NodeId, EvaluatedCurve3D>,
    pub(crate) sheet_metal_states: BTreeMap<NodeId, SheetMetalBodyState>,
    pub(crate) snapshot: TopoSnapshot,
    pub(crate) facts: EvalFacts,
}

#[derive(Clone, Debug)]
pub(crate) struct EvalFacts {
    pub(crate) failed_ids: BTreeSet<String>,
    pub(crate) node_states: BTreeMap<String, NodeState>,
    pub(crate) recovery_hints: Vec<NodeRecoveryHint>,
    pub(crate) experimental: bool,
    pub(crate) fea_declared: bool,
    pub(crate) sketches: Vec<SketchFact>,
    pub(crate) component_poses: BTreeMap<NodeId, Mat4>,
    pub(crate) mates_converged: Option<bool>,
    pub(crate) conflicting_mates: Vec<String>,
    pub(crate) unsatisfied_mates: usize,
    pub(crate) total_mates: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct SketchFact {
    pub(crate) node_id: String,
    pub(crate) status: SolveStatus,
    pub(crate) remaining_dof: i64,
}

pub(crate) fn evaluate_graph_with_cache(
    kernel: &dyn GeometryKernel,
    kernel_fingerprint: &KernelFingerprint,
    merkle_cache: &Arc<MerkleEvalCache>,
    input: &ProjectEvalInput<'_>,
    cancel: &[&AtomicBool],
) -> Result<EvalProduct, RuntimeError> {
    let started = Instant::now();
    let is_cancelled = || cancel.iter().any(|flag| flag.load(Ordering::SeqCst));
    let res = if is_cancelled() {
        Err(RuntimeError::Cancelled)
    } else {
        let result = cad_kernel_occt::with_occt_cancel_flags(cancel, || {
            evaluate_graph_with_cache_inner(kernel, kernel_fingerprint, merkle_cache, input)
        });
        if is_cancelled() {
            Err(RuntimeError::Cancelled)
        } else {
            result
        }
    };
    let duration_ms = started.elapsed().as_millis() as u64;
    if let Err(err) = &res {
        log_runtime_error(
            "cad-runtime.eval",
            "evaluate_graph",
            input.parent_container,
            duration_ms,
            err,
        );
    }
    res
}

fn evaluate_graph_with_cache_inner(
    kernel: &dyn GeometryKernel,
    kernel_fingerprint: &KernelFingerprint,
    merkle_cache: &Arc<MerkleEvalCache>,
    input: &ProjectEvalInput<'_>,
) -> Result<EvalProduct, RuntimeError> {
    let mut evaluator = GraphEvaluator::with_shared_merkle_cache(kernel, Arc::clone(merkle_cache));
    evaluator.set_kernel_fingerprint(kernel_fingerprint.clone());
    let graph = input.graph;
    let eval_result = evaluator.evaluate_project_input(input);
    let mut candidates = Vec::new();
    let mut terminal_ids: BTreeSet<NodeId> = BTreeSet::new();
    let mut terminal_pattern_ids: BTreeSet<NodeId> = BTreeSet::new();
    if let Ok(ref report) = eval_result {
        // Node failures normally roll back. Propagate native cancellation to the caller
        // even if its flag was reset after the kernel observed it.
        let cancelled = report.node_reports.values().any(|node| {
            node.error
                .as_ref()
                .is_some_and(|error| error.contains("operation cancelled"))
                || node
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.message.contains("operation cancelled"))
        });
        if cancelled {
            return Err(RuntimeError::Cancelled);
        }
        let (solids, patterns) = report.terminal_solid_and_pattern_ids(graph);
        for id in solids {
            let Some(solid) = report.output_solids.get(&id) else {
                continue;
            };
            terminal_ids.insert(id.clone());
            let cached = evaluator
                .cache()
                .get(&id)
                .and_then(|snapshot| snapshot.topo_snapshot.clone())
                .filter(|snapshot| !snapshot.candidates.is_empty());
            let snapshot = cached.unwrap_or_else(|| snapshot_topology_from_solid(&id, solid));
            candidates.extend(snapshot.candidates);
        }
        for id in patterns {
            terminal_pattern_ids.insert(id);
        }
    }
    let report = eval_result.map_err(|err| RuntimeError::Eval(err.to_string()))?;
    let (imp_count, imp_volume, imp_bbox) = report.implicit_output_summary();
    let has_terminal_selection =
        imp_count > 0 || !terminal_ids.is_empty() || !terminal_pattern_ids.is_empty();
    let mut volume = 0.0;
    let mut bbox = BBox3::empty();
    let mut output_count = 0usize;
    for (id, solid) in &report.output_solids {
        if has_terminal_selection && !terminal_ids.contains(id) {
            continue;
        }
        output_count += 1;
        let computed;
        let check = if let Some(check) = report.output_checks.get(id) {
            check
        } else {
            computed = kernel.check_solid(solid);
            &computed
        };
        volume += check.volume_mm3;
        bbox = bbox.union(check.bbox_mm);
    }
    for (id, pat) in &report.output_instanced_patterns {
        if has_terminal_selection && !terminal_pattern_ids.contains(id) {
            continue;
        }
        output_count += 1;
        volume += pat
            .total_volume_mm3
            .unwrap_or_else(|| pat.prototype_check.volume_mm3 * pat.total_instances as f64);
        bbox = bbox.union(pat.total_bbox_mm);
    }
    output_count += imp_count;
    volume += imp_volume;
    bbox = bbox.union(imp_bbox);
    let (bbox_min, bbox_max) = if bbox.is_valid() {
        (bbox.min, bbox.max)
    } else {
        ([0.0; 3], [0.0; 3])
    };
    let valid_nodes = report
        .node_reports
        .values()
        .filter(|item| item.status == NodeState::Valid)
        .count();
    let digest = SolidDigest {
        output_count,
        valid_nodes,
        total_volume_mm3: volume,
        bbox_min,
        bbox_max,
        cache_hits: report.cache_hits,
        cache_misses: report.cache_misses,
        recomputed_nodes: report.recomputed_nodes,
    };
    let failed_ids = report
        .node_reports
        .iter()
        .filter(|(id, item)| {
            matches!(item.status, NodeState::FailedWithRollback { .. })
                && !graph.nodes.get(id.0.as_str()).is_some_and(|node| {
                    match node.try_feature_spec() {
                        Ok(
                            FeatureSpec::DesignAssertion { .. } | FeatureSpec::TagTopology { .. },
                        ) => true,
                        // Gear pairs are audited at L2 from the solved/rest placement.
                        Ok(FeatureSpec::MateConstraint {
                            left,
                            right,
                            mate_kind: cad_ir::MateKindSpec::Gear { .. },
                            ..
                        }) => {
                            item.error.as_deref().is_some_and(|error| {
                                error.contains(
                                    "gear mate kind is not supported by static mate solver",
                                )
                            }) && gear_feature(graph, &left).is_some()
                                && gear_feature(graph, &right).is_some()
                        }
                        _ => false,
                    }
                })
        })
        .map(|(id, _)| id.0.clone())
        .collect();
    let experimental = graph.nodes.values().any(|node| is_experimental(&node.kind))
        || report.has_experimental_outputs();
    let fea_declared = graph
        .nodes
        .values()
        .any(|node| matches!(node.kind, NodeKind::FieldFromFeaBlob));
    let sketches = report
        .sketch_reports
        .iter()
        .map(|(id, summary)| SketchFact {
            node_id: id.0.clone(),
            status: summary.status,
            remaining_dof: summary.remaining_dof,
        })
        .collect();
    let mates_converged = report
        .assembly_solve_report
        .as_ref()
        .map(|solve| solve.converged);
    let conflicting_mates = report
        .assembly_solve_report
        .as_ref()
        .map(|solve| solve.conflicting_mates.clone())
        .unwrap_or_default();
    let total_mates = report
        .output_solids
        .values()
        .map(|solid| solid.mates.len())
        .sum();
    let unsatisfied_mates = report
        .output_solids
        .values()
        .flat_map(|solid| solid.mates.iter())
        .filter(|mate| !mate.satisfied)
        .count();
    let node_states = report
        .node_reports
        .iter()
        .map(|(id, item)| (id.0.clone(), item.status.clone()))
        .collect();
    let recovery_hints = report
        .node_reports
        .iter()
        .filter_map(|(id, item)| {
            item.recovery_hint.as_ref().and_then(|hint| {
                serde_json::to_value(hint).ok().map(|value| NodeRecoveryHint {
                    node_id: id.clone(),
                    hint: value,
                })
            })
        })
        .collect();
    Ok(EvalProduct {
        digest,
        solids: report.output_solids,
        local_component_solids: report.local_component_solids,
        datum_points: report.datum_points,
        datum_frames: report.datum_frames,
        datum_planes: report.datum_planes,
        curves_3d: report.curves_3d,
        sheet_metal_states: report.sheet_metal_states,
        snapshot: TopoSnapshot::new(candidates),
        facts: EvalFacts {
            failed_ids,
            node_states,
            recovery_hints,
            experimental,
            fea_declared,
            sketches,
            component_poses: report
                .component_poses
                .into_iter()
                .map(|(id, (origin, rotation))| (id, Mat4::from_pose(origin, rotation)))
                .collect(),
            mates_converged,
            conflicting_mates,
            unsatisfied_mates,
            total_mates,
        },
    })
}

/// Follow component sources and operations that preserve the gear axis and pitch geometry.
pub(crate) fn gear_feature(
    graph: &CanonicalGraph,
    start: &NodeId,
) -> Option<(NodeId, FeatureSpec)> {
    let mut id = start.clone();
    let mut visited = BTreeSet::new();
    while visited.insert(id.clone()) {
        let node = graph.nodes.get(&id.0)?;
        if node.state == NodeState::Suppressed {
            return None;
        }
        match node.try_feature_spec().ok()? {
            spec @ (FeatureSpec::SpurGear { .. } | FeatureSpec::HelicalGear { .. }) => {
                return Some((id, spec));
            }
            FeatureSpec::ComponentInstance {
                source: ComponentSourceSpec::LocalNode { node_id },
                ..
            } => id = node_id,
            FeatureSpec::KeywayBore { solid, .. } => id = solid,
            _ => return None,
        }
    }
    None
}

fn is_experimental(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::SubDFromBlob
            | NodeKind::SubDToNurbs
            | NodeKind::FieldTpms { .. }
            | NodeKind::FieldSdf
            | NodeKind::ImplicitSmoothBlend
            | NodeKind::ImplicitLatticeInfill
    )
}
