//! Tables, notes and charts in lower-left paper millimetres.

use super::{
    DrawingStandard, GbtStandardTitleBlock, GeneralRoughnessCorner, Point, ProjectionStandard,
    TextAnchor, VectorLayer, VectorSheet, positive, symbols, text_width,
};
use cad_ir::{
    DrawingChart, DrawingChartKind, DrawingChartSeries, DrawingTable, DrawingTableCell,
    TableRowDirection, TechnicalNotesBlock,
};
use cad_observe::i18n_catalog::lookup_drawing_label;

pub(super) fn drawing_label<'a>(locale: Option<&str>, key: &str, legacy: &'a str) -> &'a str {
    locale
        .and_then(|locale| lookup_drawing_label(locale, key))
        .unwrap_or(legacy)
}

pub(super) fn fill_drawing_template(template: &str, values: &[(&str, &str)]) -> String {
    let mut text = String::with_capacity(template.len());
    for segment in template.split_inclusive('}') {
        if let Some((prefix, token)) = segment.rsplit_once('{')
            && let Some(name) = token.strip_suffix('}')
            && let Some((_, value)) = values.iter().find(|(key, _)| *key == name)
        {
            text.push_str(prefix);
            text.push_str(value);
        } else {
            text.push_str(segment);
        }
    }
    text
}

const SPRING_TITLE: &str = "弹簧特性";
const DEFLECTION_AXIS: &str = "变形 (mm)";
const FORCE_AXIS: &str = "力 (N)";

/// A spring force plot and the named stations to label along its curve.
#[derive(Debug, Clone, PartialEq)]
pub struct SpringCharacteristic {
    pub id: String,
    pub origin_mm: [f64; 2],
    pub size_mm: [f64; 2],
    /// (Deflection in mm, force in N), in curve order.
    pub points: Vec<[f64; 2]>,
    /// Station labels are printed verbatim, e.g. `F1=202N` or `(Fs=697N)`.
    pub stations: Vec<(String, [f64; 2])>,
}

impl From<SpringCharacteristic> for DrawingChart {
    fn from(value: SpringCharacteristic) -> Self {
        let series = std::iter::once(DrawingChartSeries {
            label: SPRING_TITLE.into(),
            points: value.points,
        })
        .chain(
            value
                .stations
                .into_iter()
                .map(|(label, point)| DrawingChartSeries {
                    label,
                    points: vec![point],
                }),
        )
        .collect();
        Self {
            id: value.id,
            kind: DrawingChartKind::Line,
            origin_mm: value.origin_mm,
            size_mm: value.size_mm,
            title: Some(SPRING_TITLE.into()),
            x_label: Some(DEFLECTION_AXIS.into()),
            y_label: Some(FORCE_AXIS.into()),
            series,
        }
    }
}

