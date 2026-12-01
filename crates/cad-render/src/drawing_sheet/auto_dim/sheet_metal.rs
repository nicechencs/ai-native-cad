//! Sheet-metal 2D flat-pattern view packing, bend-line datum dimensioning,
//! hole callout folding, and GB/T bend-table generation.

use std::collections::BTreeMap;

use cad_ir::{
    AssociativeDimBinding, AssociativeDimState, AutoDimDetailLevel, AutoDimPolicy, DimMeasureRule,
    DimOrigin, DrawingTable, DrawingTableCell, FlatPattern2D, FlatPatternBendLine, LayoutLock,
    SheetMetalBendSide, TableRowDirection, ToleranceSpec,
};
use cad_topo::CoordAxis;

use super::extract::format_clean_mm;
use super::layout::{
    STANDARD_SCALES, ViewMargins, compute_sheet_regions, format_scale_label, table_rect,
};
use super::obstacle::{CpuGridObstacleField, ObstacleField2D, ObstacleKind, Point2, Rect2};
use crate::drawing_sheet::{
    DimDrawKind, ExplicitDimensionSpec, FlatPatternViewSpec, GbtDrawingDocument,
    flat_pattern_to_paper, sheet_size, text_width, views::ProjectedViewContext,
};

const TEXT_SIZE_MM: f64 = 3.5;
const TEXT_HEIGHT_MM: f64 = 4.6;
const VIEW_CLEARANCE_MM: f64 = 6.0;
const CALLOUT_ANGLES_DEG: [f64; 12] = [
    45.0, 135.0, 315.0, 225.0, 30.0, 60.0, 120.0, 150.0, 330.0, 300.0, 210.0, 240.0,
];

/// A deterministically numbered bend line on a 2D flat pattern.
#[derive(Debug, Clone)]
pub(crate) struct NumberedBend {
    pub tag: String,
    pub bend: FlatPatternBendLine,
}

/// Result of auto-dimensioning an embedded [`FlatPatternViewSpec`].
#[derive(Debug, Clone, Default)]
pub(crate) struct FlatPatternLayoutOutput {
    pub dimensions: Vec<ExplicitDimensionSpec>,
    pub bend_line_dim_count: usize,
}

/// Sort bend lines deterministically by `(mid_y, mid_x, feature_id)` and assign `B1..Bn`.
pub(crate) fn number_bends(pattern: &FlatPattern2D) -> Vec<NumberedBend> {
    let mut bends: Vec<FlatPatternBendLine> = pattern.bend_lines.clone();
    bends.sort_by(|a, b| {
        let ay = ((0.5 * (a.start_mm[1] + a.end_mm[1])) * 10.0).round() as i64;
        let by = ((0.5 * (b.start_mm[1] + b.end_mm[1])) * 10.0).round() as i64;
        let ax = ((0.5 * (a.start_mm[0] + a.end_mm[0])) * 10.0).round() as i64;
        let bx = ((0.5 * (b.start_mm[0] + b.end_mm[0])) * 10.0).round() as i64;
        ay.cmp(&by)
            .then_with(|| ax.cmp(&bx))
            .then_with(|| a.feature_id.cmp(&b.feature_id))
    });
    bends
        .into_iter()
        .enumerate()
        .map(|(i, bend)| NumberedBend {
            tag: format!("B{}", i + 1),
            bend,
        })
        .collect()
}

/// Build a summary technical note describing blank dimensions, thickness, and K-factor.
pub(crate) fn build_sheet_metal_note(pattern: &FlatPattern2D) -> String {
    format!(
        "钣金展开：料厚 T={} mm，默认内R={} mm，K={:.2}，展开下料 {}×{} mm，面积 {:.1} mm²",
        format_clean_mm(pattern.thickness_mm),
        format_clean_mm(pattern.default_bend_radius_mm),
        pattern.k_factor,
        format_clean_mm(pattern.flat_width_mm),
        format_clean_mm(pattern.flat_height_mm),
        pattern.flat_area_mm2,
    )
}

