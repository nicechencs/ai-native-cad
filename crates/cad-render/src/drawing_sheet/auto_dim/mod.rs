//! First-principles 2D engineering drawing auto-drafting and auto-dimensioning
//! engine (SSOT across CLI, Runtime, Desktop, Studio, and MCP).
//!
//! Pipeline:
//! 1. Dual-track 3D semantic requirement extraction (`extract.rs`)
//! 2. Exact view projection & 3D-to-2D visibility classification (`visibility.rs`)
//! 3. View assignment, pattern folding & acyclic chain pruning (`assign.rs`)
//! 4. Coupled 2-pass sheet layout, track packing & collision-free leaders (`layout.rs`)
//! 5. Associative 3D-edit refresh preserving user/AI layout locks (`refresh.rs`)

pub(crate) mod assembly;
pub(crate) mod assign;
pub(crate) mod extract;
pub(crate) mod layout;
pub mod obstacle;
pub(crate) mod parallel;
pub mod refresh;
pub(crate) mod section_advisor;
pub(crate) mod sheet_metal;
pub(crate) mod visibility;

use cad_ir::{
    AutoDimDetailLevel, AutoDimPolicy, AutoDimReport, CanonicalGraph, DrawingSheet,
    DrawingSheetExt, DrawingViewKind, DrawingViewSpec, FlatPattern2D, FlatPatternDrawingMode,
    PmiDocument, RoughnessProcess, RoughnessSpec, TechnicalNotesBlock,
};
use cad_kernel_occt::{GeometryKernel, SolidShape};
use cad_topo::TopoSnapshot;

use crate::drawing_sheet::{
    DrawingStandard, GbtDrawingDocument, GbtStandardTitleBlock, GeneralRoughnessCorner,
    ProjectionStandard, ViewRenderOptions, sheet_size, views::project_views_for_auto_dim,
};

pub use refresh::{RefreshReport, refresh_drawing_document};

/// Parameters for generating an engineering drawing with automatic view fitting and dimensions.
#[derive(Debug, Clone)]
pub struct AutoDraftOptions {
    /// Empty selects the drawing standard's default paper size.
    pub paper_size: String,
    pub standard: DrawingStandard,
    /// Defaults to the selected drawing standard's projection.
    pub projection: Option<ProjectionStandard>,
    pub locale: Option<String>,
    pub requested_scale: Option<f64>,
    pub title: String,
    pub drawing_number: String,
    pub material: String,
    pub policy: AutoDimPolicy,
    /// Optional 2D unfolded sheet-metal flat pattern (from history or B-Rep unfold).
    pub flat_pattern: Option<FlatPattern2D>,
}

impl Default for AutoDraftOptions {
    fn default() -> Self {
        Self {
            paper_size: String::new(),
            standard: DrawingStandard::default(),
            projection: None,
            locale: None,
            requested_scale: None,
            title: String::new(),
            drawing_number: String::new(),
            material: String::new(),
            policy: AutoDimPolicy::default(),
            flat_pattern: None,
        }
    }
}

/// Result of auto-drafting or auto-dimensioning a drawing document.
#[derive(Debug, Clone)]
pub struct AutoDraftOutput {
    pub document: GbtDrawingDocument,
    pub scale: f64,
    pub scale_label: String,
    pub report: AutoDimReport,
}

/// Build a full engineering drawing sheet (Front, Top, Right, Isometric +
/// optional automatic Section A-A) with coupled view spacing, automatic
/// centerlines, projected 3D PMI overlays, and collision-free associative
/// dimensions.
pub fn auto_draft_drawing_sheet(
    graph: Option<&CanonicalGraph>,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    pmi: Option<&PmiDocument>,
    kernel: &dyn GeometryKernel,
    options: &AutoDraftOptions,
) -> Result<AutoDraftOutput, String> {
    auto_draft_drawing_sheet_with_threads(
        graph,
        solid,
        snapshot,
        pmi,
        kernel,
        options,
        parallel::default_worker_count(),
    )
}

