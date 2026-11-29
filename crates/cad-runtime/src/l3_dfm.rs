//! L3 manufacturability, Keep-Out, multi-body interference, and voxel FEA gate.
//!
//! Bridges evaluated `SolidShape` terminal bodies and `DesignContract` constraints
//! into `cad-gpu-compute`'s ROI-rebased LBVH / ray-beam DFM gate and H8 voxel
//! FEA solver, emitting deterministic `VerificationCheck` entries with
//! structured machine-readable repair hints.

use std::collections::{BTreeMap, BTreeSet};

use cad_api::{CanonicalGraph, DesignContract, NodeId, inspect_document_summary};
use cad_gpu_compute::{
    Aabb3, DfmAnalysisRequest, DfmConfig, DfmGateSummary, DfmRepairHint, DfmRepairKind,
    GpuComputeBackend, KeepOutShape, KeepOutZone, TriRef, broadphase_candidate_pairs_with_margin,
    run_dfm_gate,
};
use cad_ir::{
    DesignAssertionKind, DimInput, FeatureSpec, IrValue, KernelIdentity, TriVerdict,
    VerificationCheck, VerificationLayer, resolve_formula_values,
};
use cad_kernel_occt::{
    ExactDistanceExtrema, GeometryKernel, KernelPayload, OcctImportOptions, SolidShape,
};
use serde_json::{Value, json};

const DEFAULT_MIN_WALL_MM: f64 = 0.05;
const DEFAULT_SAMPLES_PER_FACE: usize = 16;

#[derive(Debug, Default)]
struct ContractDfmRequirements {
    min_wall_thickness_mm: f64,
    min_draft_angle_deg: f64,
    pull_dir: [f64; 3],
    tool_axes: Vec<[f64; 3]>,
    keep_out_zones: Vec<KeepOutZone>,
    keep_out_parse_error: Option<String>,
    min_clearance_mm: Option<f64>,
    manufacturing_method: Option<String>,
    dfm_parse_errors: Vec<(String, String)>,
    unverified_dfm_subkeys: Vec<String>,
    has_dfm_constraints_attr: bool,
}

pub(crate) struct L3ChecksOutput {
    pub(crate) checks: Vec<VerificationCheck>,
    pub(crate) verified_attrs: BTreeSet<String>,
    pub(crate) unverified_subkeys: Vec<String>,
}

impl ContractDfmRequirements {
    fn uses_two_mold_halves(&self) -> bool {
        self.manufacturing_method.as_deref().is_some_and(|method| {
            let method = method.to_ascii_uppercase();
            method.contains("MOLD") || method.contains("CAST")
        })
    }
}