/// Build a GB/T bend process table anchored directly above the title block (`180 mm` wide).
pub(crate) fn build_bend_table(
    numbered: &[NumberedBend],
    doc: &GbtDrawingDocument,
) -> Option<DrawingTable> {
    if numbered.is_empty() {
        return None;
    }
    let (page_w, page_h) = sheet_size(&doc.sheet.base.paper_size);
    let inset = if doc.gbt_frame {
        if page_w.max(page_h) > 420.0 {
            10.0
        } else {
            5.0
        }
    } else {
        5.0
    };
    let (origin_x, base_y, width_scale) = if let Some(tb) = &doc.gbt_title_block {
        let tb_origin = tb
            .origin_mm
            .unwrap_or([page_w - inset - tb.width_mm, inset]);
        (tb_origin[0], tb_origin[1] + tb.height_mm, tb.width_mm / 180.0)
    } else {
        (page_w - inset - 180.0, inset, 1.0)
    };

    // Total nominal width = 180 mm, matching `GbtStandardTitleBlock`.
    let col_widths: Vec<f64> = [16.0, 20.0, 22.0, 22.0, 20.0, 24.0, 24.0, 32.0]
        .into_iter()
        .map(|w| w * width_scale)
        .collect();
    let mut row_heights = Vec::with_capacity(numbered.len() + 1);
    row_heights.push(7.0);
    for _ in numbered {
        row_heights.push(6.5);
    }

    let mut cells = Vec::with_capacity((numbered.len() + 1) * 8);
    let headers = ["编号", "方向", "角度", "内R", "K因子", "余量BA", "扣除BD", "特征"];
    for (c, text) in headers.into_iter().enumerate() {
        cells.push(DrawingTableCell {
            row: 0,
            column: c,
            text: text.to_owned(),
            row_span: 1,
            column_span: 1,
        });
    }
    for (idx, item) in numbered.iter().enumerate() {
        let r = idx + 1;
        let dir = match (item.bend.is_curl, item.bend.bend_side) {
            (true, SheetMetalBendSide::Up) => "卷边上",
            (true, SheetMetalBendSide::Down) => "卷边下",
            (false, SheetMetalBendSide::Up) => "上折 ↑",
            (false, SheetMetalBendSide::Down) => "下折 ↓",
        };
        let row_values = [
            item.tag.clone(),
            dir.to_owned(),
            format!("{:.1}°", item.bend.angle_deg),
            format!("R{}", format_clean_mm(item.bend.inner_radius_mm)),
            format!("{:.2}", item.bend.k_factor),
            format!("{:.2}", item.bend.bend_allowance_mm),
            format!("{:.2}", item.bend.bend_deduction_mm),
            truncate_label(&item.bend.feature_id, 14),
        ];
        for (c, text) in row_values.into_iter().enumerate() {
            cells.push(DrawingTableCell {
                row: r,
                column: c,
                text,
                row_span: 1,
                column_span: 1,
            });
        }
    }

    Some(DrawingTable {
        id: "gbt_bend_table".into(),
        origin_mm: [origin_x, base_y],
        column_widths_mm: col_widths,
        row_heights_mm: row_heights,
        row_direction: TableRowDirection::Up,
        cells,
    })
}

/// Estimate reserved paper margins around a flat-pattern view.
pub(crate) fn estimate_flat_pattern_margins(
    pattern: &FlatPattern2D,
    policy: &AutoDimPolicy,
) -> ViewMargins {
    let first = policy.first_track_offset_mm.max(6.5);
    let step = policy.track_step_mm.max(6.0);
    let mut vert_bends = 0usize;
    let mut horiz_bends = 0usize;
    for bend in &pattern.bend_lines {
        let dx = (bend.end_mm[0] - bend.start_mm[0]).abs();
        let dy = (bend.end_mm[1] - bend.start_mm[1]).abs();
        if dx <= 0.25 && dy > 1.0 {
            vert_bends += 1;
        } else if dy <= 0.25 && dx > 1.0 {
            horiz_bends += 1;
        }
    }
    let has_callouts = !pattern.bend_lines.is_empty() || !pattern.hole_circles.is_empty();
    let track_depth = |n: usize, extra_callout: bool| -> f64 {
        let tracks = n.clamp(1, 4);
        let d = first + (tracks.saturating_sub(1) as f64) * step + 5.5;
        if extra_callout { d.max(16.0) } else { d }
    };
    ViewMargins {
        left: track_depth(horiz_bends.max(1), has_callouts),
        right: track_depth(1, has_callouts),
        top: track_depth(vert_bends.max(1), has_callouts) + 5.0,
        bottom: track_depth(1, false),
    }
}

/// Pack a dedicated flat-pattern-only sheet (`FlatPatternDrawingMode::FlatOnly`).
pub(crate) fn pack_flat_only_view(
    doc: &mut GbtDrawingDocument,
    pattern: &FlatPattern2D,
    policy: &AutoDimPolicy,
    requested_scale: Option<f64>,
) -> Result<(f64, String, FlatPatternViewSpec), String> {
    let (usable, title_rect, notes_rect) = compute_sheet_regions(doc);
    let tables_top = doc
        .sheet
        .tables
        .iter()
        .map(table_rect)
        .map(|r| r.max[1])
        .fold(usable.min[1], f64::max);
    let bottom_floor = title_rect
        .map_or(usable.min[1], |r| r.max[1] + 4.0)
        .max(notes_rect.map_or(usable.min[1], |r| r.max[1] + 4.0))
        .max(tables_top + 4.0);

    let avail_x0 = usable.min[0] + 4.0;
    let avail_x1 = usable.max[0] - 4.0;
    let avail_y0 = bottom_floor;
    let avail_y1 = usable.max[1] - 12.0;
    let avail_w = avail_x1 - avail_x0;
    let avail_h = avail_y1 - avail_y0;
    if avail_w <= 20.0 || avail_h <= 20.0 {
        return Err(format!(
            "flat pattern and tables do not fit on {}; use a larger paper size",
            doc.sheet.base.paper_size
        ));
    }

    let m = estimate_flat_pattern_margins(pattern, policy);
    let fp_w = pattern.flat_width_mm.max(1.0e-3);
    let fp_h = pattern.flat_height_mm.max(1.0e-3);
    let net_w = (avail_w - m.left - m.right).max(1.0);
    let net_h = (avail_h - m.top - m.bottom).max(1.0);
    let max_fit_scale = (net_w / fp_w).min(net_h / fp_h);
    let relaxed_max = ((avail_w - 16.0).max(1.0) / fp_w).min((avail_h - 16.0).max(1.0) / fp_h);

    let (scale, scale_label) = choose_scale(
        requested_scale,
        max_fit_scale,
        relaxed_max,
        &doc.sheet.base.paper_size,
    )?;

    let center_x = avail_x0 + m.left + (avail_w - m.left - m.right) * 0.5;
    let center_y = avail_y0 + m.bottom + (avail_h - m.bottom - m.top) * 0.5;
    let spec = FlatPatternViewSpec {
        view_id: "flat_pattern".into(),
        label: format!("展开图 ({scale_label})"),
        placement_mm: [center_x, center_y],
        scale,
        pattern: pattern.clone(),
    };
    if let Some(tb) = &mut doc.gbt_title_block {
        tb.scale = scale_label.clone();
    }
    Ok((scale, scale_label, spec))
}

