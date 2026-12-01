//! Stage 3: View assignment, feature co-location, acyclic span-chain pruning,
//! and hidden-feature section suggestions.

use std::collections::{HashMap, HashSet};

use cad_ir::{
    AutoDimOmittedItem, AutoDimPolicy, AutoDimSectionSuggestion, PmiPayload, ToleranceSpec,
};
use cad_kernel_occt::SolidShape;
use cad_math::dot3;

use super::extract::{
    DimRequirement, DimRequirementSet, OverlayRequirement, RequirementGeometry, RequirementPriority,
};
use super::parallel;
use super::section_advisor;
use super::visibility::{
    SolidVisibilityOracle, VisibilityClass, classify_point_visibility,
};
use crate::drawing_sheet::views::ProjectedViewContext;

const STATION_QUANTUM_MM: f64 = 0.15;

/// One requirement assigned to a specific projected view.
#[derive(Debug, Clone)]
pub(crate) struct AssignedRequirement {
    pub view_index: usize,
    pub visibility: VisibilityClass,
    pub requirement: DimRequirement,
}

/// One non-dimension PMI overlay assigned to a specific projected view.
#[derive(Debug, Clone)]
pub(crate) struct AssignedOverlay {
    pub view_index: usize,
    pub overlay: OverlayRequirement,
}

/// Complete Stage 3 output passed into the 2D layout solver.
#[derive(Debug, Clone)]
pub(crate) struct ViewAssignmentPlan {
    pub assigned: Vec<AssignedRequirement>,
    pub overlays: Vec<AssignedOverlay>,
    pub omitted: Vec<AutoDimOmittedItem>,
    pub section_suggestions: Vec<AutoDimSectionSuggestion>,
}

/// Assign 3D requirements & PMI overlays to optimal views, prune redundant
/// closed dimension chains, enforce per-view budgets, and suggest section views
/// when internal features are occluded in all orthographic views.
pub(crate) fn assign_requirements_to_views(
    views: &[ProjectedViewContext],
    reqs: &DimRequirementSet,
    solid: &SolidShape,
    policy: &AutoDimPolicy,
) -> ViewAssignmentPlan {
    assign_requirements_to_views_with_threads(
        views,
        reqs,
        solid,
        policy,
        parallel::default_worker_count(),
    )
}