/// Evaluates all L3 manufacturability, Keep-Out, multi-body interference, and
/// H8 voxel FEA structural checks for the terminal solids of `graph`.
pub(crate) fn evaluate_l3_checks(
    graph: &CanonicalGraph,
    terminal_solids: &[(&NodeId, &SolidShape)],
    fea_blob_declared: bool,
    kernel: &dyn GeometryKernel,
    kernel_identity: &KernelIdentity,
) -> L3ChecksOutput {
    let summary = inspect_document_summary(graph);
    let design_contract = summary.design_contract.as_ref();
    let req = extract_requirements(graph, design_contract);
    let mut checks = Vec::new();
    let mut verified_attrs = BTreeSet::new();
    let unverified_subkeys = req.unverified_dfm_subkeys.clone();

    if terminal_solids.is_empty() {
        if let Some(fea_check) =
            crate::l3_fea::evaluate_design_contract_fea(design_contract, &[], fea_blob_declared)
        {
            checks.push(fea_check);
        }
        checks.push(
            VerificationCheck::new(
                "L3_DFM",
                VerificationLayer::L3ManufacturabilityPhysics,
                TriVerdict::Unknown,
                "no evaluated solid for L3 ray-beam DFM",
            )
            .with_evidence("min_wall_mm", req.min_wall_thickness_mm),
        );
        if let Some(ref parse_err) = req.keep_out_parse_error {
            checks.push(
                VerificationCheck::new(
                    "L3_KEEPOUT",
                    VerificationLayer::L3ManufacturabilityPhysics,
                    TriVerdict::Unknown,
                    format!("declared keep_out_zones could not be parsed: {parse_err}"),
                )
                .with_evidence("parse_error", parse_err.clone()),
            );
        } else if !req.keep_out_zones.is_empty() {
            checks.push(
                VerificationCheck::new(
                    "L3_KEEPOUT",
                    VerificationLayer::L3ManufacturabilityPhysics,
                    TriVerdict::Unknown,
                    "no evaluated solid for L3 Keep-Out check",
                )
                .with_evidence("checked_zone_count", req.keep_out_zones.len() as u64),
            );
        }
        return L3ChecksOutput {
            checks,
            verified_attrs,
            unverified_subkeys,
        };
    }

    let (triangles, face_labels, instance_labels) = build_triangle_scene(terminal_solids);
    if triangles.is_empty() {
        if let Some(fea_check) =
            crate::l3_fea::evaluate_design_contract_fea(design_contract, &[], fea_blob_declared)
        {
            checks.push(fea_check);
        }
        checks.push(
            VerificationCheck::new(
                "L3_DFM",
                VerificationLayer::L3ManufacturabilityPhysics,
                TriVerdict::Unknown,
                "evaluated solids have no non-degenerate triangles for L3 ray-beam DFM",
            )
            .with_evidence("min_wall_mm", req.min_wall_thickness_mm),
        );
        if let Some(ref parse_err) = req.keep_out_parse_error {
            checks.push(
                VerificationCheck::new(
                    "L3_KEEPOUT",
                    VerificationLayer::L3ManufacturabilityPhysics,
                    TriVerdict::Unknown,
                    format!("declared keep_out_zones could not be parsed: {parse_err}"),
                )
                .with_evidence("parse_error", parse_err.clone()),
            );
        } else if !req.keep_out_zones.is_empty() {
            checks.push(
                VerificationCheck::new(
                    "L3_KEEPOUT",
                    VerificationLayer::L3ManufacturabilityPhysics,
                    TriVerdict::Unknown,
                    "evaluated solids have no non-degenerate triangles for L3 Keep-Out check",
                )
                .with_evidence("checked_zone_count", req.keep_out_zones.len() as u64),
            );
        }
        if terminal_solids.len() >= 2 || req.min_clearance_mm.is_some() {
            checks.push(build_interference_check(
                terminal_solids,
                None,
                req.min_clearance_mm.unwrap_or(0.0),
                kernel,
                kernel_identity,
            ));
        }
        return L3ChecksOutput {
            checks,
            verified_attrs,
            unverified_subkeys,
        };
    }

    if let Some(fea_check) =
        crate::l3_fea::evaluate_design_contract_fea(design_contract, &triangles, fea_blob_declared)
    {
        if fea_check.status != TriVerdict::Unknown {
            for key in [
                "fea_config",
                "structural_fea",
                "min_safety_factor",
                "max_allowable_von_mises_mpa",
                "allowable_stress_mpa",
                "fea_max_voxels_per_axis",
                "max_voxels_per_axis",
                "constraints",
                "fixed_supports",
                "boundary_conditions",
                "loads",
                "fea_required",
            ] {
                verified_attrs.insert(key.to_owned());
            }
        }
        checks.push(fea_check);
    }

    let config = DfmConfig {
        min_wall_thickness_mm: req.min_wall_thickness_mm,
        min_draft_angle_deg: req.min_draft_angle_deg,
        pull_dir: req.pull_dir,
        tool_axes: req.tool_axes.clone(),
        samples_per_face: DEFAULT_SAMPLES_PER_FACE,
    };
    let mut request = DfmAnalysisRequest::new(triangles, config)
        .with_keep_out_zones(req.keep_out_zones.clone())
        .with_face_labels(face_labels)
        .with_instance_labels(instance_labels);
    if let Some(clearance) = req.min_clearance_mm {
        request = request.with_min_clearance_mm(clearance);
    } else {
        request.check_multi_body_interference = terminal_solids.len() >= 2;
    }

    let summary = if req.uses_two_mold_halves() {
        GpuComputeBackend::shared_auto().evaluate_rolling_sphere_dfm_gate(&request)
    } else {
        run_dfm_gate(&request)
    };
    let dfm_check = build_dfm_check(&summary, &req);
    let dfm_decisive = dfm_check.status != TriVerdict::Unknown;
    if dfm_decisive {
        let has_err = |k: &str| req.dfm_parse_errors.iter().any(|(err_k, _)| err_k == k);
        for key in [
            "min_wall_thickness_mm",
            "min_wall_mm",
            "min_draft_angle_deg",
            "pull_dir",
            "accessible_axes",
            "tool_axes",
        ] {
            if !has_err(key) {
                verified_attrs.insert(key.to_owned());
            }
        }
        if req.has_dfm_constraints_attr
            && req.unverified_dfm_subkeys.is_empty()
            && !has_err("dfm_constraints")
            && !has_err("min_wall_thickness_mm")
            && !has_err("min_wall_mm")
            && !has_err("min_draft_angle_deg")
            && !has_err("pull_dir")
            && !has_err("accessible_axes")
            && !has_err("tool_axes")
            && !has_err("min_clearance_mm")
        {
            verified_attrs.insert("dfm_constraints".to_owned());
        }
    }
    checks.push(dfm_check);

    if let Some(ref parse_err) = req.keep_out_parse_error {
        checks.push(
            VerificationCheck::new(
                "L3_KEEPOUT",
                VerificationLayer::L3ManufacturabilityPhysics,
                TriVerdict::Unknown,
                format!("declared keep_out_zones could not be parsed: {parse_err}"),
            )
            .with_evidence("parse_error", parse_err.clone()),
        );
    } else if !req.keep_out_zones.is_empty() {
        let keepout_check = build_keepout_check(&summary, req.keep_out_zones.len());
        if keepout_check.status != TriVerdict::Unknown {
            verified_attrs.insert("keep_out_zones".to_owned());
        }
        checks.push(keepout_check);
    } else if design_contract.is_some_and(|c| c.attributes.contains_key("keep_out_zones")) {
        verified_attrs.insert("keep_out_zones".to_owned());
    }

    if terminal_solids.len() >= 2 || req.min_clearance_mm.is_some() {
        let interference_check = build_interference_check(
            terminal_solids,
            Some((&summary, &request.triangles)),
            req.min_clearance_mm.unwrap_or(0.0),
            kernel,
            kernel_identity,
        );
        if interference_check.status != TriVerdict::Unknown
            && !req
                .dfm_parse_errors
                .iter()
                .any(|(err_k, _)| err_k == "min_clearance_mm")
        {
            verified_attrs.insert("min_clearance_mm".to_owned());
        }
        checks.push(interference_check);
    }

    L3ChecksOutput {
        checks,
        verified_attrs,
        unverified_subkeys,
    }
}

/// Evaluates an explicit `L2_MIN_WALL` assertion using the ROI-rebased ray-beam
/// DFM gate and returns `(status, message, summary)` for structured evidence.
pub(crate) fn evaluate_min_wall_check(
    terminal_solids: &[(&NodeId, &SolidShape)],
    min_wall_mm: f64,
) -> (TriVerdict, String, Option<DfmGateSummary>) {
    if terminal_solids.is_empty() {
        return (
            TriVerdict::Unknown,
            "no evaluated solid for DFM".to_owned(),
            None,
        );
    }
    let (triangles, face_labels, instance_labels) = build_triangle_scene(terminal_solids);
    if triangles.is_empty() {
        return (
            TriVerdict::Unknown,
            "evaluated solids have no triangles for DFM".to_owned(),
            None,
        );
    }
    let config = DfmConfig {
        min_wall_thickness_mm: min_wall_mm,
        min_draft_angle_deg: 0.0,
        pull_dir: [0.0, 0.0, 0.0],
        tool_axes: Vec::new(),
        samples_per_face: DEFAULT_SAMPLES_PER_FACE,
    };
    let mut request = DfmAnalysisRequest::new(triangles, config)
        .with_face_labels(face_labels)
        .with_instance_labels(instance_labels);
    request.check_multi_body_interference = false;

    let summary = run_dfm_gate(&request);
    if summary.thin_wall_face_count > 0 {
        let measured = summary
            .min_measured_wall_mm
            .map(|v| format!(" (min measured {v:.4} mm)"))
            .unwrap_or_default();
        (
            TriVerdict::Fail,
            format!(
                "ray-beam DFM found {} thin-wall face violation(s) below {min_wall_mm} mm{measured}",
                summary.thin_wall_face_count
            ),
            Some(summary),
        )
    } else if summary.face_count > 0 {
        (
            TriVerdict::Pass,
            format!("ray-beam DFM is clear at {min_wall_mm} mm"),
            Some(summary),
        )
    } else {
        (
            TriVerdict::Unknown,
            "evaluated solids have no triangles for DFM".to_owned(),
            Some(summary),
        )
    }
}