/// Pack 3D folded orthographic views (`front`, `top`, `right`) together with
/// `flat_pattern` occupying the bottom-left quadrant (in place of `iso`).
pub(crate) fn pack_combined_views_with_flat_pattern(
    doc: &mut GbtDrawingDocument,
    contexts: &mut [ProjectedViewContext],
    margins: &[ViewMargins],
    pattern: &FlatPattern2D,
    policy: &AutoDimPolicy,
    requested_scale: Option<f64>,
) -> Result<(f64, String, FlatPatternViewSpec), String> {
    let idx_front = contexts.iter().position(|v| v.view_id == "front");
    let idx_top = contexts.iter().position(|v| v.view_id == "top");
    let idx_right = contexts.iter().position(|v| v.view_id == "right");
    let (Some(i_f), Some(i_t), Some(i_r)) = (idx_front, idx_top, idx_right) else {
        return pack_flat_only_view(doc, pattern, policy, requested_scale);
    };

    let (usable, title_rect, notes_rect) = compute_sheet_regions(doc);
    let tables_top = doc
        .sheet
        .tables
        .iter()
        .map(table_rect)
        .map(|r| r.max[1])
        .fold(usable.min[1], f64::max);
    let bottom_floor = title_rect
        .map_or(usable.min[1], |r| r.max[1] + 4.0)
        .max(notes_rect.map_or(usable.min[1], |r| r.max[1] + 4.0))
        .max(tables_top + 4.0);

    let avail_x0 = usable.min[0] + 4.0;
    let avail_x1 = usable.max[0] - 4.0;
    let avail_y0 = bottom_floor;
    let avail_y1 = usable.max[1] - 12.0;
    let avail_w = avail_x1 - avail_x0;
    let avail_h = avail_y1 - avail_y0;
    if avail_w <= 20.0 || avail_h <= 20.0 {
        return Err(format!(
            "folded views and flat pattern do not fit on {}; use a larger paper size",
            doc.sheet.base.paper_size
        ));
    }

    let model_span = |i: usize| -> (f64, f64) {
        let w = (contexts[i].projected_max[0] - contexts[i].projected_min[0]).max(1.0e-3);
        let h = (contexts[i].projected_max[1] - contexts[i].projected_min[1]).max(1.0e-3);
        (w, h)
    };
    let (fw, fh) = model_span(i_f);
    let (tw, th) = model_span(i_t);
    let (rw, rh) = model_span(i_r);
    let fp_w = pattern.flat_width_mm.max(1.0e-3);
    let fp_h = pattern.flat_height_mm.max(1.0e-3);

    let mf = margins[i_f];
    let mt = margins[i_t];
    let mr = margins[i_r];
    let mfp = estimate_flat_pattern_margins(pattern, policy);

    let col_gap_x = (mr.right + mf.left).max(mfp.right + mt.left) + VIEW_CLEARANCE_MM;
    let left_pad = mr.left.max(mfp.left);
    let right_pad = mf.right.max(mt.right);
    let row_gap_y = (mf.bottom + mt.top).max(mr.bottom + mfp.top) + VIEW_CLEARANCE_MM;
    let top_pad = mf.top.max(mr.top);
    let bot_pad = mt.bottom.max(mfp.bottom);

    let net_w = (avail_w - left_pad - col_gap_x - right_pad).max(1.0);
    let net_h = (avail_h - top_pad - row_gap_y - bot_pad).max(1.0);

    let col_left_model = rw.max(fp_w);
    let col_right_model = fw.max(tw);
    let row_top_model = fh.max(rh);
    let row_bot_model = th.max(fp_h);

    let max_fit_scale = (net_w / (col_left_model + col_right_model))
        .min(net_h / (row_top_model + row_bot_model));
    let relaxed_max = ((avail_w - 24.0).max(1.0) / (col_left_model + col_right_model))
        .min((avail_h - 20.0).max(1.0) / (row_top_model + row_bot_model));

    let (scale, scale_label) = choose_scale(
        requested_scale,
        max_fit_scale,
        relaxed_max,
        &doc.sheet.base.paper_size,
    )?;

    let left_col_w = col_left_model * scale;
    let right_col_w = col_right_model * scale;
    let top_row_h = row_top_model * scale;
    let bot_row_h = row_bot_model * scale;

    let used_w = left_pad + left_col_w + col_gap_x + right_col_w + right_pad;
    let used_h = bot_pad + bot_row_h + row_gap_y + top_row_h + top_pad;
    let slack_x = (avail_w - used_w).max(0.0);
    let slack_y = (avail_h - used_h).max(0.0);

    let x_left = avail_x0 + slack_x * 0.35 + left_pad + left_col_w * 0.5;
    let x_right =
        (avail_x0 + slack_x * 0.35 + left_pad + left_col_w + col_gap_x + right_col_w * 0.5)
            .min(avail_x1 - right_pad - right_col_w * 0.5);
    let y_bot = avail_y0 + slack_y * 0.35 + bot_pad + bot_row_h * 0.5;
    let y_top = (avail_y0 + slack_y * 0.35 + bot_pad + bot_row_h + row_gap_y + top_row_h * 0.5)
        .min(avail_y1 - top_pad - top_row_h * 0.5);

    for (vid, pos) in [
        ("front", [x_right, y_top]),
        ("top", [x_right, y_bot]),
        ("right", [x_left, y_top]),
    ] {
        if let Some(view) = doc.sheet.base.views.iter_mut().find(|v| v.view_id == vid) {
            view.placement_mm = pos;
            view.scale = scale;
        }
        if let Some(ctx) = contexts.iter_mut().find(|c| c.view_id == vid) {
            ctx.placement_mm = pos;
            ctx.scale = scale;
        }
    }
    if let Some(tb) = &mut doc.gbt_title_block {
        tb.scale = scale_label.clone();
    }

    let spec = FlatPatternViewSpec {
        view_id: "flat_pattern".into(),
        label: format!("展开图 ({scale_label})"),
        placement_mm: [x_left, y_bot],
        scale,
        pattern: pattern.clone(),
    };
    Ok((scale, scale_label, spec))
}