pub(crate) fn assign_requirements_to_views_with_threads(
    views: &[ProjectedViewContext],
    reqs: &DimRequirementSet,
    solid: &SolidShape,
    policy: &AutoDimPolicy,
    max_threads: usize,
) -> ViewAssignmentPlan {
    let oracle = SolidVisibilityOracle::new(solid);
    let eligible_views: Vec<usize> = views
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_isometric)
        .map(|(i, _)| i)
        .collect();

    // Parallel multi-core visibility & true-shape evaluation (deterministic matrix).
    let vis_matrix = parallel::eval_visibility_matrix(
        views,
        &eligible_views,
        &reqs.requirements,
        &oracle,
        max_threads,
    );

    let mut assigned: Vec<AssignedRequirement> = Vec::new();
    let mut omitted: Vec<AutoDimOmittedItem> = Vec::new();
    let mut hidden_internal_features: Vec<([f64; 3], [f64; 3])> = Vec::new();
    let mut group_view_affinity: HashMap<String, usize> = HashMap::new();
    let mut per_view_counts: Vec<usize> = vec![0; views.len()];

    // Track 1D axis spans already dimensioned across the sheet to prevent
    // duplicate identical linear spans across views (e.g. X overall on both Front and Top).
    let mut global_linear_spans: HashSet<(u8, i64, i64)> = HashSet::new();
    // Global per-3D-axis Union-Find prevents over-constrained closed dimension chains
    // even across orthogonal views (e.g. Z: overall 24 on front + 10 & 14 on right).
    let mut global_axis_uf: HashMap<u8, SpanUnionFind> = HashMap::new();
    // Per-(view_index, is_vertical) fallback Union-Find for non-principal (skewed) spans.
    let mut view_span_uf: HashMap<(usize, bool), SpanUnionFind> = HashMap::new();

    for (req_idx, req) in reqs.requirements.iter().enumerate() {
        // Cross-view linear span deduplication (for identical axis-aligned 3D spans).
        if let RequirementGeometry::LinearSpan {
            p1_3d,
            p2_3d,
            axis: Some(ax),
            ..
        } = &req.geometry
        {
            let idx = super::extract::axis_idx(*ax);
            let a = (p1_3d[idx].min(p2_3d[idx]) / STATION_QUANTUM_MM).round() as i64;
            let b = (p1_3d[idx].max(p2_3d[idx]) / STATION_QUANTUM_MM).round() as i64;
            let key = (idx as u8, a, b);
            if req.priority > RequirementPriority::P0Pmi && global_linear_spans.contains(&key) {
                omitted.push(AutoDimOmittedItem {
                    requirement_id: req.id.clone(),
                    label: req.label.clone(),
                    reason: "already dimensioned on another view".into(),
                });
                continue;
            }
        }

        // Score every eligible view for this requirement using the precomputed matrix.
        let mut best: Option<(usize, f64, VisibilityClass)> = None;
        let mut saw_hidden_only = false;

        for (slot_idx, &vi) in eligible_views.iter().enumerate() {
            let view = &views[vi];
            let (ts, vis) = vis_matrix[req_idx][slot_idx];
            if ts <= 0.0 || vis == VisibilityClass::ClippedOut {
                continue;
            }
            if vis == VisibilityClass::Hidden {
                saw_hidden_only = true;
                if !policy.allow_hidden_line_dims && req.priority > RequirementPriority::P1Envelope {
                    continue;
                }
            }
            let mut score = 0.50 * ts + 0.35 * vis.score();

            // View hint bonus (e.g. Front for overall length/height, Top for width, or PMI view_capture).
            if let Some(hint) = &req.preferred_view_hint {
                if view.view_id.eq_ignore_ascii_case(hint) {
                    score += 0.35;
                }
            }

            // Co-location affinity: keep hole positions in the same view as hole diameter.
            if let Some(gk) = &req.group_key {
                if group_view_affinity.get(gk).copied() == Some(vi) {
                    score += 0.45;
                }
            }

            // GB/T 4458.4 preference: concentrate profile step dimensions on the main/front
            // view before spilling onto an identical side profile view.
            if view.view_id.eq_ignore_ascii_case("front") {
                score += 0.08;
            }

            // Light crowding penalty so features balance cleanly across orthogonal views.
            score -= (per_view_counts[vi] as f64) * 0.025;

            if best.is_none_or(|(_, best_score, _)| score > best_score + 1.0e-9) {
                best = Some((vi, score, vis));
            }
        }

        let Some((vi, _score, vis)) = best else {
            let reason = if saw_hidden_only {
                record_hidden_feature(&req.geometry, &mut hidden_internal_features);
                "hidden in all orthographic views (consider adding a section view)".into()
            } else {
                "no eligible true-shape projection view on sheet".into()
            };
            omitted.push(AutoDimOmittedItem {
                requirement_id: req.id.clone(),
                label: req.label.clone(),
                reason,
            });
            continue;
        };

        // Per-view budget check (never drop P0 PMI or P1 Envelope).
        if req.priority > RequirementPriority::P1Envelope
            && per_view_counts[vi] >= policy.max_dims_per_view
        {
            omitted.push(AutoDimOmittedItem {
                requirement_id: req.id.clone(),
                label: req.label.clone(),
                reason: format!(
                    "exceeded per-view dimension budget ({}) on view `{}`",
                    policy.max_dims_per_view, views[vi].view_id
                ),
            });
            continue;
        }

        // Acyclic closed-chain pruning (globally per 3D principal axis, or per view if skewed).
        let mut req_final = req.clone();
        if let RequirementGeometry::LinearSpan {
            p1_3d,
            p2_3d,
            probe,
            axis,
            ..
        } = &req.geometry
        {
            let (is_connected, s1, s2, axis_key) = if let Some(ax) = axis {
                let idx = super::extract::axis_idx(*ax);
                let a = (p1_3d[idx] / STATION_QUANTUM_MM).round() as i64;
                let b = (p2_3d[idx] / STATION_QUANTUM_MM).round() as i64;
                let uf = global_axis_uf.entry(idx as u8).or_default();
                (uf.connected(a, b), a, b, Some(idx as u8))
            } else {
                let p1_2d = views[vi].camera.project(*p1_3d);
                let p2_2d = views[vi].camera.project(*p2_3d);
                let is_vertical = (p2_2d[1] - p1_2d[1]).abs() > (p2_2d[0] - p1_2d[0]).abs();
                let c1 = if is_vertical { p1_2d[1] } else { p1_2d[0] };
                let c2 = if is_vertical { p2_2d[1] } else { p2_2d[0] };
                let a = (c1 / STATION_QUANTUM_MM).round() as i64;
                let b = (c2 / STATION_QUANTUM_MM).round() as i64;
                let uf = view_span_uf.entry((vi, is_vertical)).or_default();
                (uf.connected(a, b), a, b, None)
            };

            if is_connected {
                if probe.is_envelope() {
                    // Envelope span already transitively constrained by P0 PMI: retain as GB/T reference `(val)`.
                    req_final.tolerance = ToleranceSpec::Reference;
                } else if req.priority > RequirementPriority::P0Pmi {
                    omitted.push(AutoDimOmittedItem {
                        requirement_id: req.id.clone(),
                        label: req.label.clone(),
                        reason: "pruned to prevent over-constrained closed dimension chain".into(),
                    });
                    continue;
                }
            } else if let Some(ax_u8) = axis_key {
                global_axis_uf.entry(ax_u8).or_default().union(s1, s2);
            } else {
                let p1_2d = views[vi].camera.project(*p1_3d);
                let p2_2d = views[vi].camera.project(*p2_3d);
                let is_vertical = (p2_2d[1] - p1_2d[1]).abs() > (p2_2d[0] - p1_2d[0]).abs();
                view_span_uf
                    .entry((vi, is_vertical))
                    .or_default()
                    .union(s1, s2);
            }

            if let Some(ax) = axis {
                let idx = super::extract::axis_idx(*ax);
                let a = (p1_3d[idx].min(p2_3d[idx]) / STATION_QUANTUM_MM).round() as i64;
                let b = (p1_3d[idx].max(p2_3d[idx]) / STATION_QUANTUM_MM).round() as i64;
                global_linear_spans.insert((idx as u8, a, b));
            }
        }

        if let Some(gk) = &req_final.group_key {
            group_view_affinity.entry(gk.clone()).or_insert(vi);
        }
        per_view_counts[vi] += 1;
        assigned.push(AssignedRequirement {
            view_index: vi,
            visibility: vis,
            requirement: req_final,
        });
    }

    // Assign non-dimension PMI overlays (Datum, GD&T, Roughness, Weld, Balloon).
    let mut overlays = Vec::new();
    for overlay in &reqs.overlays {
        if let Some(vi) = pick_overlay_view(views, &eligible_views, overlay, &oracle) {
            overlays.push(AssignedOverlay {
                view_index: vi,
                overlay: overlay.clone(),
            });
        }
    }

    let section_suggestions = section_advisor::advise_sections(&hidden_internal_features, views);

    ViewAssignmentPlan {
        assigned,
        overlays,
        omitted,
        section_suggestions,
    }
}

