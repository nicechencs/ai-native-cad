//! Stage 5: Associative 3D-edit refresh engine.
//!
//! Re-resolves every `AssociativeDimBinding` on a `GbtDrawingDocument` against
//! a new `SolidShape` and `TopoSnapshot`, updating nominal values and projected
//! witness coordinates while preserving `LayoutLock` overrides and flagging
//! broken anchors as `Dangling`.

use cad_ir::{AssociativeDimState, DimMeasureRule, LayoutLock};
use cad_kernel_occt::{GeometryKernel, SolidShape};
use cad_math::{add2, dot3, norm3, normalize3, scale2, sub2, sub3};
use cad_topo::{
    CandidateEntity, MatchTolerances, ResolveResult, SurfaceClass, TopoSnapshot, resolve_topo_ref,
};
use serde::{Deserialize, Serialize};

use super::extract::{axis_idx, compute_solid_bbox, round_mm};
use crate::drawing_sheet::{
    DimDrawKind, ExplicitDimensionSpec, GbtDrawingDocument,
    views::{ProjectedViewContext, project_views_for_auto_dim},
};

/// Summary returned after refreshing a drawing sheet against an updated 3D model.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RefreshReport {
    pub updated: usize,
    pub dangling: usize,
    pub preserved_locked: usize,
    pub suppressed: usize,
    pub unchanged: usize,
}

