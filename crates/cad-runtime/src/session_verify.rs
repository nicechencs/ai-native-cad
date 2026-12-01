use std::collections::{BTreeMap, BTreeSet};

use cad_api::{
    CanonicalGraph, ContractDirection, ContractSelector, ContractTarget, ContractTolerance,
    DesignContract, InterfacesCheck, MatingSpec, NodeId, inspect_document_summary,
    try_read_design_contract,
};
use cad_evaluator::{CoordFrame3D, SolveStatus};
use cad_ir::{
    DesignAssertionKind, DimInput, FeatureSpec, IntInput, IrValue,
    KernelIdentity, MateKindSpec, NodeKind, NodeState, ParamId, TriVerdict, VerificationCheck,
    VerificationLayer, VerificationReport, resolve_formula_values, validate_graph,
};
use cad_kernel_occt::{
    BBox3, BRepFace, CsgNode, GeometryKernel, KernelError, OcctImportFormat, OcctImportOptions,
    SolidShape, import_occt_bytes,
};
use cad_stdlib::gears::{SpurGearInput, SpurGearSpec, audit_gear_pair_mesh, compute_spur_gear};
use serde_json::{Value, json};

use crate::ai_geometry_queries::{
    CylindricalKind, GEOMETRY_TOL_MM, PARALLEL_TOL, PlanarHoleGroup, cylindrical_interface,
    planar_interfaces,
};
use crate::l3_dfm::L3ChecksOutput;
use crate::session_eval::{EvalFacts, SketchFact, gear_feature};
use crate::session_export::{primary_solid, select_solids};
use crate::types::{SolidDigest, VerificationProfile};

pub(crate) struct VerifyView<'a> {
    pub(crate) graph: &'a CanonicalGraph,
    pub(crate) output_solids: &'a BTreeMap<NodeId, SolidShape>,
    pub(crate) solid_digest: &'a SolidDigest,
    pub(crate) eval_facts: &'a EvalFacts,
    pub(crate) kernel: &'a dyn GeometryKernel,
    pub(crate) kernel_identity: &'a KernelIdentity,
    pub(crate) datum_points: &'a BTreeMap<NodeId, [f64; 3]>,
    pub(crate) datum_frames: &'a BTreeMap<NodeId, CoordFrame3D>,
    pub(crate) datum_planes: &'a BTreeMap<NodeId, CoordFrame3D>,
}

/// `Fast` commits when these three layers pass. L3 and L4 may stay unknown.
pub fn fast_verification_passes(report: &VerificationReport) -> bool {
    [
        VerificationLayer::L0StructureUnits,
        VerificationLayer::L1GeometryTopology,
        VerificationLayer::L2InterfacesConstraints,
    ]
    .into_iter()
    .all(|layer| report.layer_status(layer) == TriVerdict::Pass)
}