/// Lay out blank envelope dimensions, baseline bend-line datum coordinates,
/// collision-free bend tags, and folded cutout hole callouts on `spec`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_flat_pattern_dimensions(
    spec: &FlatPatternViewSpec,
    numbered_bends: &[NumberedBend],
    policy: &AutoDimPolicy,
    field: &mut CpuGridObstacleField,
    placed_text_rects: &mut Vec<Rect2>,
    usable_rect: Rect2,
    blocked_rects: &[Rect2],
) -> FlatPatternLayoutOutput {
    let mut out = FlatPatternLayoutOutput::default();
    let pat = &spec.pattern;
    let scale = spec.scale;
    if !scale.is_finite() || scale <= 0.0 {
        return out;
    }

    let rel_from_model = |pt: Point2| -> Point2 {
        let p = flat_pattern_to_paper(spec, pt);
        [p[0] - spec.placement_mm[0], p[1] - spec.placement_mm[1]]
    };

    // Register flat-pattern geometry in the shared obstacle field.
    let min_paper = flat_pattern_to_paper(spec, pat.bbox_min_mm);
    let max_paper = flat_pattern_to_paper(spec, pat.bbox_max_mm);
    let view_bounds_paper = Rect2::new(min_paper, max_paper);
    field.insert_rect(view_bounds_paper, ObstacleKind::ViewBounds);
    for poly in pat.outer_contours.iter().chain(&pat.hole_contours) {
        let pts: Vec<Point2> = poly
            .points_mm
            .iter()
            .map(|&p| flat_pattern_to_paper(spec, p))
            .collect();
        for seg in pts.windows(2) {
            field.insert_segment(seg[0], seg[1], ObstacleKind::Contour);
        }
        if poly.closed && pts.len() >= 3 {
            field.insert_segment(pts[pts.len() - 1], pts[0], ObstacleKind::Contour);
        }
    }
    for bend in &pat.bend_lines {
        field.insert_segment(
            flat_pattern_to_paper(spec, bend.start_mm),
            flat_pattern_to_paper(spec, bend.end_mm),
            ObstacleKind::Contour,
        );
    }
    // Reserve the view caption box above the flat pattern so top tracks stay clear.
    if !spec.label.trim().is_empty() {
        let cap_w = text_width(&spec.label, 3.5) + 4.0;
        let cap_y = max_paper[1] + 4.0;
        field.insert_rect(
            Rect2::new(
                [spec.placement_mm[0] - 0.5 * cap_w, cap_y - 1.5],
                [spec.placement_mm[0] + 0.5 * cap_w, cap_y + 4.5],
            ),
            ObstacleKind::DimText,
        );
    }

    let first = policy.first_track_offset_mm.max(6.5);
    let step = policy.track_step_mm.max(6.0);
    let min_rel = rel_from_model(pat.bbox_min_mm);
    let max_rel = rel_from_model(pat.bbox_max_mm);

    // 1. Overall blank width (Bottom) & height (Right).
    if pat.flat_width_mm > 0.1 {
        let w_text = format_clean_mm(pat.flat_width_mm);
        let tw = text_width(&w_text, TEXT_SIZE_MM) + 2.0;
        let dim_y_rel = place_horizontal_track_line(
            spec.placement_mm,
            min_rel[0],
            max_rel[0],
            min_rel[1] - first,
            -step,
            tw,
            field,
            usable_rect,
            blocked_rects,
        );
        let text_pos_rel = [0.5 * (min_rel[0] + max_rel[0]), dim_y_rel];
        record_linear_text_box(
            spec.placement_mm,
            text_pos_rel,
            tw,
            false,
            field,
            placed_text_rects,
        );
        out.dimensions.push(ExplicitDimensionSpec {
            id: "fp_overall_width".into(),
            view_id: Some(spec.view_id.clone()),
            kind: DimDrawKind::Linear,
            p1_mm: [min_rel[0], min_rel[1]],
            p2_mm: Some([max_rel[0], min_rel[1]]),
            arc_center_mm: None,
            text_pos_mm: text_pos_rel,
            nominal: pat.flat_width_mm,
            nominal_text: Some(w_text),
            prefix: None,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            taper_ratio: None,
            binding: Some(AssociativeDimBinding {
                anchors: Vec::new(),
                rule: DimMeasureRule::OverallSpan { axis: CoordAxis::X },
                origin: DimOrigin::AutoEnvelope,
                feature_node_id: None,
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            }),
        });
    }
    if pat.flat_height_mm > 0.1 {
        let h_text = format_clean_mm(pat.flat_height_mm);
        let tw = text_width(&h_text, TEXT_SIZE_MM) + 2.0;
        let dim_x_rel = place_vertical_track_line(
            spec.placement_mm,
            min_rel[1],
            max_rel[1],
            max_rel[0] + first,
            step,
            tw,
            field,
            usable_rect,
            blocked_rects,
        );
        let text_pos_rel = [dim_x_rel, 0.5 * (min_rel[1] + max_rel[1])];
        record_linear_text_box(
            spec.placement_mm,
            text_pos_rel,
            tw,
            true,
            field,
            placed_text_rects,
        );
        out.dimensions.push(ExplicitDimensionSpec {
            id: "fp_overall_height".into(),
            view_id: Some(spec.view_id.clone()),
            kind: DimDrawKind::Linear,
            p1_mm: [max_rel[0], min_rel[1]],
            p2_mm: Some([max_rel[0], max_rel[1]]),
            arc_center_mm: None,
            text_pos_mm: text_pos_rel,
            nominal: pat.flat_height_mm,
            nominal_text: Some(h_text),
            prefix: None,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            taper_ratio: None,
            binding: Some(AssociativeDimBinding {
                anchors: Vec::new(),
                rule: DimMeasureRule::OverallSpan { axis: CoordAxis::Y },
                origin: DimOrigin::AutoEnvelope,
                feature_node_id: None,
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            }),
        });
    }

    if policy.detail_level == AutoDimDetailLevel::Envelope {
        return out;
    }

    // 2. Baseline bend-line datum coordinates (vertical bends -> Top tracks; horizontal bends -> Left tracks).
    let mut vert_bend_xs: Vec<(f64, Point2, String)> = Vec::new();
    let mut horiz_bend_ys: Vec<(f64, Point2, String)> = Vec::new();
    for item in numbered_bends {
        let b = &item.bend;
        let dx = (b.end_mm[0] - b.start_mm[0]).abs();
        let dy = (b.end_mm[1] - b.start_mm[1]).abs();
        if dx <= 0.25 && dy > 1.0 {
            let x = 0.5 * (b.start_mm[0] + b.end_mm[0]);
            if x > pat.bbox_min_mm[0] + 0.5 && x < pat.bbox_max_mm[0] - 0.5 {
                let top_pt = [x, b.start_mm[1].max(b.end_mm[1])];
                if !vert_bend_xs
                    .iter()
                    .any(|(ex, _, _)| (*ex - x).abs() <= 0.25)
                {
                    vert_bend_xs.push((x, top_pt, item.tag.clone()));
                }
            }
        } else if dy <= 0.25 && dx > 1.0 {
            let y = 0.5 * (b.start_mm[1] + b.end_mm[1]);
            if y > pat.bbox_min_mm[1] + 0.5 && y < pat.bbox_max_mm[1] - 0.5 {
                let left_pt = [b.start_mm[0].min(b.end_mm[0]), y];
                if !horiz_bend_ys
                    .iter()
                    .any(|(ey, _, _)| (*ey - y).abs() <= 0.25)
                {
                    horiz_bend_ys.push((y, left_pt, item.tag.clone()));
                }
            }
        }
    }
    vert_bend_xs.sort_by(|a, b| a.0.total_cmp(&b.0));
    horiz_bend_ys.sort_by(|a, b| a.0.total_cmp(&b.0));

    let top_start_y = max_rel[1] + first + if spec.label.trim().is_empty() { 0.0 } else { 7.0 };
    for (idx, (bx, bend_top_pt, tag)) in vert_bend_xs.iter().enumerate() {
        let datum_dist = bx - pat.bbox_min_mm[0];
        let p1 = [min_rel[0], max_rel[1]];
        let p2 = rel_from_model(*bend_top_pt);
        let text = format_clean_mm(datum_dist);
        let tw = text_width(&text, TEXT_SIZE_MM) + 2.0;
        let desired_y = top_start_y + (idx as f64) * step;
        let dim_y_rel = place_horizontal_track_line(
            spec.placement_mm,
            p1[0],
            p2[0],
            desired_y,
            step,
            tw,
            field,
            usable_rect,
            blocked_rects,
        );
        let text_pos_rel = [0.5 * (p1[0] + p2[0]), dim_y_rel];
        record_linear_text_box(
            spec.placement_mm,
            text_pos_rel,
            tw,
            false,
            field,
            placed_text_rects,
        );
        out.dimensions.push(ExplicitDimensionSpec {
            id: format!("fp_bend_x_{tag}"),
            view_id: Some(spec.view_id.clone()),
            kind: DimDrawKind::Linear,
            p1_mm: p1,
            p2_mm: Some(p2),
            arc_center_mm: None,
            text_pos_mm: text_pos_rel,
            nominal: datum_dist,
            nominal_text: Some(text),
            prefix: None,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            taper_ratio: None,
            binding: Some(AssociativeDimBinding {
                anchors: Vec::new(),
                rule: DimMeasureRule::PlaneGap,
                origin: DimOrigin::AutoParametric,
                feature_node_id: None,
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            }),
        });
        out.bend_line_dim_count += 1;
    }

    for (idx, (by, bend_left_pt, tag)) in horiz_bend_ys.iter().enumerate() {
        let datum_dist = by - pat.bbox_min_mm[1];
        let p1 = [min_rel[0], min_rel[1]];
        let p2 = rel_from_model(*bend_left_pt);
        let text = format_clean_mm(datum_dist);
        let tw = text_width(&text, TEXT_SIZE_MM) + 2.0;
        let desired_x = min_rel[0] - first - (idx as f64) * step;
        let dim_x_rel = place_vertical_track_line(
            spec.placement_mm,
            p1[1],
            p2[1],
            desired_x,
            -step,
            tw,
            field,
            usable_rect,
            blocked_rects,
        );
        let text_pos_rel = [dim_x_rel, 0.5 * (p1[1] + p2[1])];
        record_linear_text_box(
            spec.placement_mm,
            text_pos_rel,
            tw,
            true,
            field,
            placed_text_rects,
        );
        out.dimensions.push(ExplicitDimensionSpec {
            id: format!("fp_bend_y_{tag}"),
            view_id: Some(spec.view_id.clone()),
            kind: DimDrawKind::Linear,
            p1_mm: p1,
            p2_mm: Some(p2),
            arc_center_mm: None,
            text_pos_mm: text_pos_rel,
            nominal: datum_dist,
            nominal_text: Some(text),
            prefix: None,
            suffix: None,
            tolerance: ToleranceSpec::None,
            second_line: None,
            taper_ratio: None,
            binding: Some(AssociativeDimBinding {
                anchors: Vec::new(),
                rule: DimMeasureRule::PlaneGap,
                origin: DimOrigin::AutoParametric,
                feature_node_id: None,
                pattern_count: None,
                layout_lock: LayoutLock::Unlocked,
                state: AssociativeDimState::Resolved,
            }),
        });
        out.bend_line_dim_count += 1;
    }

    // 3. Per-bend leader callouts (`B1 ↑90° R2` / `B2 ↓90° R2` / `B3 卷边 ↑180°`).
    for item in numbered_bends {
        let b = &item.bend;
        let mid_model = [
            0.5 * (b.start_mm[0] + b.end_mm[0]),
            0.5 * (b.start_mm[1] + b.end_mm[1]),
        ];
        let mid_rel = rel_from_model(mid_model);
        let dir_sym = match b.bend_side {
            SheetMetalBendSide::Up => "↑",
            SheetMetalBendSide::Down => "↓",
        };
        let label = if b.is_curl {
            format!(
                "{} 卷边 {}{}° R{}",
                item.tag,
                dir_sym,
                format_clean_mm(b.angle_deg),
                format_clean_mm(b.inner_radius_mm)
            )
        } else {
            format!(
                "{} {}{}° R{}",
                item.tag,
                dir_sym,
                format_clean_mm(b.angle_deg),
                format_clean_mm(b.inner_radius_mm)
            )
        };
        let lw = text_width(&label, TEXT_SIZE_MM) + 3.0;
        if let Some((text_rel, rect_paper)) = find_free_leader_placement(
            spec.placement_mm,
            mid_rel,
            view_bounds_paper,
            lw,
            field,
            usable_rect,
            blocked_rects,
        ) {
            field.insert_segment(
                [spec.placement_mm[0] + mid_rel[0], spec.placement_mm[1] + mid_rel[1]],
                [spec.placement_mm[0] + text_rel[0], spec.placement_mm[1] + text_rel[1]],
                ObstacleKind::DimLine,
            );
            field.insert_rect(rect_paper, ObstacleKind::DimText);
            placed_text_rects.push(rect_paper);
            out.dimensions.push(ExplicitDimensionSpec {
                id: format!("fp_bend_note_{}", item.tag),
                view_id: Some(spec.view_id.clone()),
                kind: DimDrawKind::Leader,
                p1_mm: mid_rel,
                p2_mm: None,
                arc_center_mm: None,
                text_pos_mm: text_rel,
                nominal: b.angle_deg,
                nominal_text: Some(label),
                prefix: None,
                suffix: None,
                tolerance: ToleranceSpec::None,
                second_line: None,
                taper_ratio: None,
                binding: Some(AssociativeDimBinding {
                    anchors: Vec::new(),
                    rule: DimMeasureRule::AngleBetweenPlanes,
                    origin: DimOrigin::AutoParametric,
                    feature_node_id: None,
                    pattern_count: None,
                    layout_lock: LayoutLock::Unlocked,
                    state: AssociativeDimState::Resolved,
                }),
            });
            out.bend_line_dim_count += 1;
        }
    }

    // 4. Cutout hole callouts (group identical diameters into `N×ØD`).
    let mut hole_groups: BTreeMap<i64, Vec<&cad_ir::FlatPatternCircle>> = BTreeMap::new();
    for hole in &pat.hole_circles {
        if hole.radius_mm.is_finite() && hole.radius_mm > 0.05 {
            let key = (hole.radius_mm * 20.0).round() as i64; // 0.05 mm bucket
            hole_groups.entry(key).or_default().push(hole);
        }
    }
    for (group_idx, holes) in hole_groups.values().enumerate() {
        let count = holes.len() as u32;
        // Pick the hole closest to the outer perimeter so the leader exits cleanly.
        let best_hole = holes
            .iter()
            .max_by(|a, b| {
                let da = dist_from_center(a.center_mm, pat);
                let db = dist_from_center(b.center_mm, pat);
                da.total_cmp(&db)
            })
            .copied()
            .unwrap_or(holes[0]);
        let dia = best_hole.radius_mm * 2.0;
        let prefix = if policy.group_patterns && count > 1 {
            format!("{count}×⌀")
        } else {
            "⌀".to_owned()
        };
        let nom_text = format_clean_mm(dia);
        let full_text = format!("{prefix}{nom_text}");
        let lw = text_width(&full_text, TEXT_SIZE_MM) + 3.0;
        let center_rel = rel_from_model(best_hole.center_mm);
        let r_paper = best_hole.radius_mm * scale;

        let mut best_choice: Option<(Point2, Point2, Rect2, f64)> = None;
        for &deg in &CALLOUT_ANGLES_DEG {
            let rad = deg.to_radians();
            let dir = [rad.cos(), rad.sin()];
            let rim_rel = [center_rel[0] + dir[0] * r_paper, center_rel[1] + dir[1] * r_paper];
            let rim_paper = [
                spec.placement_mm[0] + rim_rel[0],
                spec.placement_mm[1] + rim_rel[1],
            ];
            for &dist in &[10.0, 16.0, 24.0, 34.0] {
                let text_rel = [rim_rel[0] + dir[0] * dist, rim_rel[1] + dir[1] * dist];
                let text_paper = [
                    spec.placement_mm[0] + text_rel[0],
                    spec.placement_mm[1] + text_rel[1],
                ];
                let rect = callout_text_rect(text_paper, dir[0] >= 0.0, lw);
                if !usable_rect.contains_rect(rect)
                    || blocked_rects.iter().any(|b| b.overlaps(rect))
                {
                    continue;
                }
                let text_pen = field.rect_overlap_score(rect);
                let seg_pen = field.segment_crossing_score(rim_paper, text_paper, 1.5);
                let out_bonus = if view_bounds_paper.overlaps(rect) {
                    25.0
                } else {
                    0.0
                };
                let score = text_pen + seg_pen + out_bonus + dist * 0.2;
                if best_choice.as_ref().is_none_or(|b| score < b.3) {
                    best_choice = Some((rim_rel, text_rel, rect, score));
                }
            }
        }
        if let Some((rim_rel, text_rel, rect_paper, _)) = best_choice {
            field.insert_segment(
                [spec.placement_mm[0] + rim_rel[0], spec.placement_mm[1] + rim_rel[1]],
                [spec.placement_mm[0] + text_rel[0], spec.placement_mm[1] + text_rel[1]],
                ObstacleKind::DimLine,
            );
            field.insert_rect(rect_paper, ObstacleKind::DimText);
            placed_text_rects.push(rect_paper);
            out.dimensions.push(ExplicitDimensionSpec {
                id: format!("fp_hole_dia_{}", group_idx + 1),
                view_id: Some(spec.view_id.clone()),
                kind: DimDrawKind::Diameter,
                p1_mm: rim_rel,
                p2_mm: None,
                arc_center_mm: Some(center_rel),
                text_pos_mm: text_rel,
                nominal: dia,
                nominal_text: Some(nom_text),
                prefix: Some(prefix),
                suffix: None,
                tolerance: ToleranceSpec::None,
                second_line: None,
                taper_ratio: None,
                binding: Some(AssociativeDimBinding {
                    anchors: Vec::new(),
                    rule: DimMeasureRule::CylinderDiameter,
                    origin: DimOrigin::AutoParametric,
                    feature_node_id: None,
                    pattern_count: (count > 1).then_some(count),
                    layout_lock: LayoutLock::Unlocked,
                    state: AssociativeDimState::Resolved,
                }),
            });
        }
    }

    out
}