/// Deterministic variant of [`auto_draft_drawing_sheet`] allowing explicit worker
/// thread count (e.g. for 1-core vs N-core byte-reproducibility checks).
pub fn auto_draft_drawing_sheet_with_threads(
    graph: Option<&CanonicalGraph>,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    pmi: Option<&PmiDocument>,
    kernel: &dyn GeometryKernel,
    options: &AutoDraftOptions,
    max_threads: usize,
) -> Result<AutoDraftOutput, String> {
    let active_flat_pattern = match options.policy.flat_pattern_mode {
        FlatPatternDrawingMode::Disabled => None,
        FlatPatternDrawingMode::Auto
        | FlatPatternDrawingMode::Combined
        | FlatPatternDrawingMode::FlatOnly => options.flat_pattern.as_ref(),
    };
    let flat_only = matches!(
        options.policy.flat_pattern_mode,
        FlatPatternDrawingMode::FlatOnly
    ) && active_flat_pattern.is_some();
    let combined_flat = active_flat_pattern.is_some() && !flat_only;
    let is_assembly = options.policy.assembly_balloons && solid.components.len() > 1 && !flat_only;

    // For assemblies, keep orthographic dimensions focused on overall envelope + PMI
    // unless caller explicitly asked for Full detail, leaving clean room for balloons.
    let mut effective_policy = options.policy.clone();
    if is_assembly && effective_policy.detail_level == AutoDimDetailLevel::Essential {
        effective_policy.detail_level = AutoDimDetailLevel::Envelope;
    }

    let locale = options.standard.effective_locale(options.locale.as_deref());
    let reqs = extract::extract_requirements(graph, solid, snapshot, pmi, &effective_policy, locale);
    if !flat_only && !reqs.bbox_mm.is_valid() {
        return Err("model has no valid solid bounding box for auto-drafting".into());
    }

    let paper = options.paper_size.trim();
    let paper = if paper.is_empty() {
        options.standard.default_paper_size()
    } else {
        paper
    };
    let (page_w, page_h) = sheet_size(paper);
    let (left, _, _, bottom) = options.standard.frame_margins_mm(page_w, page_h);
    let projection = options
        .projection
        .unwrap_or_else(|| options.standard.default_projection());
    let resolved_material = if !options.material.is_empty() {
        options.material.clone()
    } else {
        pmi.and_then(|d| d.material.clone()).unwrap_or_default()
    };
    let mut title_block = GbtStandardTitleBlock {
        part_name: options.title.clone(),
        drawing_number: options.drawing_number.clone(),
        material: resolved_material.clone(),
        ..GbtStandardTitleBlock::default()
    };

    if let Some([width, height]) = options.standard.title_block_size() {
        title_block.width_mm = width;
        title_block.height_mm = height;
    }

    let initial_views = if flat_only {
        Vec::new()
    } else {
        let mut views = vec![
            DrawingViewSpec::new(
                "front",
                DrawingViewKind::Front,
                [page_w * 0.65, page_h * 0.72],
                1.0,
            ),
            DrawingViewSpec::new(
                "top",
                DrawingViewKind::Top,
                [page_w * 0.65, page_h * 0.42],
                1.0,
            ),
            DrawingViewSpec::new(
                "right",
                DrawingViewKind::Right,
                [page_w * 0.28, page_h * 0.72],
                1.0,
            ),
        ];
        if !combined_flat {
            views.push(DrawingViewSpec::new(
                "iso",
                DrawingViewKind::Isometric,
                [page_w * 0.28, page_h * 0.42],
                1.0,
            ));
        }
        views
    };

    let sheet = DrawingSheet {
        sheet_id: "sheet-1".into(),
        title: options.title.clone(),
        paper_size: paper.to_ascii_uppercase(),
        views: initial_views,
        dimensions: Vec::new(),
    };
    let mut doc = GbtDrawingDocument::from(DrawingSheetExt {
        base: sheet,
        extended_views: Vec::new(),
        tables: Vec::new(),
        charts: Vec::new(),
        title_block: None,
        technical_notes: None,
        overlays: Vec::new(),
    });
    doc.standard = options.standard;
    doc.projection = projection;
    doc.locale = options.locale.clone();
    let mut general_notes = reqs.general_notes.clone();
    if doc.standard == DrawingStandard::Asme
        && let Some(tolerance) = pmi
            .and_then(|pmi| pmi.general_tolerance.as_deref())
            .map(str::trim)
        && !tolerance.is_empty()
    {
        title_block.tolerances_note = tolerance.to_owned();
        // General tolerance is the first extracted note when present.
        general_notes.remove(0);
    }
    if let Some(pattern) = active_flat_pattern {
        general_notes.push(sheet_metal::build_sheet_metal_note(pattern, locale));
    }
    if !general_notes.is_empty() {
        let note_lines: usize = general_notes.iter().map(|n| n.split('\n').count()).sum();
        let notes_top_y = bottom + 8.0 + (note_lines as f64) * 5.0;
        doc.sheet.technical_notes = Some(TechnicalNotesBlock {
            origin_mm: [left + 5.0, notes_top_y],
            heading: None,
            notes: general_notes,
        });
    }
    doc.gbt_title_block = Some(title_block);
    doc.general_roughness = Some(GeneralRoughnessCorner {
        spec: RoughnessSpec {
            process: RoughnessProcess::Any,
            parameter: String::new(),
            value_um: None,
            extra_note: None,
        },
        has_other_surfaces: false,
        placement_mm: None,
    });
    if effective_policy.auto_centerlines && !flat_only {
        doc.view_options = ["front", "top", "right"]
            .into_iter()
            .map(|id| ViewRenderOptions {
                view_id: id.into(),
                show_centerlines: true,
                ..ViewRenderOptions::default()
            })
            .collect();
    }

    // Build and register the sheet-metal bend table BEFORE Pass 2 view packing so
    // all views automatically clear the table above the title block.
    let numbered_bends = active_flat_pattern
        .map(sheet_metal::number_bends)
        .unwrap_or_default();
    let mut bend_table_row_count = 0usize;
    if active_flat_pattern.is_some()
        && options.policy.include_bend_table
        && let Some(bend_table) = sheet_metal::build_bend_table(&numbered_bends, &doc, locale)
    {
        bend_table_row_count = numbered_bends.len();
        doc.sheet.tables.push(bend_table);
    }

    // Mode A: Dedicated flat-pattern-only sheet (no 3D HLR projection needed).
    if flat_only && let Some(pattern) = active_flat_pattern {
        let (scale, scale_label, fp_spec) = sheet_metal::pack_flat_only_view(
            &mut doc,
            pattern,
            &options.policy,
            options.requested_scale,
        )?;
        let (usable_rect, title_rect, notes_rect) = layout::compute_sheet_regions(&doc);
        let mut field = layout::build_static_obstacle_field(&doc, &[], title_rect, notes_rect);
        let mut blocked_rects = Vec::new();
        if let Some(tr) = title_rect {
            blocked_rects.push(tr);
        }
        if let Some(nr) = notes_rect {
            blocked_rects.push(nr);
        }
        for table in &doc.sheet.tables {
            blocked_rects.push(layout::table_rect(table));
        }
        let mut placed_text_rects = Vec::new();
        let fp_out = sheet_metal::layout_flat_pattern_dimensions(
            &fp_spec,
            &numbered_bends,
            &options.policy,
            locale,
            &mut field,
            &mut placed_text_rects,
            usable_rect,
            &blocked_rects,
        );
        doc.flat_pattern = Some(fp_spec);
        doc.explicit_dimensions = fp_out.dimensions;

        let mut report = AutoDimReport {
            bend_line_dim_count: fp_out.bend_line_dim_count,
            bend_table_row_count,
            ..AutoDimReport::default()
        };
        layout::recount_placement_audit(
            &mut report,
            &doc.explicit_dimensions,
            &placed_text_rects,
            usable_rect,
            &blocked_rects,
        );
        return Ok(AutoDraftOutput {
            document: doc,
            scale,
            scale_label,
            report,
        });
    }

    // Pass 1: Project 3D views once in model-projected space, assign requirements,
    // and estimate per-view dimension margins.
    let mut contexts = project_views_for_auto_dim(&doc, solid, kernel)
        .map_err(|e| format!("failed to project drawing views: {e}"))?;
    let mut plan = assign::assign_requirements_to_views_with_threads(
        &contexts,
        &reqs,
        solid,
        &effective_policy,
        max_threads,
    );

    // Optional automatic section view when hidden internal features were detected.
    let mut applied_section: Option<cad_ir::AutoDimSectionSuggestion> = None;
    if effective_policy.auto_add_section
        && let Some(suggestion) = plan.section_suggestions.first().cloned()
    {
        let target_id = section_advisor::target_view_id_for_section(&suggestion);
        if let Some(view) = doc
            .sheet
            .base
            .views
            .iter_mut()
            .find(|v| v.view_id == target_id)
        {
            view.kind = DrawingViewKind::Section {
                label: suggestion.label.clone(),
                plane_origin_mm: suggestion.plane_origin_mm,
                plane_normal: suggestion.plane_normal,
            };
            applied_section = Some(suggestion);
        }
        contexts = project_views_for_auto_dim(&doc, solid, kernel)
            .map_err(|e| format!("failed to project auto-section view: {e}"))?;
        plan = assign::assign_requirements_to_views_with_threads(
            &contexts,
            &reqs,
            solid,
            &effective_policy,
            max_threads,
        );
    }

    let mut margins = layout::estimate_view_margins(&contexts, &plan, &effective_policy);
    if is_assembly {
        for m in &mut margins {
            m.left += 10.0;
            m.right += 10.0;
            m.top += 10.0;
            m.bottom += 10.0;
        }
    }
    let estimated_bom_height = if is_assembly && options.policy.include_bom_table {
        assembly::estimate_bom_table_height(solid, graph, &resolved_material)
    } else {
        0.0
    };

    // Pass 2: Coupled scale + view placement optimization respecting alignment,
    // reserved dimension margins, BOM/bend tables, and optional flat pattern.
    let (scale, scale_label, combined_fp_spec) =
        if combined_flat && let Some(pattern) = active_flat_pattern {
            let (s, lbl, fp_spec) = sheet_metal::pack_combined_views_with_flat_pattern(
                &mut doc,
                &mut contexts,
                &margins,
                pattern,
                &options.policy,
                options.requested_scale,
                estimated_bom_height,
            )?;
            (s, lbl, Some(fp_spec))
        } else {
            let packed = layout::pack_views_with_margins(
                &mut doc,
                &mut contexts,
                &margins,
                options.requested_scale,
                estimated_bom_height,
                None,
            )?;
            (packed.scale, packed.scale_label, None)
        };

    if let Some(suggestion) = &applied_section
        && let Some(marker) = section_advisor::build_section_marker(suggestion, &contexts)
    {
        doc.section_markers.push(marker);
    }

    // Run final collision-free 2D layout using the finalized view placements & scale.
    let bom_rect = (estimated_bom_height > 0.0).then(|| {
        let (x, y, width) = layout::stacked_table_anchor(&doc);
        obstacle::Rect2::new([x, y], [x + width, y + estimated_bom_height])
    });
    let mut laid_out =
        layout::layout_sheet_dimensions(&doc, &contexts, &plan, &effective_policy, bom_rect);
    let mut report = laid_out.report;
    report.bend_table_row_count = bend_table_row_count;

    // Mode B: Combined sheet-metal flat-pattern dimensions on the shared obstacle field.
    if let Some(fp_spec) = combined_fp_spec {
        let fp_out = sheet_metal::layout_flat_pattern_dimensions(
            &fp_spec,
            &numbered_bends,
            &options.policy,
            locale,
            &mut laid_out.field,
            &mut laid_out.placed_text_rects,
            laid_out.usable_rect,
            &laid_out.blocked_rects,
        );
        doc.flat_pattern = Some(fp_spec);
        laid_out.dimensions.extend(fp_out.dimensions);
        report.bend_line_dim_count = fp_out.bend_line_dim_count;
    }

    // Mode C: Assembly balloons and BOM table on the shared obstacle field.
    if is_assembly {
        let asm_out = assembly::layout_assembly_balloons_and_bom(
            &doc,
            &contexts,
            solid,
            graph,
            &resolved_material,
            options.policy.include_bom_table,
            locale,
            max_threads,
            &mut laid_out.field,
            &mut laid_out.placed_text_rects,
            laid_out.usable_rect,
            &laid_out.blocked_rects,
        );
        laid_out.overlays.extend(asm_out.overlays);
        if let Some(bom_table) = asm_out.bom_table {
            doc.sheet.tables.push(bom_table);
        }
        report.bom_item_count = asm_out.bom_items.len();
        report.balloon_count = asm_out.balloon_count;
        report.balloon_crossing_count = asm_out.balloon_crossing_count;
        report.occluded_component_count = asm_out.occluded_component_count;
        report.section_suggestions.extend(asm_out.section_suggestions);
    }

    if doc.flat_pattern.is_some() || is_assembly {
        layout::recount_placement_audit(
            &mut report,
            &laid_out.dimensions,
            &laid_out.placed_text_rects,
            laid_out.usable_rect,
            &laid_out.blocked_rects,
        );
    }

    doc.explicit_dimensions = laid_out.dimensions;
    doc.sheet.overlays.extend(laid_out.overlays);
    doc.centerlines.extend(laid_out.centerlines);

    Ok(AutoDraftOutput {
        document: doc,
        scale,
        scale_label,
        report,
    })
}

