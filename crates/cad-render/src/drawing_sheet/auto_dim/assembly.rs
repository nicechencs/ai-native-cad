//! Assembly drawing BOM aggregation, BVH-verified visible surface anchor
//! selection, GB/T 4458.2 crossing-free aligned balloon rails with clockwise
//! item numbering, and GB/T 10609.2 BOM table generation.

use std::collections::BTreeMap;

use cad_ir::{
    AutoDimSectionSuggestion, CanonicalGraph, DrawingOverlay, DrawingTable, DrawingTableCell,
    PmiPayload, TableRowDirection,
};
use cad_kernel_occt::{ComponentMeta, SolidShape};
use cad_math::{cross3, dot3, norm3, sub3};

use super::layout::stacked_table_anchor;
use super::obstacle::{CpuGridObstacleField, ObstacleField2D, ObstacleKind, Point2, Rect2};
use super::visibility::SolidVisibilityOracle;
use crate::drawing_sheet::{
    GbtDrawingDocument,
    tables::{drawing_label, fill_drawing_template},
    views::ProjectedViewContext,
};

const BALLOON_RADIUS_MM: f64 = 3.5;
const BALLOON_MIN_PITCH_MM: f64 = 10.5;
const BALLOON_RAIL_OFFSET_MM: f64 = 12.0;

/// Deduplicated BOM item derived from `SolidShape.components`.
#[derive(Debug, Clone)]
pub(crate) struct BomItem {
    pub item_number: u32,
    pub part_code: String,
    pub part_name: String,
    pub quantity: usize,
    pub material: String,
    pub unit_mass_kg: Option<f64>,
    pub note: String,
    pub component_ids: Vec<String>,
    pub representative_bbox_center: [f64; 3],
}

/// Result of assembly auto-ballooning and BOM generation.
#[derive(Debug, Clone, Default)]
pub(crate) struct AssemblyBalloonOutput {
    pub bom_items: Vec<BomItem>,
    pub bom_table: Option<DrawingTable>,
    pub overlays: Vec<DrawingOverlay>,
    pub section_suggestions: Vec<AutoDimSectionSuggestion>,
    pub balloon_count: usize,
    pub balloon_crossing_count: usize,
    pub occluded_component_count: usize,
}