pub(crate) fn verify_view(
    view: &VerifyView<'_>,
    profile: VerificationProfile,
) -> VerificationReport {
    let l3_output = (profile == VerificationProfile::Release).then(|| manufacturing_checks(view));
    let empty_set = BTreeSet::new();
    let (l3_verified_attrs, l3_unverified_subkeys) = match l3_output.as_ref() {
        Some(out) => (&out.verified_attrs, out.unverified_subkeys.as_slice()),
        None => (&empty_set, &[][..]),
    };
    let mut checks = vec![
        structure_check(view),
        geometry_check(view),
        interface_checks(view, l3_verified_attrs, l3_unverified_subkeys),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if let Some(l3) = l3_output {
        checks.extend(l3.checks);
        checks.push(roundtrip_check(view));
    }
    VerificationReport::from_checks(
        view.kernel_identity.clone(),
        checks,
        Some(
            "Fast records L0-L2. Release also records L3 and L4. Unknown is not Pass.".to_owned(),
        ),
    )
}

fn structure_check(view: &VerifyView<'_>) -> Vec<VerificationCheck> {
    let summary = inspect_document_summary(view.graph);
    let ir = validate_graph(view.graph);
    let check = if summary.validation.valid && ir.is_ok() {
        VerificationCheck::new(
            "L0_STRUCTURE",
            VerificationLayer::L0StructureUnits,
            TriVerdict::Pass,
            "cad-api and cad-ir graph validation passed",
        )
    } else {
        let message = summary
            .validation
            .message
            .clone()
            .or_else(|| ir.err().map(|err| err.to_string()))
            .unwrap_or_else(|| "graph validation failed".to_owned());
        VerificationCheck::new(
            "L0_STRUCTURE",
            VerificationLayer::L0StructureUnits,
            TriVerdict::Fail,
            message,
        )
    };
    vec![check]
}

fn geometry_check(view: &VerifyView<'_>) -> Vec<VerificationCheck> {
    if view.eval_facts.experimental {
        return vec![VerificationCheck::new(
            "L1_EXPERIMENTAL",
            VerificationLayer::L1GeometryTopology,
            TriVerdict::Unknown,
            "experimental SubD, TPMS, or implicit geometry is not certified as exact B-Rep",
        )];
    }
    if !view.eval_facts.failed_ids.is_empty() {
        return vec![VerificationCheck::new(
            "L1_ROLLBACK",
            VerificationLayer::L1GeometryTopology,
            TriVerdict::Fail,
            format!(
                "evaluation rolled back nodes: {}",
                view.eval_facts
                    .failed_ids
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )];
    }
    if !view.output_solids.is_empty() {
        let kernel = view.kernel;
        let mut issues = Vec::new();
        for (id, solid) in view.output_solids {
            if let Some(issue) = solid_issue(kernel, id, solid) {
                issues.push(issue);
            }
        }
        if issues.is_empty() {
            let volume = primary_volume(view.graph, kernel, view.output_solids).unwrap_or(0.0);
            let terminal_count = select_solids(view.graph, view.output_solids, None, None)
                .map_or(0, |solids| solids.len());
            return vec![VerificationCheck::new(
                "L1_SOLIDS",
                VerificationLayer::L1GeometryTopology,
                TriVerdict::Pass,
                "evaluated solids are watertight with positive finite volume",
            )
            .with_evidence("output_count", terminal_count as u64)
            .with_evidence("primary_volume_mm3", volume)];
        }
        return vec![VerificationCheck::new(
            "L1_SOLIDS",
            VerificationLayer::L1GeometryTopology,
            TriVerdict::Fail,
            issues.join(" | "),
        )];
    }
    let summary = inspect_document_summary(view.graph);
    if summary.feature_outline.iter().any(|entry| is_body(&entry.feature)) {
        return vec![VerificationCheck::new(
            "L1_SOLIDS",
            VerificationLayer::L1GeometryTopology,
            TriVerdict::Fail,
            "feature tree names a body but the runtime has no positive solid",
        )];
    }
    vec![VerificationCheck::new(
        "L1_SOLIDS",
        VerificationLayer::L1GeometryTopology,
        TriVerdict::Unknown,
        "no evaluated solid is available to judge",
    )]
}

fn solid_issue(kernel: &dyn GeometryKernel, id: &NodeId, solid: &SolidShape) -> Option<String> {
    let check = kernel.check_solid(solid);
    let volume_ok = check.volume_mm3.is_finite() && check.volume_mm3 > 0.0;
    if check.watertight && check.open_edge_count == 0 && volume_ok {
        return None;
    }
    let detail = if check.issues.is_empty() {
        format!(
            "watertight={} open_edges={} volume_mm3={}",
            check.watertight, check.open_edge_count, check.volume_mm3
        )
    } else {
        check.issues.join("; ")
    };
    Some(format!("{}: {detail}", id.0))
}

fn is_body(feature: &str) -> bool {
    matches!(
        feature,
        "primitive_box"
            | "primitive_cylinder"
            | "primitive_sphere"
            | "primitive_torus"
            | "spur_gear"
            | "helical_gear"
            | "keyway_bore"
            | "helical_spring"
            | "split_body"
            | "extrude"
            | "revolve"
            | "sweep"
            | "loft"
            | "hole"
            | "std_fastener_hole"
            | "boolean"
            | "shell"
            | "fillet"
            | "chamfer"
            | "sheet_metal_base_flange"
            | "sheet_metal_edge_flange"
            | "sheet_metal_curl"
    )
}

fn interface_checks(
    view: &VerifyView<'_>,
    l3_verified_attrs: &BTreeSet<String>,
    l3_unverified_subkeys: &[String],
) -> Vec<VerificationCheck> {
    let mut checks = Vec::new();
    for node in view.graph.nodes.values() {
        let Ok(FeatureSpec::DesignAssertion {
            target,
            assertion_id,
            kind,
        }) = node.try_feature_spec()
        else {
            continue;
        };
        if is_design_contract(&node.id.0, &kind) {
            continue;
        }
        let mut visited = BTreeSet::new();
        visited.insert(node.id.0.clone());
        checks.push(assertion_check(
            view,
            target.as_ref(),
            &assertion_id,
            &kind,
            &mut visited,
        ));
    }
    for sketch in &view.eval_facts.sketches {
        checks.push(sketch_check(sketch));
    }
    if let Some(check) = mate_check(view) {
        checks.push(check);
    }
    checks.extend(gear_mesh_checks(view));
    match try_read_design_contract(view.graph) {
        Ok(Some(contract)) => checks.extend(evaluate_design_contract_l2(
            view,
            &contract,
            l3_verified_attrs,
            l3_unverified_subkeys,
        )),
        Ok(None) => {}
        Err(err) => checks.push(VerificationCheck::new(
            "L2_CONTRACT",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            err.to_string(),
        )),
    }
    if checks.is_empty() {
        checks.push(VerificationCheck::new(
            "L2_CLEAR",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Pass,
            "no interface violations and no unverified external assertions",
        ));
    }
    checks
}

fn evaluate_design_contract_l2(
    view: &VerifyView<'_>,
    contract: &DesignContract,
    l3_verified_attrs: &BTreeSet<String>,
    l3_unverified_subkeys: &[String],
) -> Vec<VerificationCheck> {
    let mut checks = Vec::new();
    let mut l2_verified_attrs = BTreeSet::new();

    if let Some(bbox_check) = evaluate_keep_in_bbox_check(view, contract, &mut l2_verified_attrs) {
        checks.push(bbox_check);
    }
    if let Some(mass_check) = evaluate_max_mass_check(view, contract, &mut l2_verified_attrs) {
        checks.push(mass_check);
    }
    if let Some(iface_check) = evaluate_interfaces_check(view, contract, &mut l2_verified_attrs) {
        checks.push(iface_check);
    }
    if let Some(units_check) = evaluate_units_check(view, contract, &mut l2_verified_attrs) {
        checks.push(units_check);
    }

    let mut unverified_keys: Vec<String> = contract
        .attributes
        .keys()
        .filter(|key| !l2_verified_attrs.contains(*key) && !l3_verified_attrs.contains(*key))
        .cloned()
        .collect();
    if contract.attributes.contains_key("dfm_constraints")
        && !l3_verified_attrs.contains("dfm_constraints")
    {
        for subkey in l3_unverified_subkeys {
            if !unverified_keys.contains(subkey) {
                unverified_keys.push(subkey.clone());
            }
        }
    }

    let failed: Vec<_> = checks
        .iter()
        .filter(|check| check.status == TriVerdict::Fail)
        .map(|check| check.code.clone())
        .collect();
    let mut contract_check = if !failed.is_empty() {
        VerificationCheck::new(
            "L2_CONTRACT",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Fail,
            "evaluated geometry violates the design contract",
        )
        .with_evidence("failed_checks", failed)
        .with_evidence("unverified_attributes", unverified_keys)
    } else if unverified_keys.is_empty() {
        VerificationCheck::new(
            "L2_CONTRACT",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Pass,
            "design contract metadata and constraints verified with no unverified attributes",
        )
    } else {
        VerificationCheck::new(
            "L2_CONTRACT",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            "design contract declares constraint attributes that are not geometrically verified by this runtime",
        )
        .with_evidence("unverified_attributes", unverified_keys)
    };
    contract_check = contract_check.with_evidence("part_name", contract.part_name.clone());
    checks.push(contract_check);
    checks
}

fn evaluate_keep_in_bbox_check(
    view: &VerifyView<'_>,
    contract: &DesignContract,
    verified_attrs: &mut BTreeSet<String>,
) -> Option<VerificationCheck> {
    let present_keys: Vec<&str> = ["keep_in_bbox_mm", "keep_in_bbox"]
        .into_iter()
        .filter(|key| contract.attributes.contains_key(*key))
        .collect();
    if present_keys.is_empty() {
        return None;
    }

    let mut parsed_boxes = Vec::new();
    for key in &present_keys {
        let raw = &contract.attributes[*key];
        match parse_keep_in_bbox(raw) {
            Some(bbox) => parsed_boxes.push((*key, bbox)),
            None => {
                return Some(
                    VerificationCheck::new(
                        "L2_KEEP_IN_BBOX",
                        VerificationLayer::L2InterfacesConstraints,
                        TriVerdict::Unknown,
                        format!("design contract `{key}` could not be parsed as valid finite min/max bounds"),
                    )
                    .with_evidence("attribute", (*key).to_owned()),
                );
            }
        }
    }

    let Some(actual) = actual_terminal_bbox(view) else {
        return Some(VerificationCheck::new(
            "L2_KEEP_IN_BBOX",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            "no evaluated solid bounding box is available to verify keep_in_bbox_mm",
        ));
    };

    const TOL_MM: f64 = 1.0e-4;
    let mut violations = Vec::new();
    let axes = ["X", "Y", "Z"];
    for (key, keep) in &parsed_boxes {
        for (i, axis) in axes.iter().enumerate() {
            if actual.min[i] < keep.min[i] - TOL_MM {
                violations.push(format!(
                    "{key}.{axis}_min: actual {:.4} < limit {:.4}",
                    actual.min[i], keep.min[i]
                ));
            }
            if actual.max[i] > keep.max[i] + TOL_MM {
                violations.push(format!(
                    "{key}.{axis}_max: actual {:.4} > limit {:.4}",
                    actual.max[i], keep.max[i]
                ));
            }
        }
    }

    for key in present_keys {
        verified_attrs.insert(key.to_owned());
    }

    let (_, primary_keep) = parsed_boxes[0];
    if violations.is_empty() {
        Some(
            VerificationCheck::new(
                "L2_KEEP_IN_BBOX",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Pass,
                "evaluated solid coordinate bounds lie within keep_in_bbox_mm",
            )
            .with_evidence(
                "actual_bbox_mm",
                serde_json::json!({ "min": actual.min, "max": actual.max }),
            )
            .with_evidence(
                "keep_in_bbox_mm",
                serde_json::json!({ "min": primary_keep.min, "max": primary_keep.max }),
            ),
        )
    } else {
        Some(
            VerificationCheck::new(
                "L2_KEEP_IN_BBOX",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Fail,
                format!(
                    "evaluated solid coordinate bounds violate keep_in_bbox_mm: {}",
                    violations.join("; ")
                ),
            )
            .with_evidence(
                "actual_bbox_mm",
                serde_json::json!({ "min": actual.min, "max": actual.max }),
            )
            .with_evidence(
                "keep_in_bbox_mm",
                serde_json::json!({ "min": primary_keep.min, "max": primary_keep.max }),
            )
            .with_evidence("violations", violations),
        )
    }
}

fn parse_keep_in_bbox(raw: &str) -> Option<BBox3> {
    let val: Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    let min_val = obj.get("min").or_else(|| obj.get("min_mm"))?;
    let max_val = obj.get("max").or_else(|| obj.get("max_mm"))?;
    let min = parse_vec3_json(min_val)?;
    let max = parse_vec3_json(max_val)?;
    if (0..3).any(|i| min[i] > max[i]) {
        return None;
    }
    Some(BBox3 { min, max })
}

fn actual_terminal_bbox(view: &VerifyView<'_>) -> Option<BBox3> {
    if view.solid_digest.output_count == 0 {
        return None;
    }
    let mut bbox = BBox3::empty();
    let selected = select_solids(view.graph, view.output_solids, None, None).unwrap_or_default();
    for (_, solid) in &selected {
        let check = view.kernel.check_solid(solid);
        if check.bbox_mm.is_valid() {
            bbox = bbox.union(check.bbox_mm);
        }
    }
    if !bbox.is_valid() || view.solid_digest.output_count > selected.len() {
        let digest_bbox = BBox3 {
            min: view.solid_digest.bbox_min,
            max: view.solid_digest.bbox_max,
        };
        if digest_bbox.is_valid() {
            bbox = bbox.union(digest_bbox);
        }
    }
    bbox.is_valid().then_some(bbox)
}

fn evaluate_max_mass_check(
    view: &VerifyView<'_>,
    contract: &DesignContract,
    verified_attrs: &mut BTreeSet<String>,
) -> Option<VerificationCheck> {
    let raw_max = contract.attributes.get("max_mass_g")?;
    let Some(max_mass_g) = raw_max
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
    else {
        return Some(VerificationCheck::new(
            "L2_MASS",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            "design contract `max_mass_g` is not a finite positive number",
        ));
    };

    let density_from_spec = contract
        .material_spec
        .as_ref()
        .and_then(|spec| spec.density_g_cm3)
        .filter(|v| v.is_finite() && *v > 0.0);
    let density_from_catalog = contract
        .material
        .as_deref()
        .and_then(|mat| cad_stdlib::lookup_material(mat).ok())
        .map(|spec| spec.density_kg_m3 / 1000.0);
    let density_from_attr = contract
        .attributes
        .get("material_density_g_cm3")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0);
    let Some(density_g_cm3) = density_from_spec
        .or(density_from_catalog)
        .or(density_from_attr)
    else {
        return Some(
            VerificationCheck::new(
                "L2_MASS",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Unknown,
                "cannot evaluate max_mass_g without a known material density",
            )
            .with_evidence("max_mass_g", max_mass_g),
        );
    };

    let Some(total_volume_mm3) = total_terminal_volume_mm3(view) else {
        return Some(
            VerificationCheck::new(
                "L2_MASS",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Unknown,
                "no evaluated solid volume is available to verify max_mass_g",
            )
            .with_evidence("max_mass_g", max_mass_g),
        );
    };

    let mass_g = total_volume_mm3 * density_g_cm3 / 1000.0;
    verified_attrs.insert("max_mass_g".to_owned());
    if density_from_attr.is_some() {
        verified_attrs.insert("material_density_g_cm3".to_owned());
    }

    if mass_g > max_mass_g + 1.0e-6 {
        Some(
            VerificationCheck::new(
                "L2_MASS",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Fail,
                format!("evaluated mass {mass_g:.4} g exceeds max_mass_g {max_mass_g:.4} g"),
            )
            .with_evidence("mass_g", mass_g)
            .with_evidence("max_mass_g", max_mass_g)
            .with_evidence("density_g_cm3", density_g_cm3)
            .with_evidence("volume_mm3", total_volume_mm3),
        )
    } else {
        Some(
            VerificationCheck::new(
                "L2_MASS",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Pass,
                format!("evaluated mass {mass_g:.4} g is within max_mass_g {max_mass_g:.4} g"),
            )
            .with_evidence("mass_g", mass_g)
            .with_evidence("max_mass_g", max_mass_g)
            .with_evidence("density_g_cm3", density_g_cm3)
            .with_evidence("volume_mm3", total_volume_mm3),
        )
    }
}

fn total_terminal_volume_mm3(view: &VerifyView<'_>) -> Option<f64> {
    if view.solid_digest.output_count == 0 {
        return None;
    }
    let selected = select_solids(view.graph, view.output_solids, None, None).unwrap_or_default();
    if selected.len() == view.solid_digest.output_count && !selected.is_empty() {
        let mut total = 0.0;
        for (_, solid) in &selected {
            let vol = view.kernel.check_solid(solid).volume_mm3;
            if !vol.is_finite() || vol <= 0.0 {
                return None;
            }
            total += vol;
        }
        return (total.is_finite() && total > 0.0).then_some(total);
    }
    let vol = view.solid_digest.total_volume_mm3;
    (vol.is_finite() && vol > 0.0).then_some(vol)
}

fn evaluate_interfaces_check(
    view: &VerifyView<'_>,
    contract: &DesignContract,
    verified_attrs: &mut BTreeSet<String>,
) -> Option<VerificationCheck> {
    let interfaces = contract_rows::<InterfacesCheck>(contract, "interfaces");
    let mates = contract_rows::<MatingSpec>(contract, "mate_specs");
    let total = interfaces.len() + mates.len();
    if total == 0 {
        verified_attrs.extend(["interfaces".to_owned(), "mate_specs".to_owned()]);
        return None;
    }

    let geometry = ContractGeometry::new(view);
    let mut failures = Vec::new();
    let mut unknowns = Vec::new();
    let mut candidates = Vec::new();
    let mut interface_ids = BTreeMap::new();
    for (index, row) in interfaces.into_iter().enumerate() {
        let spec = match row {
            Ok(spec) => spec,
            Err(err) => {
                unknowns.push(format!("interfaces[{index}]: {err}"));
                continue;
            }
        };
        let label = format!("interface `{}` ({})", spec.interface_id, spec.kind);
        if !spec.interface_id.is_empty() {
            let slot = candidates.len();
            interface_ids
                .entry(spec.interface_id.clone())
                .and_modify(|binding| *binding = None)
                .or_insert(Some(slot));
        }
        let options = match interface_candidates(&geometry, &spec) {
            Ok(options) if options.is_empty() => {
                failures.push(format!(
                    "{label}: no matching geometry within the specified limits"
                ));
                options
            }
            Ok(options) => options,
            Err(reason) => {
                unknowns.push(format!("{label}: {reason}"));
                Vec::new()
            }
        };
        candidates.push(options);
    }

    let candidates: Vec<_> = candidates.iter().map(Vec::as_slice).collect();
    let assignment = geometry.assign_interfaces(&candidates);
    if assignment.is_none() {
        failures.push(
            "matching geometry cannot be assigned to all interfaces without reusing physical features"
                .to_owned(),
        );
    }
    let referenced_ids: BTreeSet<_> = mates
        .iter()
        .filter_map(|row| row.as_ref().ok())
        .flat_map(|mate| mate.target.iter().chain(mate.datum_ref.iter()))
        .filter_map(|target| match target {
            ContractTarget::Name(id) => Some(id.trim()),
            ContractTarget::Selector(_) => None,
        })
        .collect();
    let matched_interfaces = interface_ids
        .into_iter()
        .map(|(id, slot)| {
            let assigned = slot.and_then(|slot| Some((slot, assignment.as_ref()?[slot]?)));
            let binding = match assigned {
                Some((slot, feature)) => {
                    if referenced_ids.contains(id.as_str())
                        && geometry.has_alternative_binding(slot, feature, &candidates)
                    {
                        InterfaceBinding::Ambiguous
                    } else {
                        InterfaceBinding::Unique(feature)
                    }
                }
                None => InterfaceBinding::Unbound,
            };
            (id, binding)
        })
        .collect();
    if unknowns.is_empty() {
        verified_attrs.insert("interfaces".to_owned());
    }

    let unknown_before_mates = unknowns.len();
    let mut used_pairs = BTreeSet::new();
    let mut mate_results = Vec::new();
    for (index, row) in mates.into_iter().enumerate() {
        let spec = match row {
            Ok(spec) => spec,
            Err(err) => {
                unknowns.push(format!("mate_specs[{index}]: {err}"));
                mate_results.push(serde_json::json!({
                    "index": index, "status": TriVerdict::Unknown, "reason": err.to_string()
                }));
                continue;
            }
        };
        let label = format!("mate `{}` ({})", spec.mate_id, spec.kind);
        let (status, reason) =
            match evaluate_mate_pair(&geometry, &spec, &matched_interfaces, &mut used_pairs) {
                Ok(Some(reason)) => {
                    failures.push(format!("{label}: {reason}"));
                    (TriVerdict::Fail, Some(reason))
                }
                Ok(None) => (TriVerdict::Pass, None),
                Err(reason) => {
                    unknowns.push(format!("{label}: {reason}"));
                    (TriVerdict::Unknown, Some(reason))
                }
            };
        mate_results.push(serde_json::json!({
            "mate_id": spec.mate_id, "kind": spec.kind, "status": status, "reason": reason
        }));
    }
    if unknowns.len() == unknown_before_mates {
        verified_attrs.insert("mate_specs".to_owned());
    }

    let (status, summary) = if !failures.is_empty() {
        (TriVerdict::Fail, failures.join("; "))
    } else if !unknowns.is_empty() {
        (TriVerdict::Unknown, unknowns.join("; "))
    } else {
        (
            TriVerdict::Pass,
            format!("verified {total} declared interface/mate specification(s)"),
        )
    };
    Some(
        VerificationCheck::new(
            "L2_INTERFACES",
            VerificationLayer::L2InterfacesConstraints,
            status,
            summary,
        )
        .with_evidence("checked_count", total as u64)
        .with_evidence("mate_results", mate_results)
        .with_evidence("failures", failures)
        .with_evidence("unknowns", unknowns),
    )
}

// Decode entries independently so a malformed legacy row cannot hide other failures.
fn contract_rows<T: serde::de::DeserializeOwned>(
    contract: &DesignContract,
    key: &str,
) -> Vec<Result<T, serde_json::Error>> {
    let Some(raw) = contract
        .attributes
        .get(key)
        .filter(|value| !value.trim().is_empty())
    else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<Value>>(raw) {
        Ok(rows) => rows.into_iter().map(serde_json::from_value).collect(),
        Err(err) => vec![Err(err)],
    }
}

fn assign_features(
    slots: &mut [usize],
    candidates: &[&[usize]],
    features: &[ContractFeature<'_>],
    occupied: &mut [bool],
    bindings: &mut [Option<usize>],
) -> bool {
    let available = |feature: usize, occupied: &[bool]| {
        features[feature].resources.iter().all(|id| !occupied[id.0])
    };
    // Choose the requirement with the fewest currently available candidates.
    let Some((next, count)) = slots
        .iter()
        .enumerate()
        .map(|(position, &slot)| {
            let count = candidates[slot]
                .iter()
                .filter(|&&feature| available(feature, occupied))
                .count();
            (position, count)
        })
        .min_by_key(|&(_, count)| count)
    else {
        return true;
    };
    if count == 0 {
        return false;
    }
    slots.swap(0, next);
    let (chosen, remaining) = slots.split_at_mut(1);
    let slot = chosen[0];
    let mut tried = BTreeSet::new();
    for &feature in candidates[slot] {
        let resources = features[feature].resources.as_slice();
        // Candidates with the same occupied holes lead to the same remaining search.
        if !available(feature, occupied) || !tried.insert(resources) {
            continue;
        }
        for id in resources {
            occupied[id.0] = true;
        }
        bindings[slot] = Some(feature);
        if assign_features(remaining, candidates, features, occupied, bindings) {
            return true;
        }
        for id in resources {
            occupied[id.0] = false;
        }
    }
    bindings[slot] = None;
    false
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PhysicalResourceId(usize);

impl PhysicalResourceId {
    fn allocate(count: &mut usize) -> Self {
        let id = Self(*count);
        *count += 1;
        id
    }
}

struct PhysicalHole {
    axis: Support,
    radius_mm: f64,
    resource: PhysicalResourceId,
}

impl PhysicalHole {
    fn resource(
        holes: &mut Vec<Self>,
        axis: Support,
        radius_mm: f64,
        count: &mut usize,
    ) -> PhysicalResourceId {
        // The line comparison ignores the axial position and rim normal sign.
        if let Some(hole) = holes.iter().find(|hole| {
            (hole.radius_mm - radius_mm).abs() <= GEOMETRY_TOL_MM && hole.axis.is_coaxial(axis)
        }) {
            return hole.resource;
        }
        let resource = PhysicalResourceId::allocate(count);
        holes.push(Self {
            axis,
            radius_mm,
            resource,
        });
        resource
    }
}

#[derive(Clone, Copy)]
enum InterfaceBinding {
    Unique(usize),
    Ambiguous,
    Unbound,
}

#[derive(Clone, Copy)]
struct Support {
    origin: [f64; 3],
    direction: [f64; 3],
}

impl Support {
    fn is_parallel_to(self, other: Self) -> bool {
        norm3(cross3(self.direction, other.direction)) <= PARALLEL_TOL
    }

    fn is_coaxial(self, other: Self) -> bool {
        self.is_parallel_to(other) && axis_offset(self, other) <= GEOMETRY_TOL_MM
    }
}

#[derive(Clone, Copy)]
enum DatumGeometry {
    Point([f64; 3]),
    Axis(Support),
    Plane(Support),
}

struct ContractFeature<'a> {
    body: usize,
    face: &'a BRepFace,
    datum: DatumGeometry,
    cylinder: Option<(CylindricalKind, f64)>,
    pattern: Option<PlanarHoleGroup>,
    resources: Vec<PhysicalResourceId>,
}

impl ContractFeature<'_> {
    fn same_mating_geometry(&self, other: &Self) -> bool {
        // Radial clearance also depends on the cylinder kind and radius.
        let same_cylinder = match (self.cylinder, other.cylinder) {
            (Some((a, ra)), Some((b, rb))) => a == b && (ra - rb).abs() <= GEOMETRY_TOL_MM,
            (None, None) => true,
            _ => false,
        };
        same_cylinder && self.datum.is_equivalent_to(other.datum)
    }
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    body: usize,
    component: Option<&'a str>,
    face: Option<&'a str>,
}

impl Scope<'_> {
    fn contains(self, body: usize, face: &BRepFace) -> bool {
        self.body == body
            && self
                .component
                .is_none_or(|id| face.component_id.as_deref() == Some(id))
            && self.face.is_none_or(|id| face.face_id == id)
    }
}