fn build_dfm_check(summary: &DfmGateSummary, req: &ContractDfmRequirements) -> VerificationCheck {
    let analysis = if req.uses_two_mold_halves() {
        "two-half mold DFM"
    } else {
        "ray-beam DFM"
    };
    let dfm_hints: Vec<&DfmRepairHint> = summary
        .repair_hints
        .iter()
        .filter(|hint| {
            matches!(
                hint.kind,
                DfmRepairKind::IncreaseWallThickness
                    | DfmRepairKind::IncreaseDraftAngle
                    | DfmRepairKind::ImproveToolAccessibility
            )
        })
        .collect();

    let (status, message) = if summary.face_count == 0 {
        (
            TriVerdict::Unknown,
            format!("{analysis} had no non-degenerate faces to evaluate"),
        )
    } else if !summary.dfm_report.is_clear() {
        let mut reasons = Vec::new();
        if summary.thin_wall_face_count > 0 {
            let min_str = summary
                .min_measured_wall_mm
                .map(|v| format!(" (min {v:.4} mm)"))
                .unwrap_or_default();
            reasons.push(format!(
                "{} thin-wall violation(s) < {:.4} mm{min_str}",
                summary.thin_wall_face_count, req.min_wall_thickness_mm
            ));
        }
        if summary.draft_violation_face_count > 0 {
            reasons.push(format!(
                "{} draft-angle violation(s) < {:.2} deg",
                summary.draft_violation_face_count, req.min_draft_angle_deg
            ));
        }
        if summary.dfm_report.undercut_count > 0 {
            reasons.push(format!(
                "{} undercut sample(s)",
                summary.dfm_report.undercut_count
            ));
        }
        if summary.inaccessible_face_count > 0 {
            reasons.push(format!(
                "{} tool-accessibility violation(s)",
                summary.inaccessible_face_count
            ));
        }
        (
            TriVerdict::Fail,
            format!("{analysis} failed: {}", reasons.join("; ")),
        )
    } else if !req.dfm_parse_errors.is_empty() {
        let details: Vec<String> = req
            .dfm_parse_errors
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        (
            TriVerdict::Unknown,
            format!(
                "{analysis} cannot pass due to invalid DFM constraint attribute(s): {}",
                details.join("; ")
            ),
        )
    } else {
        (
            TriVerdict::Pass,
            format!(
                "{analysis} passed across {} face(s) at min_wall={:.4} mm (backend={})",
                summary.face_count, req.min_wall_thickness_mm, summary.backend
            ),
        )
    };

    let mut check = VerificationCheck::new(
        "L3_DFM",
        VerificationLayer::L3ManufacturabilityPhysics,
        status,
        message,
    )
    .with_evidence("backend", summary.backend.clone())
    .with_evidence("roi_origin_mm", json!(summary.roi_origin_mm))
    .with_evidence("triangle_count", summary.triangle_count as u64)
    .with_evidence("face_count", summary.face_count as u64)
    .with_evidence("min_wall_mm", req.min_wall_thickness_mm)
    .with_evidence("thin_wall_face_count", summary.thin_wall_face_count as u64)
    .with_evidence(
        "draft_violation_face_count",
        summary.draft_violation_face_count as u64,
    )
    .with_evidence(
        "inaccessible_face_count",
        summary.inaccessible_face_count as u64,
    )
    .with_evidence("undercut_count", summary.dfm_report.undercut_count as u64);

    if let Some(thickness) = summary.dfm_report.rolling_sphere_min_thickness_mm {
        check = check.with_evidence("rolling_sphere_min_thickness_mm", thickness);
    }
    if let Some(min_wall) = summary.min_measured_wall_mm {
        check = check.with_evidence("min_measured_wall_mm", min_wall);
    }
    if let Some(min_draft) = summary.min_measured_draft_deg {
        check = check.with_evidence("min_measured_draft_deg", min_draft);
    }
    if let Some(ref method) = req.manufacturing_method {
        check = check.with_evidence("manufacturing_method", method.clone());
    }
    if !dfm_hints.is_empty() {
        check = check.with_evidence("repair_hints", json!(dfm_hints));
    }
    if !req.dfm_parse_errors.is_empty() {
        check = check.with_evidence("parse_errors", json!(req.dfm_parse_errors));
    }
    check
}

fn build_keepout_check(summary: &DfmGateSummary, checked_zone_count: usize) -> VerificationCheck {
    let keepout_hints: Vec<&DfmRepairHint> = summary
        .repair_hints
        .iter()
        .filter(|hint| hint.kind == DfmRepairKind::ClearKeepOutZone)
        .collect();

    if summary.keepout_report.is_clear() {
        VerificationCheck::new(
            "L3_KEEPOUT",
            VerificationLayer::L3ManufacturabilityPhysics,
            TriVerdict::Pass,
            format!("all {checked_zone_count} keep-out zone(s) are clear (exact full-triangle LBVH)"),
        )
        .with_evidence("backend", summary.backend.clone())
        .with_evidence("checked_zone_count", checked_zone_count as u64)
        .with_evidence("violation_count", 0u64)
        .with_evidence("roi_origin_mm", json!(summary.roi_origin_mm))
    } else {
        let zones: Vec<&str> = summary
            .keepout_report
            .violations
            .iter()
            .map(|v| v.zone_id.as_str())
            .collect();
        VerificationCheck::new(
            "L3_KEEPOUT",
            VerificationLayer::L3ManufacturabilityPhysics,
            TriVerdict::Fail,
            format!(
                "keep-out intrusion detected in {} violation(s): [{}]",
                summary.keepout_violation_count,
                zones.join(", ")
            ),
        )
        .with_evidence("backend", summary.backend.clone())
        .with_evidence("checked_zone_count", checked_zone_count as u64)
        .with_evidence("violation_count", summary.keepout_violation_count as u64)
        .with_evidence("violations", json!(summary.keepout_report.violations))
        .with_evidence("repair_hints", json!(keepout_hints))
    }
}