#[derive(Debug, Clone)]
struct VisibleAnchor {
    bom_idx: usize,
    view_idx: usize,
    anchor_rel: Point2,
    score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BalloonRail {
    Top,
    Right,
    Bottom,
    Left,
}

/// Group identical assembly instances into canonical BOM lines.
pub(crate) fn collect_bom_items(
    solid: &SolidShape,
    graph: Option<&CanonicalGraph>,
    default_material: &str,
) -> Vec<BomItem> {
    if solid.components.len() <= 1 {
        return Vec::new();
    }
    let mut grouped: BTreeMap<(String, i64, [i64; 3]), usize> = BTreeMap::new();
    let mut items: Vec<BomItem> = Vec::new();

    for comp in &solid.components {
        let name = if comp.part_name.trim().is_empty() {
            comp.component_id.clone()
        } else {
            comp.part_name.trim().to_owned()
        };
        let vol_bucket = (comp.volume_mm3 * 10.0).round() as i64;
        let sz = comp.bbox_mm.size();
        let mut dims = [
            (sz[0] * 10.0).round() as i64,
            (sz[1] * 10.0).round() as i64,
            (sz[2] * 10.0).round() as i64,
        ];
        dims.sort_unstable();
        let key = (name.to_ascii_lowercase(), vol_bucket, dims);

        if let Some(&idx) = grouped.get(&key) {
            items[idx].quantity += 1;
            items[idx].component_ids.push(comp.component_id.clone());
        } else {
            let material = resolve_component_material(comp, graph, default_material);
            let unit_mass_kg = estimate_mass_kg(comp.volume_mm3, &material);
            let part_code = resolve_component_code(comp, graph);
            let center = bbox_center(comp);
            let idx = items.len();
            grouped.insert(key, idx);
            items.push(BomItem {
                item_number: (idx + 1) as u32,
                part_code,
                part_name: name,
                quantity: 1,
                material,
                unit_mass_kg,
                note: String::new(),
                component_ids: vec![comp.component_id.clone()],
                representative_bbox_center: center,
            });
        }
    }
    items
}

/// Estimate vertical height (mm) of the BOM table so Pass 2 view
/// packing reserves exact room above the title block.
pub(crate) fn estimate_bom_table_height(
    solid: &SolidShape,
    graph: Option<&CanonicalGraph>,
    default_material: &str,
) -> f64 {
    let n = collect_bom_items(solid, graph, default_material).len();
    if n == 0 {
        0.0
    } else {
        7.0 + (n as f64) * 6.5
    }
}

/// Find visible surface anchors via multi-core BVH raycasting, lay out GB/T 4458.2
/// crossing-free aligned balloons in clockwise item order, and build the GB/T 10609.2
/// BOM table.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_assembly_balloons_and_bom(
    doc: &GbtDrawingDocument,
    contexts: &[ProjectedViewContext],
    solid: &SolidShape,
    graph: Option<&CanonicalGraph>,
    default_material: &str,
    include_bom_table: bool,
    locale: Option<&str>,
    max_threads: usize,
    field: &mut CpuGridObstacleField,
    placed_text_rects: &mut Vec<Rect2>,
    usable_rect: Rect2,
    blocked_rects: &[Rect2],
) -> AssemblyBalloonOutput {
    let mut bom_items = collect_bom_items(solid, graph, default_material);
    if bom_items.is_empty() || contexts.is_empty() {
        return AssemblyBalloonOutput::default();
    }

    // 1. Multi-core BVH visible surface anchor evaluation per (bom_item, view).
    let oracle = SolidVisibilityOracle::new(solid);
    let best_anchors = select_visible_anchors_parallel(&bom_items, contexts, solid, &oracle, max_threads);

    let mut occluded_component_count = 0usize;
    let mut section_suggestions = Vec::new();
    let mut by_view: BTreeMap<usize, Vec<VisibleAnchor>> = BTreeMap::new();
    let mut placed_bom_indices: Vec<usize> = Vec::new();

    for (bom_idx, maybe_anchor) in best_anchors.into_iter().enumerate() {
        if let Some(anchor) = maybe_anchor {
            by_view.entry(anchor.view_idx).or_default().push(anchor);
        } else {
            occluded_component_count += 1;
            let center = bom_items[bom_idx].representative_bbox_center;
            let template = drawing_label(
                locale,
                "drawing.assembly.occludedSectionReason",
                "装配体零件 `{partName}` 在当前正投影视图中被遮挡，建议启用剖视 A-A 暴露内部结构",
            );
            section_suggestions.push(AutoDimSectionSuggestion {
                label: "A-A".into(),
                plane_origin_mm: center,
                plane_normal: [0.0, 1.0, 0.0],
                reason: fill_drawing_template(
                    template,
                    &[("partName", &bom_items[bom_idx].part_name)],
                ),
                exposed_feature_count: 1,
            });
        }
    }

    // 2. Prioritize views (`front` / `section` first, then `top`, `right`, `iso`)
    // and assign clockwise rails per view for GB/T 4458.2 numbering.
    let mut view_order: Vec<usize> = by_view.keys().copied().collect();
    view_order.sort_by_key(|&vi| view_priority(&contexts[vi]));

    let mut next_item_no = 1u32;
    let mut overlays = Vec::new();
    let mut leader_segments_paper: Vec<(Point2, Point2)> = Vec::new();

    for view_idx in view_order {
        let Some(anchors) = by_view.remove(&view_idx) else {
            continue;
        };
        let view = &contexts[view_idx];
        let (v_min, v_max) = view.paper_bounds();
        let half_w = ((v_max[0] - v_min[0]) * 0.5).max(4.0);
        let half_h = ((v_max[1] - v_min[1]) * 0.5).max(4.0);

        let mut rail_buckets: [Vec<VisibleAnchor>; 4] = Default::default();
        for anchor in anchors {
            let rail = choose_balloon_rail(
                anchor.anchor_rel,
                half_w,
                half_h,
                view.placement_mm,
                usable_rect,
                blocked_rects,
            );
            rail_buckets[rail_index(rail)].push(anchor);
        }

        // Walk clockwise: Top -> Right -> Bottom -> Left.
        for (rail, mut bucket) in [
            (BalloonRail::Top, std::mem::take(&mut rail_buckets[0])),
            (BalloonRail::Right, std::mem::take(&mut rail_buckets[1])),
            (BalloonRail::Bottom, std::mem::take(&mut rail_buckets[2])),
            (BalloonRail::Left, std::mem::take(&mut rail_buckets[3])),
        ] {
            if bucket.is_empty() {
                continue;
            }
            match rail {
                BalloonRail::Top => {
                    bucket.sort_by(|a, b| a.anchor_rel[0].total_cmp(&b.anchor_rel[0]));
                }
                BalloonRail::Right => {
                    bucket.sort_by(|a, b| b.anchor_rel[1].total_cmp(&a.anchor_rel[1]));
                }
                BalloonRail::Bottom => {
                    bucket.sort_by(|a, b| b.anchor_rel[0].total_cmp(&a.anchor_rel[0]));
                }
                BalloonRail::Left => {
                    bucket.sort_by(|a, b| a.anchor_rel[1].total_cmp(&b.anchor_rel[1]));
                }
            }

            let rail_positions = place_balloons_on_rail(
                rail,
                &bucket,
                view,
                usable_rect,
                blocked_rects,
                field,
            );

            for (anchor, balloon_rel) in bucket.into_iter().zip(rail_positions) {
                let item_no = next_item_no;
                next_item_no += 1;
                bom_items[anchor.bom_idx].item_number = item_no;
                placed_bom_indices.push(anchor.bom_idx);

                let anchor_paper = [
                    view.placement_mm[0] + anchor.anchor_rel[0],
                    view.placement_mm[1] + anchor.anchor_rel[1],
                ];
                let balloon_paper = [
                    view.placement_mm[0] + balloon_rel[0],
                    view.placement_mm[1] + balloon_rel[1],
                ];
                let circle_rect = Rect2::new(
                    [
                        balloon_paper[0] - BALLOON_RADIUS_MM - 0.5,
                        balloon_paper[1] - BALLOON_RADIUS_MM - 0.5,
                    ],
                    [
                        balloon_paper[0] + BALLOON_RADIUS_MM + 0.5,
                        balloon_paper[1] + BALLOON_RADIUS_MM + 0.5,
                    ],
                );
                field.insert_segment(anchor_paper, balloon_paper, ObstacleKind::Symbol);
                field.insert_rect(circle_rect, ObstacleKind::Symbol);
                placed_text_rects.push(circle_rect);
                leader_segments_paper.push((anchor_paper, balloon_paper));

                overlays.push(DrawingOverlay {
                    id: format!("asm_balloon_{item_no}"),
                    view_id: Some(view.view_id.clone()),
                    placement_mm: balloon_rel,
                    leader_points_mm: vec![anchor.anchor_rel],
                    payload: PmiPayload::Balloon {
                        item_number: item_no,
                        part_name: None,
                    },
                });
            }
        }
    }

    // Assign remaining item numbers to any occluded components so BOM stays complete.
    for (idx, item) in bom_items.iter_mut().enumerate() {
        if !placed_bom_indices.contains(&idx) {
            item.item_number = next_item_no;
            next_item_no += 1;
            if item.note.is_empty() {
                item.note = drawing_label(locale, "drawing.bom.internalPart", "内部件").into();
            }
        }
    }
    bom_items.sort_by_key(|item| item.item_number);

    let balloon_crossing_count = count_leader_crossings(&leader_segments_paper);
    let bom_table = if include_bom_table {
        build_bom_table(&bom_items, doc, locale)
    } else {
        None
    };

    AssemblyBalloonOutput {
        balloon_count: overlays.len(),
        bom_items,
        bom_table,
        overlays,
        section_suggestions,
        balloon_crossing_count,
        occluded_component_count,
    }
}