struct ContractGeometry<'a, 'v> {
    view: &'v VerifyView<'a>,
    bodies: Vec<(&'a NodeId, &'a SolidShape)>,
    features: Vec<ContractFeature<'a>>,
    resource_count: usize,
}

impl<'a, 'v> ContractGeometry<'a, 'v> {
    fn new(view: &'v VerifyView<'a>) -> Self {
        let bodies = select_solids(view.graph, view.output_solids, None, None).unwrap_or_default();
        let mut features: Vec<ContractFeature<'a>> = Vec::new();
        let mut resource_count = 0;
        for (body, (_, solid)) in bodies.iter().enumerate() {
            let mut physical_holes = Vec::new();
            // Use the cylinder's surface geometry as the representative, when available.
            for face in &solid.faces {
                let Some(cylinder) = cylindrical_interface(face) else {
                    continue;
                };
                let axis = Support {
                    origin: cylinder.origin_mm,
                    direction: cylinder.axis,
                };
                let resource = if cylinder.kind == CylindricalKind::Bore {
                    PhysicalHole::resource(
                        &mut physical_holes,
                        axis,
                        cylinder.radius_mm,
                        &mut resource_count,
                    )
                } else {
                    PhysicalResourceId::allocate(&mut resource_count)
                };
                features.push(ContractFeature {
                    body,
                    face,
                    datum: DatumGeometry::Axis(axis),
                    cylinder: Some((cylinder.kind, cylinder.radius_mm)),
                    pattern: None,
                    resources: vec![resource],
                });
            }
            for face in &solid.faces {
                let Some((plane, groups)) = planar_interfaces(face) else {
                    continue;
                };
                features.push(ContractFeature {
                    body,
                    face,
                    datum: DatumGeometry::Plane(Support {
                        origin: plane.origin_mm,
                        direction: plane.normal,
                    }),
                    cylinder: None,
                    pattern: None,
                    resources: vec![PhysicalResourceId::allocate(&mut resource_count)],
                });
                for group in groups {
                    let mut resources: Vec<_> = group
                        .holes
                        .iter()
                        .map(|hole| {
                            let axis = Support {
                                origin: hole.center_mm,
                                direction: group.axis,
                            };
                            PhysicalHole::resource(
                                &mut physical_holes,
                                axis,
                                hole.radius_mm,
                                &mut resource_count,
                            )
                        })
                        .collect();
                    resources.sort_unstable();
                    resources.dedup();
                    features.push(ContractFeature {
                        body,
                        face,
                        datum: DatumGeometry::Axis(Support {
                            origin: group.center_mm,
                            direction: group.axis,
                        }),
                        cylinder: None,
                        pattern: Some(group),
                        resources,
                    });
                }
            }
        }
        Self {
            view,
            bodies,
            features,
            resource_count,
        }
    }