/// Re-evaluate all associative dimensions on `doc` against updated 3D geometry
/// and topology. Preserves user/AI locked placements and marks missing or
/// ambiguous anchors as dangling instead of silently retaining stale numbers.
pub fn refresh_drawing_document(
    doc: &mut GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: &TopoSnapshot,
    kernel: &dyn GeometryKernel,
) -> Result<RefreshReport, String> {
    let contexts = project_views_for_auto_dim(doc, solid, kernel)
        .map_err(|e| format!("failed to project views during refresh: {e}"))?;
    let bbox = compute_solid_bbox(solid);
    let tolerances = MatchTolerances::default();
    let mut report = RefreshReport::default();

    for dim in &mut doc.explicit_dimensions {
        let Some(binding) = dim.binding.clone() else {
            report.unchanged += 1;
            continue;
        };
        if binding.layout_lock == LayoutLock::Suppressed {
            report.suppressed += 1;
            continue;
        }
        let view = dim
            .view_id
            .as_deref()
            .and_then(|vid| contexts.iter().find(|c| c.view_id == vid));

        // Resolve all topology anchors against the updated snapshot.
        let mut resolved_entities: Vec<&CandidateEntity> = Vec::with_capacity(binding.anchors.len());
        let mut new_state = AssociativeDimState::Resolved;
        for (idx, anchor) in binding.anchors.iter().enumerate() {
            match resolve_topo_ref(anchor, snapshot, &tolerances) {
                Ok(ResolveResult::Unique(id)) => {
                    if let Some(cand) = snapshot.candidates.iter().find(|c| c.entity_id == id) {
                        resolved_entities.push(cand);
                    } else {
                        new_state = AssociativeDimState::Dangling {
                            reason: format!("anchor {idx}: entity `{}` missing from snapshot", id.0),
                        };
                        break;
                    }
                }
                Ok(ResolveResult::Multiple(ids)) => {
                    new_state = AssociativeDimState::Ambiguous {
                        candidates: ids.len(),
                    };
                    break;
                }
                Err(err) => {
                    new_state = AssociativeDimState::Dangling {
                        reason: format!("anchor {idx}: {err}"),
                    };
                    break;
                }
            }
        }

        if new_state != AssociativeDimState::Resolved {
            if let Some(b) = &mut dim.binding {
                b.state = new_state;
            }
            report.dangling += 1;
            continue;
        }

        let locked_text = matches!(
            binding.layout_lock,
            LayoutLock::TextPositionLocked | LayoutLock::FullyLocked
        );
        if locked_text {
            report.preserved_locked += 1;
        }

        match &binding.rule {
            DimMeasureRule::OverallSpan { axis } => {
                let ax = axis_idx(*axis);
                let new_val = round_mm(bbox.size()[ax]);
                dim.nominal = new_val;
                if let Some(v) = view {
                    let mid = [
                        0.5 * (bbox.min[0] + bbox.max[0]),
                        0.5 * (bbox.min[1] + bbox.max[1]),
                        0.5 * (bbox.min[2] + bbox.max[2]),
                    ];
                    let mut p1_3d = mid;
                    let mut p2_3d = mid;
                    p1_3d[ax] = bbox.min[ax];
                    p2_3d[ax] = bbox.max[ax];
                    if ax == 0 {
                        p1_3d[2] = bbox.min[2];
                        p2_3d[2] = bbox.min[2];
                    } else if ax == 1 {
                        p1_3d[0] = bbox.max[0];
                        p2_3d[0] = bbox.max[0];
                    } else {
                        p1_3d[0] = bbox.max[0];
                        p2_3d[0] = bbox.max[0];
                    }
                    update_linear_witnesses(dim, v, p1_3d, p2_3d, locked_text);
                }
            }
            DimMeasureRule::PlaneGap => {
                if resolved_entities.len() >= 2 {
                    let a = resolved_entities[0];
                    let b = resolved_entities[1];
                    let dist = measure_entity_gap(a, b);
                    if dist.is_finite() && dist > 0.0 {
                        dim.nominal = round_mm(dist);
                        if let Some(v) = view {
                            update_linear_witnesses(
                                dim,
                                v,
                                a.fingerprint.centroid_mm,
                                b.fingerprint.centroid_mm,
                                locked_text,
                            );
                        }
                    }
                } else {
                    mark_dangling(dim, "plane gap requires two resolved planar anchors");
                    report.dangling += 1;
                    continue;
                }
            }
            DimMeasureRule::CylinderDiameter | DimMeasureRule::HoleCallout { .. } => {
                if let Some(first) = resolved_entities.first() {
                    if let Some(r) = first
                        .fingerprint
                        .radius_mm
                        .filter(|r| r.is_finite() && *r > 0.0)
                    {
                        dim.nominal = round_mm(r * 2.0);
                        if let Some(v) = view {
                            update_radial_anchor(
                                dim,
                                v,
                                first.fingerprint.centroid_mm,
                                r,
                                locked_text,
                            );
                        }
                    } else {
                        mark_dangling(dim, "resolved anchor has no positive cylinder radius");
                        report.dangling += 1;
                        continue;
                    }
                } else {
                    mark_dangling(dim, "diameter binding has no topology anchors");
                    report.dangling += 1;
                    continue;
                }
            }
            DimMeasureRule::ArcRadius => {
                if let Some(first) = resolved_entities.first() {
                    if let Some(r) = first
                        .fingerprint
                        .radius_mm
                        .filter(|r| r.is_finite() && *r > 0.0)
                    {
                        dim.nominal = round_mm(r);
                        if let Some(v) = view {
                            update_radial_anchor(
                                dim,
                                v,
                                first.fingerprint.centroid_mm,
                                r,
                                locked_text,
                            );
                        }
                    } else {
                        mark_dangling(dim, "resolved arc anchor has no positive radius");
                        report.dangling += 1;
                        continue;
                    }
                } else {
                    mark_dangling(dim, "radius binding has no topology anchors");
                    report.dangling += 1;
                    continue;
                }
            }
            DimMeasureRule::CylinderAxialSpan => {
                if let Some(first) = resolved_entities.first() {
                    if let Some([s0, s1]) = first.fingerprint.axis_span_mm {
                        let span = norm3(sub3(s1, s0));
                        if span.is_finite() && span > 0.0 {
                            dim.nominal = round_mm(span);
                            if let Some(v) = view {
                                update_linear_witnesses(dim, v, s0, s1, locked_text);
                            }
                        }
                    } else {
                        mark_dangling(dim, "resolved cylinder anchor has no axis span");
                        report.dangling += 1;
                        continue;
                    }
                } else {
                    mark_dangling(dim, "axial span binding has no topology anchors");
                    report.dangling += 1;
                    continue;
                }
            }
            DimMeasureRule::CenterDistance { axis } => {
                if resolved_entities.len() >= 2 {
                    let p1 = resolved_entities[0].fingerprint.centroid_mm;
                    let p2 = resolved_entities[1].fingerprint.centroid_mm;
                    let dist = match axis {
                        Some(ax) => (p2[axis_idx(*ax)] - p1[axis_idx(*ax)]).abs(),
                        None => norm3(sub3(p2, p1)),
                    };
                    if dist.is_finite() && dist > 0.0 {
                        dim.nominal = round_mm(dist);
                        if let Some(v) = view {
                            update_linear_witnesses(dim, v, p1, p2, locked_text);
                        }
                    }
                } else if !resolved_entities.is_empty() && axis.is_none() {
                    // Pitch circle with multiple hole anchors: recompute mean radius from centroids.
                    if resolved_entities.len() >= 3 {
                        let n = resolved_entities.len() as f64;
                        let center = [
                            resolved_entities
                                .iter()
                                .map(|e| e.fingerprint.centroid_mm[0])
                                .sum::<f64>()
                                / n,
                            resolved_entities
                                .iter()
                                .map(|e| e.fingerprint.centroid_mm[1])
                                .sum::<f64>()
                                / n,
                            resolved_entities
                                .iter()
                                .map(|e| e.fingerprint.centroid_mm[2])
                                .sum::<f64>()
                                / n,
                        ];
                        let mean_r = resolved_entities
                            .iter()
                            .map(|e| norm3(sub3(e.fingerprint.centroid_mm, center)))
                            .sum::<f64>()
                            / n;
                        if mean_r.is_finite() && mean_r > 0.0 {
                            dim.nominal = round_mm(mean_r * 2.0);
                        }
                    }
                } else {
                    mark_dangling(dim, "center distance requires two resolved anchors");
                    report.dangling += 1;
                    continue;
                }
            }
            DimMeasureRule::ChamferEdge
            | DimMeasureRule::AngleBetweenPlanes
            | DimMeasureRule::PmiProjected { .. } => {
                // Anchor verified alive; preserve nominal and update target anchor point if available.
                if let (Some(first), Some(v)) = (resolved_entities.first(), view) {
                    let new_p1 = v.project_model_to_view_rel(first.fingerprint.centroid_mm);
                    let shift = sub2(new_p1, dim.p1_mm);
                    dim.p1_mm = new_p1;
                    if !locked_text {
                        if let Some(p2) = &mut dim.p2_mm {
                            *p2 = add2(*p2, shift);
                        }
                        dim.text_pos_mm = add2(dim.text_pos_mm, shift);
                    }
                }
            }
        }

        if let Some(b) = &mut dim.binding {
            b.state = AssociativeDimState::Resolved;
        }
        report.updated += 1;
    }

    Ok(report)
}