fn build_interference_check(
    solids: &[(&NodeId, &SolidShape)],
    mesh: Option<(&DfmGateSummary, &[TriRef])>,
    min_clearance_mm: f64,
    kernel: &dyn GeometryKernel,
    kernel_identity: &KernelIdentity,
) -> VerificationCheck {
    let exact_supported = kernel.capabilities().exact_interference && kernel_identity.authoritative;
    let native: BTreeSet<u32> = solids
        .iter()
        .enumerate()
        .filter(|(_, (_, solid))| {
            exact_supported && solid.exact_brep && matches!(solid.payload, KernelPayload::Occt(_))
        })
        .map(|(id, _)| id as u32)
        .collect();
    let mesh_pairs = mesh.map_or(&[][..], |(summary, _)| {
        summary.interference_report.pairs.as_slice()
    });
    let mut candidates = interference_candidates(
        solids,
        mesh.map_or(&[], |(_, triangles)| triangles),
        &native,
        kernel,
        min_clearance_mm,
    );
    candidates.extend(
        mesh_pairs
            .iter()
            .map(|pair| (pair.instance_a, pair.instance_b)),
    );
    let candidate_count = candidates.len();
    candidates.retain(|(a, b)| native.contains(a) && native.contains(b));
    // Even when conservative bounds clear every pair, measure a native pair
    // so that a Pass carries a B-Rep witness.
    if candidates.is_empty() {
        let mut ids = native.iter().copied();
        if let (Some(a), Some(b)) = (ids.next(), ids.next()) {
            candidates.insert((a, b));
        }
    }

    let mut confirmed = BTreeSet::new();
    let mut exact_pairs = Vec::new();
    let mut repair_hints = Vec::new();
    let mut witness: Option<(bool, ExactDistanceExtrema)> = None;
    for &(a, b) in &candidates {
        let (node_a, solid_a) = solids[a as usize];
        let (node_b, solid_b) = solids[b as usize];
        let Ok(Some(result)) = kernel.measure_exact_distance_extrema(solid_a, solid_b) else {
            continue;
        };
        if !result.min_distance_mm.is_finite()
            || result.min_distance_mm < 0.0
            || !result.penetration_volume_mm3.is_finite()
            || result.penetration_volume_mm3 < 0.0
            || !result
                .witness_a_mm
                .into_iter()
                .chain(result.witness_b_mm)
                .all(f64::is_finite)
        {
            continue;
        }
        let failed = result.intersects || result.min_distance_mm < min_clearance_mm;
        confirmed.insert((a, b));
        exact_pairs.push(json!({
            "instance_a": a, "instance_b": b, "node_a": node_a, "node_b": node_b,
            "min_distance_mm": result.min_distance_mm, "intersects": result.intersects,
            "witness_a_mm": result.witness_a_mm, "witness_b_mm": result.witness_b_mm,
            "penetration_volume_mm3": result.penetration_volume_mm3, "exact_confirmed": true,
        }));
        if witness.is_none_or(|(was_failed, previous)| {
            (failed && !was_failed)
                || (failed == was_failed && result.min_distance_mm < previous.min_distance_mm)
        }) {
            witness = Some((failed, result));
        }
        if failed {
            repair_hints.push(json!({
                "kind": DfmRepairKind::ResolveBodyInterference,
                "code": "DFM_BODY_INTERFERENCE",
                "instance_id": a, "instance_a": a, "instance_b": b,
                "node_a": node_a, "node_b": node_b,
                "measured_value": result.min_distance_mm, "required_value": min_clearance_mm,
                "unit": "mm", "recommended_direction": "increase_body_clearance",
                "message": if result.intersects {
                    "Separate or boolean-resolve intersecting bodies."
                } else {
                    "Increase separation to meet the required clearance."
                },
            }));
        }
    }

    let exact_violations = repair_hints.len();
    let mut mesh_violations = Vec::new();
    if let Some((summary, _)) = mesh {
        // The DFM gate emits one interference repair hint per face pair in report order.
        let mesh_hints = summary
            .repair_hints
            .iter()
            .filter(|hint| hint.kind == DfmRepairKind::ResolveBodyInterference);
        for (pair, hint) in mesh_pairs.iter().zip(mesh_hints) {
            if pair.penetrating && !confirmed.contains(&(pair.instance_a, pair.instance_b)) {
                mesh_violations.push(pair);
                repair_hints.push(json!(hint));
            }
        }
    }
    let exact_confirmed =
        native.len() >= 2 && native.len() == solids.len() && confirmed.len() == candidates.len();
    let (status, message) = if exact_violations > 0 || !mesh_violations.is_empty() {
        (
            TriVerdict::Fail,
            format!(
                "interference or insufficient clearance in {exact_violations} exact B-Rep pair(s), with LBVH mesh penetration in {} unconfirmed face pair(s)",
                mesh_violations.len(),
            ),
        )
    } else if exact_confirmed {
        (
            TriVerdict::Pass,
            format!(
                "exact B-Rep interference check passed at required clearance {min_clearance_mm:.4} mm",
            ),
        )
    } else {
        let message = if !exact_supported {
            "analytic mesh broadphase only, no exact B-Rep confirmation"
        } else {
            "incomplete exact B-Rep confirmation: native operands or exact measurements are unavailable"
        };
        (TriVerdict::Unknown, message.to_owned())
    };

    let mut check = VerificationCheck::new(
        "L3_INTERFERENCE",
        VerificationLayer::L3ManufacturabilityPhysics,
        status,
        message,
    )
    .with_evidence("instance_count", solids.len() as u64)
    .with_evidence("min_clearance_mm", min_clearance_mm)
    .with_evidence("candidate_pair_count", candidate_count as u64)
    .with_evidence(
        "pair_count",
        (exact_violations + mesh_violations.len()) as u64,
    )
    .with_evidence("exact_confirmed", exact_confirmed)
    .with_evidence("repair_hints", json!(repair_hints));
    if let Some((summary, _)) = mesh {
        check = check.with_evidence("backend", summary.backend.clone());
    }
    if !mesh_violations.is_empty() {
        check = check.with_evidence("pairs", json!(mesh_violations));
    }
    if let Some((_, result)) = witness {
        check = check
            .with_evidence("min_distance_mm", result.min_distance_mm)
            .with_evidence("intersects", result.intersects)
            .with_evidence("witness_a_mm", json!(result.witness_a_mm))
            .with_evidence("witness_b_mm", json!(result.witness_b_mm))
            .with_evidence("penetration_volume_mm3", result.penetration_volume_mm3)
            .with_evidence("exact_pairs", json!(exact_pairs));
    }
    check
}