/// Render a grid with the origin at the top-left (Down) or bottom-left (Up).
pub(super) fn render_table(scene: &mut VectorSheet, table: &DrawingTable, layer: VectorLayer) {
    let [x, y] = table.origin_mm;
    let rows = table.row_heights_mm.len();
    let cols = table.column_widths_mm.len();
    if rows == 0
        || cols == 0
        || !x.is_finite()
        || !y.is_finite()
        || !table
            .column_widths_mm
            .iter()
            .chain(&table.row_heights_mm)
            .copied()
            .all(positive)
    {
        return;
    }
    let sign = if table.row_direction == TableRowDirection::Up {
        1.0
    } else {
        -1.0
    };
    let boundaries = |start: f64, direction: f64, widths: &[f64]| {
        let mut pos = start;
        std::iter::once(start)
            .chain(widths.iter().map(|w| {
                pos += direction * w;
                pos
            }))
            .collect::<Vec<_>>()
    };
    let xs = boundaries(x, 1.0, &table.column_widths_mm);
    let ys = boundaries(y, sign, &table.row_heights_mm);

    // Each logical slot has one owner, so interior merged borders disappear
    // and a shared exterior border is emitted exactly once.
    let Some(count) = rows.checked_mul(cols) else {
        return;
    };
    let mut owners = vec![None; count];
    for (i, cell) in table.cells.iter().enumerate() {
        let (r, c) = (cell.row, cell.column);
        let Some(end_r) = r.checked_add(cell.row_span) else {
            continue;
        };
        let Some(end_c) = c.checked_add(cell.column_span) else {
            continue;
        };
        if end_r <= r || end_c <= c || end_r > rows || end_c > cols {
            continue;
        }
        let slots = (r..end_r).flat_map(|row| (c..end_c).map(move |col| row * cols + col));
        if slots.clone().any(|slot| owners[slot].is_some()) {
            continue;
        }
        for slot in slots {
            owners[slot] = Some(i);
        }
        let mid_y = (ys[r] + ys[end_r]) * 0.5;
        let lo = xs[c];
        let hi = xs[end_c];
        let is_number = cell.text.trim().parse::<f64>().is_ok();
        let align = if layer == VectorLayer::TitleBlock {
            TextAnchor::Middle
        } else if is_number {
            TextAnchor::End
        } else if cell.column_span == 1 && cell.text.chars().count() > 12 {
            TextAnchor::Start
        } else {
            TextAnchor::Middle
        };
        fit_text(
            scene,
            layer,
            [lo, mid_y],
            [hi - lo, (ys[r] - ys[end_r]).abs()],
            &cell.text,
            align,
        );
    }
    let same_cell = |a: usize, b: usize| owners[a].is_some() && owners[a] == owners[b];
    for r in 0..=rows {
        for c in 0..cols {
            if r == 0 || r == rows || !same_cell((r - 1) * cols + c, r * cols + c) {
                scene.line(layer, [xs[c], ys[r]], [xs[c + 1], ys[r]]);
            }
        }
    }
    for c in 0..=cols {
        for r in 0..rows {
            if c == 0 || c == cols || !same_cell(r * cols + c - 1, r * cols + c) {
                scene.line(layer, [xs[c], ys[r]], [xs[c], ys[r + 1]]);
            }
        }
    }
}

/// Fit wrapped text inside a paper-space cell specified by left and mid-Y.
fn fit_text(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    [left, mid_y]: Point,
    [w, h]: Point,
    text: &str,
    anchor: TextAnchor,
) {
    let pad = 1.0_f64.min(w * 0.12);
    let available = w - 2.0 * pad;
    let base_size = 3.1_f64.min((h - 0.7).max(h * 0.5));
    let mut lines = Vec::new();
    for explicit in text.lines() {
        let mut line = String::new();
        let mut width = 0.0;
        for ch in explicit.chars() {
            let char_width = text_width(ch.encode_utf8(&mut [0; 4]), base_size);
            if !line.is_empty() && width + char_width > available {
                lines.push(std::mem::take(&mut line));
                width = 0.0;
            }
            line.push(ch);
            width += char_width;
        }
        lines.push(line);
    }
    // Keep short rows readable: shrink an existing single label instead of
    // forcing it into several tiny wrapped fragments.
    if h < 8.0 && !text.contains('\n') {
        lines = vec![text.to_owned()];
    }
    if lines.is_empty() {
        return;
    }
    let max_width = lines
        .iter()
        .map(|line| text_width(line, 1.0))
        .fold(0.0, f64::max);
    let size = base_size
        .min(available / max_width.max(1.0))
        .min((h - 0.5).max(h * 0.5) / (1.24 * lines.len() as f64));
    let x = match anchor {
        TextAnchor::Start => left + pad,
        TextAnchor::Middle => left + w * 0.5,
        TextAnchor::End => left + w - pad,
    };
    let first_y = mid_y + ((lines.len() - 1) as f64 * 0.62 - 0.33) * size;
    for (i, line) in lines.into_iter().enumerate() {
        scene.text(
            layer,
            [x, first_y - i as f64 * 1.24 * size],
            line,
            size,
            anchor,
            false,
        );
    }
}