/// Build the localized BOM using GB/T 10609.2 column proportions.
pub(crate) fn build_bom_table(
    bom_items: &[BomItem],
    doc: &GbtDrawingDocument,
    locale: Option<&str>,
) -> Option<DrawingTable> {
    if bom_items.is_empty() {
        return None;
    }
    let (origin_x, base_y, width) = stacked_table_anchor(doc);
    let width_scale = width / 180.0;

    // Standard GB/T 10609.2 column widths summing to 180 mm.
    let col_widths: Vec<f64> = [14.0, 34.0, 54.0, 14.0, 28.0, 18.0, 18.0]
        .into_iter()
        .map(|w| w * width_scale)
        .collect();
    let mut row_heights = Vec::with_capacity(bom_items.len() + 1);
    row_heights.push(7.0);
    for _ in bom_items {
        row_heights.push(6.5);
    }

    let mut cells = Vec::with_capacity((bom_items.len() + 1) * 7);
    let headers = [
        ("drawing.bom.item", "序号"),
        ("drawing.bom.partNo", "代号"),
        ("drawing.bom.name", "名称"),
        ("drawing.bom.qty", "数量"),
        ("drawing.bom.material", "材料"),
        ("drawing.bom.unitMass", "单重kg"),
        ("drawing.bom.remark", "备注"),
    ];
    for (c, (key, legacy)) in headers.into_iter().enumerate() {
        let label = drawing_label(locale, key, legacy);
        cells.push(DrawingTableCell {
            row: 0,
            column: c,
            text: if c == 5 && locale.is_some() {
                format!("{label} (kg)")
            } else {
                label.to_owned()
            },
            row_span: 1,
            column_span: 1,
        });
    }
    for (idx, item) in bom_items.iter().enumerate() {
        let r = idx + 1;
        let mass_str = item
            .unit_mass_kg
            .map(|m| format!("{m:.3}"))
            .unwrap_or_else(|| "—".into());
        let row_values = [
            item.item_number.to_string(),
            item.part_code.clone(),
            item.part_name.clone(),
            item.quantity.to_string(),
            if item.material.is_empty() {
                "—".into()
            } else {
                item.material.clone()
            },
            mass_str,
            item.note.clone(),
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
        id: "gbt_bom_table".into(),
        origin_mm: [origin_x, base_y],
        column_widths_mm: col_widths,
        row_heights_mm: row_heights,
        row_direction: TableRowDirection::Up,
        cells,
    })
}