/// Automatically generate and lay out dimensions onto an existing
/// [`GbtDrawingDocument`] whose views are already authored, preserving any
/// manual or locked dimensions.
pub fn auto_dimension_existing_document(
    doc: &mut GbtDrawingDocument,
    graph: Option<&CanonicalGraph>,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    pmi: Option<&PmiDocument>,
    kernel: &dyn GeometryKernel,
    policy: &AutoDimPolicy,
) -> Result<AutoDimReport, String> {
    let locale = doc.effective_locale();
    let reqs = extract::extract_requirements(graph, solid, snapshot, pmi, policy, locale);
    let contexts = project_views_for_auto_dim(doc, solid, kernel)
        .map_err(|e| format!("failed to project views for auto-dimensioning: {e}"))?;
    let plan = assign::assign_requirements_to_views(&contexts, &reqs, solid, policy);
    let laid_out = layout::layout_sheet_dimensions(doc, &contexts, &plan, policy, None);

    // Preserve manual/AI/locked dimensions while replacing unlocked auto dimensions.
    let preserved: Vec<_> = doc
        .explicit_dimensions
        .iter()
        .filter(|d| {
            d.binding.as_ref().is_none_or(|b| {
                matches!(b.origin, cad_ir::DimOrigin::Manual | cad_ir::DimOrigin::AiAgent)
                    || b.layout_lock != cad_ir::LayoutLock::Unlocked
            })
        })
        .cloned()
        .collect();
    let preserved_ids: std::collections::HashSet<String> =
        preserved.iter().map(|d| d.id.clone()).collect();
    let mut merged = preserved;
    for dim in laid_out.dimensions {
        if !preserved_ids.contains(&dim.id) {
            merged.push(dim);
        }
    }
    doc.explicit_dimensions = merged;
    doc.sheet.overlays.extend(laid_out.overlays);
    doc.centerlines.extend(laid_out.centerlines);
    Ok(laid_out.report)
}