/// Anchor the block flush to the lower-right inner frame unless overridden.
pub(super) fn render_standard_title(
    scene: &mut VectorSheet,
    spec: &GbtStandardTitleBlock,
    origin: Point,
    [w, h]: Point,
    projection: ProjectionStandard,
    standard: DrawingStandard,
    locale: Option<&str>,
) {
    if !positive(w) || !positive(h) {
        return;
    }
    let locale = standard.effective_locale(locale);
    let projection = spec.projection.unwrap_or(projection);
    if standard != DrawingStandard::Gbt {
        render_international_title(scene, spec, origin, [w, h], projection, standard, locale);
        return;
    }
    let label = |key, legacy| drawing_label(locale, &format!("drawing.titleBlock.{key}"), legacy);
    let widths =
        [10.0, 10.0, 12.0, 25.0, 14.0, 17.0, 20.0, 22.0, 18.0, 32.0].map(|v| w * v / 180.0);
    let heights = [7.0, 7.0, 7.0, 7.0, 8.0, 9.0, 11.0].map(|v| h * v / 56.0);
    let mut table = DrawingTable {
        id: "gbt_title_block".into(),
        origin_mm: [origin[0], origin[1] + h],
        column_widths_mm: widths.to_vec(),
        row_heights_mm: heights.to_vec(),
        row_direction: TableRowDirection::Down,
        cells: Vec::new(),
    };
    let mut cell = |row, column, row_span, column_span, text| {
        table.cells.push(DrawingTableCell {
            row,
            column,
            text,
            row_span,
            column_span,
        })
    };
    for (i, (key, legacy)) in [
        ("mark", "标记"),
        ("qty", "处数"),
        ("zone", "分区"),
        ("changeDoc", "更改文件号"),
        ("signature", "签名"),
        ("date", "年月日"),
    ]
    .into_iter()
    .enumerate()
    {
        cell(0, i, 1, 1, label(key, legacy).into());
    }
    let field = |prefix: &str, value: &str| {
        if spec.omit_field_prefixes {
            value.to_owned()
        } else {
            format!("{prefix} {value}")
        }
    };
    let drafter = if spec.drafter.is_empty() && !spec.omit_field_prefixes {
        &spec.designer
    } else {
        &spec.drafter
    };
    cell(
        0,
        6,
        2,
        4,
        field(label("organization", "单位"), &spec.organization),
    );
    cell(2, 0, 1, 2, label("designer", "设计").into());
    cell(2, 2, 1, 2, spec.designer.clone());
    cell(2, 4, 1, 1, label("drafter", "制图").into());
    cell(2, 5, 1, 1, drafter.clone());
    cell(3, 0, 1, 2, label("checker", "审核").into());
    cell(3, 2, 1, 2, spec.checker.clone());
    cell(3, 4, 1, 1, label("process", "工艺").into());
    cell(3, 5, 1, 1, spec.process.clone());
    cell(4, 0, 1, 2, label("standardizer", "标准化").into());
    cell(4, 2, 1, 2, spec.standardizer.clone());
    cell(4, 4, 1, 1, label("reviewer", "审定").into());
    cell(4, 5, 1, 1, spec.reviewer.clone());
    cell(5, 0, 1, 2, label("approver", "批准").into());
    cell(5, 2, 1, 2, spec.approver.clone());
    cell(5, 4, 1, 2, title_sheet_count(spec, locale));
    cell(6, 0, 1, 6, field(label("material", "材料"), &spec.material));
    cell(
        2,
        6,
        2,
        4,
        field(label("partName", "图名"), &spec.part_name),
    );
    cell(
        4,
        6,
        1,
        4,
        field(label("drawingNumber", "图号"), &spec.drawing_number),
    );
    for (i, (label, value)) in [
        (label("stage", "阶段标记"), spec.stage.clone()),
        (
            label("mass", "质量"),
            spec.mass_kg
                .map(|mass| format!("{mass} kg"))
                .unwrap_or_default(),
        ),
        (label("scale", "比例"), spec.scale.clone()),
    ]
    .into_iter()
    .enumerate()
    {
        cell(5, i + 6, 1, 1, label.into());
        cell(6, i + 6, 1, 1, value);
    }
    cell(5, 9, 2, 1, String::new());
    render_table(scene, &table, VectorLayer::TitleBlock);
    let symbol_height = heights[5] + heights[6];
    symbols::projection_symbol(
        scene,
        [
            origin[0] + w - widths[9] * 0.5,
            origin[1] + symbol_height * 0.5,
        ],
        (widths[9] / 32.0).min(symbol_height / 16.0),
        projection,
    );
}