fn select_visible_anchors_parallel(
    bom_items: &[BomItem],
    contexts: &[ProjectedViewContext],
    solid: &SolidShape,
    oracle: &SolidVisibilityOracle,
    max_threads: usize,
) -> Vec<Option<VisibleAnchor>> {
    let workers = max_threads.clamp(1, 8).min(bom_items.len().max(1));
    if workers <= 1 || bom_items.len() < 3 {
        return bom_items
            .iter()
            .enumerate()
            .map(|(bom_idx, item)| find_best_visible_anchor(bom_idx, item, contexts, solid, oracle))
            .collect();
    }

    let chunk_size = bom_items.len().div_ceil(workers);
    let mut results: Vec<Option<VisibleAnchor>> = vec![None; bom_items.len()];
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (chunk_idx, chunk) in bom_items.chunks(chunk_size).enumerate() {
            let offset = chunk_idx * chunk_size;
            handles.push(scope.spawn(move || {
                let mut local = Vec::with_capacity(chunk.len());
                for (i, item) in chunk.iter().enumerate() {
                    let bom_idx = offset + i;
                    local.push((
                        bom_idx,
                        find_best_visible_anchor(bom_idx, item, contexts, solid, oracle),
                    ));
                }
                local
            }));
        }
        for handle in handles {
            if let Ok(local) = handle.join() {
                for (bom_idx, anchor) in local {
                    results[bom_idx] = anchor;
                }
            }
        }
    });
    results
}

