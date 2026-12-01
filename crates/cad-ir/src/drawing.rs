//! Associative two-dimensional drawing records.

use std::collections::BTreeMap;

use cad_topo::{CoordAxis, TopoRef};
use serde::{Deserialize, Serialize};

use crate::{NodeId, pmi::PmiPayload};

/// A projected, sectioned, or detail drawing view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DrawingViewKind {
    Front,
    Top,
    Right,
    Isometric,
    Section {
        label: String,
        plane_origin_mm: [f64; 3],
        plane_normal: [f64; 3],
    },
    Detail {
        scale: f64,
        center_mm: [f64; 2],
        radius_mm: f64,
    },
}

/// A view placement on a drawing sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingViewSpec {
    pub view_id: String,
    pub kind: DrawingViewKind,
    pub placement_mm: [f64; 2],
    pub scale: f64,
}

impl DrawingViewSpec {
    pub fn new(
        view_id: impl Into<String>,
        kind: DrawingViewKind,
        placement_mm: [f64; 2],
        scale: f64,
    ) -> Self {
        Self {
            view_id: view_id.into(),
            kind,
            placement_mm,
            scale,
        }
    }
}

/// A dimension whose geometry anchors remain associated with model topology.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingDimension {
    pub id: String,
    pub label: String,
    pub anchors: Vec<TopoRef>,
    pub override_text: Option<String>,
    pub placement_mm: [f64; 2],
}

/// One paper sheet and its associative views and dimensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingSheet {
    pub sheet_id: String,
    pub title: String,
    pub paper_size: String,
    #[serde(default)]
    pub views: Vec<DrawingViewSpec>,
    #[serde(default)]
    pub dimensions: Vec<DrawingDimension>,
}

/// One cutting-plane segment in a stepped section, in model coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionPlaneSegment {
    pub origin_mm: [f64; 3],
    pub normal: [f64; 3],
}

/// View definitions carried alongside the associative views in [`DrawingSheet`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExtendedViewKind {
    Left,
    Bottom,
    Back,
    Auxiliary {
        label: String,
        direction: [f64; 3],
        up: [f64; 3],
    },
    HalfSection {
        label: String,
        plane_origin_mm: [f64; 3],
        plane_normal: [f64; 3],
        split_axis: [f64; 3],
        keep_section_positive: bool,
    },
    SteppedSection {
        label: String,
        plane_origin_mm: [f64; 3],
        plane_normal: [f64; 3],
        step_planes: Vec<SectionPlaneSegment>,
        view_up: [f64; 3],
    },
    LocalSection {
        label: String,
        plane_origin_mm: [f64; 3],
        plane_normal: [f64; 3],
        boundary_2d_mm: Vec<[f64; 2]>,
    },
    RemovedSection {
        label: String,
        plane_origin_mm: [f64; 3],
        plane_normal: [f64; 3],
        view_up: [f64; 3],
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtendedDrawingViewSpec {
    pub view_id: String,
    pub kind: ExtendedViewKind,
    pub placement_mm: [f64; 2],
    pub scale: f64,
}

/// Direction in which logical table rows advance from the table origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableRowDirection {
    #[default]
    Down,
    Up,
}

/// A cell at a zero-based row and column, optionally covering adjacent cells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawingTableCell {
    pub row: usize,
    pub column: usize,
    pub text: String,
    #[serde(default = "single_cell")]
    pub row_span: usize,
    #[serde(default = "single_cell")]
    pub column_span: usize,
}

/// A paper-space table grid, including a bill of materials laid out upward.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingTable {
    pub id: String,
    pub origin_mm: [f64; 2],
    pub column_widths_mm: Vec<f64>,
    pub row_heights_mm: Vec<f64>,
    #[serde(default)]
    pub row_direction: TableRowDirection,
    #[serde(default)]
    pub cells: Vec<DrawingTableCell>,
}

fn single_cell() -> usize {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingChartKind {
    Line,
    Scatter,
    Bar,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingChartSeries {
    pub label: String,
    /// Data points in axis units.
    pub points: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingChart {
    pub id: String,
    pub kind: DrawingChartKind,
    pub origin_mm: [f64; 2],
    pub size_mm: [f64; 2],
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub x_label: Option<String>,
    #[serde(default)]
    pub y_label: Option<String>,
    #[serde(default)]
    pub series: Vec<DrawingChartSeries>,
}

/// A title block laid out as a table, optionally tied to a named template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TitleBlockSpec {
    #[serde(default)]
    pub template_id: Option<String>,
    pub table: DrawingTable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TechnicalNotesBlock {
    pub origin_mm: [f64; 2],
    #[serde(default)]
    pub heading: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Semantic annotation placed in paper space, optionally associated with a view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingOverlay {
    pub id: String,
    #[serde(default)]
    pub view_id: Option<String>,
    pub placement_mm: [f64; 2],
    #[serde(default)]
    pub leader_points_mm: Vec<[f64; 2]>,
    pub payload: PmiPayload,
}

/// Extended drawing record for consumers that support additional views and annotations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingSheetExt {
    pub base: DrawingSheet,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extended_views: Vec<ExtendedDrawingViewSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<DrawingTable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub charts: Vec<DrawingChart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_block: Option<TitleBlockSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub technical_notes: Option<TechnicalNotesBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<DrawingOverlay>,
}

/// Origin of a drawing dimension so automatic refreshes preserve manual/AI edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimOrigin {
    #[default]
    Manual,
    AutoEnvelope,
    AutoParametric,
    AutoBrep,
    ProjectedPmi,
    AiAgent,
}

/// Lock level controlling which aspects of a dimension survive automatic re-layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutLock {
    #[default]
    Unlocked,
    TextPositionLocked,
    ViewLocked,
    FullyLocked,
    Suppressed,
}

/// Resolution status of a bound associative dimension against the current 3D topology.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AssociativeDimState {
    #[default]
    Resolved,
    Dangling {
        reason: String,
    },
    Ambiguous {
        candidates: usize,
    },
}