fn choose_scale(
    requested_scale: Option<f64>,
    max_fit_scale: f64,
    relaxed_max: f64,
    paper_size: &str,
) -> Result<(f64, String), String> {
    if let Some(req) = requested_scale {
        if !req.is_finite() || req <= 0.0 || req > relaxed_max {
            return Err(format!(
                "--scale must be finite, positive and fit on {paper_size} (maximum {relaxed_max:.4})"
            ));
        }
        Ok((req, format_scale_label(req)))
    } else if let Some((s, lbl)) = STANDARD_SCALES
        .into_iter()
        .find(|(s, _)| *s <= max_fit_scale)
    {
        Ok((s, lbl.to_owned()))
    } else if let Some((s, lbl)) = STANDARD_SCALES
        .into_iter()
        .find(|(s, _)| *s <= relaxed_max)
    {
        Ok((s, lbl.to_owned()))
    } else {
        Err(format!(
            "no standard scale fits flat pattern on {paper_size}; use larger paper or specify --scale"
        ))
    }
}

fn dist_from_center(pt: Point2, pat: &FlatPattern2D) -> f64 {
    let cx = 0.5 * (pat.bbox_min_mm[0] + pat.bbox_max_mm[0]);
    let cy = 0.5 * (pat.bbox_min_mm[1] + pat.bbox_max_mm[1]);
    (pt[0] - cx).hypot(pt[1] - cy)
}