fn interference_candidates(
    solids: &[(&NodeId, &SolidShape)],
    triangles: &[TriRef],
    native: &BTreeSet<u32>,
    kernel: &dyn GeometryKernel,
    min_clearance_mm: f64,
) -> BTreeSet<(u32, u32)> {
    let mut bounds = BTreeMap::<u32, Aabb3>::new();
    for tri in triangles {
        let bbox = tri.aabb();
        if bbox.min.into_iter().chain(bbox.max).all(f64::is_finite) {
            let existing = bounds.entry(tri.instance_id).or_insert(bbox);
            for axis in 0..3 {
                existing.min[axis] = existing.min[axis].min(bbox.min[axis]);
                existing.max[axis] = existing.max[axis].max(bbox.max[axis]);
            }
        }
    }
    let mut missing_native_bounds = Vec::new();
    for &id in native {
        let bbox = kernel.check_solid(solids[id as usize].1).bbox_mm;
        if bbox.is_valid() {
            // Native bounds cover curved surfaces even when tessellation is absent or coarse.
            bounds.insert(
                id,
                Aabb3 {
                    min: bbox.min,
                    max: bbox.max,
                },
            );
        } else {
            missing_native_bounds.push(id);
        }
    }
    let chord_tol = OcctImportOptions::default().linear_deflection_mm;
    let body_bounds: Vec<_> = bounds.into_iter().collect();
    let mut candidates: BTreeSet<_> =
        broadphase_candidate_pairs_with_margin(&body_bounds, 2.0 * chord_tol + min_clearance_mm)
            .into_iter()
            .collect();
    for a in missing_native_bounds {
        candidates.extend(
            native
                .iter()
                .filter(|&&b| a != b)
                .map(|&b| (a.min(b), a.max(b))),
        );
    }
    candidates
}

pub(crate) fn build_triangle_scene(
    terminal_solids: &[(&NodeId, &SolidShape)],
) -> (Vec<TriRef>, BTreeMap<u32, String>, BTreeMap<u32, String>) {
    let mut triangles = Vec::new();
    let mut face_labels = BTreeMap::new();
    let mut instance_labels = BTreeMap::new();
    let mut next_slot = 0u32;

    for (instance_idx, (node_id, solid)) in terminal_solids.iter().enumerate() {
        let instance_id = u32::try_from(instance_idx).unwrap_or(u32::MAX);
        instance_labels.insert(instance_id, node_id.0.clone());

        for (face_idx, face) in solid.faces.iter().enumerate() {
            let vertices: Vec<[f64; 3]> = face
                .vertices
                .chunks_exact(3)
                .map(|point| [point[0], point[1], point[2]])
                .collect();
            let mut face_tris = Vec::new();
            for tri in face.indices.chunks_exact(3) {
                let Some(a) = vertices.get(tri[0] as usize).copied() else {
                    continue;
                };
                let Some(b) = vertices.get(tri[1] as usize).copied() else {
                    continue;
                };
                let Some(c) = vertices.get(tri[2] as usize).copied() else {
                    continue;
                };
                if triangle_area(a, b, c) < 1.0e-8 {
                    continue;
                }
                face_tris.push(TriRef {
                    instance_id,
                    face_slot_id: next_slot,
                    a,
                    b,
                    c,
                });
            }
            if !face_tris.is_empty() {
                let label = if let Some(tag) = face.provenance_tags.first() {
                    format!("{}:face_{face_idx}({tag})", node_id.0)
                } else {
                    format!("{}:face_{face_idx}", node_id.0)
                };
                face_labels.insert(next_slot, label);
                triangles.extend(face_tris);
                next_slot = next_slot.saturating_add(1);
            }
        }
    }

    (triangles, face_labels, instance_labels)
}