    fn assign_interfaces(&self, candidates: &[&[usize]]) -> Option<Vec<Option<usize>>> {
        // Empty rows already have their own failure or unknown diagnostic.
        let mut slots: Vec<_> = (0..candidates.len())
            .filter(|&slot| !candidates[slot].is_empty())
            .collect();
        let mut occupied = vec![false; self.resource_count];
        // Reject overclaims that exceed the union of all candidate resources.
        let mut required = 0;
        for &slot in &slots {
            let mut fewest = usize::MAX;
            for &feature in candidates[slot] {
                let resources = &self.features[feature].resources;
                fewest = fewest.min(resources.len());
                for id in resources {
                    occupied[id.0] = true;
                }
            }
            required += fewest;
        }
        if required > occupied.iter().filter(|&&used| used).count() {
            return None;
        }
        occupied.fill(false);
        let mut bindings = vec![None; candidates.len()];
        assign_features(
            &mut slots,
            candidates,
            &self.features,
            &mut occupied,
            &mut bindings,
        )
        .then_some(bindings)
    }

    fn has_alternative_binding(
        &self,
        slot: usize,
        feature: usize,
        candidates: &[&[usize]],
    ) -> bool {
        let selected = &self.features[feature];
        let alternatives: Vec<_> = candidates[slot]
            .iter()
            .copied()
            .filter(|&other| !selected.same_mating_geometry(&self.features[other]))
            .collect();
        if alternatives.is_empty() {
            return false;
        }
        // One more search detects any feasible change to this datum without enumerating solutions.
        let mut restricted = candidates.to_vec();
        restricted[slot] = &alternatives;
        self.assign_interfaces(&restricted).is_some()
    }

    fn scope(&self, target: Option<&ContractTarget>) -> Result<Vec<Scope<'a>>, String> {
        let mut result = Vec::new();
        for (body, (node, solid)) in self.bodies.iter().enumerate() {
            let whole = Scope {
                body,
                component: None,
                face: None,
            };
            match target {
                None => result.push(whole),
                Some(ContractTarget::Name(name)) if !name.trim().is_empty() => {
                    let name = name.trim();
                    if node.0 == name
                        || solid.part_name.eq_ignore_ascii_case(name)
                        || self
                            .view
                            .graph
                            .nodes
                            .get(&node.0)
                            .is_some_and(|node| node.name.eq_ignore_ascii_case(name))
                    {
                        result.push(whole);
                        continue;
                    }
                    result.extend(
                        solid
                            .components
                            .iter()
                            .filter(|component| {
                                component.component_id == name
                                    || component.part_name.eq_ignore_ascii_case(name)
                            })
                            .map(|component| Scope {
                                component: Some(component.component_id.as_str()),
                                ..whole
                            }),
                    );
                    result.extend(solid.faces.iter().filter(|face| face.face_id == name).map(
                        |face| Scope {
                            face: Some(face.face_id.as_str()),
                            ..whole
                        },
                    ));
                }
                Some(ContractTarget::Selector(selector)) if selector.axis.is_none() => {
                    let ContractSelector {
                        node_id,
                        component_id,
                        face_id,
                        ..
                    } = selector;
                    if (node_id.is_none() && component_id.is_none() && face_id.is_none())
                        || node_id.as_ref().is_some_and(|id| id != *node)
                    {
                        continue;
                    }
                    let component = match component_id {
                        None => None,
                        Some(id) if id == &node.0 && solid.components.is_empty() => None,
                        Some(id) => {
                            let Some(component) = solid
                                .components
                                .iter()
                                .find(|component| &component.component_id == id)
                            else {
                                continue;
                            };
                            Some(component.component_id.as_str())
                        }
                    };
                    let selected = Scope { component, ..whole };
                    if let Some(id) = face_id {
                        result.extend(
                            solid
                                .faces
                                .iter()
                                .filter(|face| selected.contains(body, face) && face.face_id == *id)
                                .map(|face| Scope {
                                    face: Some(face.face_id.as_str()),
                                    ..selected
                                }),
                        );
                    } else {
                        result.push(selected);
                    }
                }
                _ => {}
            }
        }
        if result.is_empty()
            && let Some(ContractTarget::Name(name)) = target
            && !name.trim().is_empty()
            && let Ok(selected) = select_solids(
                self.view.graph,
                self.view.output_solids,
                Some(name.trim()),
                None,
            )
        {
            result.extend(
                self.bodies
                    .iter()
                    .enumerate()
                    .filter(|(_, (id, _))| {
                        selected.iter().any(|(selected_id, _)| id == selected_id)
                    })
                    .map(|(body, _)| Scope {
                        body,
                        component: None,
                        face: None,
                    }),
            );
        }
        if target.is_some() && result.len() > 1 {
            return Err(format!(
                "target {target:?} is ambiguous; specify node_id, component_id, or face_id"
            ));
        }
        if result.is_empty() {
            Err(match target {
                Some(target) => {
                    format!("target {target:?} has no matching evaluated solid, component, or face")
                }
                None => "no evaluated solid is available".to_owned(),
            })
        } else {
            Ok(result)
        }
    }

    fn reference(
        &self,
        target: &ContractTarget,
        interfaces: &BTreeMap<String, InterfaceBinding>,
        accepts: impl Fn(DatumGeometry) -> bool,
    ) -> Result<Endpoint, String> {
        if let ContractTarget::Name(label) = target
            && let Some(binding) = interfaces.get(label.trim())
        {
            return match *binding {
                InterfaceBinding::Unique(index) => Ok(self.endpoint(index)),
                InterfaceBinding::Ambiguous => Err(format!(
                    "interface `{label}` matches multiple candidate features; specify target.face_id or datum_ref"
                )),
                InterfaceBinding::Unbound => Err(format!(
                    "interface `{label}` has no unique verified binding"
                )),
            };
        }
        if let Some(endpoint) = self.named_datum(target)? {
            return Ok(endpoint);
        }
        let scope = self.scope(Some(target))?;
        let mut hits = self.features.iter().enumerate().filter(|(_, feature)| {
            feature.pattern.is_none()
                && accepts(feature.datum)
                && scope
                    .iter()
                    .any(|scope| scope.contains(feature.body, feature.face))
        });
        let (index, _) = hits
            .next()
            .ok_or_else(|| format!("reference {target:?} has no usable datum geometry"))?;
        if hits.next().is_some() {
            return Err(format!(
                "reference {target:?} resolves to multiple faces; specify a face_id"
            ));
        }
        Ok(self.endpoint(index))
    }

    fn endpoint(&self, index: usize) -> Endpoint {
        let feature = &self.features[index];
        Endpoint {
            key: format!("face:{index}"),
            geometry: feature.datum,
            cylinder: feature.cylinder,
        }
    }

    fn named_datum(&self, target: &ContractTarget) -> Result<Option<Endpoint>, String> {
        let (id, axis) = match target {
            ContractTarget::Name(name) => (NodeId::from(name.trim()), None),
            ContractTarget::Selector(selector)
                if selector.component_id.is_none() && selector.face_id.is_none() =>
            {
                let Some(id) = &selector.node_id else {
                    return Ok(None);
                };
                (id.clone(), selector.axis.as_deref())
            }
            _ => return Ok(None),
        };
        if let Some(frame) = self
            .view
            .datum_frames
            .get(&id)
            .or_else(|| self.view.datum_planes.get(&id))
        {
            let (geometry, axis_key) = if let Some(axis) = axis {
                let [x, y, z] = ContractDirection::Axis(axis.to_owned()).unit_vector()?;
                let direction = std::array::from_fn(|i| {
                    x * frame.x_axis[i] + y * frame.y_axis[i] + z * frame.z_axis[i]
                });
                (
                    DatumGeometry::Axis(Support {
                        origin: frame.origin,
                        direction,
                    }),
                    format!(":{:?}", [x.abs(), y.abs(), z.abs()]),
                )
            } else {
                (
                    DatumGeometry::Plane(Support {
                        origin: frame.origin,
                        direction: frame.z_axis,
                    }),
                    String::new(),
                )
            };
            return Ok(Some(Endpoint {
                key: format!("datum:{id}{axis_key}"),
                geometry,
                cylinder: None,
            }));
        }
        if axis.is_some() {
            return Err(format!(
                "datum frame `{id}` is missing or was not evaluated"
            ));
        }
        if let Some(point) = self.view.datum_points.get(&id) {
            return Ok(Some(Endpoint {
                key: format!("datum:{id}"),
                geometry: DatumGeometry::Point(*point),
                cylinder: None,
            }));
        }
        if matches!(target, ContractTarget::Name(_)) {
            let name = id.0.to_ascii_uppercase();
            let origin = [0.0; 3];
            let geometry = match name.as_str() {
                "XY" => DatumGeometry::Plane(Support {
                    origin,
                    direction: [0.0, 0.0, 1.0],
                }),
                "XZ" => DatumGeometry::Plane(Support {
                    origin,
                    direction: [0.0, 1.0, 0.0],
                }),
                "YZ" => DatumGeometry::Plane(Support {
                    origin,
                    direction: [1.0, 0.0, 0.0],
                }),
                "X_AXIS" | "Y_AXIS" | "Z_AXIS" | "+X" | "-X" | "+Y" | "-Y" | "+Z" | "-Z" => {
                    let direction = ContractDirection::Axis(name).unit_vector()?.map(f64::abs);
                    return Ok(Some(Endpoint {
                        key: format!("world-axis:{direction:?}"),
                        geometry: DatumGeometry::Axis(Support { origin, direction }),
                        cylinder: None,
                    }));
                }
                _ => return Ok(None),
            };
            return Ok(Some(Endpoint {
                key: format!("world:{name}"),
                geometry,
                cylinder: None,
            }));
        }
        Ok(None)
    }
}

