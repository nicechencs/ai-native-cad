//! Engineering drawing documents and their format-independent vector scene.
//!
//! All paper points are millimetres from the lower-left corner, with +Y up.
//! Angles are counterclockwise from +X. View-relative annotations use the same
//! units and axes, offset by the corresponding view placement (not scaled).

pub mod auto_dim;
mod dimensions;
pub mod dxf_sheet;
pub mod pdf_sheet;
mod pdf_ttf;
mod symbols;
mod tables;
mod views;

use crate::associative_drawing::{
    DimensionStatus, ResolvedDimension, escape_xml, paper_size_mm, resolve_drawing_sheet,
};
use cad_ir::{
    AssociativeDimBinding, AssociativeDimState, DrawingSheetExt, FlatPattern2D, LayoutLock,
    RoughnessSpec, SheetMetalBendSide, ToleranceSpec,
};
use cad_kernel_occt::{GeometryKernel, KernelError, SolidShape};
use cad_topo::{MatchTolerances, TopoSnapshot};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

pub use auto_dim::{
    AutoDraftOptions, AutoDraftOutput, RefreshReport, auto_dimension_existing_document,
    auto_draft_drawing_sheet, auto_draft_drawing_sheet_with_threads, refresh_drawing_document,
};
pub use dxf_sheet::render_dxf_for_locale;
pub use pdf_sheet::{
    PdfFontMode, PdfRenderOptions, register_bundled_font_dir, render_pdf_with_options,
    render_svg_to_pdf, render_svg_to_pdf_with_options,
};
pub use tables::SpringCharacteristic;
pub use views::hatch_polygon_loops;

type Point = [f64; 2];

/// Embedded 2D unfolded sheet-metal view placed on a GB/T drawing sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlatPatternViewSpec {
    pub view_id: String,
    #[serde(default)]
    pub label: String,
    /// Paper-space origin where the flat pattern's center (`0.5*(bbox_min + bbox_max)`) lands.
    pub placement_mm: Point,
    pub scale: f64,
    pub pattern: FlatPattern2D,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GbtDrawingDocument {
    #[serde(flatten)]
    pub sheet: DrawingSheetExt,
    #[serde(default)]
    pub standard: DrawingStandard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default)]
    pub projection: ProjectionStandard,
    #[serde(default = "default_true")]
    pub gbt_frame: bool,
    #[serde(default)]
    pub gbt_title_block: Option<GbtStandardTitleBlock>,
    #[serde(default)]
    pub general_roughness: Option<GeneralRoughnessCorner>,
    #[serde(default)]
    pub view_options: Vec<ViewRenderOptions>,
    #[serde(default)]
    pub explicit_dimensions: Vec<ExplicitDimensionSpec>,
    #[serde(default)]
    pub section_markers: Vec<SectionMarkerSpec>,
    #[serde(default)]
    pub centerlines: Vec<CenterlineSpec>,
    #[serde(default)]
    pub custom_primitives: Vec<CustomPrimitive>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flat_pattern: Option<FlatPatternViewSpec>,
}

impl From<DrawingSheetExt> for GbtDrawingDocument {
    fn from(sheet: DrawingSheetExt) -> Self {
        Self {
            sheet,
            standard: DrawingStandard::default(),
            locale: None,
            projection: ProjectionStandard::default(),
            gbt_frame: true,
            gbt_title_block: None,
            general_roughness: None,
            view_options: Vec::new(),
            explicit_dimensions: Vec::new(),
            section_markers: Vec::new(),
            centerlines: Vec::new(),
            custom_primitives: Vec::new(),
            flat_pattern: None,
        }
    }
}

impl GbtDrawingDocument {
    fn effective_locale(&self) -> Option<&str> {
        self.standard.effective_locale(self.locale.as_deref())
    }

    fn frame_margins(&self, page_w: f64, page_h: f64) -> (f64, f64, f64, f64) {
        if self.gbt_frame {
            self.standard.frame_margins_mm(page_w, page_h)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        }
    }

    fn title_block_geometry(&self, page_w: f64, page_h: f64) -> Option<(Point, Point)> {
        let title = self.gbt_title_block.as_ref()?;
        let size = self
            .standard
            .title_block_size()
            .unwrap_or([title.width_mm, title.height_mm]);
        let (_, right, _, bottom) = self.frame_margins(page_w, page_h);
        let origin = title
            .origin_mm
            .unwrap_or([page_w - right - size[0], bottom]);
        Some((origin, size))
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionStandard {
    #[default]
    FirstAngle,
    ThirdAngle,
}

/// Drawing convention for the sheet frame, title block, and auto-drafting defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingStandard {
    #[default]
    Gbt,
    DinIso,
    Jis,
    Asme,
}

impl DrawingStandard {
    pub fn parse_loose(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "gbt" | "gb/t" => Some(Self::Gbt),
            "din_iso" | "din-iso" | "din" | "iso" => Some(Self::DinIso),
            "jis" => Some(Self::Jis),
            "asme" | "ansi" => Some(Self::Asme),
            _ => None,
        }
    }

    pub fn default_projection(self) -> ProjectionStandard {
        match self {
            Self::Gbt | Self::DinIso => ProjectionStandard::FirstAngle,
            Self::Jis | Self::Asme => ProjectionStandard::ThirdAngle,
        }
    }