fn pick_overlay_view(
    views: &[ProjectedViewContext],
    eligible: &[usize],
    overlay: &OverlayRequirement,
    oracle: &SolidVisibilityOracle,
) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for &vi in eligible {
        let view = &views[vi];
        let vis = classify_point_visibility(view, overlay.anchor_3d, oracle);
        if vis == VisibilityClass::ClippedOut {
            continue;
        }
        let normal_dot = dot3(overlay.normal_3d, view.camera.normal).abs();
        let orientation_score = match &overlay.payload {
            PmiPayload::Datum { .. } | PmiPayload::Roughness(_) => {
                // Prefer edge-on view of the datum/machined surface.
                1.0 - normal_dot
            }
            _ => 0.6 + 0.4 * (1.0 - normal_dot),
        };
        let mut score = 0.55 * vis.score() + 0.45 * orientation_score;
        if let Some(hint) = &overlay.preferred_view_hint {
            if view.view_id.eq_ignore_ascii_case(hint) {
                score += 0.5;
            }
        }
        if best.is_none_or(|(_, s)| score > s + 1.0e-9) {
            best = Some((vi, score));
        }
    }
    best.map(|(vi, _)| vi)
}

fn record_hidden_feature(geometry: &RequirementGeometry, out: &mut Vec<([f64; 3], [f64; 3])>) {
    match geometry {
        RequirementGeometry::Diameter {
            center_3d,
            axis_dir,
            ..
        } => out.push((*center_3d, *axis_dir)),
        RequirementGeometry::LinearSpan {
            p1_3d,
            p2_3d,
            measure_dir,
            ..
        } => out.push((
            [
                0.5 * (p1_3d[0] + p2_3d[0]),
                0.5 * (p1_3d[1] + p2_3d[1]),
                0.5 * (p1_3d[2] + p2_3d[2]),
            ],
            *measure_dir,
        )),
        RequirementGeometry::Radius {
            center_3d,
            axis_dir,
            ..
        } => out.push((*center_3d, *axis_dir)),
        RequirementGeometry::Chamfer {
            anchor_3d,
            face_normal,
            ..
        } => out.push((*anchor_3d, *face_normal)),
        RequirementGeometry::PitchCircle {
            center_3d,
            axis_dir,
            ..
        } => out.push((*center_3d, *axis_dir)),
    }
}

#[derive(Default)]
struct SpanUnionFind {
    parent: HashMap<i64, i64>,
}

impl SpanUnionFind {
    fn find(&mut self, x: i64) -> i64 {
        let Some(&p) = self.parent.get(&x) else {
            self.parent.insert(x, x);
            return x;
        };
        if p == x {
            return x;
        }
        let root = self.find(p);
        self.parent.insert(x, root);
        root
    }

    fn connected(&mut self, a: i64, b: i64) -> bool {
        self.find(a) == self.find(b)
    }

    fn union(&mut self, a: i64, b: i64) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent.insert(ra, rb);
        }
    }
}