struct Endpoint {
    key: String,
    geometry: DatumGeometry,
    cylinder: Option<(CylindricalKind, f64)>,
}

fn interface_candidates(
    geometry: &ContractGeometry<'_, '_>,
    spec: &InterfacesCheck,
) -> Result<Vec<usize>, String> {
    let kind = spec.kind.trim().to_ascii_lowercase();
    if !matches!(
        kind.as_str(),
        "bore" | "shaft_seat" | "mounting_face" | "bolt_pattern" | "datum"
    ) {
        return Err(format!("unsupported interface kind `{kind}`"));
    }
    let linear = linear_tolerance(spec.tolerance.as_ref(), 0.05)?;
    let angular = angular_tolerance(spec.angular_tolerance_deg)?;
    let normal = spec
        .normal
        .as_ref()
        .map(ContractDirection::unit_vector)
        .transpose()?;
    let nominal_is_diameter = matches!(kind.as_str(), "bore" | "shaft_seat" | "bolt_pattern")
        && spec.diameter_mm.is_none();
    let diameter = spec.diameter_mm.or(if nominal_is_diameter {
        spec.nominal_mm
    } else {
        None
    });
    if diameter
        .into_iter()
        .chain(spec.pitch_circle_diameter_mm)
        .any(|value| !value.is_finite() || value <= 0.0)
    {
        return Err("diameters must be finite and positive".to_owned());
    }
    if spec.count == Some(0)
        || (kind != "bolt_pattern" && spec.count.is_some_and(|count| count > 1))
    {
        return Err(
            "declare each required interface separately, or use count for a bolt pattern"
                .to_owned(),
        );
    }
    let offset = if nominal_is_diameter {
        0.0
    } else {
        spec.nominal_mm.unwrap_or(0.0)
    };
    if !offset.is_finite() {
        return Err("nominal_mm must be finite".to_owned());
    }
    let scope = geometry.scope(spec.target.as_ref())?;
    let datum = spec
        .datum_ref
        .as_ref()
        .map(|target| {
            geometry
                .reference(target, &BTreeMap::new(), |_| true)
                .map(|endpoint| endpoint.geometry)
                .map_err(|reason| format!("datum_ref: {reason}"))
        })
        .transpose()?;
    if kind == "mounting_face" && normal.is_none() && datum.is_none() && spec.target.is_none() {
        return Err("mounting face needs a target, normal, or datum_ref".to_owned());
    }
    let matches = geometry
        .features
        .iter()
        .enumerate()
        .filter(|(_, feature)| {
            if !scope
                .iter()
                .any(|scope| scope.contains(feature.body, feature.face))
                || (spec.preserve_exact_brep && !feature.face.exact_interface)
            {
                return false;
            }
            let diameter_matches =
                |radius: f64| diameter.is_none_or(|d| (2.0 * radius - d).abs() <= linear);
            let valid_cylinder = |kind| {
                feature
                    .cylinder
                    .is_some_and(|(actual, radius)| actual == kind && diameter_matches(radius))
            };
            let correct_kind = match kind.as_str() {
                "bore" => valid_cylinder(CylindricalKind::Bore),
                "shaft_seat" => valid_cylinder(CylindricalKind::Boss),
                "mounting_face" => matches!(feature.datum, DatumGeometry::Plane(_)),
                "bolt_pattern" => {
                    feature.pattern.as_ref().is_some_and(|pattern| {
                        spec.count
                            .is_none_or(|count| count == feature.resources.len())
                            && diameter_matches(pattern.hole_radius_mm)
                            && match spec.pitch_circle_diameter_mm {
                                Some(pitch) => pattern
                                    .pitch_circle_radius_mm
                                    .is_some_and(|actual| (2.0 * actual - pitch).abs() <= linear),
                                None => true,
                            }
                    }) || (spec.pitch_circle_diameter_mm.is_none()
                        && spec.count.is_none_or(|count| count == 1)
                        && valid_cylinder(CylindricalKind::Bore))
                }
                "datum" => feature.pattern.is_none(),
                _ => false,
            };
            correct_kind
                && normal.is_none_or(|normal| {
                    feature.datum.direction().is_some_and(|actual| {
                        axis_angle(actual, normal, kind != "mounting_face") <= angular
                    })
                })
                && datum.is_none_or(|datum| {
                    datum_matches(feature.datum, datum, offset, linear, angular)
                })
                && (datum.is_some()
                    || !matches!(kind.as_str(), "mounting_face" | "datum")
                    || spec.nominal_mm.is_none_or(|offset| match feature.datum {
                        DatumGeometry::Plane(plane) => {
                            (dot3(plane.origin, plane.direction) - offset).abs() <= linear
                        }
                        _ => false,
                    }))
        })
        .map(|(index, _)| index)
        .collect();
    Ok(matches)
}

fn evaluate_mate_pair(
    geometry: &ContractGeometry<'_, '_>,
    spec: &MatingSpec,
    interfaces: &BTreeMap<String, InterfaceBinding>,
    used_pairs: &mut BTreeSet<(String, String, String)>,
) -> Result<Option<String>, String> {
    let kind = match spec.kind.trim().to_ascii_lowercase().as_str() {
        "coaxial" | "concentric" => "coaxial",
        "coplanar" => "coplanar",
        "coincident" => "coincident",
        "distance" => "distance",
        "clearance" => "clearance",
        "parallel" => "parallel",
        "perpendicular" => "perpendicular",
        other => return Err(format!("unsupported mate kind `{other}`")),
    };
    let a = spec.target.as_ref().ok_or("missing target endpoint")?;
    let b = spec
        .datum_ref
        .as_ref()
        .ok_or("missing datum_ref endpoint")?;
    let linear = linear_tolerance(spec.tolerance.as_ref(), 1.0e-6)?;
    let angular = angular_tolerance(spec.angular_tolerance_deg)?;
    let nominal = if matches!(kind, "distance" | "clearance") {
        spec.nominal_mm
            .filter(|value| value.is_finite() && *value >= 0.0)
            .ok_or("distance or clearance needs a finite nonnegative nominal_mm")?
    } else {
        0.0
    };
    if matches!(kind, "distance" | "clearance")
        && let (Some(a), Some(b)) = (
            whole_body(geometry, a, interfaces),
            whole_body(geometry, b, interfaces),
        )
    {
        if let Some(reason) =
            reserve_pair(used_pairs, kind, format!("body:{a}"), format!("body:{b}"))
        {
            return Ok(Some(reason));
        }
        let (distance, overlaps) = body_distance(
            geometry.view.kernel,
            geometry.bodies[a].1,
            geometry.bodies[b].1,
        )?;
        return Ok(if kind == "clearance" && overlaps {
            Some("the paired solids overlap".to_owned())
        } else {
            distance_mismatch(kind, distance, nominal, linear)?
        });
    }
    let accepts = |datum| match kind {
        "coaxial" => matches!(datum, DatumGeometry::Axis(_)),
        "coplanar" => matches!(datum, DatumGeometry::Plane(_)),
        _ => true,
    };
    let a = geometry
        .reference(a, interfaces, accepts)
        .map_err(|err| format!("target: {err}"))?;
    let b = geometry
        .reference(b, interfaces, accepts)
        .map_err(|err| format!("datum_ref: {err}"))?;
    if !accepts(a.geometry) || !accepts(b.geometry) {
        return Err(format!("incompatible datum geometry for {kind}"));
    }
    if let Some(reason) = reserve_pair(used_pairs, kind, a.key, b.key) {
        return Ok(Some(reason));
    }
    let mismatch = match kind {
        "coaxial" | "coplanar" | "coincident" => {
            (!datum_matches(a.geometry, b.geometry, 0.0, linear, angular))
                .then(|| format!("alignment exceeds {linear} mm or {angular} degrees"))
        }
        "distance" => distance_mismatch(
            kind,
            support_distance(a.geometry, b.geometry),
            nominal,
            linear,
        )?,
        "clearance" => {
            let clearance = match (a.geometry, b.geometry, a.cylinder, b.cylinder) {
                (
                    DatumGeometry::Axis(a),
                    DatumGeometry::Axis(b),
                    Some((ka, ra)),
                    Some((kb, rb)),
                ) => {
                    let gap = match (ka, kb) {
                        (CylindricalKind::Bore, CylindricalKind::Boss) => ra - rb,
                        (CylindricalKind::Boss, CylindricalKind::Bore) => rb - ra,
                        _ => return Err("radial clearance requires a bore and a shaft".to_owned()),
                    };
                    if axis_angle(a.direction, b.direction, true) > 1.0e-8 {
                        return Err("radial clearance requires parallel cylinder axes".to_owned());
                    }
                    gap - axis_offset(a, b)
                }
                (DatumGeometry::Plane(a), DatumGeometry::Plane(b), _, _) => {
                    support_distance(DatumGeometry::Plane(a), DatumGeometry::Plane(b))
                }
                _ => {
                    return Err(
                        "clearance needs two solids, two planes, or a bore/shaft pair".to_owned(),
                    );
                }
            };
            distance_mismatch(kind, clearance, nominal, linear)?
        }
        "parallel" | "perpendicular" => {
            let (Some(a), Some(b)) = (a.geometry.direction(), b.geometry.direction()) else {
                return Err("angular mate requires two directed features".to_owned());
            };
            let angle = axis_angle(a, b, true);
            let expected = if kind == "parallel" { 0.0 } else { 90.0 };
            ((angle - expected).abs() > angular).then(|| {
                format!("angle {angle:.6}° differs from {expected}° by more than {angular}°")
            })
        }
        _ => unreachable!(),
    };
    Ok(mismatch)
}