fn title_sheet_count(spec: &GbtStandardTitleBlock, locale: Option<&str>) -> String {
    fill_drawing_template(
        drawing_label(
            locale,
            "drawing.titleBlock.sheetCount",
            "共 {total} 张 第 {index} 张",
        ),
        &[
            ("index", &spec.sheet_index.to_string()),
            ("total", &spec.sheet_total.to_string()),
        ],
    )
}

fn render_international_title(
    scene: &mut VectorSheet,
    spec: &GbtStandardTitleBlock,
    [x, y]: Point,
    [w, h]: Point,
    projection: ProjectionStandard,
    standard: DrawingStandard,
    locale: Option<&str>,
) {
    let (columns, rows, symbol_row, symbol_span) = match standard {
        DrawingStandard::DinIso => (
            [38.0, 38.0, 40.0, 34.0, 30.0],
            [13.0, 16.0, 13.0, 12.0],
            3,
            1,
        ),
        DrawingStandard::Jis => (
            [38.0, 38.0, 41.0, 36.0, 32.0],
            [16.0, 13.0, 13.0, 13.0],
            2,
            2,
        ),
        DrawingStandard::Asme => (
            [44.45, 44.45, 38.1, 25.4, 25.4],
            [13.0, 13.0, 12.0, 12.8],
            1,
            2,
        ),
        DrawingStandard::Gbt => unreachable!("GB/T uses its own title block"),
    };
    let mut table = DrawingTable {
        id: "standard_title_block".into(),
        origin_mm: [x, y + h],
        column_widths_mm: columns.to_vec(),
        row_heights_mm: rows.to_vec(),
        row_direction: TableRowDirection::Down,
        cells: Vec::new(),
    };
    let sheet_count = title_sheet_count(spec, locale);
    let mut field = |row, column, column_span, key, value: &str| {
        let label = drawing_label(locale, key, "");
        let text = if label.is_empty() || spec.omit_field_prefixes {
            value.to_owned()
        } else if value.is_empty() {
            label.to_owned()
        } else {
            format!("{label}\n{value}")
        };
        table.cells.push(DrawingTableCell {
            row,
            column,
            column_span,
            row_span: 1,
            text,
        });
    };
    match standard {
        DrawingStandard::DinIso => {
            // ISO 7200 identification fields sit above the administrative fields.
            field(
                0,
                0,
                3,
                "drawing.titleBlock.organization",
                &spec.organization,
            );
            field(0, 3, 2, "drawing.titleBlock.date", &spec.date);
            field(1, 0, 3, "drawing.titleBlock.partName", &spec.part_name);
            field(
                1,
                3,
                2,
                "drawing.titleBlock.drawingNumber",
                &spec.drawing_number,
            );
            field(2, 0, 2, "drawing.titleBlock.material", &spec.material);
            field(2, 2, 1, "drawing.titleBlock.scale", &spec.scale);
            field(2, 3, 2, "", &sheet_count);
            field(3, 0, 1, "drawing.titleBlock.designer", &spec.designer);
            field(3, 1, 1, "drawing.titleBlock.checker", &spec.checker);
            field(3, 2, 2, "drawing.titleBlock.approver", &spec.approver);
        }
        DrawingStandard::Jis => {
            field(0, 0, 3, "drawing.titleBlock.partName", &spec.part_name);
            field(
                0,
                3,
                2,
                "drawing.titleBlock.drawingNumber",
                &spec.drawing_number,
            );
            field(
                1,
                0,
                2,
                "drawing.titleBlock.organization",
                &spec.organization,
            );
            field(1, 2, 3, "drawing.titleBlock.material", &spec.material);
            field(2, 0, 1, "drawing.titleBlock.designer", &spec.designer);
            field(2, 1, 1, "drawing.titleBlock.checker", &spec.checker);
            field(2, 2, 2, "drawing.titleBlock.approver", &spec.approver);
            field(3, 0, 2, "drawing.titleBlock.scale", &spec.scale);
            field(3, 2, 2, "", &sheet_count);
        }
        DrawingStandard::Asme => {
            let drafter = if spec.drafter.is_empty() {
                &spec.designer
            } else {
                &spec.drafter
            };
            field(
                0,
                0,
                3,
                "drawing.titleBlock.organization",
                &spec.organization,
            );
            field(0, 3, 2, "drawing.titleBlock.revision", &spec.revision);
            field(1, 0, 2, "drawing.titleBlock.partName", &spec.part_name);
            field(
                1,
                2,
                2,
                "drawing.titleBlock.drawingNumber",
                &spec.drawing_number,
            );
            field(2, 0, 1, "drawing.titleBlock.drafter", drafter);
            field(2, 1, 1, "drawing.titleBlock.checker", &spec.checker);
            field(2, 2, 1, "drawing.titleBlock.approver", &spec.approver);
            field(2, 3, 1, "drawing.titleBlock.scale", &spec.scale);
            field(3, 0, 1, "drawing.titleBlock.material", &spec.material);
            field(
                3,
                1,
                2,
                "drawing.dimension.tolerance",
                &spec.tolerances_note,
            );
            field(3, 3, 2, "", &sheet_count);
        }
        DrawingStandard::Gbt => unreachable!(),
    }
    table.cells.push(DrawingTableCell {
        row: symbol_row,
        column: 4,
        row_span: symbol_span,
        column_span: 1,
        text: String::new(),
    });
    render_table(scene, &table, VectorLayer::TitleBlock);
    let symbol_w = columns[4];
    let symbol_h: f64 = rows[symbol_row..symbol_row + symbol_span].iter().sum();
    let symbol_top = y + h - rows[..symbol_row].iter().sum::<f64>();
    symbols::projection_symbol(
        scene,
        [x + w - symbol_w * 0.5, symbol_top - symbol_h * 0.5],
        (symbol_w / 32.0).min(symbol_h / 16.0),
        projection,
    );
}