    pub fn default_locale(self) -> &'static str {
        match self {
            Self::Gbt => "zh-CN",
            Self::DinIso => "de",
            Self::Jis => "ja",
            Self::Asme => "en",
        }
    }

    pub fn default_paper_size(self) -> &'static str {
        match self {
            Self::Gbt | Self::DinIso | Self::Jis => "A3",
            Self::Asme => "ANSI-B",
        }
    }

    /// Left, right, top, and bottom frame margins, in millimetres.
    pub fn frame_margins_mm(self, page_w: f64, page_h: f64) -> (f64, f64, f64, f64) {
        let longest = page_w.max(page_h);
        match self {
            Self::Gbt => {
                let narrow = if longest > 420.0 { 10.0 } else { 5.0 };
                (25.0, narrow, narrow, narrow)
            }
            Self::DinIso | Self::Jis => (20.0, 10.0, 10.0, 10.0),
            Self::Asme => {
                let margin = if longest <= 450.0 { 12.7 } else { 19.05 };
                (margin, margin, margin, margin)
            }
        }
    }

    /// `None` selects the legacy GB/T labels and default font fallback.
    fn effective_locale(self, locale: Option<&str>) -> Option<&str> {
        locale.or_else(|| (self != Self::Gbt).then(|| self.default_locale()))
    }

    fn title_block_size(self) -> Option<Point> {
        match self {
            Self::Gbt => None,
            Self::DinIso => Some([180.0, 54.0]),
            Self::Jis => Some([185.0, 55.0]),
            Self::Asme => Some([177.8, 50.8]),
        }
    }
}

/// Structured title block. An explicit origin is the block's bottom-left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GbtStandardTitleBlock {
    pub organization: String,
    pub part_name: String,
    pub drawing_number: String,
    pub material: String,
    pub stage: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub revision: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub date: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tolerances_note: String,
    pub mass_kg: Option<f64>,
    pub scale: String,
    pub sheet_index: u32,
    pub sheet_total: u32,
    pub designer: String,
    /// Drafter cell; when empty, the prefixed layout reuses `designer`.
    #[serde(default)]
    pub drafter: String,
    /// Print organization, part name, drawing number and material without field labels.
    #[serde(default)]
    pub omit_field_prefixes: bool,
    pub checker: String,
    pub process: String,
    pub standardizer: String,
    pub reviewer: String,
    pub approver: String,
    /// Override the document projection for this title block.
    pub projection: Option<ProjectionStandard>,
    pub origin_mm: Option<Point>,
    pub width_mm: f64,
    pub height_mm: f64,
}