fn body_distance(
    kernel: &dyn GeometryKernel,
    a: &SolidShape,
    b: &SolidShape,
) -> Result<(f64, bool), String> {
    if let (
        CsgNode::Box {
            min: a_min,
            max: a_max,
        },
        CsgNode::Box {
            min: b_min,
            max: b_max,
        },
    ) = (&a.csg, &b.csg)
        && a.exact_brep
        && b.exact_brep
    {
        let gaps = std::array::from_fn(|i| (a_min[i] - b_max[i]).max(b_min[i] - a_max[i]));
        return Ok((
            norm3(gaps.map(|gap| gap.max(0.0))),
            gaps.iter().all(|&gap| gap < 0.0),
        ));
    }
    let exact = kernel
        .measure_exact_distance_extrema(a, b)
        .map_err(|err| format!("exact body distance unavailable: {err}"))?
        .ok_or("exact body distance unavailable for this kernel and geometry")?;
    Ok((exact.min_distance_mm, exact.penetration_volume_mm3 > 0.0))
}

fn distance_mismatch(
    kind: &str,
    actual: f64,
    nominal: f64,
    tolerance: f64,
) -> Result<Option<String>, String> {
    if !actual.is_finite() {
        return Err(format!("measured {kind} is not finite"));
    }
    if kind == "clearance" {
        let minimum = (nominal - tolerance).max(0.0);
        Ok((actual < minimum).then(|| {
            format!("clearance {actual:.6} mm is below the permitted minimum {minimum} mm")
        }))
    } else {
        Ok(((actual - nominal).abs() > tolerance).then(|| {
            format!("distance {actual:.6} mm differs from {nominal} mm by more than {tolerance} mm")
        }))
    }
}

fn whole_body(
    geometry: &ContractGeometry<'_, '_>,
    target: &ContractTarget,
    interfaces: &BTreeMap<String, InterfaceBinding>,
) -> Option<usize> {
    if matches!(target, ContractTarget::Name(id) if interfaces.contains_key(id.trim())) {
        return None;
    }
    let scope = geometry.scope(Some(target)).ok()?;
    match scope.as_slice() {
        [
            Scope {
                body,
                component: None,
                face: None,
            },
        ] => Some(*body),
        _ => None,
    }
}

fn reserve_pair(
    used: &mut BTreeSet<(String, String, String)>,
    kind: &str,
    a: String,
    b: String,
) -> Option<String> {
    if a == b {
        return Some("both endpoints resolve to the same geometry".to_owned());
    }
    let (a, b) = if a < b { (a, b) } else { (b, a) };
    (!used.insert((kind.to_owned(), a, b)))
        .then(|| "the same geometry pair is already assigned to another mate".to_owned())
}

impl DatumGeometry {
    fn is_equivalent_to(self, other: Self) -> bool {
        match (self, other) {
            (Self::Point(a), Self::Point(b)) => norm3(sub3(a, b)) <= GEOMETRY_TOL_MM,
            (Self::Axis(a), Self::Axis(b)) => a.is_coaxial(b),
            (Self::Plane(a), Self::Plane(b)) => {
                let delta = sub3(a.origin, b.origin);
                a.is_parallel_to(b)
                    && dot3(delta, a.direction)
                        .abs()
                        .max(dot3(delta, b.direction).abs())
                        <= GEOMETRY_TOL_MM
            }
            _ => false,
        }
    }

    fn direction(self) -> Option<[f64; 3]> {
        match self {
            Self::Axis(support) | Self::Plane(support) => Some(support.direction),
            Self::Point(_) => None,
        }
    }
}

fn datum_matches(
    a: DatumGeometry,
    b: DatumGeometry,
    nominal: f64,
    linear: f64,
    angular: f64,
) -> bool {
    match (a, b) {
        (DatumGeometry::Axis(a), DatumGeometry::Axis(b)) => {
            axis_angle(a.direction, b.direction, true) <= angular
                && (axis_offset(a, b) - nominal).abs() <= linear
        }
        (DatumGeometry::Plane(a), DatumGeometry::Plane(b)) => {
            axis_angle(a.direction, b.direction, true) <= angular
                && (dot3(sub3(a.origin, b.origin), b.direction) - nominal).abs() <= linear
        }
        (DatumGeometry::Axis(axis), DatumGeometry::Plane(plane)) => {
            axis_angle(axis.direction, plane.direction, true) <= angular
                && (dot3(sub3(axis.origin, plane.origin), plane.direction) - nominal).abs()
                    <= linear
        }
        (a, b) => (support_distance(a, b) - nominal).abs() <= linear,
    }
}

fn support_distance(a: DatumGeometry, b: DatumGeometry) -> f64 {
    use DatumGeometry::{Axis, Plane, Point};
    match (a, b) {
        (Point(a), Point(b)) => norm3(sub3(a, b)),
        (Axis(axis), Point(point)) | (Point(point), Axis(axis)) => {
            norm3(cross3(sub3(point, axis.origin), axis.direction))
        }
        (Plane(plane), Point(point)) | (Point(point), Plane(plane)) => {
            dot3(sub3(point, plane.origin), plane.direction).abs()
        }
        (Plane(a), Plane(b)) => {
            if norm3(cross3(a.direction, b.direction)) <= 1.0e-12 {
                dot3(sub3(a.origin, b.origin), b.direction).abs()
            } else {
                0.0
            }
        }
        (Axis(axis), Plane(plane)) | (Plane(plane), Axis(axis)) => {
            if dot3(axis.direction, plane.direction).abs() <= 1.0e-12 {
                dot3(sub3(axis.origin, plane.origin), plane.direction).abs()
            } else {
                0.0
            }
        }
        (Axis(a), Axis(b)) => {
            let perpendicular = cross3(a.direction, b.direction);
            let length = norm3(perpendicular);
            if length <= 1.0e-12 {
                axis_offset(a, b)
            } else {
                dot3(sub3(a.origin, b.origin), perpendicular).abs() / length
            }
        }
    }
}

fn axis_offset(a: Support, b: Support) -> f64 {
    let delta = sub3(a.origin, b.origin);
    norm3(cross3(delta, a.direction)).max(norm3(cross3(delta, b.direction)))
}

fn axis_angle(a: [f64; 3], b: [f64; 3], unsigned: bool) -> f64 {
    let dot = dot3(a, b);
    norm3(cross3(a, b))
        .atan2(if unsigned { dot.abs() } else { dot })
        .to_degrees()
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3([x, y, z]: [f64; 3]) -> f64 {
    x.hypot(y).hypot(z)
}

fn linear_tolerance(
    tolerance: Option<&ContractTolerance>,
    fallback: f64,
) -> Result<f64, &'static str> {
    tolerance.map_or(Ok(fallback), ContractTolerance::millimetres)
}

fn angular_tolerance(tolerance: Option<f64>) -> Result<f64, &'static str> {
    let tolerance = tolerance.unwrap_or(1.0e-3);
    if (0.0..=180.0).contains(&tolerance) {
        Ok(tolerance)
    } else {
        Err("angular_tolerance_deg must be between 0 and 180")
    }
}

fn evaluate_units_check(
    view: &VerifyView<'_>,
    contract: &DesignContract,
    verified_attrs: &mut BTreeSet<String>,
) -> Option<VerificationCheck> {
    let raw = contract.attributes.get("units")?;
    let trimmed = raw.trim();
    let expected_length = if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        match &val {
            Value::String(s) => s.trim().to_owned(),
            Value::Object(map) => match map.get("length").and_then(Value::as_str) {
                Some(s) => s.trim().to_owned(),
                None => {
                    return Some(VerificationCheck::new(
                        "L2_UNITS",
                        VerificationLayer::L2InterfacesConstraints,
                        TriVerdict::Unknown,
                        "design contract `units` object is missing `length`",
                    ));
                }
            },
            _ => {
                return Some(VerificationCheck::new(
                    "L2_UNITS",
                    VerificationLayer::L2InterfacesConstraints,
                    TriVerdict::Unknown,
                    "design contract `units` has invalid format",
                ));
            }
        }
    } else if !trimmed.is_empty() {
        trimmed.to_owned()
    } else {
        return Some(VerificationCheck::new(
            "L2_UNITS",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            "design contract `units` is empty",
        ));
    };

    if !matches!(
        expected_length.to_ascii_lowercase().as_str(),
        "mm" | "m" | "in" | "um" | "cm" | "ft"
    ) {
        return Some(VerificationCheck::new(
            "L2_UNITS",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            format!("design contract `units` `{expected_length}` is not a recognized length unit"),
        ));
    }

    verified_attrs.insert("units".to_owned());
    let actual_length = view.graph.units.length.as_str();
    if actual_length.eq_ignore_ascii_case(&expected_length) {
        Some(
            VerificationCheck::new(
                "L2_UNITS",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Pass,
                format!("document length units `{actual_length}` match design contract"),
            )
            .with_evidence("units", actual_length),
        )
    } else {
        Some(
            VerificationCheck::new(
                "L2_UNITS",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Fail,
                format!("document length units `{actual_length}` do not match contract `{expected_length}`"),
            )
            .with_evidence("expected_units", expected_length)
            .with_evidence("actual_units", actual_length),
        )
    }
}

