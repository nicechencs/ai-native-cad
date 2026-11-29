//! Sheet-metal flat-pattern and injection-molding draft-angle DFM audits.

use cad_ir::FlatPattern2D;
use cad_kernel_occt::{SolidShape, SurfaceType};
use serde::{Deserialize, Serialize};

use crate::brep_unfold::{check_flat_pattern_self_intersection, point_to_segment_dist_2d};

/// Severity level for a DFM audit finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DfmSeverity {
    Info,
    Warning,
    Error,
}

/// Single diagnostic finding produced by a sheet-metal or molding DFM audit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DfmFinding {
    pub code: String,
    pub severity: DfmSeverity,
    pub message: String,
    pub measured_value: Option<f64>,
    pub limit_value: Option<f64>,
}

/// Summary of planar side-wall draft-angle inspection relative to a mold pull direction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoldDraftAudit {
    pub total_side_faces: usize,
    pub drafted_face_count: usize,
    pub zero_draft_face_count: usize,
    pub min_draft_deg: f64,
    pub findings: Vec<DfmFinding>,
}

/// Audit a 2D sheet-metal flat pattern for bend-radius, hole-to-bend clearance,
/// and outer-contour self-intersection issues.
pub fn audit_sheet_metal_flat_pattern(pattern: &FlatPattern2D) -> Vec<DfmFinding> {
    let mut findings = Vec::new();
    let min_radius_limit = 0.5 * pattern.thickness_mm;

    for bend in &pattern.bend_lines {
        if bend.inner_radius_mm < min_radius_limit {
            findings.push(DfmFinding {
                code: "DFM_SM_BEND_RADIUS_TOO_SMALL".to_owned(),
                severity: DfmSeverity::Warning,
                message: format!(
                    "bend `{}` inner radius {:.3} mm is below 0.5x sheet thickness ({:.3} mm)",
                    bend.feature_id, bend.inner_radius_mm, min_radius_limit
                ),
                measured_value: Some(bend.inner_radius_mm),
                limit_value: Some(min_radius_limit),
            });
        }
    }

    for hole in &pattern.hole_circles {
        for bend in &pattern.bend_lines {
            let center_dist =
                point_to_segment_dist_2d(hole.center_mm, bend.start_mm, bend.end_mm);
            let edge_clearance = center_dist - hole.radius_mm;
            let min_clearance = 1.5 * pattern.thickness_mm + bend.inner_radius_mm;
            if edge_clearance < min_clearance {
                let half_ba = 0.5 * bend.bend_allowance_mm;
                let severity = if edge_clearance < half_ba {
                    DfmSeverity::Error
                } else {
                    DfmSeverity::Warning
                };
                findings.push(DfmFinding {
                    code: "DFM_SM_HOLE_TOO_CLOSE_TO_BEND".to_owned(),
                    severity,
                    message: format!(
                        "hole `{}` edge clearance {:.3} mm to bend `{}` is below minimum {:.3} mm",
                        hole.feature_id, edge_clearance, bend.feature_id, min_clearance
                    ),
                    measured_value: Some(edge_clearance),
                    limit_value: Some(min_clearance),
                });
            }
        }
    }

    let interference = check_flat_pattern_self_intersection(pattern);
    if interference.has_overlap || interference.has_edge_intersection {
        let issue_count =
            interference.overlapping_contour_pairs.len() + interference.intersecting_segment_count;
        findings.push(DfmFinding {
            code: "DFM_SM_FLAT_SELF_INTERSECTION".to_owned(),
            severity: DfmSeverity::Error,
            message: format!(
                "flat pattern outer contours self-intersect ({} overlapping pairs, {} segment crossings)",
                interference.overlapping_contour_pairs.len(),
                interference.intersecting_segment_count
            ),
            measured_value: Some(issue_count as f64),
            limit_value: Some(0.0),
        });
    }

    findings
}

/// Audit planar side walls of `solid` for draft angles along `pull_dir`.
pub fn audit_molded_draft_angles(
    solid: &SolidShape,
    pull_dir: [f64; 3],
    min_draft_deg: f64,
) -> MoldDraftAudit {
    let required_min_deg = if min_draft_deg.is_finite() && min_draft_deg > 0.0 {
        min_draft_deg
    } else {
        0.0
    };
    let Some(pull) = normalize3(pull_dir) else {
        return MoldDraftAudit {
            total_side_faces: 0,
            drafted_face_count: 0,
            zero_draft_face_count: 0,
            min_draft_deg: 0.0,
            findings: vec![DfmFinding {
                code: "DFM_MOLD_INVALID_PULL_DIRECTION".to_owned(),
                severity: DfmSeverity::Warning,
                message: "mold pull direction vector is degenerate or non-finite".to_owned(),
                measured_value: None,
                limit_value: Some(required_min_deg),
            }],
        };
    };

    let side_wall_dot_limit = std::f64::consts::FRAC_PI_4.sin();
    let mut total_side_faces = 0usize;
    let mut drafted_face_count = 0usize;
    let mut zero_draft_face_count = 0usize;
    let mut observed_min_draft = f64::INFINITY;

    for face in &solid.faces {
        if face.surface_type != SurfaceType::Plane || !face.area_mm2.is_finite() || face.area_mm2 < 1.0 {
            continue;
        }
        let Some(normal) = normalize3(face.normal_hint) else {
            continue;
        };
        let dot_abs = dot3(normal, pull).abs();
        if dot_abs >= side_wall_dot_limit {
            continue;
        }
        let draft_deg = dot_abs.clamp(0.0, 1.0).asin().to_degrees();
        total_side_faces += 1;
        observed_min_draft = observed_min_draft.min(draft_deg);
        if draft_deg >= required_min_deg - 0.05 {
            drafted_face_count += 1;
        } else {
            zero_draft_face_count += 1;
        }
    }

    let min_observed = if total_side_faces > 0 {
        observed_min_draft
    } else {
        0.0
    };

    let mut findings = Vec::new();
    if zero_draft_face_count > 0 {
        findings.push(DfmFinding {
            code: "DFM_MOLD_INSUFFICIENT_DRAFT".to_owned(),
            severity: DfmSeverity::Warning,
            message: format!(
                "{zero_draft_face_count} of {total_side_faces} side wall(s) have draft angle below {:.2} deg (min observed {:.2} deg)",
                required_min_deg, min_observed
            ),
            measured_value: Some(min_observed),
            limit_value: Some(required_min_deg),
        });
    }

    MoldDraftAudit {
        total_side_faces,
        drafted_face_count,
        zero_draft_face_count,
        min_draft_deg: min_observed,
        findings,
    }
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len2 = dot3(v, v);
    if !len2.is_finite() || len2 <= 1e-18 {
        return None;
    }
    let len = len2.sqrt();
    Some([v[0] / len, v[1] / len, v[2] / len])
}