fn mark_dangling(dim: &mut ExplicitDimensionSpec, reason: &str) {
    if let Some(b) = &mut dim.binding {
        b.state = AssociativeDimState::Dangling {
            reason: reason.to_owned(),
        };
    }
}

fn measure_entity_gap(a: &CandidateEntity, b: &CandidateEntity) -> f64 {
    let delta = sub3(b.fingerprint.centroid_mm, a.fingerprint.centroid_mm);
    if a.fingerprint.surface_class == Some(SurfaceClass::Plane)
        && b.fingerprint.surface_class == Some(SurfaceClass::Plane)
        && let (Some(na), Some(nb)) = (a.fingerprint.normal_or_axis, b.fingerprint.normal_or_axis)
        && let (Ok(ua), Ok(ub)) = (normalize3(na), normalize3(nb))
        && dot3(ua, ub).abs() >= 0.996
    {
        return dot3(delta, ua).abs();
    }
    norm3(delta)
}

fn update_linear_witnesses(
    dim: &mut ExplicitDimensionSpec,
    view: &ProjectedViewContext,
    p1_3d: [f64; 3],
    p2_3d: [f64; 3],
    locked_text: bool,
) {
    let old_p1 = dim.p1_mm;
    let old_p2 = dim.p2_mm.unwrap_or(old_p1);
    let new_p1 = view.project_model_to_view_rel(p1_3d);
    let new_p2 = view.project_model_to_view_rel(p2_3d);
    dim.p1_mm = new_p1;
    dim.p2_mm = Some(new_p2);

    if locked_text {
        return;
    }

    let is_vertical = (new_p2[1] - new_p1[1]).abs() > (new_p2[0] - new_p1[0]).abs();
    let (vmin, vmax) = view.view_rel_bounds();
    if is_vertical {
        let old_side_right = dim.text_pos_mm[0] >= 0.5 * (old_p1[0] + old_p2[0]);
        let old_clearance = if old_side_right {
            (dim.text_pos_mm[0] - old_p1[0].max(old_p2[0])).max(8.0)
        } else {
            (old_p1[0].min(old_p2[0]) - dim.text_pos_mm[0]).max(8.0)
        };
        let new_x = if old_side_right {
            vmax[0] + old_clearance
        } else {
            vmin[0] - old_clearance
        };
        dim.text_pos_mm = [new_x, 0.5 * (new_p1[1] + new_p2[1])];
    } else {
        let old_side_top = dim.text_pos_mm[1] >= 0.5 * (old_p1[1] + old_p2[1]);
        let old_clearance = if old_side_top {
            (dim.text_pos_mm[1] - old_p1[1].max(old_p2[1])).max(8.0)
        } else {
            (old_p1[1].min(old_p2[1]) - dim.text_pos_mm[1]).max(8.0)
        };
        let new_y = if old_side_top {
            vmax[1] + old_clearance
        } else {
            vmin[1] - old_clearance
        };
        dim.text_pos_mm = [0.5 * (new_p1[0] + new_p2[0]), new_y];
    }
}

fn update_radial_anchor(
    dim: &mut ExplicitDimensionSpec,
    view: &ProjectedViewContext,
    center_3d: [f64; 3],
    radius_mm: f64,
    locked_text: bool,
) {
    let center_rel = view.project_model_to_view_rel(center_3d);
    let r_paper = radius_mm * view.scale;
    let old_p1 = dim.p1_mm;
    let dir_raw = sub2(dim.p2_mm.unwrap_or(dim.text_pos_mm), center_rel);
    let len = dir_raw[0].hypot(dir_raw[1]);
    let dir = if len > 1.0e-6 {
        [dir_raw[0] / len, dir_raw[1] / len]
    } else {
        [std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2]
    };
    let new_p1 = add2(center_rel, scale2(dir, r_paper));
    let shift = sub2(new_p1, old_p1);
    dim.p1_mm = new_p1;
    if dim.kind == DimDrawKind::Radius {
        dim.arc_center_mm = Some(center_rel);
    }
    if !locked_text {
        if let Some(p2) = &mut dim.p2_mm {
            *p2 = add2(*p2, shift);
        }
        dim.text_pos_mm = add2(dim.text_pos_mm, shift);
    }
}