fn find_best_visible_anchor(
    bom_idx: usize,
    item: &BomItem,
    contexts: &[ProjectedViewContext],
    solid: &SolidShape,
    oracle: &SolidVisibilityOracle,
) -> Option<VisibleAnchor> {
    let mut best: Option<VisibleAnchor> = None;
    for (view_idx, view) in contexts.iter().enumerate() {
        let view_weight = match view.view_id.as_str() {
            "front" if view.is_section => 1.12,
            "front" => 1.05,
            "top" => 0.96,
            "right" => 0.92,
            _ if view.is_section => 1.08,
            _ if view.is_isometric => 0.72,
            _ => 0.85,
        };
        let section_plane = view
            .section_plane_origin_mm
            .zip(view.section_plane_normal);

        // First try front-facing mesh triangles belonging to this component.
        let mut best_in_view: Option<(Point2, f64)> = None;
        for face in &solid.faces {
            let Some(cid) = face.component_id.as_deref() else {
                continue;
            };
            if !item.component_ids.iter().any(|id| id == cid) {
                continue;
            }
            let verts = face.vertices.as_chunks::<3>().0;
            for idx in face.indices.chunks_exact(3) {
                let (i0, i1, i2) = (idx[0] as usize, idx[1] as usize, idx[2] as usize);
                if i0 >= verts.len() || i1 >= verts.len() || i2 >= verts.len() {
                    continue;
                }
                let (a, b, c) = (verts[i0], verts[i1], verts[i2]);
                let cr = cross3(sub3(b, a), sub3(c, a));
                let area2 = norm3(cr);
                if area2 <= 1.0e-6 {
                    continue;
                }
                let tri_normal = [cr[0] / area2, cr[1] / area2, cr[2] / area2];
                let facing = dot3(tri_normal, view.camera.normal);
                if facing <= 0.15 {
                    continue;
                }
                let centroid = [
                    (a[0] + b[0] + c[0]) / 3.0,
                    (a[1] + b[1] + c[1]) / 3.0,
                    (a[2] + b[2] + c[2]) / 3.0,
                ];
                if let Some((sec_origin, sec_normal)) = section_plane
                    && dot3(sub3(centroid, sec_origin), sec_normal) > 0.05
                {
                    continue;
                }
                if oracle.is_occluded_with_section(centroid, view.camera.normal, section_plane) {
                    continue;
                }
                let anchor_rel = view.project_model_to_view_rel(centroid);
                let score = (area2 * 0.5).sqrt().min(25.0) * facing * view_weight;
                if best_in_view.as_ref().is_none_or(|b| score > b.1) {
                    best_in_view = Some((anchor_rel, score));
                }
            }
        }

        // Fallback for proxy components whose faces are unlabelled: probe bbox face centers.
        if best_in_view.is_none() {
            for cid in &item.component_ids {
                if let Some(comp) = solid.components.iter().find(|c| &c.component_id == cid) {
                    for &(probe, face_normal) in &bbox_face_probes(comp) {
                        let facing = dot3(face_normal, view.camera.normal);
                        if facing <= 0.15 {
                            continue;
                        }
                        if let Some((sec_origin, sec_normal)) = section_plane
                            && dot3(sub3(probe, sec_origin), sec_normal) > 0.05
                        {
                            continue;
                        }
                        if !oracle.is_occluded_with_section(
                            probe,
                            view.camera.normal,
                            section_plane,
                        ) {
                            let anchor_rel = view.project_model_to_view_rel(probe);
                            let score = 2.0 * facing * view_weight;
                            if best_in_view.as_ref().is_none_or(|b| score > b.1) {
                                best_in_view = Some((anchor_rel, score));
                            }
                        }
                    }
                }
            }
        }

        if let Some((anchor_rel, score)) = best_in_view
            && best.as_ref().is_none_or(|b| score > b.score)
        {
            best = Some(VisibleAnchor {
                bom_idx,
                view_idx,
                anchor_rel,
                score,
            });
        }
    }
    best
}

