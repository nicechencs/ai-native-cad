//! Associative two-dimensional drawing records.

use cad_topo::TopoRef;
use serde::{Deserialize, Serialize};

use crate::pmi::PmiPayload;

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