/// The notes origin is the heading baseline; rows advance down the paper.
pub(super) fn render_notes(
    scene: &mut VectorSheet,
    notes: &TechnicalNotesBlock,
    standard: DrawingStandard,
    locale: Option<&str>,
) {
    let [x, y] = notes.origin_mm;
    let heading = notes_heading(notes, standard.effective_locale(locale));
    scene.text(
        VectorLayer::Text,
        [x, y],
        heading,
        4.0,
        TextAnchor::Start,
        true,
    );
    let mut row = 1;
    for (i, note) in notes.notes.iter().enumerate() {
        for (j, line) in note.split('\n').enumerate() {
            let value = if j == 0 {
                format!("{}. {line}", i + 1)
            } else {
                format!("   {line}")
            };
            scene.text(
                VectorLayer::Text,
                [x, y - row as f64 * 5.0],
                value,
                3.2,
                TextAnchor::Start,
                false,
            );
            row += 1;
        }
    }
}

pub(super) fn notes_heading<'a>(notes: &'a TechnicalNotesBlock, locale: Option<&str>) -> &'a str {
    notes
        .heading
        .as_deref()
        .unwrap_or_else(|| drawing_label(locale, "drawing.notes.heading", "技术要求"))
}

pub(super) fn render_roughness_corner(
    scene: &mut VectorSheet,
    roughness: &GeneralRoughnessCorner,
    [right, top]: Point,
    standard: DrawingStandard,
    locale: Option<&str>,
) {
    let placement = roughness
        .placement_mm
        .unwrap_or([scene.page_w_mm - right - 15.0, scene.page_h_mm - top - 15.0]);
    if let Some(locale) = standard.effective_locale(locale)
        && roughness.spec.value_um.is_some()
        && roughness.spec.extra_note.is_none()
        && let Some(label) = lookup_drawing_label(locale, "drawing.dimension.roughness")
    {
        let mut localized = roughness.clone();
        localized.spec.extra_note = Some(label.into());
        symbols::render_general_roughness(scene, &localized, placement);
    } else {
        symbols::render_general_roughness(scene, roughness, placement);
    }
}