fn choose_balloon_rail(
    anchor_rel: Point2,
    half_w: f64,
    half_h: f64,
    view_origin: Point2,
    usable_rect: Rect2,
    blocked_rects: &[Rect2],
) -> BalloonRail {
    let nx = anchor_rel[0] / half_w;
    let ny = anchor_rel[1] / half_h;
    let primary = if ny.abs() >= nx.abs() {
        if ny >= 0.0 {
            BalloonRail::Top
        } else {
            BalloonRail::Bottom
        }
    } else if nx >= 0.0 {
        BalloonRail::Right
    } else {
        BalloonRail::Left
    };

    let rail_clear = |rail: BalloonRail| -> bool {
        let probe = match rail {
            BalloonRail::Top => [view_origin[0] + anchor_rel[0], view_origin[1] + half_h + BALLOON_RAIL_OFFSET_MM],
            BalloonRail::Bottom => [view_origin[0] + anchor_rel[0], view_origin[1] - half_h - BALLOON_RAIL_OFFSET_MM],
            BalloonRail::Right => [view_origin[0] + half_w + BALLOON_RAIL_OFFSET_MM, view_origin[1] + anchor_rel[1]],
            BalloonRail::Left => [view_origin[0] - half_w - BALLOON_RAIL_OFFSET_MM, view_origin[1] + anchor_rel[1]],
        };
        let r = Rect2::new(
            [probe[0] - BALLOON_RADIUS_MM, probe[1] - BALLOON_RADIUS_MM],
            [probe[0] + BALLOON_RADIUS_MM, probe[1] + BALLOON_RADIUS_MM],
        );
        usable_rect.contains_rect(r) && !blocked_rects.iter().any(|b| b.overlaps(r))
    };

    if rail_clear(primary) {
        return primary;
    }
    for alt in [
        BalloonRail::Top,
        BalloonRail::Left,
        BalloonRail::Right,
        BalloonRail::Bottom,
    ] {
        if rail_clear(alt) {
            return alt;
        }
    }
    primary
}