#[allow(clippy::too_many_arguments)]
fn place_horizontal_track_line(
    view_origin: Point2,
    x1_rel: f64,
    x2_rel: f64,
    start_y_rel: f64,
    step_y: f64,
    label_w: f64,
    field: &CpuGridObstacleField,
    usable: Rect2,
    blocked: &[Rect2],
) -> f64 {
    let mid_x_paper = view_origin[0] + 0.5 * (x1_rel + x2_rel);
    for k in 0..8 {
        let y_rel = start_y_rel + (k as f64) * step_y;
        let y_paper = view_origin[1] + y_rel;
        let rect = Rect2::new(
            [mid_x_paper - 0.5 * label_w, y_paper - 0.5],
            [mid_x_paper + 0.5 * label_w, y_paper + TEXT_HEIGHT_MM],
        );
        if usable.contains_rect(rect)
            && !blocked.iter().any(|b| b.overlaps(rect))
            && field.rect_overlap_score(rect) < 1.0
        {
            return y_rel;
        }
    }
    start_y_rel
}

#[allow(clippy::too_many_arguments)]
fn place_vertical_track_line(
    view_origin: Point2,
    y1_rel: f64,
    y2_rel: f64,
    start_x_rel: f64,
    step_x: f64,
    label_w: f64,
    field: &CpuGridObstacleField,
    usable: Rect2,
    blocked: &[Rect2],
) -> f64 {
    let mid_y_paper = view_origin[1] + 0.5 * (y1_rel + y2_rel);
    for k in 0..8 {
        let x_rel = start_x_rel + (k as f64) * step_x;
        let x_paper = view_origin[0] + x_rel;
        let rect = Rect2::new(
            [x_paper - TEXT_HEIGHT_MM, mid_y_paper - 0.5 * label_w],
            [x_paper + 0.5, mid_y_paper + 0.5 * label_w],
        );
        if usable.contains_rect(rect)
            && !blocked.iter().any(|b| b.overlaps(rect))
            && field.rect_overlap_score(rect) < 1.0
        {
            return x_rel;
        }
    }
    start_x_rel
}