const STATION_GAP: f64 = 1.2;

/// Find the closest text box on the requested side of a limit. If the box is
/// wider than a single grid cell, use the whole plot rather than hide the text.
fn station_slot(grid: &[f64; 5], limit: f64, span: f64, forward: bool) -> Option<f64> {
    let fits = |cell: &[f64]| {
        let min = cell[0] + STATION_GAP;
        let max = cell[1] - STATION_GAP - span;
        let start = if forward {
            min.max(limit)
        } else {
            max.min(limit)
        };
        (min <= start && start <= max).then_some(start)
    };
    if grid[1] - grid[0] < span + 2.0 * STATION_GAP {
        fits(&[grid[0], grid[4]])
    } else if forward {
        grid.windows(2).find_map(fits)
    } else {
        grid.windows(2).rev().find_map(fits)
    }
}

fn station_label_position(
    [px, py]: Point,
    x_grid: &[f64; 5],
    y_grid: &[f64; 5],
    width: f64,
    size: f64,
    series_points: &[Vec<Point>],
) -> (Point, TextAnchor) {
    let descent = size * 0.25;
    let height = size + descent;
    let mut below = None;
    for (anchor, limit, forward) in [
        (TextAnchor::End, px - STATION_GAP - width, false),
        (TextAnchor::Start, px + STATION_GAP, true),
    ] {
        let Some(start) = station_slot(x_grid, limit, width, forward) else {
            continue;
        };
        let end = start + width;
        let x = if forward { start } else { end };
        // Evaluate each segment over the entire label width, including diagonal spans.
        let (low, high) = series_points
            .iter()
            .flat_map(|points| points.windows(2))
            .fold((py, py), |(low, high), segment| {
                let (a, b) = if segment[0][0] <= segment[1][0] {
                    (segment[0], segment[1])
                } else {
                    (segment[1], segment[0])
                };
                let from = (start - STATION_GAP).max(a[0]);
                let to = (end + STATION_GAP).min(b[0]);
                if from > to {
                    return (low, high);
                }
                let (y1, y2) = if a[0] == b[0] {
                    (a[1], b[1])
                } else {
                    let y_at = |x| a[1] + (b[1] - a[1]) * ((x - a[0]) / (b[0] - a[0]));
                    (y_at(from), y_at(to))
                };
                (low.min(y1).min(y2), high.max(y1).max(y2))
            });
        if let Some(y) = station_slot(y_grid, high + STATION_GAP, height, true) {
            return ([x, y + descent], anchor);
        }
        if let Some(y) = station_slot(y_grid, low - height - STATION_GAP, height, false) {
            below.get_or_insert(([x, y + descent], anchor));
        }
    }
    below.unwrap_or_else(|| {
        // A short or dense plot can leave no clear space inside the plot.
        let left = x_grid[0];
        let x = px.clamp(left, (x_grid[4] - width).max(left));
        ([x, y_grid[4] + STATION_GAP], TextAnchor::Start)
    })
}

