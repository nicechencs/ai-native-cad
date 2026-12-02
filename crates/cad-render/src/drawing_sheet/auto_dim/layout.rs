//! Stage 4: Coupled sheet view packing, GB/T 4458.4 four-side concentric track
//! layout (short inside, long outside), collision-free leader routing, and
//! deterministic sheet quality auditing.

use std::collections::BTreeMap;

use cad_ir::{
    AutoDimPolicy, AutoDimReport, DimOrigin, DrawingOverlay, DrawingTable, PmiPayload,
    TableRowDirection, ToleranceSpec,
};
use cad_math::{add2, dot3, scale2, sub2};

use super::assign::{AssignedOverlay, AssignedRequirement, ViewAssignmentPlan};
use super::extract::{LinearSpanProbe, RequirementGeometry, format_clean_mm};
use super::obstacle::{CpuGridObstacleField, ObstacleField2D, ObstacleKind, Point2, Rect2};
use super::visibility::VisibilityClass;
use crate::drawing_sheet::{
    CenterlineSpec, DimDrawKind, ExplicitDimensionSpec, GbtDrawingDocument, ProjectionStandard,
    sheet_size, tables::notes_heading, text_width, views::ProjectedViewContext,
};

const TEXT_SIZE_MM: f64 = 3.5;
const TEXT_HEIGHT_MM: f64 = 4.6;
const ARROW_MM: f64 = 2.8;
const TEXT_GAP_MM: f64 = 0.8;
const TRACK_INTERVAL_PAD_MM: f64 = 2.2;
const VIEW_CLEARANCE_MM: f64 = 5.0;
const CALLOUT_ANGLES_DEG: [f64; 12] = [
    45.0, 135.0, 315.0, 225.0, 30.0, 60.0, 120.0, 150.0, 330.0, 300.0, 210.0, 240.0,
];
pub(crate) const STANDARD_SCALES: [(f64, &str); 8] = [
    (2.0, "2:1"),
    (1.0, "1:1"),
    (0.5, "1:2"),
    (0.2, "1:5"),
    (0.1, "1:10"),
    (0.05, "1:20"),
    (0.02, "1:50"),
    (0.01, "1:100"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PerimeterSide {
    Bottom,
    Top,
    Right,
    Left,
}

#[derive(Debug, Clone)]
struct LinearItem {
    req_index: usize,
    view_index: usize,
    p1_rel: Point2,
    p2_rel: Point2,
    is_vertical: bool,
    span_mm: f64,
    is_envelope: bool,
    side: PerimeterSide,
    label_width_mm: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ViewMargins {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

/// Output of the Stage 4 2D layout solver.
#[derive(Debug, Clone)]
pub(crate) struct LayoutResult {
    pub dimensions: Vec<ExplicitDimensionSpec>,
    pub overlays: Vec<DrawingOverlay>,
    pub centerlines: Vec<CenterlineSpec>,
    pub report: AutoDimReport,
    pub field: CpuGridObstacleField,
    pub placed_text_rects: Vec<Rect2>,
    pub usable_rect: Rect2,
    pub blocked_rects: Vec<Rect2>,
}

/// Estimate per-view outer margin requirements (mm) from an assignment plan so
/// Pass 2 sheet view packing reserves exact room for dimension tracks & leaders.
pub(crate) fn estimate_view_margins(
    views: &[ProjectedViewContext],
    plan: &ViewAssignmentPlan,
    policy: &AutoDimPolicy,
) -> Vec<ViewMargins> {
    let mut top_n = vec![0usize; views.len()];
    let mut bot_n = vec![0usize; views.len()];
    let mut left_n = vec![0usize; views.len()];
    let mut right_n = vec![0usize; views.len()];
    let mut leader_n = vec![0usize; views.len()];

    for item in &plan.assigned {
        let vi = item.view_index;
        match &item.requirement.geometry {
            RequirementGeometry::LinearSpan {
                p1_3d,
                p2_3d,
                probe,
                ..
            } => {
                let p1 = views[vi].project_model_to_view_rel(*p1_3d);
                let p2 = views[vi].project_model_to_view_rel(*p2_3d);
                let vertical = (p2[1] - p1[1]).abs() > (p2[0] - p1[0]).abs();
                match choose_linear_side(p1, p2, vertical, probe.is_envelope()) {
                    PerimeterSide::Left => left_n[vi] += 1,
                    PerimeterSide::Right => right_n[vi] += 1,
                    PerimeterSide::Top => top_n[vi] += 1,
                    PerimeterSide::Bottom => bot_n[vi] += 1,
                }
            }
            RequirementGeometry::Diameter { axis_dir, .. }
                if dot3(*axis_dir, views[vi].camera.normal).abs() <= 0.09 =>
            {
                right_n[vi] += 1;
            }
            _ => {
                leader_n[vi] += 1;
            }
        }
    }

    let first = policy.first_track_offset_mm.max(6.0);
    let step = policy.track_step_mm.max(5.5);
    let track_depth = |n: usize, extra_leader: bool| -> f64 {
        let tracks = n.min(4);
        let base = if tracks == 0 {
            if extra_leader { 14.0 } else { 6.0 }
        } else {
            first + (tracks.saturating_sub(1) as f64) * step + 5.5
        };
        if extra_leader { base.max(15.0) } else { base }
    };

    (0..views.len())
        .map(|i| {
            let has_leader = leader_n[i] > 0;
            ViewMargins {
                left: track_depth(left_n[i], has_leader),
                right: track_depth(right_n[i], has_leader),
                top: track_depth(top_n[i], has_leader),
                bottom: track_depth(bot_n[i], false),
            }
        })
        .collect()
}

/// A projected view's model-space span and its paper-space annotation margins.
#[derive(Clone, Copy, Default)]
struct ViewFootprint {
    size: Point2,
    margins: ViewMargins,
}

pub(crate) struct PackedViews {
    pub scale: f64,
    pub scale_label: String,
    pub companion_position_mm: Point2,
}

/// Fit either projection's four-view grid. A flat pattern can occupy the
/// companion cell in place of the isometric view.
pub(crate) fn pack_views_with_margins(
    doc: &mut GbtDrawingDocument,
    contexts: &mut [ProjectedViewContext],
    margins: &[ViewMargins],
    requested_scale: Option<f64>,
    extra_bottom_table_height_mm: f64,
    flat_pattern: Option<(Point2, ViewMargins)>,
) -> Result<PackedViews, String> {
    let companion = if flat_pattern.is_some() {
        "flat_pattern"
    } else {
        "iso"
    };
    let ids = match doc.projection {
        ProjectionStandard::FirstAngle => [["right", "front"], [companion, "top"]],
        ProjectionStandard::ThirdAngle => [["top", companion], ["front", "right"]],
    };
    let mut grid = [[ViewFootprint::default(); 2]; 2];
    for (row, ids) in ids.iter().enumerate() {
        for (col, &id) in ids.iter().enumerate() {
            grid[row][col] = if id == "flat_pattern" {
                let (size, margins) = flat_pattern.expect("flat-pattern footprint");
                ViewFootprint { size, margins }
            } else {
                let (i, view) = contexts
                    .iter()
                    .enumerate()
                    .find(|(_, view)| view.view_id == id)
                    .ok_or_else(|| format!("missing view {id} for drawing layout"))?;
                ViewFootprint {
                    size: std::array::from_fn(|axis| {
                        (view.projected_max[axis] - view.projected_min[axis]).max(1.0e-3)
                    }),
                    margins: margins[i],
                }
            };
        }
    }

    let area = available_view_area(doc, extra_bottom_table_height_mm);
    let avail = [area.max[0] - area.min[0], area.max[1] - area.min[1]];
    if avail[0] <= 20.0 || avail[1] <= 20.0 {
        return Err(format!(
            "model bounds and notes do not fit on {}; use a larger paper size",
            doc.sheet.base.paper_size
        ));
    }

    let [[tl, tr], [bl, br]] = grid;
    let col_width = [tl.size[0].max(bl.size[0]), tr.size[0].max(br.size[0])];
    let row_height = [bl.size[1].max(br.size[1]), tl.size[1].max(tr.size[1])];
    let x_pad = [
        tl.margins.left.max(bl.margins.left),
        (tl.margins.right + tr.margins.left).max(bl.margins.right + br.margins.left),
        tr.margins.right.max(br.margins.right),
    ];
    let y_pad = [
        bl.margins.bottom.max(br.margins.bottom),
        (bl.margins.top + tl.margins.bottom).max(br.margins.top + tr.margins.bottom),
        tl.margins.top.max(tr.margins.top),
    ];
    let clearance = if flat_pattern.is_some() {
        6.0
    } else {
        VIEW_CLEARANCE_MM
    };
    let width = col_width.iter().sum::<f64>();
    let height = row_height.iter().sum::<f64>();
    let max_fit_scale = ((avail[0] - x_pad.iter().sum::<f64>() - clearance) / width)
        .min((avail[1] - y_pad.iter().sum::<f64>() - clearance) / height);
    let relaxed_max = ((avail[0] - 24.0) / width).min((avail[1] - 20.0) / height);
    let (scale, scale_label) = choose_view_scale(
        requested_scale,
        max_fit_scale,
        relaxed_max,
        &doc.sheet.base.paper_size,
    )?;
    let x = pack_axis(
        area.min[0],
        avail[0],
        col_width.map(|v| v * scale),
        x_pad,
        clearance,
    );
    let [y_bottom, y_top] = pack_axis(
        area.min[1],
        avail[1],
        row_height.map(|v| v * scale),
        y_pad,
        clearance,
    );
    let mut companion_position_mm = [0.0; 2];
    for (row, y) in ids.into_iter().zip([y_top, y_bottom]) {
        for (id, x) in row.into_iter().zip(x) {
            let position = [x, y];
            if id == companion {
                companion_position_mm = position;
            }
            if let Some(view) = doc
                .sheet
                .base
                .views
                .iter_mut()
                .find(|view| view.view_id == id)
            {
                view.placement_mm = position;
                view.scale = scale;
            }
            if let Some(view) = contexts.iter_mut().find(|view| view.view_id == id) {
                view.placement_mm = position;
                view.scale = scale;
            }
        }
    }
    if let Some(tb) = &mut doc.gbt_title_block {
        tb.scale = scale_label.clone();
    }
    Ok(PackedViews {
        scale,
        scale_label,
        companion_position_mm,
    })
}

/// Retain geometry clearance when a requested scale requires tighter annotation margins.
fn pack_axis(
    start: f64,
    length: f64,
    [first, second]: Point2,
    pad: [f64; 3],
    clearance: f64,
) -> Point2 {
    let free = (length - first - second - clearance).max(0.0);
    let pad_sum = pad.iter().sum::<f64>();
    let [before, between, after] = pad.map(|p| p * (free / pad_sum).min(1.0));
    let slack = (free - before - between - after).max(0.0);
    let left = start + slack * 0.35 + before;
    [
        left + first * 0.5,
        left + first + between + clearance + second * 0.5,
    ]
}

pub(crate) fn choose_view_scale(
    requested_scale: Option<f64>,
    max_fit_scale: f64,
    relaxed_max: f64,
    paper_size: &str,
) -> Result<(f64, String), String> {
    let max_scale = max_fit_scale.max(relaxed_max);
    if let Some(scale) = requested_scale {
        if scale.is_finite() && scale > 0.0 && scale <= max_scale {
            return Ok((scale, format_scale_label(scale)));
        }
        return Err(format!(
            "--scale must be finite, positive and fit on {paper_size} (maximum {max_scale:.4})"
        ));
    }
    for limit in [max_fit_scale, relaxed_max] {
        if let Some((scale, label)) = STANDARD_SCALES
            .into_iter()
            .find(|(scale, _)| *scale <= limit)
        {
            return Ok((scale, label.to_owned()));
        }
    }
    Err(format!(
        "no standard scale fits on {paper_size}; use larger paper or specify --scale"
    ))
}

pub(crate) fn available_view_area(doc: &GbtDrawingDocument, extra_table_height: f64) -> Rect2 {
    let (usable, title, notes) = compute_sheet_regions(doc);
    let mut bottom = usable.min[1];
    for rect in title
        .into_iter()
        .chain(notes)
        .chain(doc.sheet.tables.iter().map(table_rect))
    {
        bottom = bottom.max(rect.max[1]);
    }
    if extra_table_height > 0.0 {
        let (_, stack_top, _) = stacked_table_anchor(doc);
        bottom = bottom.max(stack_top + extra_table_height);
    }
    // Keep each grid row above the notes/tables and below the corner annotation.
    Rect2 {
        min: [usable.min[0] + 4.0, bottom + 4.0],
        max: [usable.max[0] - 4.0, usable.max[1] - 12.0],
    }
}

/// Execute deterministic 2D layout across all assigned dimensions and PMI overlays,
/// producing collision-free `ExplicitDimensionSpec`, `DrawingOverlay`, `CenterlineSpec`,
/// and a verified `AutoDimReport`.
pub(crate) fn layout_sheet_dimensions(
    doc: &GbtDrawingDocument,
    views: &[ProjectedViewContext],
    plan: &ViewAssignmentPlan,
    policy: &AutoDimPolicy,
    bom_rect: Option<Rect2>,
) -> LayoutResult {
    let (usable_rect, title_rect, notes_rect) = compute_sheet_regions(doc);
    let mut field = build_static_obstacle_field(doc, views, title_rect, notes_rect);
    if let Some(rect) = bom_rect {
        field.insert_rect(rect.expand(1.5), ObstacleKind::TitleBlock);
    }

    let mut emitted_dims: Vec<ExplicitDimensionSpec> = Vec::new();
    let mut emitted_overlays: Vec<DrawingOverlay> = Vec::new();
    let mut emitted_centerlines: Vec<CenterlineSpec> = Vec::new();
    let mut placed_text_rects: Vec<Rect2> = Vec::new();

    // Separate linear dimensions (perimeter tracks) from callout/radial/diametric items.
    let mut linear_items: Vec<LinearItem> = Vec::new();
    let mut callout_indices: Vec<usize> = Vec::new();

    for (idx, item) in plan.assigned.iter().enumerate() {
        let view = &views[item.view_index];
        match &item.requirement.geometry {
            RequirementGeometry::LinearSpan {
                p1_3d,
                p2_3d,
                probe,
                ..
            } => {
                let mut p1_rel = view.project_model_to_view_rel(*p1_3d);
                let mut p2_rel = view.project_model_to_view_rel(*p2_3d);
                let dx = (p2_rel[0] - p1_rel[0]).abs();
                let dy = (p2_rel[1] - p1_rel[1]).abs();
                let is_vertical = dy > dx;
                let span_mm = if is_vertical { dy } else { dx };
                if span_mm < 0.2 {
                    continue;
                }
                let is_envelope = probe.is_envelope();
                let side = choose_linear_side(p1_rel, p2_rel, is_vertical, is_envelope);
                if let LinearSpanProbe::BossAxial { radius_mm, .. } = probe {
                    let r_paper = radius_mm * view.scale;
                    match side {
                        PerimeterSide::Right => {
                            p1_rel[0] += r_paper;
                            p2_rel[0] += r_paper;
                        }
                        PerimeterSide::Left => {
                            p1_rel[0] -= r_paper;
                            p2_rel[0] -= r_paper;
                        }
                        PerimeterSide::Top => {
                            p1_rel[1] += r_paper;
                            p2_rel[1] += r_paper;
                        }
                        PerimeterSide::Bottom => {
                            p1_rel[1] -= r_paper;
                            p2_rel[1] -= r_paper;
                        }
                    }
                }
                let label_w = estimate_dim_label_width(
                    item.requirement.nominal,
                    item.requirement.nominal_text.as_deref(),
                    item.requirement.prefix.as_deref(),
                    item.requirement.suffix.as_deref(),
                    &item.requirement.tolerance,
                    item.requirement.second_line.as_deref(),
                    DimDrawKind::Linear,
                );
                linear_items.push(LinearItem {
                    req_index: idx,
                    view_index: item.view_index,
                    p1_rel,
                    p2_rel,
                    is_vertical,
                    span_mm,
                    is_envelope,
                    side,
                    label_width_mm: label_w,
                });
            }
            RequirementGeometry::Diameter {
                center_3d,
                axis_dir,
                radius_mm,
                ..
            } if dot3(*axis_dir, view.camera.normal).abs() <= 0.09 => {
                // Side / profile view of a cylinder: place as linear `⌀D` on perimeter track.
                let c_rel = view.project_model_to_view_rel(*center_3d);
                let ax_2d = view.camera.vector(*axis_dir);
                let len = ax_2d[0].hypot(ax_2d[1]).max(1.0e-9);
                let perp = [-ax_2d[1] / len, ax_2d[0] / len];
                let r_paper = radius_mm * view.scale;
                let p1_rel = add2(c_rel, scale2(perp, -r_paper));
                let p2_rel = add2(c_rel, scale2(perp, r_paper));
                let is_vertical = (p2_rel[1] - p1_rel[1]).abs() > (p2_rel[0] - p1_rel[0]).abs();
                let span_mm = (p2_rel[0] - p1_rel[0]).hypot(p2_rel[1] - p1_rel[1]);
                let side = choose_linear_side(p1_rel, p2_rel, is_vertical, false);
                let label_w = estimate_dim_label_width(
                    item.requirement.nominal,
                    item.requirement.nominal_text.as_deref(),
                    item.requirement.prefix.as_deref().or(Some("⌀")),
                    item.requirement.suffix.as_deref(),
                    &item.requirement.tolerance,
                    item.requirement.second_line.as_deref(),
                    DimDrawKind::Linear,
                );
                linear_items.push(LinearItem {
                    req_index: idx,
                    view_index: item.view_index,
                    p1_rel,
                    p2_rel,
                    is_vertical,
                    span_mm,
                    is_envelope: false,
                    side,
                    label_width_mm: label_w,
                });
            }
            _ => callout_indices.push(idx),
        }
    }

    // 1) Place linear dimensions per view & side with short-inside, long-outside track packing.
    place_linear_dimensions(
        views,
        plan,
        linear_items,
        usable_rect,
        policy,
        &mut field,
        &mut emitted_dims,
        &mut placed_text_rects,
    );

    // 2) Place callouts (holes, bosses in circular view, radii, chamfers, pitch circles).
    for idx in callout_indices {
        let assigned = &plan.assigned[idx];
        place_callout_dimension(
            &views[assigned.view_index],
            assigned,
            usable_rect,
            &mut field,
            &mut emitted_dims,
            &mut emitted_centerlines,
            &mut placed_text_rects,
        );
    }

    // 3) Place 3D PMI overlays (Datum, GD&T, Roughness, Weld, Balloon) cleanly outside contours.
    for assigned_overlay in &plan.overlays {
        place_pmi_overlay(
            &views[assigned_overlay.view_index],
            assigned_overlay,
            usable_rect,
            &mut field,
            &mut emitted_overlays,
            &mut placed_text_rects,
        );
    }

    // 4) Run deterministic sheet quality audit.
    let report = build_audit_report(
        plan,
        &emitted_dims,
        &placed_text_rects,
        usable_rect,
        title_rect,
    );

    let blocked_rects = title_rect
        .into_iter()
        .chain(notes_rect)
        .chain(bom_rect)
        .chain(doc.sheet.tables.iter().map(table_rect))
        .collect();

    LayoutResult {
        dimensions: emitted_dims,
        overlays: emitted_overlays,
        centerlines: emitted_centerlines,
        report,
        field,
        placed_text_rects,
        usable_rect,
        blocked_rects,
    }
}

#[allow(clippy::too_many_arguments)]
fn place_linear_dimensions(
    views: &[ProjectedViewContext],
    plan: &ViewAssignmentPlan,
    mut items: Vec<LinearItem>,
    usable_rect: Rect2,
    policy: &AutoDimPolicy,
    field: &mut CpuGridObstacleField,
    emitted: &mut Vec<ExplicitDimensionSpec>,
    placed_text_rects: &mut Vec<Rect2>,
) {
    let first_offset = policy.first_track_offset_mm.max(6.0);
    let track_step = policy.track_step_mm.max(5.5);

    // Sort: non-envelope short spans first, overall envelope spans outermost!
    items.sort_by(|a, b| {
        a.view_index
            .cmp(&b.view_index)
            .then_with(|| a.is_envelope.cmp(&b.is_envelope))
            .then_with(|| a.span_mm.total_cmp(&b.span_mm))
            .then_with(|| plan.assigned[a.req_index].requirement.id.cmp(&plan.assigned[b.req_index].requirement.id))
    });

    // Track occupied 1D intervals per `(view_index, side_code, track_index)`.
    let mut track_intervals: BTreeMap<(usize, u8, usize), Vec<(f64, f64)>> = BTreeMap::new();

    for item in items {
        let view = &views[item.view_index];
        let (vmin, vmax) = view.view_rel_bounds();
        let req = &plan.assigned[item.req_index].requirement;

        let candidate_sides = match item.side {
            PerimeterSide::Bottom => [PerimeterSide::Bottom, PerimeterSide::Top],
            PerimeterSide::Top => [PerimeterSide::Top, PerimeterSide::Bottom],
            PerimeterSide::Right => [PerimeterSide::Right, PerimeterSide::Left],
            PerimeterSide::Left => [PerimeterSide::Left, PerimeterSide::Right],
        };

        let mut chosen: Option<(PerimeterSide, usize, Point2, Rect2, Point2, Point2)> = None;
        let mut fallback: Option<(PerimeterSide, usize, Point2, Rect2, Point2, Point2, f64)> = None;

        'side_search: for side in candidate_sides {
            let side_code = side as u8;
            let (u_lo, u_hi) = if item.is_vertical {
                (
                    item.p1_rel[1].min(item.p2_rel[1]),
                    item.p1_rel[1].max(item.p2_rel[1]),
                )
            } else {
                (
                    item.p1_rel[0].min(item.p2_rel[0]),
                    item.p1_rel[0].max(item.p2_rel[0]),
                )
            };
            let u_mid = 0.5 * (u_lo + u_hi);
            let half_occupied = (item.span_mm * 0.5)
                .max(item.label_width_mm * 0.5 + ARROW_MM)
                + TRACK_INTERVAL_PAD_MM;
            let occ_lo = u_mid - half_occupied;
            let occ_hi = u_mid + half_occupied;

            for track in 0..8usize {
                let intervals = track_intervals.get(&(item.view_index, side_code, track));
                if intervals.is_some_and(|list| {
                    list.iter()
                        .any(|&(a, b)| occ_lo < b && a < occ_hi)
                }) {
                    continue;
                }
                let offset = first_offset + track as f64 * track_step;
                let (text_rel, dim_a_rel, dim_b_rel, text_rect_paper) = compute_linear_geometry(
                    view.placement_mm,
                    vmin,
                    vmax,
                    item.p1_rel,
                    item.p2_rel,
                    side,
                    offset,
                    item.label_width_mm,
                );
                let in_sheet = usable_rect.contains_rect(text_rect_paper);
                let hard_hit = field.rect_has_hard_overlap(text_rect_paper.expand(0.3));
                let penalty = if in_sheet { 0.0 } else { 50_000.0 }
                    + field.rect_overlap_score(text_rect_paper.expand(0.3))
                    + (track as f64) * 5.0
                    + if side == item.side { 0.0 } else { 20.0 };

                if in_sheet && !hard_hit {
                    chosen = Some((side, track, text_rel, text_rect_paper, dim_a_rel, dim_b_rel));
                    break 'side_search;
                }
                if fallback.is_none_or(|f| penalty < f.6) {
                    fallback = Some((
                        side,
                        track,
                        text_rel,
                        text_rect_paper,
                        dim_a_rel,
                        dim_b_rel,
                        penalty,
                    ));
                }
            }
        }

        let Some((side, track, text_rel, text_rect_paper, dim_a_rel, dim_b_rel)) = chosen
            .or_else(|| fallback.map(|(s, t, tr, rp, da, db, _)| (s, t, tr, rp, da, db)))
        else {
            continue;
        };

        let u_mid = if item.is_vertical {
            0.5 * (item.p1_rel[1] + item.p2_rel[1])
        } else {
            0.5 * (item.p1_rel[0] + item.p2_rel[0])
        };
        let half_occupied = (item.span_mm * 0.5)
            .max(item.label_width_mm * 0.5 + ARROW_MM)
            + TRACK_INTERVAL_PAD_MM;
        track_intervals
            .entry((item.view_index, side as u8, track))
            .or_default()
            .push((u_mid - half_occupied, u_mid + half_occupied));

        // Register placed linear dim line, extension lines, and text box into obstacle field.
        let p1_paper = add2(view.placement_mm, item.p1_rel);
        let p2_paper = add2(view.placement_mm, item.p2_rel);
        let da_paper = add2(view.placement_mm, dim_a_rel);
        let db_paper = add2(view.placement_mm, dim_b_rel);
        field.insert_segment(p1_paper, da_paper, ObstacleKind::DimLine);
        field.insert_segment(p2_paper, db_paper, ObstacleKind::DimLine);
        field.insert_segment(da_paper, db_paper, ObstacleKind::DimLine);
        field.insert_rect(text_rect_paper, ObstacleKind::DimText);
        placed_text_rects.push(text_rect_paper);

        emitted.push(ExplicitDimensionSpec {
            id: req.id.clone(),
            view_id: Some(view.view_id.clone()),
            kind: DimDrawKind::Linear,
            p1_mm: item.p1_rel,
            p2_mm: Some(item.p2_rel),
            arc_center_mm: None,
            text_pos_mm: text_rel,
            nominal: req.nominal,
            nominal_text: req.nominal_text.clone(),
            prefix: req.prefix.clone(),
            suffix: req.suffix.clone(),
            tolerance: req.tolerance.clone(),
            second_line: req.second_line.clone(),
            taper_ratio: None,
            binding: Some(req.binding.clone()),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_linear_geometry(
    origin: Point2,
    vmin: Point2,
    vmax: Point2,
    p1_rel: Point2,
    p2_rel: Point2,
    side: PerimeterSide,
    offset: f64,
    label_w: f64,
) -> (Point2, Point2, Point2, Rect2) {
    let (text_rel, da, db, text_center_rel, is_vert_text) = match side {
        PerimeterSide::Bottom => {
            let y = vmin[1] - offset;
            let x = 0.5 * (p1_rel[0] + p2_rel[0]);
            (
                [x, y],
                [p1_rel[0], y],
                [p2_rel[0], y],
                [x, y + TEXT_GAP_MM + TEXT_HEIGHT_MM * 0.45],
                false,
            )
        }
        PerimeterSide::Top => {
            let y = vmax[1] + offset;
            let x = 0.5 * (p1_rel[0] + p2_rel[0]);
            (
                [x, y],
                [p1_rel[0], y],
                [p2_rel[0], y],
                [x, y + TEXT_GAP_MM + TEXT_HEIGHT_MM * 0.45],
                false,
            )
        }
        PerimeterSide::Right => {
            let x = vmax[0] + offset;
            let y = 0.5 * (p1_rel[1] + p2_rel[1]);
            (
                [x, y],
                [x, p1_rel[1]],
                [x, p2_rel[1]],
                [x - TEXT_GAP_MM - TEXT_HEIGHT_MM * 0.45, y],
                true,
            )
        }
        PerimeterSide::Left => {
            let x = vmin[0] - offset;
            let y = 0.5 * (p1_rel[1] + p2_rel[1]);
            (
                [x, y],
                [x, p1_rel[1]],
                [x, p2_rel[1]],
                [x - TEXT_GAP_MM - TEXT_HEIGHT_MM * 0.45, y],
                true,
            )
        }
    };
    let (w, h) = if is_vert_text {
        (TEXT_HEIGHT_MM, label_w)
    } else {
        (label_w, TEXT_HEIGHT_MM)
    };
    let rect_paper = Rect2::from_center_size(add2(origin, text_center_rel), w, h);
    (text_rel, da, db, rect_paper)
}

#[allow(clippy::too_many_arguments)]
fn place_callout_dimension(
    view: &ProjectedViewContext,
    assigned: &AssignedRequirement,
    usable_rect: Rect2,
    field: &mut CpuGridObstacleField,
    emitted: &mut Vec<ExplicitDimensionSpec>,
    centerlines: &mut Vec<CenterlineSpec>,
    placed_text_rects: &mut Vec<Rect2>,
) {
    let req = &assigned.requirement;
    let (vmin, vmax) = view.view_rel_bounds();
    let view_half_diag = (vmax[0] - vmin[0]).hypot(vmax[1] - vmin[1]) * 0.5;

    let (kind, center_rel, radius_paper, fixed_target_rel) = match &req.geometry {
        RequirementGeometry::Diameter {
            center_3d,
            radius_mm,
            pattern_centers_3d,
            ..
        } => {
            // For patterned holes (`N×⌀`), anchor the leader onto the instance closest
            // to the outer view edge so the leader stays short and avoids crossing the interior.
            let best_center_3d = pattern_centers_3d
                .iter()
                .copied()
                .max_by(|&a, &b| {
                    let pa = view.project_model_to_view_rel(a);
                    let pb = view.project_model_to_view_rel(b);
                    (pa[0].hypot(pa[1])).total_cmp(&(pb[0].hypot(pb[1])))
                })
                .unwrap_or(*center_3d);
            let c_rel = view.project_model_to_view_rel(best_center_3d);
            (DimDrawKind::HoleCallout, Some(c_rel), radius_mm * view.scale, None)
        }
        RequirementGeometry::PitchCircle {
            center_3d,
            radius_mm,
            ..
        } => {
            let c_rel = view.project_model_to_view_rel(*center_3d);
            let r_paper = radius_mm * view.scale;
            centerlines.push(CenterlineSpec::Circle {
                center_mm: add2(view.placement_mm, c_rel),
                radius_mm: r_paper,
            });
            (DimDrawKind::HoleCallout, Some(c_rel), r_paper, None)
        }
        RequirementGeometry::Radius {
            center_3d,
            rim_point_3d,
            radius_mm,
            ..
        } => {
            let c_rel = view.project_model_to_view_rel(*center_3d);
            let rim_rel = view.project_model_to_view_rel(*rim_point_3d);
            (
                DimDrawKind::Radius,
                Some(c_rel),
                radius_mm * view.scale,
                Some(rim_rel),
            )
        }
        RequirementGeometry::Chamfer { anchor_3d, .. } => {
            let a_rel = view.project_model_to_view_rel(*anchor_3d);
            (DimDrawKind::Chamfer, None, 0.0, Some(a_rel))
        }
        RequirementGeometry::LinearSpan { .. } => return,
    };

    let label_w = estimate_dim_label_width(
        req.nominal,
        req.nominal_text.as_deref(),
        req.prefix.as_deref(),
        req.suffix.as_deref(),
        &req.tolerance,
        req.second_line.as_deref(),
        kind,
    );
    let label_h = if req.second_line.is_some() {
        8.6
    } else {
        TEXT_HEIGHT_MM
    };
    let clearance = if req.second_line.is_some() { 4.7 } else { TEXT_GAP_MM };

    let shells = [
        (view_half_diag * 0.45).max(10.0),
        (view_half_diag * 0.75).max(16.0),
        (view_half_diag + 8.0).max(24.0),
        (view_half_diag + 16.0).max(34.0),
        (view_half_diag + 26.0).max(46.0),
    ];

    let mut best: Option<(Point2, Option<Point2>, Point2, Rect2, f64)> = None;

    for &deg in &CALLOUT_ANGLES_DEG {
        let rad = deg.to_radians();
        let dir = [rad.cos(), rad.sin()];
        let target_rel = if let Some(fixed) = fixed_target_rel {
            fixed
        } else if let Some(c_rel) = center_rel {
            add2(c_rel, scale2(dir, radius_paper))
        } else {
            [0.0, 0.0]
        };

        // For Radius, only consider rays pointing roughly from center toward rim.
        if kind == DimDrawKind::Radius {
            if let Some(c_rel) = center_rel {
                let radial = sub2(target_rel, c_rel);
                let rl = radial[0].hypot(radial[1]);
                if rl > 1.0e-5 && (radial[0] * dir[0] + radial[1] * dir[1]) / rl < 0.25 {
                    continue;
                }
            }
        }

        for &shell in &shells {
            let knee_rel = add2(target_rel, scale2(dir, shell));
            let text_x = if dir[0] >= 0.0 {
                knee_rel[0] + 1.5
            } else {
                knee_rel[0] - label_w - 1.5
            };
            let text_y = knee_rel[1] + clearance;
            let text_rel = [text_x, text_y];

            let text_paper = add2(view.placement_mm, text_rel);
            let rect_paper = Rect2::new(
                [text_paper[0], text_paper[1] - clearance - 0.5],
                [text_paper[0] + label_w, text_paper[1] + label_h - clearance + 0.8],
            );
            let target_paper = add2(view.placement_mm, target_rel);
            let knee_paper = add2(view.placement_mm, knee_rel);
            let shelf_a = [text_paper[0], text_paper[1] - clearance];
            let shelf_b = [text_paper[0] + label_w, text_paper[1] - clearance];

            let mut cost = 0.0;
            if !usable_rect.contains_rect(rect_paper) {
                cost += 50_000.0;
            }
            cost += field.rect_overlap_score(rect_paper.expand(0.6));
            cost += field.segment_crossing_score(target_paper, knee_paper, 0.9);
            cost += field.segment_crossing_score(shelf_a, shelf_b, 0.0) * 0.5;
            // Mild preference for shorter leaders and placing text cleanly outside view bounds.
            let view_rect = Rect2::new(
                add2(view.placement_mm, vmin),
                add2(view.placement_mm, vmax),
            );
            if view_rect.overlaps(rect_paper) {
                cost += 350.0;
            }
            cost += shell * 0.9;

            if best.is_none_or(|b| cost < b.4) {
                let knee_opt = if kind == DimDrawKind::Radius {
                    None
                } else {
                    Some(knee_rel)
                };
                best = Some((target_rel, knee_opt, text_rel, rect_paper, cost));
            }
        }
    }

    let Some((target_rel, knee_opt, text_rel, rect_paper, _)) = best else {
        return;
    };

    let target_paper = add2(view.placement_mm, target_rel);
    let text_paper = add2(view.placement_mm, text_rel);
    let join_paper = [text_paper[0], text_paper[1] - clearance];
    if let Some(knee_rel) = knee_opt {
        let knee_paper = add2(view.placement_mm, knee_rel);
        field.insert_segment(target_paper, knee_paper, ObstacleKind::DimLine);
        field.insert_segment(knee_paper, join_paper, ObstacleKind::DimLine);
    } else {
        field.insert_segment(target_paper, join_paper, ObstacleKind::DimLine);
    }
    field.insert_rect(rect_paper, ObstacleKind::DimText);
    placed_text_rects.push(rect_paper);

    emitted.push(ExplicitDimensionSpec {
        id: req.id.clone(),
        view_id: Some(view.view_id.clone()),
        kind,
        p1_mm: target_rel,
        p2_mm: knee_opt,
        arc_center_mm: if kind == DimDrawKind::Radius {
            center_rel
        } else {
            None
        },
        text_pos_mm: text_rel,
        nominal: req.nominal,
        nominal_text: req.nominal_text.clone(),
        prefix: req.prefix.clone(),
        suffix: req.suffix.clone(),
        tolerance: req.tolerance.clone(),
        second_line: req.second_line.clone(),
        taper_ratio: None,
        binding: Some(req.binding.clone()),
    });
}

fn place_pmi_overlay(
    view: &ProjectedViewContext,
    assigned: &AssignedOverlay,
    usable_rect: Rect2,
    field: &mut CpuGridObstacleField,
    emitted: &mut Vec<DrawingOverlay>,
    placed_text_rects: &mut Vec<Rect2>,
) {
    let target_rel = view.project_model_to_view_rel(assigned.overlay.anchor_3d);
    let (w, h) = estimate_overlay_size(&assigned.overlay.payload);
    let shells = [12.0, 20.0, 30.0, 42.0];
    let mut best: Option<(Point2, Rect2, f64)> = None;

    for &deg in &CALLOUT_ANGLES_DEG {
        let rad = deg.to_radians();
        let dir = [rad.cos(), rad.sin()];
        for &shell in &shells {
            let pos_rel = add2(target_rel, scale2(dir, shell));
            let pos_paper = add2(view.placement_mm, pos_rel);
            let rect_paper = Rect2::new(
                [pos_paper[0], pos_paper[1] - h * 0.5],
                [pos_paper[0] + w, pos_paper[1] + h * 0.5],
            );
            let target_paper = add2(view.placement_mm, target_rel);
            let mut cost = 0.0;
            if !usable_rect.contains_rect(rect_paper) {
                cost += 50_000.0;
            }
            cost += field.rect_overlap_score(rect_paper.expand(0.6));
            cost += field.segment_crossing_score(target_paper, pos_paper, 0.8);
            cost += shell * 0.8;
            if best.is_none_or(|b| cost < b.2) {
                best = Some((pos_rel, rect_paper, cost));
            }
        }
    }

    let Some((pos_rel, rect_paper, _)) = best else {
        return;
    };
    field.insert_segment(
        add2(view.placement_mm, target_rel),
        add2(view.placement_mm, pos_rel),
        ObstacleKind::Symbol,
    );
    field.insert_rect(rect_paper, ObstacleKind::Symbol);
    placed_text_rects.push(rect_paper);

    emitted.push(DrawingOverlay {
        id: assigned.overlay.id.clone(),
        view_id: Some(view.view_id.clone()),
        placement_mm: pos_rel,
        leader_points_mm: vec![target_rel],
        payload: assigned.overlay.payload.clone(),
    });
}

pub(crate) fn table_rect(table: &DrawingTable) -> Rect2 {
    let w: f64 = table.column_widths_mm.iter().sum();
    let h: f64 = table.row_heights_mm.iter().sum();
    let [x, y] = table.origin_mm;
    match table.row_direction {
        TableRowDirection::Up => Rect2::new([x, y], [x + w, y + h]),
        TableRowDirection::Down => Rect2::new([x, y - h], [x + w, y]),
    }
}

fn title_block_rect(doc: &GbtDrawingDocument, w: f64, h: f64) -> Option<Rect2> {
    doc.title_block_geometry(w, h)
        .map(|(origin, size)| Rect2::new(origin, [origin[0] + size[0], origin[1] + size[1]]))
        .or_else(|| {
            doc.sheet
                .title_block
                .as_ref()
                .map(|title| table_rect(&title.table))
        })
}

/// Lower-left anchor and width for the next table in the title-block column.
pub(crate) fn stacked_table_anchor(doc: &GbtDrawingDocument) -> (f64, f64, f64) {
    let (w, h) = sheet_size(&doc.sheet.base.paper_size);
    let (_, right, _, bottom) = doc.frame_margins(w, h);
    let title = title_block_rect(doc, w, h);
    let (x, base, width) = title.map_or_else(
        || {
            let width = doc
                .standard
                .title_block_size()
                .map_or(180.0, |size| size[0]);
            (w - right - width, bottom, width)
        },
        |rect| (rect.min[0], rect.max[1], rect.max[0] - rect.min[0]),
    );
    let top = doc
        .sheet
        .tables
        .iter()
        .map(table_rect)
        .filter(|rect| rect.min[0] < x + width && rect.max[0] > x)
        .fold(base, |top, rect| top.max(rect.max[1]));
    (x, top, width)
}

pub(crate) fn compute_sheet_regions(
    doc: &GbtDrawingDocument,
) -> (Rect2, Option<Rect2>, Option<Rect2>) {
    let (w, h) = sheet_size(&doc.sheet.base.paper_size);
    let (left, right, top, bottom) = if doc.gbt_frame {
        doc.frame_margins(w, h)
    } else {
        (5.0, 5.0, 5.0, 5.0)
    };
    let usable = Rect2::new([left + 2.0, bottom + 2.0], [w - right - 2.0, h - top - 2.0]);
    let title_rect = title_block_rect(doc, w, h);

    let notes_rect = doc.sheet.technical_notes.as_ref().map(|notes| {
        let lines: usize = notes.notes.iter().map(|n| n.split('\n').count()).sum();
        let max_w = notes
            .notes
            .iter()
            .enumerate()
            .flat_map(|(i, note)| {
                note.split('\n').enumerate().map(move |(j, line)| {
                    let prefix = if j == 0 {
                        format!("{}. ", i + 1)
                    } else {
                        "   ".into()
                    };
                    text_width(&prefix, 3.2) + text_width(line, 3.2)
                })
            })
            .fold(
                text_width(notes_heading(notes, doc.effective_locale()), 4.0),
                f64::max,
            );
        let [x, y] = notes.origin_mm;
        Rect2::new(
            [x, y - (lines as f64 + 1.0) * 5.0],
            [x + max_w + 2.0, y + 5.0],
        )
    });
    (usable, title_rect, notes_rect)
}

pub(crate) fn build_static_obstacle_field(
    doc: &GbtDrawingDocument,
    views: &[ProjectedViewContext],
    title_rect: Option<Rect2>,
    notes_rect: Option<Rect2>,
) -> CpuGridObstacleField {
    let mut field = CpuGridObstacleField::default();
    if let Some(tr) = title_rect {
        field.insert_rect(tr.expand(1.5), ObstacleKind::TitleBlock);
    }
    if let Some(nr) = notes_rect {
        field.insert_rect(nr.expand(1.5), ObstacleKind::Notes);
    }
    for table in &doc.sheet.tables {
        field.insert_rect(table_rect(table).expand(1.5), ObstacleKind::TitleBlock);
    }
    if doc.general_roughness.is_some() {
        let (w, h) = sheet_size(&doc.sheet.base.paper_size);
        let (_, right, top, _) = doc.frame_margins(w, h);
        field.insert_rect(
            Rect2::new([w - right - 42.0, h - top - 24.0], [w - right, h - top]),
            ObstacleKind::Symbol,
        );
    }
    for view in views {
        let (pmin, pmax) = view.paper_bounds();
        field.insert_rect(Rect2::new(pmin, pmax), ObstacleKind::ViewBounds);
        for path in &view.visible_paths {
            for seg in path.windows(2) {
                field.insert_segment(
                    view.projected_to_paper(seg[0]),
                    view.projected_to_paper(seg[1]),
                    ObstacleKind::Contour,
                );
            }
        }
        for path in &view.hidden_paths {
            for seg in path.windows(2) {
                field.insert_segment(
                    view.projected_to_paper(seg[0]),
                    view.projected_to_paper(seg[1]),
                    ObstacleKind::HiddenContour,
                );
            }
        }
        for ring in &view.hatch_loops {
            for i in 0..ring.len() {
                let a = view.projected_to_paper(ring[i]);
                let b = view.projected_to_paper(ring[(i + 1) % ring.len()]);
                field.insert_segment(a, b, ObstacleKind::Contour);
            }
        }
    }
    field
}

fn choose_linear_side(
    p1_rel: Point2,
    p2_rel: Point2,
    is_vertical: bool,
    is_envelope: bool,
) -> PerimeterSide {
    if is_vertical {
        if is_envelope || 0.5 * (p1_rel[0] + p2_rel[0]) >= 0.0 {
            PerimeterSide::Right
        } else {
            PerimeterSide::Left
        }
    } else if is_envelope || 0.5 * (p1_rel[1] + p2_rel[1]) <= 0.0 {
        PerimeterSide::Bottom
    } else {
        PerimeterSide::Top
    }
}

fn estimate_dim_label_width(
    nominal: f64,
    nominal_text: Option<&str>,
    prefix: Option<&str>,
    suffix: Option<&str>,
    tolerance: &ToleranceSpec,
    second_line: Option<&str>,
    kind: DimDrawKind,
) -> f64 {
    let default_prefix = match kind {
        DimDrawKind::Diameter => "⌀",
        DimDrawKind::Radius => "R",
        DimDrawKind::Chamfer => "C",
        _ => "",
    };
    let main_nom = nominal_text
        .map(str::to_owned)
        .unwrap_or_else(|| format_clean_mm(nominal));
    let mut main = format!(
        "{}{main_nom}{}",
        prefix.unwrap_or(default_prefix),
        suffix.unwrap_or_default()
    );
    let mut tol_extra = 0.0;
    match tolerance {
        ToleranceSpec::None => {}
        ToleranceSpec::Reference => main = format!("({main})"),
        ToleranceSpec::Symmetric { plus_minus_mm } => {
            main.push_str(&format!(" ±{}", format_clean_mm(plus_minus_mm.abs())));
        }
        ToleranceSpec::Limits { .. } => tol_extra = 12.0,
        ToleranceSpec::IsoFit { code, .. } => {
            main.push_str(code);
            tol_extra = 8.0;
        }
    }
    let primary = text_width(&main, TEXT_SIZE_MM) + tol_extra;
    let secondary = second_line.map_or(0.0, |s| text_width(s, 2.5));
    primary.max(secondary).max(6.0)
}

fn estimate_overlay_size(payload: &PmiPayload) -> (f64, f64) {
    match payload {
        PmiPayload::Datum { label, flatness_mm } => {
            let base = (text_width(label, TEXT_SIZE_MM) + 4.0).max(8.0);
            (base + if flatness_mm.is_some() { 18.0 } else { 0.0 }, 7.0)
        }
        PmiPayload::Gdt { datums, .. } => (20.0 + datums.len() as f64 * 8.0, 7.0),
        PmiPayload::Roughness(_) => (18.0, 10.0),
        PmiPayload::Weld(_) => (24.0, 10.0),
        PmiPayload::Balloon { .. } => (9.0, 9.0),
        PmiPayload::Note { text } => (text_width(text, TEXT_SIZE_MM).min(45.0), 6.0),
        PmiPayload::Dimension { .. } => (18.0, 6.0),
    }
}

/// Recompute overlap and out-of-sheet audit counts across all placed boxes
/// (dimensions, bend tags, and assembly balloons).
pub(crate) fn recount_placement_audit(
    report: &mut AutoDimReport,
    emitted: &[ExplicitDimensionSpec],
    text_rects: &[Rect2],
    usable_rect: Rect2,
    blocked_rects: &[Rect2],
) {
    report.total_generated = emitted.len();
    report.envelope_count = 0;
    report.parametric_count = 0;
    report.brep_count = 0;
    report.pmi_projected_count = 0;
    report.dims_per_view.clear();
    for dim in emitted {
        if let Some(vid) = &dim.view_id {
            *report.dims_per_view.entry(vid.clone()).or_insert(0) += 1;
        }
        if let Some(binding) = &dim.binding {
            match binding.origin {
                DimOrigin::AutoEnvelope => report.envelope_count += 1,
                DimOrigin::AutoParametric => report.parametric_count += 1,
                DimOrigin::AutoBrep => report.brep_count += 1,
                DimOrigin::ProjectedPmi => report.pmi_projected_count += 1,
                DimOrigin::Manual | DimOrigin::AiAgent => {}
            }
        }
    }
    let mut overlaps = 0usize;
    let mut out_of_sheet = 0usize;
    for i in 0..text_rects.len() {
        let r = text_rects[i];
        if !usable_rect.contains_rect(r) || blocked_rects.iter().any(|b| b.overlaps(r)) {
            out_of_sheet += 1;
        }
        for j in (i + 1)..text_rects.len() {
            if r.overlaps(text_rects[j]) {
                overlaps += 1;
            }
        }
    }
    report.overlap_count = overlaps;
    report.out_of_sheet_count = out_of_sheet;
}

fn build_audit_report(
    plan: &ViewAssignmentPlan,
    emitted: &[ExplicitDimensionSpec],
    text_rects: &[Rect2],
    usable_rect: Rect2,
    title_rect: Option<Rect2>,
) -> AutoDimReport {
    let mut report = AutoDimReport {
        total_generated: emitted.len(),
        omitted_requirements: plan.omitted.clone(),
        section_suggestions: plan.section_suggestions.clone(),
        ..AutoDimReport::default()
    };

    for dim in emitted {
        if let Some(vid) = &dim.view_id {
            *report.dims_per_view.entry(vid.clone()).or_insert(0) += 1;
        }
        if let Some(binding) = &dim.binding {
            match binding.origin {
                DimOrigin::AutoEnvelope => report.envelope_count += 1,
                DimOrigin::AutoParametric => report.parametric_count += 1,
                DimOrigin::AutoBrep => report.brep_count += 1,
                DimOrigin::ProjectedPmi => report.pmi_projected_count += 1,
                DimOrigin::Manual | DimOrigin::AiAgent => {}
            }
        }
    }

    report.hidden_line_dim_count = plan
        .assigned
        .iter()
        .filter(|a| a.visibility == VisibilityClass::Hidden)
        .count();

    for i in 0..text_rects.len() {
        let r = text_rects[i];
        if !usable_rect.contains_rect(r) || title_rect.is_some_and(|tb| tb.overlaps(r)) {
            report.out_of_sheet_count += 1;
        }
        for j in (i + 1)..text_rects.len() {
            if r.overlaps(text_rects[j]) {
                report.overlap_count += 1;
            }
        }
    }

    report
}

pub(crate) fn format_scale_label(scale: f64) -> String {
    if let Some((_, name)) = STANDARD_SCALES
        .iter()
        .find(|(s, _)| (*s - scale).abs() <= 1.0e-9)
    {
        return (*name).to_owned();
    }
    if scale >= 1.0 {
        format!("{}:1", format_clean_mm(scale))
    } else {
        format!("1:{}", format_clean_mm(1.0 / scale))
    }
}