fn record_linear_text_box(
    view_origin: Point2,
    text_pos_rel: Point2,
    label_w: f64,
    vertical: bool,
    field: &mut CpuGridObstacleField,
    placed_text_rects: &mut Vec<Rect2>,
) {
    let p = [
        view_origin[0] + text_pos_rel[0],
        view_origin[1] + text_pos_rel[1],
    ];
    let rect = if vertical {
        Rect2::new(
            [p[0] - TEXT_HEIGHT_MM, p[1] - 0.5 * label_w],
            [p[0] + 0.5, p[1] + 0.5 * label_w],
        )
    } else {
        Rect2::new(
            [p[0] - 0.5 * label_w, p[1] - 0.5],
            [p[0] + 0.5 * label_w, p[1] + TEXT_HEIGHT_MM],
        )
    };
    field.insert_rect(rect, ObstacleKind::DimText);
    placed_text_rects.push(rect);
}

fn callout_text_rect(text_paper: Point2, right_side: bool, label_w: f64) -> Rect2 {
    let (x0, x1) = if right_side {
        (text_paper[0], text_paper[0] + label_w)
    } else {
        (text_paper[0] - label_w, text_paper[0])
    };
    Rect2::new([x0, text_paper[1] - 0.5], [x1, text_paper[1] + TEXT_HEIGHT_MM])
}