/// How an associative dimension recomputes its nominal value and witness points on 3D edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum DimMeasureRule {
    OverallSpan {
        axis: CoordAxis,
    },
    PlaneGap,
    CylinderDiameter,
    ArcRadius,
    CylinderAxialSpan,
    CenterDistance {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        axis: Option<CoordAxis>,
    },
    ChamferEdge,
    AngleBetweenPlanes,
    HoleCallout {
        through: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        counterbore_dia_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        counterbore_depth_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        countersink_dia_mm: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        countersink_angle_deg: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_designation: Option<String>,
    },
    PmiProjected {
        pmi_id: String,
    },
}

/// Persistent 3D topology binding attached to a rendered GB/T drawing dimension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssociativeDimBinding {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<TopoRef>,
    pub rule: DimMeasureRule,
    #[serde(default)]
    pub origin: DimOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_node_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern_count: Option<u32>,
    #[serde(default)]
    pub layout_lock: LayoutLock,
    #[serde(default)]
    pub state: AssociativeDimState,
}

/// Completeness budget for automatic 2D engineering drawing dimensioning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoDimDetailLevel {
    /// Only overall envelope length / width / height dimensions.
    Envelope,
    /// Envelope + primary functional features (holes, patterns, steps, radii, chamfers, PMI).
    #[default]
    Essential,
    /// Maximum feature coverage within per-view legibility limits.
    Full,
}

/// Preferred linear dimensioning arrangement around each view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoDimStyle {
    #[default]
    Auto,
    Baseline,
    Chain,
}

fn default_true_flag() -> bool {
    true
}

fn default_max_dims_per_view() -> usize {
    18
}

fn default_first_track_offset_mm() -> f64 {
    9.0
}

fn default_track_step_mm() -> f64 {
    7.5
}

/// Controls whether and how a sheet-metal 2D flat pattern is included on an auto-drafted sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlatPatternDrawingMode {
    /// Include the flat pattern automatically when sheet-metal unfold data is present.
    #[default]
    Auto,
    /// Show both folded 3D orthographic views and the 2D flat pattern on one sheet.
    Combined,
    /// Dedicated 2D flat-pattern drawing sheet (blank outline, bend lines, bend table, holes).
    FlatOnly,
    /// Do not emit a flat pattern view even if the part is sheet metal.
    Disabled,
}

/// Policy controlling automatic 2D dimension extraction, view assignment, and layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoDimPolicy {
    pub detail_level: AutoDimDetailLevel,
    pub style: AutoDimStyle,
    pub allow_hidden_line_dims: bool,
    pub max_dims_per_view: usize,
    pub project_pmi: bool,
    pub group_patterns: bool,
    pub auto_centerlines: bool,
    pub auto_add_section: bool,
    pub first_track_offset_mm: f64,
    pub track_step_mm: f64,
    pub flat_pattern_mode: FlatPatternDrawingMode,
    pub include_bend_table: bool,
    pub assembly_balloons: bool,
    pub include_bom_table: bool,
}

impl Default for AutoDimPolicy {
    fn default() -> Self {
        Self {
            detail_level: AutoDimDetailLevel::Essential,
            style: AutoDimStyle::Auto,
            allow_hidden_line_dims: false,
            max_dims_per_view: default_max_dims_per_view(),
            project_pmi: default_true_flag(),
            group_patterns: default_true_flag(),
            auto_centerlines: default_true_flag(),
            auto_add_section: false,
            first_track_offset_mm: default_first_track_offset_mm(),
            track_step_mm: default_track_step_mm(),
            flat_pattern_mode: FlatPatternDrawingMode::Auto,
            include_bend_table: default_true_flag(),
            assembly_balloons: default_true_flag(),
            include_bom_table: default_true_flag(),
        }
    }
}

/// Diagnostic explaining why a candidate 3D requirement was not placed on the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoDimOmittedItem {
    pub requirement_id: String,
    pub label: String,
    pub reason: String,
}

/// Recommendation to add a section view to expose otherwise hidden internal features.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoDimSectionSuggestion {
    pub label: String,
    pub plane_origin_mm: [f64; 3],
    pub plane_normal: [f64; 3],
    pub reason: String,
    pub exposed_feature_count: usize,
}

/// Structured, AI-readable quality and coverage report for an auto-dimensioned sheet.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AutoDimReport {
    pub total_generated: usize,
    pub envelope_count: usize,
    pub parametric_count: usize,
    pub brep_count: usize,
    pub pmi_projected_count: usize,
    pub overlap_count: usize,
    pub out_of_sheet_count: usize,
    pub hidden_line_dim_count: usize,
    pub dangling_count: usize,
    #[serde(default)]
    pub bend_line_dim_count: usize,
    #[serde(default)]
    pub bend_table_row_count: usize,
    #[serde(default)]
    pub bom_item_count: usize,
    #[serde(default)]
    pub balloon_count: usize,
    #[serde(default)]
    pub balloon_crossing_count: usize,
    #[serde(default)]
    pub occluded_component_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted_requirements: Vec<AutoDimOmittedItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub section_suggestions: Vec<AutoDimSectionSuggestion>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dims_per_view: BTreeMap<String, usize>,
}