fn triangle_area(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let cross = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    0.5 * (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt()
}

fn extract_requirements(
    graph: &CanonicalGraph,
    design_contract: Option<&DesignContract>,
) -> ContractDfmRequirements {
    let mut req = ContractDfmRequirements {
        min_wall_thickness_mm: DEFAULT_MIN_WALL_MM,
        ..ContractDfmRequirements::default()
    };

    let mut explicit_min_wall: Option<f64> = declared_assertion_min_wall(graph);
    if let Some(contract) = design_contract {
        apply_design_contract(&mut req, &mut explicit_min_wall, contract);
    }

    if let Some(min_wall) = explicit_min_wall {
        req.min_wall_thickness_mm = min_wall;
    }

    if req.min_draft_angle_deg > 0.0 && req.pull_dir == [0.0, 0.0, 0.0] {
        req.pull_dir = [0.0, 0.0, 1.0];
    } else if req.pull_dir != [0.0, 0.0, 0.0]
        && req.min_draft_angle_deg == 0.0
        && req.uses_two_mold_halves()
    {
        req.min_draft_angle_deg = 1.0;
    }

    req
}

fn apply_design_contract(
    req: &mut ContractDfmRequirements,
    explicit_min_wall: &mut Option<f64>,
    contract: &DesignContract,
) {
    req.manufacturing_method = contract.manufacturing_method.clone();
    let attrs = &contract.attributes;

    // 1. Optional nested `dfm_constraints` JSON object (matches schemas/design-contract.schema.json).
    if let Some(raw_dfm) = attrs.get("dfm_constraints")
        && !raw_dfm.trim().is_empty()
    {
        req.has_dfm_constraints_attr = true;
        match serde_json::from_str::<Value>(raw_dfm) {
            Ok(Value::Object(map)) => {
                for (key, val) in &map {
                    match key.as_str() {
                        "min_wall_thickness_mm" | "min_wall_mm" => {
                            if let Some(mm) = val.as_f64()
                                && mm.is_finite()
                                && mm > 0.0
                            {
                                *explicit_min_wall =
                                    Some(explicit_min_wall.map_or(mm, |cur| cur.max(mm)));
                            } else {
                                req.dfm_parse_errors.push((
                                    key.clone(),
                                    "must be a finite positive number".to_owned(),
                                ));
                            }
                        }
                        "min_draft_angle_deg" => {
                            if let Some(deg) = val.as_f64()
                                && deg.is_finite()
                                && deg >= 0.0
                            {
                                req.min_draft_angle_deg = req.min_draft_angle_deg.max(deg);
                            } else {
                                req.dfm_parse_errors.push((
                                    key.clone(),
                                    "must be a finite non-negative number".to_owned(),
                                ));
                            }
                        }
                        "pull_dir" => {
                            if let Some(pull) = parse_axis_value(val).filter(|a| nonzero_axis(*a)) {
                                req.pull_dir = pull;
                            } else {
                                req.dfm_parse_errors.push((
                                    key.clone(),
                                    "must be a non-zero 3D axis vector or axis token".to_owned(),
                                ));
                            }
                        }
                        "accessible_axes" | "tool_axes" => {
                            if let Some(axes) = parse_axes_value(val)
                                .filter(|list| !list.is_empty() && list.iter().copied().all(nonzero_axis))
                            {
                                req.tool_axes = axes;
                            } else {
                                req.dfm_parse_errors.push((
                                    key.clone(),
                                    "must be a non-empty array of non-zero 3D axes".to_owned(),
                                ));
                            }
                        }
                        "min_clearance_mm" => {
                            if let Some(clearance) = val.as_f64()
                                && clearance.is_finite()
                                && clearance >= 0.0
                            {
                                req.min_clearance_mm =
                                    Some(req.min_clearance_mm.map_or(clearance, |cur| cur.max(clearance)));
                            } else {
                                req.dfm_parse_errors.push((
                                    key.clone(),
                                    "must be a finite non-negative number".to_owned(),
                                ));
                            }
                        }
                        other => {
                            req.unverified_dfm_subkeys
                                .push(format!("dfm_constraints.{other}"));
                        }
                    }
                }
            }
            _ => {
                req.dfm_parse_errors.push((
                    "dfm_constraints".to_owned(),
                    "must be a valid JSON object".to_owned(),
                ));
            }
        }
    } else if attrs.contains_key("dfm_constraints") {
        req.has_dfm_constraints_attr = true;
        req.dfm_parse_errors.push((
            "dfm_constraints".to_owned(),
            "must not be empty".to_owned(),
        ));
    }

    // 2. Direct flat attributes on `DesignContract.attributes`.
    for wall_key in ["min_wall_thickness_mm", "min_wall_mm"] {
        if let Some(raw) = attrs.get(wall_key) {
            if let Some(mm) = raw
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
            {
                *explicit_min_wall = Some(explicit_min_wall.map_or(mm, |cur| cur.max(mm)));
            } else {
                req.dfm_parse_errors.push((
                    wall_key.to_owned(),
                    "must be a finite positive number".to_owned(),
                ));
            }
        }
    }
    if let Some(raw) = attrs.get("min_draft_angle_deg") {
        if let Some(deg) = raw
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
        {
            req.min_draft_angle_deg = req.min_draft_angle_deg.max(deg);
        } else {
            req.dfm_parse_errors.push((
                "min_draft_angle_deg".to_owned(),
                "must be a finite non-negative number".to_owned(),
            ));
        }
    }
    if let Some(raw_pull) = attrs.get("pull_dir") {
        if let Some(axis) = parse_axis_str_or_json(raw_pull).filter(|a| nonzero_axis(*a)) {
            req.pull_dir = axis;
        } else {
            req.dfm_parse_errors.push((
                "pull_dir".to_owned(),
                "must be a non-zero 3D axis vector or axis token".to_owned(),
            ));
        }
    }
    for axes_key in ["accessible_axes", "tool_axes"] {
        if let Some(raw_axes) = attrs.get(axes_key) {
            if let Some(axes) = parse_axes_str_or_json(raw_axes)
                .filter(|list| !list.is_empty() && list.iter().copied().all(nonzero_axis))
            {
                req.tool_axes = axes;
            } else {
                req.dfm_parse_errors.push((
                    axes_key.to_owned(),
                    "must be a non-empty array of non-zero 3D axes".to_owned(),
                ));
            }
        }
    }
    if let Some(raw) = attrs.get("min_clearance_mm") {
        if let Some(clearance) = raw
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
        {
            req.min_clearance_mm =
                Some(req.min_clearance_mm.map_or(clearance, |cur| cur.max(clearance)));
        } else {
            req.dfm_parse_errors.push((
                "min_clearance_mm".to_owned(),
                "must be a finite non-negative number".to_owned(),
            ));
        }
    }

    // 3. Keep-Out zones JSON array.
    if let Some(raw_zones) = attrs.get("keep_out_zones") {
        match parse_keep_out_zones(raw_zones) {
            Ok(zones) => req.keep_out_zones.extend(zones),
            Err(err) => req.keep_out_parse_error = Some(err),
        }
    }
}

fn nonzero_axis(axis: [f64; 3]) -> bool {
    axis.into_iter().all(f64::is_finite) && (axis[0] != 0.0 || axis[1] != 0.0 || axis[2] != 0.0)
}

fn declared_assertion_min_wall(graph: &CanonicalGraph) -> Option<f64> {
    let mut strict = None;
    for node in graph.nodes.values() {
        let Ok(FeatureSpec::DesignAssertion {
            kind: DesignAssertionKind::MinWallThickness { min },
            ..
        }) = node.try_feature_spec()
        else {
            continue;
        };
        if let Some(mm) = length_mm(graph, &min)
            && mm.is_finite()
            && mm > 0.0
        {
            strict = Some(strict.map_or(mm, |current: f64| current.max(mm)));
        }
    }
    strict
}

fn length_mm(graph: &CanonicalGraph, dim: &DimInput) -> Option<f64> {
    match dim {
        DimInput::Literal(quantity) => Some(quantity.canonical_value()),
        DimInput::Param { param_id } => {
            if let Ok((_, values)) = resolve_formula_values(graph)
                && let Some(IrValue::Quantity(quantity)) = values.get(param_id)
            {
                return Some(quantity.canonical_value());
            }
            match graph.parameters.get(&param_id.0).map(|def| &def.value) {
                Some(IrValue::Quantity(quantity)) => Some(quantity.canonical_value()),
                Some(IrValue::Scalar(value)) if value.is_finite() => Some(*value),
                _ => None,
            }
        }
        DimInput::NodeOutput { .. } => None,
    }
}

fn parse_axis_token(raw: &str) -> Option<[f64; 3]> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "+X" | "X" | "X_AXIS" => Some([1.0, 0.0, 0.0]),
        "-X" => Some([-1.0, 0.0, 0.0]),
        "+Y" | "Y" | "Y_AXIS" => Some([0.0, 1.0, 0.0]),
        "-Y" => Some([0.0, -1.0, 0.0]),
        "+Z" | "Z" | "Z_AXIS" => Some([0.0, 0.0, 1.0]),
        "-Z" => Some([0.0, 0.0, -1.0]),
        _ => None,
    }
}