fn find_free_leader_placement(
    view_origin: Point2,
    anchor_rel: Point2,
    view_bounds_paper: Rect2,
    label_w: f64,
    field: &CpuGridObstacleField,
    usable: Rect2,
    blocked: &[Rect2],
) -> Option<(Point2, Rect2)> {
    let anchor_paper = [
        view_origin[0] + anchor_rel[0],
        view_origin[1] + anchor_rel[1],
    ];
    let mut best: Option<(Point2, Rect2, f64)> = None;
    for &deg in &CALLOUT_ANGLES_DEG {
        let rad = deg.to_radians();
        let dir = [rad.cos(), rad.sin()];
        for &dist in &[14.0, 22.0, 32.0, 44.0, 56.0] {
            let text_rel = [anchor_rel[0] + dir[0] * dist, anchor_rel[1] + dir[1] * dist];
            let text_paper = [
                view_origin[0] + text_rel[0],
                view_origin[1] + text_rel[1],
            ];
            let rect = callout_text_rect(text_paper, dir[0] >= 0.0, label_w);
            if !usable.contains_rect(rect) || blocked.iter().any(|b| b.overlaps(rect)) {
                continue;
            }
            let text_pen = field.rect_overlap_score(rect);
            let seg_pen = field.segment_crossing_score(anchor_paper, text_paper, 1.5);
            let inside_pen = if view_bounds_paper.overlaps(rect) {
                35.0
            } else {
                0.0
            };
            let score = text_pen + seg_pen + inside_pen + dist * 0.25;
            if best.as_ref().is_none_or(|b| score < b.2) {
                best = Some((text_rel, rect, score));
            }
        }
    }
    best.map(|(rel, rect, _)| (rel, rect))
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