fn place_balloons_on_rail(
    rail: BalloonRail,
    anchors: &[VisibleAnchor],
    view: &ProjectedViewContext,
    usable_rect: Rect2,
    blocked_rects: &[Rect2],
    field: &CpuGridObstacleField,
) -> Vec<Point2> {
    let (v_min, v_max) = view.paper_bounds();
    let half_w = (v_max[0] - v_min[0]) * 0.5;
    let half_h = (v_max[1] - v_min[1]) * 0.5;

    let is_horizontal = matches!(rail, BalloonRail::Top | BalloonRail::Bottom);
    let desired_coords: Vec<f64> = anchors
        .iter()
        .map(|a| if is_horizontal { a.anchor_rel[0] } else { a.anchor_rel[1] })
        .collect();
    let ascending = matches!(rail, BalloonRail::Top | BalloonRail::Left);

    // Search outward rail offset tiers to avoid existing dimension text & borders.
    let mut best_rail_offset = BALLOON_RAIL_OFFSET_MM;
    let mut best_penalty = f64::INFINITY;
    for &offset in &[11.0, 16.0, 22.0, 29.0, 36.0] {
        let fixed_rel = match rail {
            BalloonRail::Top => half_h + offset,
            BalloonRail::Bottom => -(half_h + offset),
            BalloonRail::Right => half_w + offset,
            BalloonRail::Left => -(half_w + offset),
        };
        let fixed_paper = if is_horizontal {
            view.placement_mm[1] + fixed_rel
        } else {
            view.placement_mm[0] + fixed_rel
        };
        let (lo_paper, hi_paper) = if is_horizontal {
            (usable_rect.min[0] + BALLOON_RADIUS_MM + 1.0, usable_rect.max[0] - BALLOON_RADIUS_MM - 1.0)
        } else {
            (usable_rect.min[1] + BALLOON_RADIUS_MM + 1.0, usable_rect.max[1] - BALLOON_RADIUS_MM - 1.0)
        };
        let spaced = space_monotonic(
            &desired_coords,
            BALLOON_MIN_PITCH_MM,
            lo_paper - if is_horizontal { view.placement_mm[0] } else { view.placement_mm[1] },
            hi_paper - if is_horizontal { view.placement_mm[0] } else { view.placement_mm[1] },
            ascending,
        );
        let mut penalty = offset * 0.2;
        let mut all_fit = true;
        for &coord in &spaced {
            let center_paper = if is_horizontal {
                [view.placement_mm[0] + coord, fixed_paper]
            } else {
                [fixed_paper, view.placement_mm[1] + coord]
            };
            let rect = Rect2::new(
                [center_paper[0] - BALLOON_RADIUS_MM - 0.5, center_paper[1] - BALLOON_RADIUS_MM - 0.5],
                [center_paper[0] + BALLOON_RADIUS_MM + 0.5, center_paper[1] + BALLOON_RADIUS_MM + 0.5],
            );
            if !usable_rect.contains_rect(rect) || blocked_rects.iter().any(|b| b.overlaps(rect)) {
                all_fit = false;
                penalty += 1000.0;
            }
            penalty += field.rect_overlap_score(rect);
        }
        if all_fit && penalty < best_penalty {
            best_penalty = penalty;
            best_rail_offset = offset;
            if penalty < 8.0 {
                break;
            }
        }
    }

    let fixed_rel = match rail {
        BalloonRail::Top => half_h + best_rail_offset,
        BalloonRail::Bottom => -(half_h + best_rail_offset),
        BalloonRail::Right => half_w + best_rail_offset,
        BalloonRail::Left => -(half_w + best_rail_offset),
    };
    let (lo_rel, hi_rel) = if is_horizontal {
        (
            usable_rect.min[0] + BALLOON_RADIUS_MM + 1.0 - view.placement_mm[0],
            usable_rect.max[0] - BALLOON_RADIUS_MM - 1.0 - view.placement_mm[0],
        )
    } else {
        (
            usable_rect.min[1] + BALLOON_RADIUS_MM + 1.0 - view.placement_mm[1],
            usable_rect.max[1] - BALLOON_RADIUS_MM - 1.0 - view.placement_mm[1],
        )
    };
    let spaced = space_monotonic(&desired_coords, BALLOON_MIN_PITCH_MM, lo_rel, hi_rel, ascending);
    spaced
        .into_iter()
        .map(|coord| {
            if is_horizontal {
                [coord, fixed_rel]
            } else {
                [fixed_rel, coord]
            }
        })
        .collect()
}

/// Space 1D coordinates monotonically with at least `min_pitch` separation while
/// staying as close as possible to `desired` inside `[lo, hi]`.
fn space_monotonic(
    desired: &[f64],
    min_pitch: f64,
    lo: f64,
    hi: f64,
    ascending: bool,
) -> Vec<f64> {
    if desired.is_empty() {
        return Vec::new();
    }
    let mut vals: Vec<f64> = if ascending {
        desired.to_vec()
    } else {
        desired.iter().rev().copied().collect()
    };
    for v in &mut vals {
        *v = v.clamp(lo, hi);
    }
    // Forward pass enforcing minimum pitch.
    for i in 1..vals.len() {
        if vals[i] < vals[i - 1] + min_pitch {
            vals[i] = vals[i - 1] + min_pitch;
        }
    }
    // Pull back from upper bound if needed.
    let overflow = vals.last().copied().unwrap_or(hi) - hi;
    if overflow > 0.0 {
        for v in &mut vals {
            *v -= overflow;
        }
        // Clamp against lower bound while re-enforcing pitch.
        if let Some(first) = vals.first_mut() {
            *first = first.max(lo);
        }
        for i in 1..vals.len() {
            if vals[i] < vals[i - 1] + min_pitch {
                vals[i] = (vals[i - 1] + min_pitch).min(hi);
            }
        }
    }
    if !ascending {
        vals.reverse();
    }
    vals
}

