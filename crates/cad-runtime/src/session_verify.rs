use std::collections::{BTreeMap, BTreeSet};

use cad_api::{CanonicalGraph, DesignContract, NodeId, inspect_document_summary};
use cad_evaluator::SolveStatus;
use cad_ir::{
    DesignAssertionKind, DimInput, FeatureSpec, IrValue, KernelIdentity, NodeKind, NodeState,
    TriVerdict, VerificationCheck, VerificationLayer, VerificationReport, resolve_formula_values,
    validate_graph,
};
use cad_kernel_occt::{
    BBox3, GeometryKernel, KernelError, OcctImportFormat, OcctImportOptions, SolidShape,
    import_occt_bytes,
};
use serde_json::Value;

use crate::ai_geometry_queries::{CylindricalKind, query_mating_interfaces};
use crate::l3_dfm::L3ChecksOutput;
use crate::session_eval::{EvalFacts, SketchFact};
use crate::session_export::{primary_solid, select_solids};
use crate::types::{SolidDigest, VerificationProfile};

pub(crate) struct VerifyView<'a> {
    pub(crate) graph: &'a CanonicalGraph,
    pub(crate) output_solids: &'a BTreeMap<NodeId, SolidShape>,
    pub(crate) solid_digest: &'a SolidDigest,
    pub(crate) eval_facts: &'a EvalFacts,
    pub(crate) kernel: &'a dyn GeometryKernel,
    pub(crate) kernel_identity: &'a KernelIdentity,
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
    if let Some(contract) = inspect_document_summary(view.graph).design_contract {
        checks.extend(evaluate_design_contract_l2(
            view,
            &contract,
            l3_verified_attrs,
            l3_unverified_subkeys,
        ));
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

    let mut contract_check = if unverified_keys.is_empty() {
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
    let Some(density_g_cm3) = density_from_catalog.or(density_from_attr) else {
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
    let keys: Vec<&str> = ["interfaces", "mate_specs"]
        .into_iter()
        .filter(|key| contract.attributes.contains_key(*key))
        .collect();
    if keys.is_empty() {
        return None;
    }

    let mut all_specs: Vec<(&str, Vec<Value>)> = Vec::new();
    for key in &keys {
        let raw = contract.attributes[*key].trim();
        if raw.is_empty() {
            verified_attrs.insert((*key).to_owned());
            continue;
        }
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Array(items)) => {
                if items.is_empty() {
                    verified_attrs.insert((*key).to_owned());
                } else {
                    all_specs.push((*key, items));
                }
            }
            _ => {
                return Some(
                    VerificationCheck::new(
                        "L2_INTERFACES",
                        VerificationLayer::L2InterfacesConstraints,
                        TriVerdict::Unknown,
                        format!("design contract `{key}` could not be parsed as a JSON array"),
                    )
                    .with_evidence("attribute", (*key).to_owned()),
                );
            }
        }
    }

    if all_specs.is_empty() {
        return None;
    }

    let terminal = select_solids(view.graph, view.output_solids, None, None).unwrap_or_default();
    let summaries: Vec<_> = terminal
        .iter()
        .map(|(_, solid)| query_mating_interfaces(solid))
        .collect();

    let mut failures = Vec::new();
    let mut unknowns = Vec::new();
    let mut total_checked = 0usize;

    for (attr_key, items) in all_specs {
        let mut key_unknown = false;
        for (idx, item) in items.iter().enumerate() {
            total_checked += 1;
            let Some(obj) = item.as_object() else {
                unknowns.push(format!("{attr_key}[{idx}] is not a JSON object"));
                key_unknown = true;
                continue;
            };
            let label = obj
                .get("interface_id")
                .or_else(|| obj.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("unnamed");
            let Some(kind) = obj.get("kind").and_then(Value::as_str).map(str::to_ascii_lowercase) else {
                unknowns.push(format!("{attr_key}[{idx}] (`{label}`) missing `kind`"));
                key_unknown = true;
                continue;
            };

            match kind.as_str() {
                "coaxial" | "coincident" | "concentric" | "distance" | "parallel"
                | "perpendicular" | "mate" => {
                    if view.eval_facts.mates_converged == Some(false)
                        || !view.eval_facts.conflicting_mates.is_empty()
                        || view.eval_facts.unsatisfied_mates > 0
                    {
                        failures.push(format!(
                            "mate `{label}` ({kind}) failed assembly mate convergence"
                        ));
                    } else if view.eval_facts.mates_converged.is_none()
                        || view.eval_facts.total_mates == 0
                    {
                        unknowns.push(format!(
                            "mate `{label}` ({kind}) has no evaluated assembly mate report"
                        ));
                        key_unknown = true;
                    }
                }
                "bore" | "shaft_seat" => {
                    if terminal.is_empty() {
                        unknowns.push(format!(
                            "interface `{label}` ({kind}) has no evaluated solid"
                        ));
                        key_unknown = true;
                        continue;
                    }
                    let expected_kind = if kind == "bore" {
                        CylindricalKind::Bore
                    } else {
                        CylindricalKind::Boss
                    };
                    let diam_opt = match parse_optional_positive_f64(
                        obj.get("diameter_mm").or_else(|| obj.get("nominal_mm")),
                    ) {
                        Ok(d) => d,
                        Err(msg) => {
                            unknowns.push(format!("interface `{label}` ({kind}): {msg}"));
                            key_unknown = true;
                            continue;
                        }
                    };
                    let axis_opt = match parse_optional_unit_axis(
                        obj.get("normal").or_else(|| obj.get("axis")),
                    ) {
                        Ok(a) => a,
                        Err(msg) => {
                            unknowns.push(format!("interface `{label}` ({kind}): {msg}"));
                            key_unknown = true;
                            continue;
                        }
                    };
                    let require_exact = obj
                        .get("preserve_exact_brep")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let matched = summaries.iter().flat_map(|s| s.cylindrical_interfaces.iter()).any(|cyl| {
                        cyl.kind == expected_kind
                            && diam_opt.is_none_or(|d| (cyl.radius_mm * 2.0 - d).abs() <= 0.05)
                            && axis_opt.is_none_or(|a| dot3(cyl.axis, a).abs() >= 0.99)
                            && (!require_exact || cyl.exact_interface)
                    });
                    if !matched {
                        failures.push(format!(
                            "interface `{label}` ({kind}) not found on evaluated solids"
                        ));
                    }
                }
                "mounting_face" => {
                    if terminal.is_empty() {
                        unknowns.push(format!(
                            "interface `{label}` (mounting_face) has no evaluated solid"
                        ));
                        key_unknown = true;
                        continue;
                    }
                    let normal_opt = match parse_optional_unit_axis(obj.get("normal")) {
                        Ok(n) => n,
                        Err(msg) => {
                            unknowns.push(format!("interface `{label}` (mounting_face): {msg}"));
                            key_unknown = true;
                            continue;
                        }
                    };
                    let Some(target_normal) = normal_opt else {
                        unknowns.push(format!(
                            "interface `{label}` (mounting_face) omits `normal` orientation"
                        ));
                        key_unknown = true;
                        continue;
                    };
                    let matched = summaries
                        .iter()
                        .flat_map(|s| s.planar_datums.iter())
                        .any(|datum| dot3(datum.normal, target_normal) >= 0.99);
                    if !matched {
                        failures.push(format!(
                            "interface `{label}` (mounting_face) normal {:?} not found",
                            target_normal
                        ));
                    }
                }
                "bolt_pattern" => {
                    if terminal.is_empty() {
                        unknowns.push(format!(
                            "interface `{label}` (bolt_pattern) has no evaluated solid"
                        ));
                        key_unknown = true;
                        continue;
                    }
                    let count_opt = match obj.get("count") {
                        None => None,
                        Some(v) => match v.as_u64().filter(|c| *c >= 1) {
                            Some(c) => Some(c as usize),
                            None => {
                                unknowns.push(format!(
                                    "interface `{label}` (bolt_pattern) invalid `count`"
                                ));
                                key_unknown = true;
                                continue;
                            }
                        },
                    };
                    let diam_opt = match parse_optional_positive_f64(
                        obj.get("diameter_mm").or_else(|| obj.get("nominal_mm")),
                    ) {
                        Ok(d) => d,
                        Err(msg) => {
                            unknowns.push(format!("interface `{label}` (bolt_pattern): {msg}"));
                            key_unknown = true;
                            continue;
                        }
                    };
                    let pcd_opt =
                        match parse_optional_positive_f64(obj.get("pitch_circle_diameter_mm")) {
                            Ok(p) => p,
                            Err(msg) => {
                                unknowns.push(format!("interface `{label}` (bolt_pattern): {msg}"));
                                key_unknown = true;
                                continue;
                            }
                        };
                    let normal_opt = match parse_optional_unit_axis(
                        obj.get("normal").or_else(|| obj.get("axis")),
                    ) {
                        Ok(n) => n,
                        Err(msg) => {
                            unknowns.push(format!("interface `{label}` (bolt_pattern): {msg}"));
                            key_unknown = true;
                            continue;
                        }
                    };

                    let mut matched = summaries
                        .iter()
                        .flat_map(|s| s.bolt_hole_patterns.iter())
                        .any(|pat| {
                            count_opt.is_none_or(|c| pat.hole_centers_mm.len() == c)
                                && diam_opt
                                    .is_none_or(|d| (pat.hole_radius_mm * 2.0 - d).abs() <= 0.05)
                                && pcd_opt.is_none_or(|p| {
                                    (pat.pitch_circle_radius_mm * 2.0 - p).abs() <= 0.05
                                })
                                && normal_opt.is_none_or(|n| dot3(pat.axis, n).abs() >= 0.99)
                        });
                    if !matched && pcd_opt.is_none() {
                        let req_count = count_opt.unwrap_or(1);
                        let matching_bores = summaries
                            .iter()
                            .flat_map(|s| s.cylindrical_interfaces.iter())
                            .filter(|cyl| {
                                cyl.kind == CylindricalKind::Bore
                                    && diam_opt
                                        .is_none_or(|d| (cyl.radius_mm * 2.0 - d).abs() <= 0.05)
                                    && normal_opt.is_none_or(|n| dot3(cyl.axis, n).abs() >= 0.99)
                            })
                            .count();
                        matched = matching_bores >= req_count;
                    }
                    if !matched {
                        failures.push(format!(
                            "interface `{label}` (bolt_pattern) not matched on evaluated solids"
                        ));
                    }
                }
                other => {
                    unknowns.push(format!(
                        "interface `{label}` uses unsupported kind `{other}`"
                    ));
                    key_unknown = true;
                }
            }
        }
        if !key_unknown {
            verified_attrs.insert(attr_key.to_owned());
        }
    }

    if !failures.is_empty() {
        Some(
            VerificationCheck::new(
                "L2_INTERFACES",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Fail,
                format!("interface/mate verification failed: {}", failures.join("; ")),
            )
            .with_evidence("checked_count", total_checked as u64)
            .with_evidence("failures", failures),
        )
    } else if !unknowns.is_empty() {
        Some(
            VerificationCheck::new(
                "L2_INTERFACES",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Unknown,
                format!("interface/mate verification incomplete: {}", unknowns.join("; ")),
            )
            .with_evidence("checked_count", total_checked as u64)
            .with_evidence("unknowns", unknowns),
        )
    } else {
        Some(
            VerificationCheck::new(
                "L2_INTERFACES",
                VerificationLayer::L2InterfacesConstraints,
                TriVerdict::Pass,
                format!("verified {total_checked} declared interface/mate specification(s)"),
            )
            .with_evidence("checked_count", total_checked as u64),
        )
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

fn parse_optional_positive_f64(value: Option<&Value>) -> Result<Option<f64>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(num) = val.as_f64() else {
        return Err("numeric dimension must be a number");
    };
    if !num.is_finite() || num <= 0.0 {
        return Err("numeric dimension must be finite and positive");
    }
    Ok(Some(num))
}

fn parse_optional_unit_axis(value: Option<&Value>) -> Result<Option<[f64; 3]>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let raw = if let Some(s) = val.as_str() {
        match s.trim().to_ascii_uppercase().as_str() {
            "+X" | "X" | "X_AXIS" => [1.0, 0.0, 0.0],
            "-X" => [-1.0, 0.0, 0.0],
            "+Y" | "Y" | "Y_AXIS" => [0.0, 1.0, 0.0],
            "-Y" => [0.0, -1.0, 0.0],
            "+Z" | "Z" | "Z_AXIS" => [0.0, 0.0, 1.0],
            "-Z" => [0.0, 0.0, -1.0],
            _ => return Err("unrecognized axis token"),
        }
    } else if let Some(v) = parse_vec3_json(val) {
        v
    } else {
        return Err("axis must be an axis token or 3D vector");
    };
    let len = (raw[0] * raw[0] + raw[1] * raw[1] + raw[2] * raw[2]).sqrt();
    if !len.is_finite() || len <= 1.0e-12 {
        return Err("axis vector must be non-zero");
    }
    Ok(Some([raw[0] / len, raw[1] / len, raw[2] / len]))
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
        Some(VerificationCheck::new(
            "L2_MATES",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Pass,
            "assembly mates converged",
        ))
    } else {
        Some(VerificationCheck::new(
            "L2_MATES",
            VerificationLayer::L2InterfacesConstraints,
            TriVerdict::Fail,
            format!(
                "mates did not converge; conflicts [{}]; unsatisfied {}",
                view.eval_facts.conflicting_mates.join(", "),
                view.eval_facts.unsatisfied_mates
            ),
        ))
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
