//! Automatic section cutting-plane advisor and GB/T
//! cutting-plane marker (`SectionMarkerSpec`) generator for occluded internal
//! features (blind bores, internal pockets, coaxial cavities).

use std::collections::BTreeMap;

use cad_ir::AutoDimSectionSuggestion;
use cad_math::normalize2;

use crate::drawing_sheet::{SectionMarkerSpec, views::ProjectedViewContext};

const MARKER_OVERSHOOT_MM: f64 = 6.0;

/// Analyze occluded internal features and propose optimal section planes
/// (Front section `A-A` normal `[0, -1, 0]` vs Right section normal `[1, 0, 0]`)
/// ordered by how many hidden internal features each plane exposes.
pub(crate) fn advise_sections(
    hidden: &[([f64; 3], [f64; 3])],
    views: &[ProjectedViewContext],
) -> Vec<AutoDimSectionSuggestion> {
    if hidden.is_empty() || views.iter().any(|v| v.is_section) {
        return Vec::new();
    }

    let mut y_buckets: BTreeMap<i64, Vec<[f64; 3]>> = BTreeMap::new();
    let mut x_buckets: BTreeMap<i64, Vec<[f64; 3]>> = BTreeMap::new();
    for &(pt, _) in hidden {
        y_buckets
            .entry((pt[1] * 2.0).round() as i64)
            .or_default()
            .push(pt);
        x_buckets
            .entry((pt[0] * 2.0).round() as i64)
            .or_default()
            .push(pt);
    }

    let mut candidates: Vec<(usize, bool, [f64; 3], [f64; 3], String)> = Vec::new();
    if let Some((_, pts)) = y_buckets.into_iter().max_by_key(|(_, pts)| pts.len()) {
        let avg = mean_point(&pts);
        candidates.push((
            pts.len(),
            true,
            avg,
            [0.0, -1.0, 0.0],
            format!(
                "section A-A through Y={:.1} mm exposes {} occluded internal feature(s)",
                avg[1],
                pts.len()
            ),
        ));
    }
    if let Some((_, pts)) = x_buckets.into_iter().max_by_key(|(_, pts)| pts.len()) {
        let avg = mean_point(&pts);
        candidates.push((
            pts.len(),
            false,
            avg,
            [1.0, 0.0, 0.0],
            format!(
                "section A-A through X={:.1} mm exposes {} occluded internal feature(s)",
                avg[0],
                pts.len()
            ),
        ));
    }

    // Prefer more exposed features; break ties in favor of Front section (`is_front == true`).
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    candidates
        .into_iter()
        .take(1)
        .map(|(count, _, origin, normal, reason)| AutoDimSectionSuggestion {
            label: "A".into(),
            plane_origin_mm: origin,
            plane_normal: normal,
            reason,
            exposed_feature_count: count,
        })
        .collect()
}

/// Target view ID to convert into the automatic section view (`front` for Y-normal,
/// `right` for X-normal).
pub(crate) fn target_view_id_for_section(suggestion: &AutoDimSectionSuggestion) -> &'static str {
    if suggestion.plane_normal[0].abs() > suggestion.plane_normal[1].abs() {
        "right"
    } else {
        "front"
    }
}

/// Emit a GB/T cutting-plane symbol (`SectionMarkerSpec`) on the parent projection
/// view (`top` view) after view placements and scale are finalized.
pub(crate) fn build_section_marker(
    suggestion: &AutoDimSectionSuggestion,
    contexts: &[ProjectedViewContext],
) -> Option<SectionMarkerSpec> {
    let parent = contexts
        .iter()
        .find(|v| v.view_id.eq_ignore_ascii_case("top"))
        .or_else(|| {
            contexts
                .iter()
                .find(|v| !v.is_isometric && !v.is_section)
        })?;
    let (min_rel, max_rel) = parent.view_rel_bounds();
    let origin_rel = parent.project_model_to_view_rel(suggestion.plane_origin_mm);

    // Viewing direction points from the observer into the cut (opposite `plane_normal`).
    let view_dir_3d = [
        -suggestion.plane_normal[0],
        -suggestion.plane_normal[1],
        -suggestion.plane_normal[2],
    ];
    let arrow_2d = normalize2(parent.camera.vector(view_dir_3d)).unwrap_or([0.0, 1.0]);

    let cut_points_mm = if suggestion.plane_normal[0].abs() > suggestion.plane_normal[1].abs() {
        // Vertical cut line in Top view (constant X).
        let x = origin_rel[0].clamp(min_rel[0], max_rel[0]);
        vec![
            [x, min_rel[1] - MARKER_OVERSHOOT_MM],
            [x, max_rel[1] + MARKER_OVERSHOOT_MM],
        ]
    } else {
        // Horizontal cut line in Top view (constant Y).
        let y = origin_rel[1].clamp(min_rel[1], max_rel[1]);
        vec![
            [min_rel[0] - MARKER_OVERSHOOT_MM, y],
            [max_rel[0] + MARKER_OVERSHOOT_MM, y],
        ]
    };

    Some(SectionMarkerSpec {
        id: format!("auto-section-{}", suggestion.label.to_ascii_lowercase()),
        view_id: Some(parent.view_id.clone()),
        label: suggestion.label.clone(),
        cut_points_mm,
        arrow_dir: arrow_2d,
        arrow_len_mm: Some(5.0),
    })
}

fn mean_point(pts: &[[f64; 3]]) -> [f64; 3] {
    let n = pts.len().max(1) as f64;
    [
        pts.iter().map(|p| p[0]).sum::<f64>() / n,
        pts.iter().map(|p| p[1]).sum::<f64>() / n,
        pts.iter().map(|p| p[2]).sum::<f64>() / n,
    ]
}