fn parse_vec3_value(value: &Value) -> Option<[f64; 3]> {
    let arr = value.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    let z = arr[2].as_f64()?;
    (x.is_finite() && y.is_finite() && z.is_finite()).then_some([x, y, z])
}

fn parse_axis_value(value: &Value) -> Option<[f64; 3]> {
    if let Some(s) = value.as_str() {
        parse_axis_token(s)
    } else {
        parse_vec3_value(value)
    }
}

fn parse_axis_str_or_json(raw: &str) -> Option<[f64; 3]> {
    if let Some(axis) = parse_axis_token(raw) {
        return Some(axis);
    }
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| parse_axis_value(&v))
}

fn parse_axes_value(value: &Value) -> Option<Vec<[f64; 3]>> {
    let arr = value.as_array()?;
    let mut axes = Vec::with_capacity(arr.len());
    for item in arr {
        axes.push(parse_axis_value(item)?);
    }
    Some(axes)
}

fn parse_axes_str_or_json(raw: &str) -> Option<Vec<[f64; 3]>> {
    if let Ok(value) = serde_json::from_str::<Value>(raw)
        && let Some(axes) = parse_axes_value(&value)
    {
        return Some(axes);
    }
    let mut axes = Vec::new();
    for token in raw.split(',') {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        axes.push(parse_axis_token(trimmed)?);
    }
    (!axes.is_empty()).then_some(axes)
}

fn parse_keep_out_zones(raw: &str) -> Result<Vec<KeepOutZone>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|err| format!("invalid JSON: {err}"))?;
    let items = value
        .as_array()
        .ok_or_else(|| "keep_out_zones must be a JSON array".to_owned())?;
    let mut zones = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let zone = if let Ok(direct) = serde_json::from_value::<KeepOutZone>(item.clone()) {
            if let KeepOutShape::Box { min_mm, max_mm } = direct.shape
                && !(0..3).all(|i| {
                    min_mm[i].is_finite() && max_mm[i].is_finite() && min_mm[i] < max_mm[i]
                })
            {
                return Err(format!(
                    "keep_out_zones[{idx}] `{}` has invalid or inverted box bounds (require min_mm < max_mm)",
                    direct.zone_id
                ));
            }
            direct
        } else {
            parse_schema_keep_out_zone(item, idx)?
        };
        if zone.aabb().is_none() {
            return Err(format!(
                "keep_out_zones[{idx}] `{}` has invalid or non-positive dimensions",
                zone.zone_id
            ));
        }
        zones.push(zone);
    }
    Ok(zones)
}

fn parse_positive_finite_f64(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && *v > 0.0)
}

fn parse_optional_vec3(
    obj: &serde_json::Map<String, Value>,
    keys: &[&str],
    index: usize,
    shape_label: &str,
) -> Result<Option<[f64; 3]>, String> {
    let mut chosen: Option<[f64; 3]> = None;
    for key in keys {
        if let Some(val) = obj.get(*key).filter(|v| !v.is_null()) {
            let parsed = parse_vec3_value(val).ok_or_else(|| {
                format!("keep_out_zones[{index}] {shape_label} has invalid `{key}`")
            })?;
            if chosen.is_none() {
                chosen = Some(parsed);
            }
        }
    }
    Ok(chosen)
}

fn parse_radius_or_diameter(
    obj: &serde_json::Map<String, Value>,
    index: usize,
    shape_label: &str,
) -> Result<f64, String> {
    let radius_opt = if let Some(val) = obj.get("radius_mm").filter(|v| !v.is_null()) {
        Some(parse_positive_finite_f64(val).ok_or_else(|| {
            format!("keep_out_zones[{index}] {shape_label} has invalid `radius_mm`")
        })?)
    } else {
        None
    };
    let diameter_opt = if let Some(val) = obj.get("diameter_mm").filter(|v| !v.is_null()) {
        Some(parse_positive_finite_f64(val).ok_or_else(|| {
            format!("keep_out_zones[{index}] {shape_label} has invalid `diameter_mm`")
        })?)
    } else {
        None
    };
    match (radius_opt, diameter_opt) {
        (Some(r), Some(d)) => {
            if (r * 2.0 - d).abs() > 1.0e-3 * d.max(1.0) {
                return Err(format!(
                    "keep_out_zones[{index}] {shape_label} has conflicting `radius_mm` and `diameter_mm`"
                ));
            }
            Ok(r)
        }
        (Some(r), None) => Ok(r),
        (None, Some(d)) => Ok(d * 0.5),
        (None, None) => Err(format!(
            "keep_out_zones[{index}] {shape_label} missing radius_mm/diameter_mm"
        )),
    }
}