fn count_leader_crossings(segments: &[(Point2, Point2)]) -> usize {
    let mut count = 0usize;
    for i in 0..segments.len() {
        for j in (i + 1)..segments.len() {
            if segments_strictly_intersect(segments[i].0, segments[i].1, segments[j].0, segments[j].1) {
                count += 1;
            }
        }
    }
    count
}

fn segments_strictly_intersect(a: Point2, b: Point2, c: Point2, d: Point2) -> bool {
    let orient = |p: Point2, q: Point2, r: Point2| -> f64 {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    const EPS: f64 = 1.0e-6;
    ((o1 > EPS && o2 < -EPS) || (o1 < -EPS && o2 > EPS))
        && ((o3 > EPS && o4 < -EPS) || (o3 < -EPS && o4 > EPS))
}

fn rail_index(rail: BalloonRail) -> usize {
    match rail {
        BalloonRail::Top => 0,
        BalloonRail::Right => 1,
        BalloonRail::Bottom => 2,
        BalloonRail::Left => 3,
    }
}

fn view_priority(view: &ProjectedViewContext) -> u8 {
    match view.view_id.as_str() {
        "front" => 0,
        "top" => 1,
        "right" => 2,
        _ if view.is_section => 0,
        _ if view.is_isometric => 4,
        _ => 3,
    }
}

fn bbox_center(comp: &ComponentMeta) -> [f64; 3] {
    [
        0.5 * (comp.bbox_mm.min[0] + comp.bbox_mm.max[0]),
        0.5 * (comp.bbox_mm.min[1] + comp.bbox_mm.max[1]),
        0.5 * (comp.bbox_mm.min[2] + comp.bbox_mm.max[2]),
    ]
}

fn bbox_face_probes(comp: &ComponentMeta) -> [([f64; 3], [f64; 3]); 6] {
    let min = comp.bbox_mm.min;
    let max = comp.bbox_mm.max;
    let c = bbox_center(comp);
    [
        ([max[0], c[1], c[2]], [1.0, 0.0, 0.0]),
        ([min[0], c[1], c[2]], [-1.0, 0.0, 0.0]),
        ([c[0], max[1], c[2]], [0.0, 1.0, 0.0]),
        ([c[0], min[1], c[2]], [0.0, -1.0, 0.0]),
        ([c[0], c[1], max[2]], [0.0, 0.0, 1.0]),
        ([c[0], c[1], min[2]], [0.0, 0.0, -1.0]),
    ]
}

fn resolve_component_material(
    comp: &ComponentMeta,
    graph: Option<&CanonicalGraph>,
    default_material: &str,
) -> String {
    if let Some(g) = graph
        && let Some(node) = g.nodes.get(&comp.component_id)
        && let Some(mat) = node.metadata.get("material").filter(|m| !m.trim().is_empty())
    {
        return mat.trim().to_owned();
    }
    default_material.trim().to_owned()
}

fn resolve_component_code(comp: &ComponentMeta, graph: Option<&CanonicalGraph>) -> String {
    if let Some(g) = graph
        && let Some(node) = g.nodes.get(&comp.component_id)
        && let Some(code) = node
            .metadata
            .get("part_number")
            .or_else(|| node.metadata.get("drawing_number"))
            .filter(|c| !c.trim().is_empty())
    {
        return code.trim().to_owned();
    }
    comp.component_id.clone()
}

fn estimate_mass_kg(volume_mm3: f64, material: &str) -> Option<f64> {
    if !volume_mm3.is_finite() || volume_mm3 <= 0.0 {
        return None;
    }
    let density_g_cm3 = crate::drawing::known_density(material)?;
    Some(volume_mm3 * density_g_cm3 * 1.0e-6)
}