impl Default for GbtStandardTitleBlock {
    fn default() -> Self {
        Self {
            organization: String::new(),
            part_name: String::new(),
            drawing_number: String::new(),
            material: String::new(),
            stage: String::new(),
            revision: String::new(),
            date: String::new(),
            tolerances_note: String::new(),
            mass_kg: None,
            scale: String::new(),
            sheet_index: 1,
            sheet_total: 1,
            designer: String::new(),
            drafter: String::new(),
            omit_field_prefixes: false,
            checker: String::new(),
            process: String::new(),
            standardizer: String::new(),
            reviewer: String::new(),
            approver: String::new(),
            projection: None,
            origin_mm: None,
            width_mm: 180.0,
            height_mm: 56.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneralRoughnessCorner {
    pub spec: RoughnessSpec,
    #[serde(default)]
    pub has_other_surfaces: bool,
    #[serde(default)]
    pub placement_mm: Option<Point>,
}

/// Keep the named half in projected paper axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HalfClipMode {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewRenderOptions {
    pub view_id: String,
    pub show_hidden_lines: bool,
    pub show_centerlines: bool,
    pub clip_half: Option<HalfClipMode>,
    pub hatch_angle_deg: Option<f64>,
    pub hatch_spacing_mm: Option<f64>,
    pub section_only: bool,
    pub up_vector: Option<[f64; 3]>,
    /// Override a detail circle with a full width and height in projected model mm.
    pub detail_size_mm: Option<Point>,
}

impl Default for ViewRenderOptions {
    fn default() -> Self {
        Self {
            view_id: String::new(),
            show_hidden_lines: true,
            show_centerlines: false,
            clip_half: None,
            hatch_angle_deg: None,
            hatch_spacing_mm: None,
            section_only: false,
            up_vector: None,
            detail_size_mm: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimDrawKind {
    Linear,
    Aligned,
    Diameter,
    Radius,
    Angle,
    Chamfer,
    Taper,
    HoleCallout,
    Leader,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplicitDimensionSpec {
    pub id: String,
    #[serde(default)]
    pub view_id: Option<String>,
    pub kind: DimDrawKind,
    pub p1_mm: Point,
    #[serde(default)]
    pub p2_mm: Option<Point>,
    #[serde(default)]
    pub arc_center_mm: Option<Point>,
    pub text_pos_mm: Point,
    pub nominal: f64,
    #[serde(default)]
    pub nominal_text: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub suffix: Option<String>,
    #[serde(default)]
    pub tolerance: ToleranceSpec,
    #[serde(default)]
    pub second_line: Option<String>,
    #[serde(default)]
    pub taper_ratio: Option<String>,
    /// Optional 3D associative topology binding and layout lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<AssociativeDimBinding>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionMarkerSpec {
    pub id: String,
    #[serde(default)]
    pub view_id: Option<String>,
    pub label: String,
    pub cut_points_mm: Vec<Point>,
    pub arrow_dir: Point,
    #[serde(default)]
    pub arrow_len_mm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CenterlineSpec {
    Line {
        start_mm: Point,
        end_mm: Point,
    },
    Circle {
        center_mm: Point,
        radius_mm: f64,
    },
    Crosshair {
        center_mm: Point,
        radius_mm: f64,
    },
    PartialArc {
        center_mm: Point,
        radius_mm: f64,
        start_deg: f64,
        end_deg: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CustomPrimitive {
    Line {
        start_mm: Point,
        end_mm: Point,
        #[serde(default)]
        layer: VectorLayer,
    },
    Polyline {
        points_mm: Vec<Point>,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        layer: VectorLayer,
    },
    Circle {
        center_mm: Point,
        radius_mm: f64,
        #[serde(default)]
        layer: VectorLayer,
    },
    Arc {
        center_mm: Point,
        radius_mm: f64,
        start_deg: f64,
        end_deg: f64,
        #[serde(default)]
        layer: VectorLayer,
    },
    PolygonHatched {
        loops_mm: Vec<Vec<Point>>,
        angle_deg: f64,
        spacing_mm: f64,
    },
    SymmetryMark {
        pos_mm: Point,
        angle_deg: f64,
    },
    BreakWave {
        points_mm: Vec<Point>,
    },
    Text {
        pos_mm: Point,
        text: String,
        size_mm: f64,
        #[serde(default)]
        anchor: TextAnchor,
        #[serde(default)]
        bold: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorLayer {
    #[default]
    Visible,
    Hidden,
    Center,
    BendUp,
    BendDown,
    Hatch,
    Dim,
    DimDangling,
    Gdt,
    Roughness,
    Weld,
    Balloon,
    Frame,
    TitleBlock,
    Table,
    Text,
}

impl VectorLayer {
    pub const ALL: [Self; 16] = [
        Self::Visible,
        Self::Hidden,
        Self::Center,
        Self::BendUp,
        Self::BendDown,
        Self::Hatch,
        Self::Dim,
        Self::DimDangling,
        Self::Gdt,
        Self::Roughness,
        Self::Weld,
        Self::Balloon,
        Self::Frame,
        Self::TitleBlock,
        Self::Table,
        Self::Text,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Visible => "VISIBLE",
            Self::Hidden => "HIDDEN",
            Self::Center => "CENTER",
            Self::BendUp => "BEND_UP",
            Self::BendDown => "BEND_DOWN",
            Self::Hatch => "HATCH",
            Self::Dim => "DIM",
            Self::DimDangling => "DIM_DANGLING",
            Self::Gdt => "GDT",
            Self::Roughness => "ROUGHNESS",
            Self::Weld => "WELD",
            Self::Balloon => "BALLOON",
            Self::Frame => "FRAME",
            Self::TitleBlock => "TITLE_BLOCK",
            Self::Table => "TABLE",
            Self::Text => "TEXT",
        }
    }

    pub fn svg_color(self) -> &'static str {
        match self {
            Self::DimDangling => "#d1242f",
            Self::BendUp => "#1a7f37",
            Self::BendDown => "#0969da",
            _ => "#000",
        }
    }

    pub fn width_mm(self) -> f64 {
        match self {
            Self::Frame => 0.70,
            Self::Visible => 0.50,
            Self::Hatch => 0.18,
            _ => 0.25,
        }
    }

    pub fn dash_mm(self) -> &'static [f64] {
        match self {
            Self::Hidden => &[3.0, 1.5],
            Self::Center => &[8.0, 1.5, 1.0, 1.5],
            Self::BendUp | Self::BendDown => &[4.0, 2.0],
            _ => &[],
        }
    }
}

/// Baseline anchoring, relative to the direction of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAnchor {
    #[default]
    Start,
    Middle,
    End,
}

/// Backend-neutral geometry. A path may be open, closed, or closed and filled.
#[derive(Debug, Clone, PartialEq)]
pub enum VectorPrimitive {
    Path {
        layer: VectorLayer,
        points: Vec<Point>,
        closed: bool,
        filled: bool,
    },
    Circle {
        layer: VectorLayer,
        center_mm: Point,
        radius_mm: f64,
        filled: bool,
    },
    Arc {
        layer: VectorLayer,
        center_mm: Point,
        radius_mm: f64,
        start_deg: f64,
        end_deg: f64,
    },
    Text {
        layer: VectorLayer,
        pos_mm: Point,
        text: String,
        size_mm: f64,
        anchor: TextAnchor,
        bold: bool,
        angle_deg: f64,
    },
}

impl VectorPrimitive {
    pub fn layer(&self) -> VectorLayer {
        match *self {
            Self::Path { layer, .. }
            | Self::Circle { layer, .. }
            | Self::Arc { layer, .. }
            | Self::Text { layer, .. } => layer,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VectorSheet {
    pub page_w_mm: f64,
    pub page_h_mm: f64,
    pub items: Vec<VectorPrimitive>,
}

impl VectorSheet {
    /// Add a straight segment in paper coordinates.
    pub fn line(&mut self, layer: VectorLayer, a: Point, b: Point) {
        if a != b {
            self.path(layer, vec![a, b], false, false);
        }
    }

    /// Add a path in paper coordinates.
    pub fn path(&mut self, layer: VectorLayer, mut points: Vec<Point>, closed: bool, filled: bool) {
        points.dedup();
        if (closed || filled) && points.first() == points.last() {
            points.pop();
        }
        if points.len() >= if closed || filled { 3 } else { 2 }
            && points.iter().copied().all(valid_point)
        {
            self.items.push(VectorPrimitive::Path {
                layer,
                points,
                closed: closed || filled,
                filled,
            });
        }
    }

    /// Add a circle centered in paper coordinates.
    pub fn circle(&mut self, layer: VectorLayer, center_mm: Point, radius_mm: f64, filled: bool) {
        if valid_point(center_mm) && positive(radius_mm) {
            self.items.push(VectorPrimitive::Circle {
                layer,
                center_mm,
                radius_mm,
                filled,
            });
        }
    }

    /// Add a counterclockwise circular arc in paper coordinates (degrees, `end_deg > start_deg`).
    pub fn arc(
        &mut self,
        layer: VectorLayer,
        center_mm: Point,
        radius_mm: f64,
        start_deg: f64,
        end_deg: f64,
    ) {
        if valid_point(center_mm)
            && positive(radius_mm)
            && start_deg.is_finite()
            && end_deg.is_finite()
            && end_deg > start_deg + 1.0e-6
        {
            if end_deg - start_deg >= 360.0 - 1.0e-4 {
                self.circle(layer, center_mm, radius_mm, false);
            } else {
                self.items.push(VectorPrimitive::Arc {
                    layer,
                    center_mm,
                    radius_mm,
                    start_deg,
                    end_deg,
                });
            }
        }
    }

    /// Add upright text at a paper-space baseline anchor.
    pub fn text(
        &mut self,
        layer: VectorLayer,
        pos_mm: Point,
        text: impl Into<String>,
        size_mm: f64,
        anchor: TextAnchor,
        bold: bool,
    ) {
        self.rotated_text(layer, pos_mm, text, size_mm, anchor, bold, 0.0);
    }

    /// Add text at a paper-space baseline anchor, rotating counterclockwise.
    #[allow(clippy::too_many_arguments)]
    pub fn rotated_text(
        &mut self,
        layer: VectorLayer,
        pos_mm: Point,
        text: impl Into<String>,
        size_mm: f64,
        anchor: TextAnchor,
        bold: bool,
        angle_deg: f64,
    ) {
        let text = text.into();
        if !text.is_empty() && valid_point(pos_mm) && positive(size_mm) && angle_deg.is_finite() {
            self.items.push(VectorPrimitive::Text {
                layer,
                pos_mm,
                text,
                size_mm,
                anchor,
                bold,
                angle_deg,
            });
        }
    }

    /// Add a rectangle using its lower-left and upper-right paper coordinates.
    fn rect(&mut self, layer: VectorLayer, [x, y]: Point, [r, t]: Point) {
        self.path(layer, vec![[x, y], [r, y], [r, t], [x, t]], true, false);
    }
}

fn valid_point(point: Point) -> bool {
    point.into_iter().all(f64::is_finite)
}
fn positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

/// Approximate paper-space text width for fitting mixed Latin and CJK labels.
fn text_width(text: &str, size: f64) -> f64 {
    text.chars()
        .map(|ch| match ch {
            ' ' | 'i' | 'l' | 'I' | '.' | ',' | ':' | '!' | '\'' => 0.28,
            'M' | 'W' | 'm' | 'w' | '@' => 0.83,
            ch if ch <= '\u{024f}' => 0.56,
            _ => 1.0,
        })
        .sum::<f64>()
        * size
}

/// Sample a counterclockwise paper-space arc, with at most one revolution.
fn arc_points(center: Point, radius: f64, start: f64, end: f64) -> Vec<Point> {
    if !positive(radius) || !start.is_finite() || !end.is_finite() || start == end {
        return Vec::new();
    }
    let sweep = (end - start).rem_euclid(360.0);
    let sweep = if sweep == 0.0 { 360.0 } else { sweep };
    let segments = (sweep / 4.0).ceil() as usize;
    (0..=segments)
        .map(|i| {
            let angle = (start.rem_euclid(360.0) + sweep * i as f64 / segments as f64).to_radians();
            [
                center[0] + radius * angle.cos(),
                center[1] + radius * angle.sin(),
            ]
        })
        .collect()
}

/// Partitioned associative results accompany the vector scene or export bundle.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedDrawingSheet {
    pub vector: VectorSheet,
    pub resolved_dimensions: Vec<ResolvedDimension>,
    pub dangling_dimensions: Vec<ResolvedDimension>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawingBundle {
    pub svg: String,
    pub dxf: String,
    pub pdf: Vec<u8>,
    pub resolved_dimensions: Vec<ResolvedDimension>,
    pub dangling_dimensions: Vec<ResolvedDimension>,
}

/// Build the shared scene. The optional model topology snapshot is used only
/// for associative labels; without it automatic dimensions are marked dangling.
/// Output coordinates are lower-left paper millimetres.
pub fn prepare_vector_sheet_with_kernel(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
) -> Result<PreparedDrawingSheet, KernelError> {
    let (page_w_mm, page_h_mm) = sheet_size(&doc.sheet.base.paper_size);
    let mut vector = VectorSheet {
        page_w_mm,
        page_h_mm,
        items: Vec::new(),
    };
    let (left, right, top, bottom) = doc.frame_margins(page_w_mm, page_h_mm);
    let locale = doc.locale.as_deref();
    if doc.gbt_frame {
        vector.rect(VectorLayer::Frame, [0.0, 0.0], [page_w_mm, page_h_mm]);
        vector.rect(
            VectorLayer::Frame,
            [left, bottom],
            [page_w_mm - right, page_h_mm - top],
        );
    }
    if let Err(err) = views::render_views(&mut vector, doc, solid, kernel) {
        cad_observe::tracing::error!(
            component = "cad-render.drawing_sheet",
            operation = "prepare_vector_sheet",
            code = cad_observe::codes::R012_KERNEL_NATIVE,
            error_type = "KernelError",
            "{}",
            cad_observe::sanitize_message(&err.to_string())
        );
        return Err(err);
    }
    if let Some(flat_pattern) = &doc.flat_pattern {
        render_flat_pattern_view(&mut vector, flat_pattern);
    }
    if let (Some(title), Some((origin, size))) = (
        &doc.gbt_title_block,
        doc.title_block_geometry(page_w_mm, page_h_mm),
    ) {
        tables::render_standard_title(
            &mut vector,
            title,
            origin,
            size,
            doc.projection,
            doc.standard,
            locale,
        );
    } else if let Some(title) = &doc.sheet.title_block {
        tables::render_table(&mut vector, &title.table, VectorLayer::TitleBlock);
    }
    for table in &doc.sheet.tables {
        tables::render_table(&mut vector, table, VectorLayer::Table);
    }
    for chart in &doc.sheet.charts {
        tables::render_chart(&mut vector, chart, doc.standard, locale);
    }
    if let Some(notes) = &doc.sheet.technical_notes {
        tables::render_notes(&mut vector, notes, doc.standard, locale);
    }
    if let Some(roughness) = &doc.general_roughness {
        tables::render_roughness_corner(&mut vector, roughness, [right, top], doc.standard, locale);
    }
    for centerline in &doc.centerlines {
        render_centerline(&mut vector, centerline);
    }
    for primitive in &doc.custom_primitives {
        render_custom(&mut vector, primitive);
    }
    let mut explicit_dangling = Vec::new();
    for dimension in &doc.explicit_dimensions {
        if dimension
            .binding
            .as_ref()
            .is_some_and(|b| b.layout_lock == LayoutLock::Suppressed)
        {
            continue;
        }
        if let Some(origin) = view_origin(doc, dimension.view_id.as_deref()) {
            let dangling_reason = dimension.binding.as_ref().and_then(|b| match &b.state {
                AssociativeDimState::Resolved => None,
                AssociativeDimState::Dangling { reason } => Some(reason.clone()),
                AssociativeDimState::Ambiguous { candidates } => {
                    Some(format!("ambiguous topology binding ({candidates} matches)"))
                }
            });
            let layer = if dangling_reason.is_some() {
                VectorLayer::DimDangling
            } else {
                VectorLayer::Dim
            };
            dimensions::render_dimension(&mut vector, dimension, origin, layer);
            if let Some(reason) = dangling_reason {
                explicit_dangling.push(ResolvedDimension {
                    id: dimension.id.clone(),
                    label: dimension
                        .nominal_text
                        .clone()
                        .unwrap_or_else(|| dimension.id.clone()),
                    placement_mm: [
                        origin[0] + dimension.text_pos_mm[0],
                        origin[1] + dimension.text_pos_mm[1],
                    ],
                    text: dimension
                        .nominal_text
                        .clone()
                        .unwrap_or_else(|| dimensions::number(dimension.nominal)),
                    status: DimensionStatus::Dangling { reason },
                    entity_ids: Vec::new(),
                });
            }
        }
    }
    for overlay in &doc.sheet.overlays {
        if let Some(origin) = view_origin(doc, overlay.view_id.as_deref()) {
            symbols::render_overlay(&mut vector, overlay, origin);
        }
    }
    for marker in &doc.section_markers {
        if let Some(origin) = view_origin(doc, marker.view_id.as_deref()) {
            symbols::render_section_marker(&mut vector, marker, origin);
        }
    }
    let empty = TopoSnapshot::default();
    let resolved = resolve_drawing_sheet(
        &doc.sheet.base,
        snapshot.unwrap_or(&empty),
        &MatchTolerances::default(),
    );
    let (resolved_dimensions, mut dangling_dimensions) = resolved
        .dimensions
        .into_iter()
        .partition::<Vec<_>, _>(|d| d.status == DimensionStatus::Resolved);
    dangling_dimensions.extend(explicit_dangling);
    if !dangling_dimensions.is_empty() {
        cad_observe::tracing::warn!(
            component = "cad-render.drawing_sheet",
            operation = "prepare_vector_sheet",
            error_type = "DanglingDimensions",
            "{} drawing dimensions could not be resolved against model topology",
            dangling_dimensions.len()
        );
    }
    for dimension in &resolved_dimensions {
        dimensions::render_resolved_associative_dimension(
            &mut vector,
            dimension.placement_mm,
            &dimension.text,
            false,
        );
    }
    Ok(PreparedDrawingSheet {
        vector,
        resolved_dimensions,
        dangling_dimensions,
    })
}

/// Sheet size in millimetres; unsuffixed paper sizes are landscape.
fn sheet_size(name: &str) -> (f64, f64) {
    let name = name.trim().to_ascii_uppercase();
    for (size, w, h) in [
        ("A0", 1189.0, 841.0),
        ("A1", 841.0, 594.0),
        ("A2", 594.0, 420.0),
    ] {
        if let Some(suffix) = name.strip_prefix(size) {
            match suffix {
                "P" | "-PORTRAIT" => return (h, w),
                "" | "L" | "-LANDSCAPE" => return (w, h),
                _ => (),
            }
        }
    }
    paper_size_mm(&name)
}

/// Paper-space origin for a view-relative annotation; unknown views are skipped.
fn view_origin(doc: &GbtDrawingDocument, id: Option<&str>) -> Option<Point> {
    let Some(id) = id else {
        return Some([0.0, 0.0]);
    };
    doc.sheet
        .base
        .views
        .iter()
        .find(|v| v.view_id == id)
        .map(|v| v.placement_mm)
        .or_else(|| {
            doc.sheet
                .extended_views
                .iter()
                .find(|v| v.view_id == id)
                .map(|v| v.placement_mm)
        })
        .or_else(|| {
            doc.flat_pattern
                .as_ref()
                .filter(|fp| fp.view_id == id)
                .map(|fp| fp.placement_mm)
        })
}

/// Transform a 2D model point in a `FlatPatternViewSpec` into paper millimetres.
pub(crate) fn flat_pattern_to_paper(spec: &FlatPatternViewSpec, model_pt: Point) -> Point {
    let cx = 0.5 * (spec.pattern.bbox_min_mm[0] + spec.pattern.bbox_max_mm[0]);
    let cy = 0.5 * (spec.pattern.bbox_min_mm[1] + spec.pattern.bbox_max_mm[1]);
    [
        spec.placement_mm[0] + (model_pt[0] - cx) * spec.scale,
        spec.placement_mm[1] + (model_pt[1] - cy) * spec.scale,
    ]
}

fn render_flat_pattern_view(scene: &mut VectorSheet, spec: &FlatPatternViewSpec) {
    if !positive(spec.scale) || !valid_point(spec.placement_mm) {
        return;
    }
    for poly in &spec.pattern.outer_contours {
        let pts: Vec<Point> = poly
            .points_mm
            .iter()
            .map(|&p| flat_pattern_to_paper(spec, p))
            .collect();
        scene.path(VectorLayer::Visible, pts, poly.closed, false);
    }
    for poly in &spec.pattern.hole_contours {
        let pts: Vec<Point> = poly
            .points_mm
            .iter()
            .map(|&p| flat_pattern_to_paper(spec, p))
            .collect();
        scene.path(VectorLayer::Visible, pts, poly.closed, false);
    }
    for hole in &spec.pattern.hole_circles {
        let center = flat_pattern_to_paper(spec, hole.center_mm);
        let r = hole.radius_mm * spec.scale;
        if positive(r) {
            scene.circle(VectorLayer::Visible, center, r, false);
            let arm = (r + 1.5).max(2.5);
            scene.line(
                VectorLayer::Center,
                [center[0] - arm, center[1]],
                [center[0] + arm, center[1]],
            );
            scene.line(
                VectorLayer::Center,
                [center[0], center[1] - arm],
                [center[0], center[1] + arm],
            );
        }
    }
    for bend in &spec.pattern.bend_lines {
        let layer = match bend.bend_side {
            SheetMetalBendSide::Up => VectorLayer::BendUp,
            SheetMetalBendSide::Down => VectorLayer::BendDown,
        };
        let a = flat_pattern_to_paper(spec, bend.start_mm);
        let b = flat_pattern_to_paper(spec, bend.end_mm);
        scene.line(layer, a, b);
    }
    if !spec.label.trim().is_empty() {
        let top_y = spec.placement_mm[1] + 0.5 * spec.pattern.flat_height_mm * spec.scale;
        scene.text(
            VectorLayer::Text,
            [spec.placement_mm[0], top_y + 4.0],
            &spec.label,
            3.5,
            TextAnchor::Middle,
            true,
        );
    }
}

/// Draw a center feature in lower-left paper coordinates.
fn render_centerline(scene: &mut VectorSheet, feature: &CenterlineSpec) {
    let layer = VectorLayer::Center;
    match *feature {
        CenterlineSpec::Line { start_mm, end_mm } => scene.line(layer, start_mm, end_mm),
        CenterlineSpec::Circle {
            center_mm,
            radius_mm,
        } => scene.circle(layer, center_mm, radius_mm, false),
        CenterlineSpec::Crosshair {
            center_mm: [x, y],
            radius_mm: r,
        } if positive(r) => {
            scene.line(layer, [x - r, y], [x + r, y]);
            scene.line(layer, [x, y - r], [x, y + r]);
        }
        CenterlineSpec::Crosshair { .. } => (),
        CenterlineSpec::PartialArc {
            center_mm,
            radius_mm,
            start_deg,
            end_deg,
        } => scene.path(
            layer,
            arc_points(center_mm, radius_mm, start_deg, end_deg),
            false,
            false,
        ),
    }
}

/// Draw an authored paper-space primitive, converting hatching to segments.
fn render_custom(scene: &mut VectorSheet, primitive: &CustomPrimitive) {
    match primitive {
        &CustomPrimitive::Line {
            start_mm,
            end_mm,
            layer,
        } => scene.line(layer, start_mm, end_mm),
        CustomPrimitive::Polyline {
            points_mm,
            closed,
            layer,
        } => scene.path(*layer, points_mm.clone(), *closed, false),
        &CustomPrimitive::Circle {
            center_mm,
            radius_mm,
            layer,
        } => scene.circle(layer, center_mm, radius_mm, false),
        &CustomPrimitive::Arc {
            center_mm,
            radius_mm,
            start_deg,
            end_deg,
            layer,
        } => scene.path(
            layer,
            arc_points(center_mm, radius_mm, start_deg, end_deg),
            false,
            false,
        ),
        CustomPrimitive::PolygonHatched {
            loops_mm,
            angle_deg,
            spacing_mm,
        } => {
            for [a, b] in hatch_polygon_loops(loops_mm, *angle_deg, *spacing_mm) {
                scene.line(VectorLayer::Hatch, a, b);
            }
        }
        &CustomPrimitive::SymmetryMark {
            pos_mm: [x, y],
            angle_deg,
        } => {
            let (s, c) = angle_deg.to_radians().sin_cos();
            let at = |u, v| [x + c * u - s * v, y + s * u + c * v];
            scene.line(VectorLayer::Visible, at(-2.5, -0.7), at(2.5, -0.7));
            scene.line(VectorLayer::Visible, at(-2.5, 0.7), at(2.5, 0.7));
        }
        CustomPrimitive::BreakWave { points_mm } => {
            // Catmull-Rom samples give each supplied bend a smooth tangent.
            let mut path = Vec::new();
            for i in 0..points_mm.len().saturating_sub(1) {
                let [a, b, c, d] = [
                    points_mm[i.saturating_sub(1)],
                    points_mm[i],
                    points_mm[i + 1],
                    points_mm[(i + 2).min(points_mm.len() - 1)],
                ];
                for step in 0..8 {
                    let t = step as f64 / 8.0;
                    path.push(std::array::from_fn(|j| {
                        b[j] + 0.5
                            * t
                            * ((c[j] - a[j])
                                + t * ((2.0 * a[j] - 5.0 * b[j] + 4.0 * c[j] - d[j])
                                    + t * (-a[j] + 3.0 * b[j] - 3.0 * c[j] + d[j])))
                    }));
                }
            }
            path.extend(points_mm.last().copied());
            scene.path(VectorLayer::Dim, path, false, false);
        }
        CustomPrimitive::Text {
            pos_mm,
            text,
            size_mm,
            anchor,
            bold,
        } => scene.text(VectorLayer::Text, *pos_mm, text, *size_mm, *anchor, *bold),
    }
}

/// Render shared paper geometry as SVG. This is the only Y-axis inversion.
pub fn render_vector_sheet_svg(sheet: &VectorSheet) -> String {
    render_vector_sheet_svg_for_locale(sheet, None)
}

/// Render shared paper geometry as SVG with locale-appropriate font preferences.
pub fn render_vector_sheet_svg_for_locale(sheet: &VectorSheet, locale: Option<&str>) -> String {
    let font_family = if pdf_ttf::is_japanese_locale(locale) {
        "'BIZ UDGothic', 'Yu Gothic', 'Meiryo', 'Hiragino Kaku Gothic ProN', 'Noto Sans CJK JP', sans-serif"
    } else {
        "Arial, 'Microsoft YaHei', 'SimSun', 'PingFang SC', 'Noto Sans CJK SC', sans-serif"
    };
    let VectorSheet {
        page_w_mm: w,
        page_h_mm: h,
        ..
    } = sheet;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}mm" height="{h}mm" viewBox="0 0 {w} {h}">{}"#,
        '\n'
    );
    let mut previous = None;
    for item in &sheet.items {
        let layer = item.layer();
        if previous != Some(layer) {
            if previous.is_some() {
                svg.push_str("</g>\n");
            }
            let _ = writeln!(
                svg,
                r#"<g data-layer="{}" stroke="{}" stroke-width="{}" fill="none">"#,
                layer.name(),
                layer.svg_color(),
                layer.width_mm()
            );
            previous = Some(layer);
        }
        let color = layer.svg_color();
        let dash = layer
            .dash_mm()
            .iter()
            .map(f64::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        let dash_attr = if dash.is_empty() {
            String::new()
        } else {
            format!(r#" stroke-dasharray="{dash}""#)
        };
        match item {
            VectorPrimitive::Path {
                points,
                closed,
                filled,
                ..
            } => {
                let tag = if *closed { "polygon" } else { "polyline" };
                let paint = if *filled {
                    format!(r#"fill="{color}" stroke="none""#)
                } else {
                    r#"fill="none""#.into()
                };
                let _ = write!(svg, "<{tag} points=\"");
                for (i, &[x, y]) in points.iter().enumerate() {
                    if i != 0 {
                        svg.push(' ');
                    }
                    let _ = write!(svg, "{x:.6},{:.6}", h - y);
                }
                let _ = writeln!(svg, "\" {paint}{dash_attr}/>");
            }
            VectorPrimitive::Circle {
                center_mm: [x, y],
                radius_mm,
                filled,
                ..
            } => {
                let paint = if *filled {
                    format!(r#"fill="{color}" stroke="none""#)
                } else {
                    r#"fill="none""#.into()
                };
                let _ = writeln!(
                    svg,
                    r#"<circle cx="{x:.6}" cy="{:.6}" r="{radius_mm:.6}" {paint}{dash_attr}/>"#,
                    h - y
                );
            }
            VectorPrimitive::Arc {
                center_mm: [cx, cy],
                radius_mm,
                start_deg,
                end_deg,
                ..
            } => {
                let a0 = start_deg.to_radians();
                let a1 = end_deg.to_radians();
                let sx = cx + radius_mm * a0.cos();
                let sy = h - (cy + radius_mm * a0.sin());
                let ex = cx + radius_mm * a1.cos();
                let ey = h - (cy + radius_mm * a1.sin());
                let large = u8::from((end_deg - start_deg) > 180.0);
                // Paper CCW sweeps visually CCW in SVG y-down coordinates (sweep-flag = 0).
                let _ = writeln!(
                    svg,
                    r#"<path d="M {sx:.6},{sy:.6} A {radius_mm:.6},{radius_mm:.6} 0 {large},0 {ex:.6},{ey:.6}" data-arc="{cx:.6},{cy:.6},{radius_mm:.6},{start_deg:.6},{end_deg:.6}" fill="none"{dash_attr}/>"#,
                );
            }
            VectorPrimitive::Text {
                pos_mm: [x, y],
                text,
                size_mm,
                anchor,
                bold,
                angle_deg,
                ..
            } => {
                let y = h - y;
                let anchor = match anchor {
                    TextAnchor::Start => "start",
                    TextAnchor::Middle => "middle",
                    TextAnchor::End => "end",
                };
                let weight = if *bold { "bold" } else { "normal" };
                let transform = if *angle_deg == 0.0 {
                    String::new()
                } else {
                    format!(r#" transform="rotate({} {x:.6} {y:.6})""#, -angle_deg)
                };
                let space = if text.starts_with(' ') || text.ends_with(' ') || text.contains("  ") {
                    r#" xml:space="preserve""#
                } else {
                    ""
                };
                let _ = writeln!(
                    svg,
                    r#"<text x="{x:.6}" y="{y:.6}" font-size="{size_mm:.6}" text-anchor="{anchor}" font-weight="{weight}" font-family="{font_family}" fill="{color}" stroke="none"{space}{transform}>{}</text>"#,
                    escape_xml(text)
                );
            }
        }
    }
    if previous.is_some() {
        svg.push_str("</g>\n");
    }
    svg.push_str("</svg>\n");
    svg
}

/// Render the GB/T drawing as SVG in physical millimetres.
pub fn render_gbt_sheet_svg_with_kernel(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
) -> Result<String, KernelError> {
    Ok(render_vector_sheet_svg_for_locale(
        &prepare_vector_sheet_with_kernel(doc, solid, snapshot, kernel)?.vector,
        doc.effective_locale(),
    ))
}

/// Render the GB/T drawing as a lower-left, millimetre-based DXF.
pub fn render_gbt_sheet_dxf_with_kernel(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
) -> Result<String, KernelError> {
    Ok(render_dxf_for_locale(
        &prepare_vector_sheet_with_kernel(doc, solid, snapshot, kernel)?.vector,
        doc.effective_locale(),
    ))
}

/// Render the GB/T drawing as a vector PDF with the equivalent physical size.
pub fn render_gbt_sheet_pdf_with_kernel(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
) -> Result<Vec<u8>, KernelError> {
    render_gbt_sheet_pdf_with_options(
        doc,
        solid,
        snapshot,
        kernel,
        &PdfRenderOptions {
            locale: doc.locale.clone(),
            ..PdfRenderOptions::default()
        },
    )
}

/// Render a vector PDF with control over the font mode and font locale.
pub fn render_gbt_sheet_pdf_with_options(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
    pdf_options: &PdfRenderOptions,
) -> Result<Vec<u8>, KernelError> {
    let prepared = prepare_vector_sheet_with_kernel(doc, solid, snapshot, kernel)?;
    Ok(render_sheet_pdf(doc, &prepared.vector, pdf_options))
}

/// Compute shared paper geometry once, then export it to SVG, DXF and PDF.
pub fn render_drawing_bundle_with_kernel(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
) -> Result<DrawingBundle, KernelError> {
    render_drawing_bundle_with_options(
        doc,
        solid,
        snapshot,
        kernel,
        &PdfRenderOptions {
            locale: doc.locale.clone(),
            ..PdfRenderOptions::default()
        },
    )
}

/// Prepare shared paper geometry once and render only the SVG preview (skipping DXF/PDF generation).
pub fn render_drawing_preview_with_kernel(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
) -> Result<DrawingBundle, KernelError> {
    let PreparedDrawingSheet {
        vector,
        resolved_dimensions,
        dangling_dimensions,
    } = prepare_vector_sheet_with_kernel(doc, solid, snapshot, kernel)?;
    Ok(DrawingBundle {
        svg: render_vector_sheet_svg_for_locale(&vector, doc.effective_locale()),
        dxf: String::new(),
        pdf: Vec::new(),
        resolved_dimensions,
        dangling_dimensions,
    })
}

/// Export the shared sheet scene with the requested PDF font options.
pub fn render_drawing_bundle_with_options(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    snapshot: Option<&TopoSnapshot>,
    kernel: &dyn GeometryKernel,
    pdf_options: &PdfRenderOptions,
) -> Result<DrawingBundle, KernelError> {
    let PreparedDrawingSheet {
        vector,
        resolved_dimensions,
        dangling_dimensions,
    } = prepare_vector_sheet_with_kernel(doc, solid, snapshot, kernel)?;
    Ok(DrawingBundle {
        svg: render_vector_sheet_svg_for_locale(&vector, doc.effective_locale()),
        dxf: render_dxf_for_locale(&vector, doc.effective_locale()),
        pdf: render_sheet_pdf(doc, &vector, pdf_options),
        resolved_dimensions,
        dangling_dimensions,
    })
}

fn render_sheet_pdf(
    doc: &GbtDrawingDocument,
    vector: &VectorSheet,
    options: &PdfRenderOptions,
) -> Vec<u8> {
    if options.locale.is_none()
        && let Some(locale) = doc.effective_locale()
    {
        return render_pdf_with_options(
            vector,
            &PdfRenderOptions {
                locale: Some(locale.to_owned()),
                ..options.clone()
            },
        );
    }
    render_pdf_with_options(vector, options)
}