fn parse_vec3_json(value: &Value) -> Option<[f64; 3]> {
    let arr = value.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    let z = arr[2].as_f64()?;
    (x.is_finite() && y.is_finite() && z.is_finite()).then_some([x, y, z])
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn is_design_contract(node_id: &str, kind: &DesignAssertionKind) -> bool {
    if node_id == "__design_contract" {
        return true;
    }
    match kind {
        DesignAssertionKind::Custom { expression, .. } => {
            serde_json::from_str::<DesignContract>(expression).is_ok()
        }
        _ => false,
    }
}

fn assertion_check(
    view: &VerifyView<'_>,
    target: Option<&NodeId>,
    assertion_id: &str,
    kind: &DesignAssertionKind,
    visited: &mut BTreeSet<String>,
) -> VerificationCheck {
    match kind {
        DesignAssertionKind::VolumeBounds { min_mm3, max_mm3 } => {
            let resolved_volume = match target {
                Some(target_id) => view.output_solids.get(target_id).and_then(|solid| {
                    let volume = view.kernel.check_solid(solid).volume_mm3;
                    (volume.is_finite() && volume > 0.0).then_some(volume)
                }),
                None => primary_volume(view.graph, view.kernel, view.output_solids),
            };
            match resolved_volume {
                Some(volume) => {
                    let below = min_mm3.is_some_and(|min| volume + 1.0e-6 < min);
                    let above = max_mm3.is_some_and(|max| volume - 1.0e-6 > max);
                    let mut check = if below || above {
                        VerificationCheck::new(
                            "L2_VOLUME",
                            VerificationLayer::L2InterfacesConstraints,
                            TriVerdict::Fail,
                            format!(
                                "assertion `{assertion_id}` volume {volume} mm^3 is outside bounds"
                            ),
                        )
                    } else {
                        VerificationCheck::new(
                            "L2_VOLUME",
                            VerificationLayer::L2InterfacesConstraints,
                            TriVerdict::Pass,
                            format!("assertion `{assertion_id}` volume is inside bounds"),
                        )
                    }
                    .with_evidence("volume_mm3", volume);
                    if let Some(target_id) = target {
                        check = check.with_evidence("target", target_id.0.clone());
                    }
                    check
                }
                None => {
                    let mut check = VerificationCheck::new(
                        "L2_VOLUME",
                        VerificationLayer::L2InterfacesConstraints,
                        TriVerdict::Fail,
                        match target {
                            Some(target_id) => format!(
                                "assertion `{assertion_id}` target `{}` has no positive solid volume",
                                target_id.0
                            ),
                            None => format!(
                                "assertion `{assertion_id}` has no positive solid volume"
                            ),
                        },
                    );
                    if let Some(target_id) = target {
                        check = check.with_evidence("target", target_id.0.clone());
                    }
                    check
                }
            }
        }
        DesignAssertionKind::MinWallThickness { min } => {
            match length_mm(view.graph, min).filter(|mm| mm.is_finite() && *mm > 0.0) {
                Some(min_mm) => {
                let (status, message, summary) = match target {
                    Some(target_id) => match view.output_solids.get(target_id) {
                        Some(solid) => {
                            crate::l3_dfm::evaluate_min_wall_check(&[(target_id, solid)], min_mm)
                        }
                        None => (
                            TriVerdict::Fail,
                            format!("target `{}` has no evaluated solid for DFM", target_id.0),
                            None,
                        ),
                    },
                    None => {
                        let terminal = select_solids(view.graph, view.output_solids, None, None)
                            .unwrap_or_default();
                        crate::l3_dfm::evaluate_min_wall_check(&terminal, min_mm)
                    }
                };
                let mut check = VerificationCheck::new(
                    "L2_MIN_WALL",
                    VerificationLayer::L2InterfacesConstraints,
                    status,
                    format!("assertion `{assertion_id}`: {message}"),
                )
                .with_evidence("min_wall_mm", min_mm);
                if let Some(target_id) = target {
                    check = check.with_evidence("target", target_id.0.clone());
                }
                if let Some(summary) = summary {
                    if let Some(measured) = summary.min_measured_wall_mm {
                        check = check.with_evidence("min_measured_wall_mm", measured);
                    }
                    if !summary.repair_hints.is_empty() {
                        check = check.with_evidence(
                            "repair_hints",
                            serde_json::json!(summary.repair_hints),
                        );
                    }
                }
                check
            }
            None => VerificationCheck::new(
                "L2_MIN_WALL",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Unknown,
                format!("assertion `{assertion_id}` wall thickness is not a valid positive length"),
            ),
            }
        }
        DesignAssertionKind::BooleanCondition { condition } => {
            evaluate_boolean_condition(view, assertion_id, condition, visited)
        }
        DesignAssertionKind::Custom { .. } => VerificationCheck::new(
            "L2_CUSTOM",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            format!("assertion `{assertion_id}` is an external expression and was not executed"),
        ),
    }
}

fn evaluate_boolean_condition(
    view: &VerifyView<'_>,
    assertion_id: &str,
    condition: &NodeId,
    visited: &mut BTreeSet<String>,
) -> VerificationCheck {
    let Some(node) = view.graph.nodes.get(&condition.0) else {
        return VerificationCheck::new(
            "L2_BOOLEAN",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Fail,
            format!("assertion `{assertion_id}` condition `{}` is missing", condition.0),
        );
    };
    let eval_state = view.eval_facts.node_states.get(&condition.0);
    if matches!(node.state, NodeState::Suppressed)
        || matches!(eval_state, Some(NodeState::Suppressed))
    {
        return VerificationCheck::new(
            "L2_BOOLEAN",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            format!(
                "assertion `{assertion_id}` condition `{}` is suppressed",
                condition.0
            ),
        );
    }
    if view.eval_facts.failed_ids.contains(&condition.0)
        || matches!(node.state, NodeState::FailedWithRollback { .. })
        || matches!(eval_state, Some(NodeState::FailedWithRollback { .. }))
    {
        return VerificationCheck::new(
            "L2_BOOLEAN",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Fail,
            format!(
                "assertion `{assertion_id}` condition `{}` failed evaluation",
                condition.0
            ),
        );
    }

    match &node.kind {
        NodeKind::ParameterRef { param_id } => {
            let resolved = resolve_formula_values(view.graph)
                .ok()
                .and_then(|(_, values)| values.get(param_id).cloned())
                .or_else(|| view.graph.parameters.get(&param_id.0).map(|def| def.value.clone()));
            match resolved {
                Some(IrValue::Bool(true)) => VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    TriVerdict::Pass,
                    format!(
                        "assertion `{assertion_id}` condition `{}` evaluated to true",
                        condition.0
                    ),
                )
                .with_evidence("condition_value", true),
                Some(IrValue::Bool(false)) => VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    TriVerdict::Fail,
                    format!(
                        "assertion `{assertion_id}` condition `{}` evaluated to false",
                        condition.0
                    ),
                )
                .with_evidence("condition_value", false),
                _ => VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    TriVerdict::Unknown,
                    format!(
                        "assertion `{assertion_id}` condition `{}` does not resolve to a boolean value",
                        condition.0
                    ),
                ),
            }
        }
        NodeKind::AssertGate => {
            if !visited.insert(condition.0.clone()) {
                return VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    TriVerdict::Unknown,
                    format!(
                        "assertion `{assertion_id}` condition `{}` forms an assertion cycle",
                        condition.0
                    ),
                );
            }
            if let Ok(FeatureSpec::DesignAssertion {
                target,
                assertion_id: nested_id,
                kind: nested_kind,
            }) = node.try_feature_spec()
            {
                if is_design_contract(&node.id.0, &nested_kind) {
                    return VerificationCheck::new(
                        "L2_BOOLEAN",
                        VerificationLayer::L2InterfacesConstraints,
                        TriVerdict::Unknown,
                        format!(
                            "assertion `{assertion_id}` condition `{}` references an unverified design contract",
                            condition.0
                        ),
                    );
                }
                let nested = assertion_check(view, target.as_ref(), &nested_id, &nested_kind, visited);
                return VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    nested.status,
                    format!(
                        "assertion `{assertion_id}` condition `{}`: {}",
                        condition.0, nested.message
                    ),
                );
            }
            if let Some(IrValue::Bool(flag)) = node.inputs.get("condition") {
                return VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    if *flag {
                        TriVerdict::Pass
                    } else {
                        TriVerdict::Fail
                    },
                    format!(
                        "assertion `{assertion_id}` condition `{}` evaluated to {flag}",
                        condition.0
                    ),
                )
                .with_evidence("condition_value", *flag);
            }
            match eval_state {
                Some(NodeState::Valid) => VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    TriVerdict::Pass,
                    format!(
                        "assertion `{assertion_id}` assert gate `{}` passed evaluation",
                        condition.0
                    ),
                ),
                _ => VerificationCheck::new(
                    "L2_BOOLEAN",
                    VerificationLayer::L2InterfacesConstraints,
                    TriVerdict::Unknown,
                    format!(
                        "assertion `{assertion_id}` condition `{}` has no evaluated boolean output",
                        condition.0
                    ),
                ),
            }
        }
        _ => VerificationCheck::new(
            "L2_BOOLEAN",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Unknown,
            format!(
                "assertion `{assertion_id}` condition `{}` does not produce a boolean output",
                condition.0
            ),
        ),
    }
}

fn sketch_check(sketch: &SketchFact) -> VerificationCheck {
    let failed = matches!(
        sketch.status,
        SolveStatus::OverConstrained | SolveStatus::FailedToConverge
    ) || sketch.remaining_dof < 0;
    if failed {
        VerificationCheck::new(
            "L2_SKETCH",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Fail,
            format!(
                "sketch `{}` status {:?} remaining_dof {}",
                sketch.node_id, sketch.status, sketch.remaining_dof
            ),
        )
    } else {
        VerificationCheck::new(
            "L2_SKETCH",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Pass,
            format!(
                "sketch `{}` converged with remaining_dof {}",
                sketch.node_id, sketch.remaining_dof
            ),
        )
        .with_evidence("remaining_dof", sketch.remaining_dof)
    }
}

fn gear_mesh_checks(view: &VerifyView<'_>) -> Vec<VerificationCheck> {
    let mut values = None;
    let mut checks = Vec::new();
    for node in view
        .graph
        .nodes
        .values()
        .filter(|node| node.kind == NodeKind::AssemblyMate && node.state != NodeState::Suppressed)
    {
        let Ok(FeatureSpec::MateConstraint {
            left,
            right,
            mate_kind: MateKindSpec::Gear { ratio },
            ..
        }) = node.try_feature_spec()
        else {
            continue;
        };
        let (Some((left_source, left_spec)), Some((right_source, right_spec))) = (
            gear_feature(view.graph, &left),
            gear_feature(view.graph, &right),
        ) else {
            continue;
        };
        let values = values
            .get_or_insert_with(|| resolve_formula_values(view.graph).map(|(_, values)| values));
        let result = (|| {
            let values = values.as_ref().map_err(|err| err.to_string())?;
            let (a, a_center, a_axis) =
                evaluated_gear(view, &left, &left_source, left_spec, values)?;
            let (b, b_center, b_axis) =
                evaluated_gear(view, &right, &right_source, right_spec, values)?;
            let delta: [f64; 3] = std::array::from_fn(|i| b_center[i] - a_center[i]);
            let along_axis = dot3(delta, a_axis);
            let transverse = std::array::from_fn(|i| delta[i] - along_axis * a_axis[i]);
            let distance = dot3(transverse, transverse).sqrt();
            let parallel = dot3(a_axis, b_axis).abs() >= 1.0 - PARALLEL_TOL;
            let audit = audit_gear_pair_mesh(&a, &b, distance, GEOMETRY_TOL_MM)
                .map_err(|err| err.to_string())?;
            Ok::<_, String>((audit, distance, parallel))
        })();
        let check = match result {
            Ok((audit, distance, parallel)) => {
                let mut hints = Vec::new();
                if !audit.normal_modules_match {
                    hints.push("Set both gears to the same normal module.");
                }
                if !audit.pressure_angles_match {
                    hints.push("Set both gears to the same normal pressure angle.");
                }
                if !audit.helix_angles_match {
                    hints.push(
                        "Use two spur gears or opposite helix hands with equal angle magnitude.",
                    );
                }
                if !parallel {
                    hints.push("Align the two gear axes in parallel.");
                }
                let distance_hint;
                if !audit.center_distance_within_tolerance {
                    distance_hint = format!(
                        "Set the transverse center distance to {:.6} mm (tolerance ±{GEOMETRY_TOL_MM} mm).",
                        audit.nominal_center_distance_mm
                    );
                    hints.push(&distance_hint);
                }
                let (status, message) = if hints.is_empty() {
                    (
                        TriVerdict::Pass,
                        "Gear geometry is compatible at the evaluated center distance".into(),
                    )
                } else {
                    (TriVerdict::Fail, hints.join(" "))
                };
                VerificationCheck::new(
                    "L2_GEAR_MESH",
                    VerificationLayer::L2InterfacesConstraints,
                    status,
                    message,
                )
                .with_evidence("audit", json!(audit))
                .with_evidence("actual_center_distance_mm", distance)
                .with_evidence("center_distance_tolerance_mm", GEOMETRY_TOL_MM)
                .with_evidence("axes_parallel", parallel)
                .with_evidence("remediation", json!(hints))
            }
            Err(error) => VerificationCheck::new(
                "L2_GEAR_MESH",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Fail,
                error,
            )
            .with_evidence(
                "remediation",
                json!([
                    "Ensure both gears evaluate with valid parameters and distinct parallel axes."
                ]),
            ),
        };
        checks.push(
            check
                .with_evidence("mate_node_id", node.id.0.as_str())
                .with_evidence("left_node_id", left.0.as_str())
                .with_evidence("right_node_id", right.0.as_str())
                .with_evidence("declared_ratio", ratio),
        );
    }
    checks
}