fn parse_schema_keep_out_zone(item: &Value, index: usize) -> Result<KeepOutZone, String> {
    let obj = item
        .as_object()
        .ok_or_else(|| format!("keep_out_zones[{index}] must be an object"))?;
    let zone_id = obj
        .get("zone_id")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("keepout_{index}"));
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("keep_out_zones[{index}] missing `kind`"))?
        .to_ascii_lowercase();
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut zone = match kind.as_str() {
        "box" | "aabb" => {
            let min_opt = parse_optional_vec3(obj, &["min_mm", "min"], index, "box")?;
            let max_opt = parse_optional_vec3(obj, &["max_mm", "max"], index, "box")?;
            let bbox_opt = if let Some(bbox_val) = obj.get("bbox_mm").filter(|v| !v.is_null()) {
                let bbox = bbox_val.as_object().ok_or_else(|| {
                    format!("keep_out_zones[{index}] box `bbox_mm` must be an object")
                })?;
                let min_v = bbox
                    .get("min")
                    .filter(|v| !v.is_null())
                    .and_then(parse_vec3_value)
                    .ok_or_else(|| format!("keep_out_zones[{index}] invalid bbox_mm.min"))?;
                let max_v = bbox
                    .get("max")
                    .filter(|v| !v.is_null())
                    .and_then(parse_vec3_value)
                    .ok_or_else(|| format!("keep_out_zones[{index}] invalid bbox_mm.max"))?;
                Some((min_v, max_v))
            } else {
                None
            };
            let origin_opt = parse_optional_vec3(obj, &["origin_mm"], index, "box")?;
            let size_opt = parse_optional_vec3(obj, &["size_mm"], index, "box")?;
            if let Some(size) = size_opt
                && !(0..3).all(|i| size[i].is_finite() && size[i] > 0.0)
            {
                return Err(format!(
                    "keep_out_zones[{index}] box `size_mm` must have finite positive components"
                ));
            }

            let (min_mm, max_mm) = match (min_opt, max_opt, bbox_opt, origin_opt, size_opt) {
                (Some(min_v), Some(max_v), _, _, _) => {
                    if !(0..3).all(|i| min_v[i].is_finite() && max_v[i].is_finite() && min_v[i] < max_v[i]) {
                        return Err(format!(
                            "keep_out_zones[{index}] box has invalid or inverted bounds (require min_mm < max_mm)"
                        ));
                    }
                    (min_v, max_v)
                }
                (Some(_), None, _, _, _) | (None, Some(_), _, _, _) => {
                    return Err(format!(
                        "keep_out_zones[{index}] box requires both `min_mm` and `max_mm`"
                    ));
                }
                (None, None, Some((min_v, max_v)), _, _) => {
                    if !(0..3).all(|i| min_v[i].is_finite() && max_v[i].is_finite() && min_v[i] < max_v[i]) {
                        return Err(format!(
                            "keep_out_zones[{index}] box `bbox_mm` has invalid or inverted bounds (require min < max)"
                        ));
                    }
                    (min_v, max_v)
                }
                (None, None, None, Some(origin), Some(size)) => {
                    let max_v = [origin[0] + size[0], origin[1] + size[1], origin[2] + size[2]];
                    if !(0..3).all(|i| max_v[i].is_finite() && origin[i] < max_v[i]) {
                        return Err(format!(
                            "keep_out_zones[{index}] box `origin_mm` + `size_mm` produces invalid bounds"
                        ));
                    }
                    (origin, max_v)
                }
                (None, None, None, Some(_), None) => {
                    return Err(format!("keep_out_zones[{index}] box missing size_mm"));
                }
                (None, None, None, None, _) => {
                    return Err(format!(
                        "keep_out_zones[{index}] box missing origin_mm or min_mm/max_mm"
                    ));
                }
            };
            KeepOutZone::box_mm(zone_id, min_mm, max_mm)
        }
        "sphere" => {
            let center = parse_optional_vec3(obj, &["center_mm", "origin_mm"], index, "sphere")?
                .ok_or_else(|| {
                    format!("keep_out_zones[{index}] sphere missing origin_mm/center_mm")
                })?;
            let radius = parse_radius_or_diameter(obj, index, "sphere")?;
            KeepOutZone::sphere_mm(zone_id, center, radius)
        }
        "cylinder" => {
            let origin = parse_optional_vec3(obj, &["origin_mm"], index, "cylinder")?
                .ok_or_else(|| format!("keep_out_zones[{index}] cylinder missing origin_mm"))?;
            let axis = match obj.get("axis").filter(|v| !v.is_null()) {
                Some(val) => parse_axis_value(val)
                    .filter(|a| nonzero_axis(*a))
                    .ok_or_else(|| format!("keep_out_zones[{index}] cylinder has invalid `axis`"))?,
                None => [0.0, 0.0, 1.0],
            };
            let radius = parse_radius_or_diameter(obj, index, "cylinder")?;
            let height = obj
                .get("height_mm")
                .filter(|v| !v.is_null())
                .map(|val| {
                    parse_positive_finite_f64(val).ok_or_else(|| {
                        format!("keep_out_zones[{index}] cylinder has invalid `height_mm`")
                    })
                })
                .transpose()?
                .ok_or_else(|| format!("keep_out_zones[{index}] cylinder missing height_mm"))?;
            KeepOutZone::cylinder_mm(zone_id, origin, axis, radius, height)
        }
        other => {
            return Err(format!(
                "keep_out_zones[{index}] has unsupported kind `{other}`"
            ));
        }
    };

    if let Some(desc) = description {
        zone = zone.with_description(desc);
    }
    Ok(zone)
}