/// Plot in a lower-left paper rectangle; the series values are axis units.
/// Named singleton line-series are annotated stations, not separate curves.
pub(super) fn render_chart(
    scene: &mut VectorSheet,
    chart: &DrawingChart,
    standard: DrawingStandard,
    locale: Option<&str>,
) {
    let locale = standard.effective_locale(locale);
    let mut title = chart.title.as_deref();
    let mut x_label = chart.x_label.as_deref();
    let mut y_label = chart.y_label.as_deref();
    let (localized_x, localized_y);
    // Recognize the default labels produced by SpringCharacteristic, including
    // in saved documents. Authored chart and station text stays verbatim.
    let localized_spring = locale.is_some()
        && chart.kind == DrawingChartKind::Line
        && (title, x_label, y_label)
            == (Some(SPRING_TITLE), Some(DEFLECTION_AXIS), Some(FORCE_AXIS));
    if localized_spring {
        title = Some(drawing_label(
            locale,
            "drawing.chart.springTitle",
            SPRING_TITLE,
        ));
        localized_x = format!(
            "{} (mm)",
            drawing_label(locale, "drawing.chart.deflectionAxis", "变形")
        );
        localized_y = format!(
            "{} (N)",
            drawing_label(locale, "drawing.chart.forceAxis", "力")
        );
        x_label = Some(&localized_x);
        y_label = Some(&localized_y);
    }
    let [x, y] = chart.origin_mm;
    let [w, h] = chart.size_mm;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w < 25.0 || h < 22.0
    {
        return;
    }
    let finite = |point: &&Point| point.iter().all(|v| v.is_finite());
    let mut data = chart
        .series
        .iter()
        .flat_map(|s| s.points.iter())
        .filter(finite);
    let Some(&first) = data.next() else {
        return;
    };
    let (mut lo, mut hi) = (first, first);
    for p in data {
        for j in 0..2 {
            lo[j] = lo[j].min(p[j]);
            hi[j] = hi[j].max(p[j]);
        }
    }
    if chart.kind == DrawingChartKind::Bar {
        lo[1] = lo[1].min(0.0);
        hi[1] = hi[1].max(0.0);
    }
    for j in 0..2 {
        if lo[j] == hi[j] {
            lo[j] -= 0.5;
            hi[j] += 0.5;
        }
    }
    if chart.kind == DrawingChartKind::Bar {
        let margin = 0.1 * (hi[0] - lo[0]);
        lo[0] -= margin;
        hi[0] += margin;
    }
    let left_margin = 12.0_f64.min(w * 0.28);
    let plot = [x + left_margin, y + 9.0];
    let [pw, ph] = [w - left_margin - 4.0, h - 17.0];
    let at = |p: Point| {
        [
            plot[0] + (p[0] - lo[0]) / (hi[0] - lo[0]) * pw,
            plot[1] + (p[1] - lo[1]) / (hi[1] - lo[1]) * ph,
        ]
    };
    let precision = std::array::from_fn::<_, 2, _>(|axis| {
        let step = (hi[axis] - lo[axis]) / 4.0;
        (1.0 - step.log10().floor()).clamp(2.0, 324.0) as usize
    });
    let label = |axis: usize, t: f64| {
        let value = lo[axis] + t * (hi[axis] - lo[axis]);
        let formatted = format!("{value:.digits$}", digits = precision[axis]);
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".into()
        } else {
            trimmed.to_owned()
        }
    };
    let grid = |start, span| std::array::from_fn(|i| start + i as f64 / 4.0 * span);
    let x_grid = grid(plot[0], pw);
    let y_grid = grid(plot[1], ph);
    for (i, (xp, yp)) in x_grid.into_iter().zip(y_grid).enumerate() {
        let t = i as f64 / 4.0;
        scene.line(VectorLayer::Hatch, [xp, plot[1]], [xp, plot[1] + ph]);
        scene.line(VectorLayer::Hatch, [plot[0], yp], [plot[0] + pw, yp]);
        scene.text(
            VectorLayer::Text,
            [xp, plot[1] - 3.2],
            label(0, t),
            2.3,
            TextAnchor::Middle,
            false,
        );
        scene.text(
            VectorLayer::Text,
            [plot[0] - 1.2, yp - 0.75],
            label(1, t),
            2.3,
            TextAnchor::End,
            false,
        );
    }
    scene.path(
        VectorLayer::Table,
        vec![[plot[0], plot[1] + ph], plot, [plot[0] + pw, plot[1]]],
        false,
        false,
    );
    let series_points: Vec<Vec<Point>> = chart
        .series
        .iter()
        .map(|series| {
            series
                .points
                .iter()
                .filter(finite)
                .copied()
                .map(at)
                .collect()
        })
        .collect();
    for (index, (series, points)) in chart.series.iter().zip(&series_points).enumerate() {
        let series_label = if localized_spring && index == 0 && series.label == SPRING_TITLE {
            title.unwrap_or(SPRING_TITLE)
        } else {
            &series.label
        };
        let layer = [
            VectorLayer::Visible,
            VectorLayer::Hidden,
            VectorLayer::Center,
        ][index % 3];
        match chart.kind {
            DrawingChartKind::Line if points.len() == 1 && !series_label.is_empty() => {
                let [px, py] = points[0];
                scene.line(VectorLayer::Center, [px, plot[1]], [px, py]);
                scene.circle(VectorLayer::Visible, [px, py], 0.55, true);
                const STATION_SIZE: f64 = 2.8;
                let (position, anchor) = station_label_position(
                    [px, py],
                    &x_grid,
                    &y_grid,
                    text_width(series_label, STATION_SIZE),
                    STATION_SIZE,
                    &series_points,
                );
                scene.text(
                    VectorLayer::Text,
                    position,
                    series_label,
                    STATION_SIZE,
                    anchor,
                    false,
                );
            }
            DrawingChartKind::Line => scene.path(layer, points.clone(), false, false),
            DrawingChartKind::Scatter => {
                for &p in points {
                    scene.circle(layer, p, 0.7, index.is_multiple_of(2));
                }
            }
            DrawingChartKind::Bar => {
                let step = (pw / (points.len().max(2) * chart.series.len()) as f64 * 0.65).min(5.0);
                let offset = (index as f64 - (chart.series.len() - 1) as f64 * 0.5) * step;
                let base = at([lo[0], 0.0])[1];
                for &[px, py] in points {
                    scene.rect(
                        layer,
                        [px + offset - step * 0.43, base.min(py)],
                        [px + offset + step * 0.43, base.max(py)],
                    );
                }
            }
        }
    }
    if let Some(title) = title {
        scene.text(
            VectorLayer::Text,
            [x + w * 0.5, y + h - 3.0],
            title,
            3.2,
            TextAnchor::Middle,
            true,
        );
    }
    if let Some(x_label) = x_label {
        scene.text(
            VectorLayer::Text,
            [plot[0] + pw * 0.5, y + 0.5],
            x_label,
            2.6,
            TextAnchor::Middle,
            false,
        );
    }
    if let Some(y_label) = y_label {
        scene.rotated_text(
            VectorLayer::Text,
            [x + 1.5, plot[1] + ph * 0.5],
            y_label,
            2.6,
            TextAnchor::Middle,
            false,
            90.0,
        );
    }
    let legend: Vec<_> = chart
        .series
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            !s.label.is_empty() && (chart.kind != DrawingChartKind::Line || s.points.len() > 1)
        })
        .collect();
    if legend.len() >= 2 {
        let mut ly = plot[1] + ph - 3.0;
        for (i, series) in legend {
            let layer = [
                VectorLayer::Visible,
                VectorLayer::Hidden,
                VectorLayer::Center,
            ][i % 3];
            scene.line(layer, [plot[0] + 2.0, ly], [plot[0] + 7.0, ly]);
            scene.text(
                VectorLayer::Text,
                [plot[0] + 8.0, ly - 0.7],
                &series.label,
                2.3,
                TextAnchor::Start,
                false,
            );
            ly -= 3.4;
        }
    }
}