fn evaluated_gear(
    view: &VerifyView<'_>,
    endpoint: &NodeId,
    source: &NodeId,
    spec: FeatureSpec,
    values: &BTreeMap<ParamId, IrValue>,
) -> Result<(SpurGearSpec, [f64; 3], [f64; 3]), String> {
    for id in [endpoint, source] {
        if view.eval_facts.node_states.get(&id.0) != Some(&NodeState::Valid) {
            return Err(format!(
                "Gear endpoint or source `{id}` did not evaluate successfully"
            ));
        }
    }
    let helix = match &spec {
        FeatureSpec::HelicalGear { helix_angle, .. } => Some(helix_angle.clone()),
        _ => None,
    };
    let (FeatureSpec::SpurGear {
        module,
        teeth,
        pressure_angle,
        profile_shift_x,
        backlash,
        origin_mm,
        axis,
        ..
    }
    | FeatureSpec::HelicalGear {
        module,
        teeth,
        pressure_angle,
        profile_shift_x,
        backlash,
        origin_mm,
        axis,
        ..
    }) = spec
    else {
        return Err("Expected a spur or helical gear".into());
    };
    let lookup = |param: &ParamId| {
        values
            .get(param)
            .or_else(|| view.graph.parameters.get(&param.0).map(|p| &p.value))
    };
    let node_value = |node: &NodeId| match &view.graph.nodes.get(&node.0)?.kind {
        NodeKind::ParameterRef { param_id } => lookup(param_id),
        _ => None,
    };
    let dimension = |dim: &DimInput| match dim {
        DimInput::Literal(quantity) => Ok(quantity.canonical_value()),
        other => {
            let value = match other {
                DimInput::Param { param_id } => lookup(param_id),
                DimInput::NodeOutput { node_id, .. } => node_value(node_id),
                DimInput::Literal(_) => unreachable!(),
            };
            match value {
                Some(IrValue::Quantity(quantity)) => Ok(quantity.canonical_value()),
                _ => Err("Gear dimension did not resolve to a quantity".to_owned()),
            }
        }
    };
    let teeth = match teeth {
        IntInput::Literal { value } => Some(IrValue::Int(value)),
        IntInput::Param { param_id } => lookup(&param_id).cloned(),
        IntInput::NodeOutput { node_id, .. } => node_value(&node_id).cloned(),
    };
    let Some(IrValue::Int(teeth)) = teeth else {
        return Err("Gear tooth count did not resolve to an integer".into());
    };
    let teeth = u32::try_from(teeth).map_err(|_| "Gear tooth count is out of range")?;
    let defaults = SpurGearInput::default();
    let gear = compute_spur_gear(&SpurGearInput {
        module_mm: dimension(&module)?,
        teeth,
        pressure_angle_deg: pressure_angle
            .as_ref()
            .map(dimension)
            .transpose()?
            .unwrap_or(defaults.pressure_angle_deg),
        backlash_mm: backlash
            .as_ref()
            .map(dimension)
            .transpose()?
            .unwrap_or_default(),
        helix_angle_deg: helix
            .as_ref()
            .map(dimension)
            .transpose()?
            .unwrap_or_default(),
        profile_shift_x: profile_shift_x.unwrap_or_default(),
        ..defaults
    })
    .map_err(|err| err.to_string())?;
    let pose = view
        .eval_facts
        .component_poses
        .get(endpoint)
        .copied()
        .unwrap_or_else(cad_evaluator::Mat4::identity);
    let axis = pose.transform_vector(axis);
    let length = dot3(axis, axis).sqrt();
    Ok((
        gear,
        pose.transform_point(origin_mm),
        axis.map(|value| value / length),
    ))
}

fn mate_check(view: &VerifyView<'_>) -> Option<VerificationCheck> {
    let has_report = view.eval_facts.mates_converged.is_some()
        || !view.eval_facts.conflicting_mates.is_empty()
        || view.eval_facts.unsatisfied_mates > 0;
    if !has_report {
        return None;
    }
    let converged = view.eval_facts.mates_converged.unwrap_or(true);
    if converged
        && view.eval_facts.conflicting_mates.is_empty()
        && view.eval_facts.unsatisfied_mates == 0
    {
        Some(
            VerificationCheck::new(
                "L2_MATES",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Pass,
                "assembly mates converged",
            )
            .with_evidence("total_mates", view.eval_facts.total_mates as u64),
        )
    } else {
        Some(
            VerificationCheck::new(
                "L2_MATES",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Fail,
                format!(
                    "mates did not converge; conflicts [{}]; unsatisfied {}",
                    view.eval_facts.conflicting_mates.join(", "),
                    view.eval_facts.unsatisfied_mates
                ),
            )
            .with_evidence("total_mates", view.eval_facts.total_mates as u64),
        )
    }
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

fn primary_volume(
    graph: &CanonicalGraph,
    kernel: &dyn GeometryKernel,
    solids: &BTreeMap<NodeId, SolidShape>,
) -> Option<f64> {
    let selected = select_solids(graph, solids, None, None).ok()?;
    let (_, solid) = primary_solid(graph, kernel, &selected).ok()?;
    let volume = kernel.check_solid(solid).volume_mm3;
    (volume.is_finite() && volume > 0.0).then_some(volume)
}

fn manufacturing_checks(view: &VerifyView<'_>) -> L3ChecksOutput {
    let terminal = select_solids(view.graph, view.output_solids, None, None).unwrap_or_default();
    crate::l3_dfm::evaluate_l3_checks(
        view.graph,
        &terminal,
        view.eval_facts.fea_declared,
        view.kernel,
        view.kernel_identity,
    )
}

fn roundtrip_check(view: &VerifyView<'_>) -> VerificationCheck {
    if !view.kernel_identity.authoritative {
        return VerificationCheck::new(
            "L4_ANALYTIC",
            VerificationLayer::L4InteropRoundtrip,
            TriVerdict::Unknown,
            "analytic fallback does not run a STEP AP242 re-import",
        );
    }
    let Ok(solids) = select_solids(view.graph, view.output_solids, None, None) else {
        return VerificationCheck::new(
            "L4_NO_SOLID",
            VerificationLayer::L4InteropRoundtrip,
            TriVerdict::Unknown,
            "no evaluated solid for a STEP round-trip",
        );
    };
    let kernel = view.kernel;
    let Ok((_, solid)) = primary_solid(view.graph, kernel, &solids) else {
        return VerificationCheck::new(
            "L4_NO_SOLID",
            VerificationLayer::L4InteropRoundtrip,
            TriVerdict::Unknown,
            "no evaluated solid for a STEP round-trip",
        );
    };
    let before = kernel.check_solid(solid).volume_mm3;
    let exported = match kernel.export_step(solid) {
        Ok(text) => text,
        Err(err) => {
            return VerificationCheck::new(
                "L4_ROUNDTRIP",
                VerificationLayer::L4InteropRoundtrip,
                TriVerdict::Fail,
                format!("STEP export failed: {err}"),
            );
        }
    };
    let Some(span) = solid
        .faces
        .first()
        .map(|face| face.ast_span)
        .or_else(|| solid.edges.first().map(|edge| edge.ast_span))
    else {
        return VerificationCheck::new(
            "L4_ROUNDTRIP",
            VerificationLayer::L4InteropRoundtrip,
            TriVerdict::Unknown,
            "evaluated solid has no source span for STEP re-import",
        );
    };
    match import_occt_bytes(
        exported.as_bytes(),
        OcctImportFormat::Step,
        &OcctImportOptions::default(),
        None,
        false,
        span,
    ) {
        Err(KernelError::BackendUnavailable) => VerificationCheck::new(
            "L4_ANALYTIC",
            VerificationLayer::L4InteropRoundtrip,
            TriVerdict::Unknown,
            "OCCT import is unavailable in this build",
        ),
        Err(err) => VerificationCheck::new(
            "L4_ROUNDTRIP",
            VerificationLayer::L4InteropRoundtrip,
            TriVerdict::Fail,
            format!("STEP re-import failed: {err}"),
        ),
        Ok((imported, _)) => {
            let after = kernel.check_solid(&imported).volume_mm3;
            let tolerance = (before.abs() * 0.001).max(1.0e-3);
            if before.is_finite() && after.is_finite() && (before - after).abs() <= tolerance {
                VerificationCheck::new(
                    "L4_ROUNDTRIP",
                    VerificationLayer::L4InteropRoundtrip,
                    TriVerdict::Pass,
                    "STEP AP242 re-import volume matches",
                )
                .with_evidence("volume_mm3", before)
                .with_evidence("imported_volume_mm3", after)
            } else {
                VerificationCheck::new(
                    "L4_ROUNDTRIP",
                    VerificationLayer::L4InteropRoundtrip,
                    TriVerdict::Fail,
                    format!("STEP round-trip volume {before} mm^3 became {after} mm^3"),
                )
            }
        }
    }
}
