//! Pure-Rust 2D `DXF` and `SVG` cross-section importers into [`StructuredSketch2D`].
//!
//! Supported 2D primitives are welded into closed planar loops, classified as
//! outer contours vs. inner holes via even-odd Jordan containment, and emitted as
//! semantic `CreateSketch` (+ optional `ExtrudeSketch`) command batches.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;

use cad_ir::{
    DimInput, FeatureBodyOp, NodeId, SketchEntity2D, SketchPlaneSpec, SketchProfileLoop,
    StructuredSketch2D,
};
use cad_stdlib::ProfileEntity2D;

use crate::{CreateSketch, ExtrudeSketch, SemanticCommand};

/// Supported 2D vector profile file formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileImportFormat {
    Dxf,
    Svg,
}

impl ProfileImportFormat {
    /// Infer format from a file path extension (`.dxf` / `.svg`).
    pub fn from_extension(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "dxf" => Some(Self::Dxf),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }
}

/// Options controlling 2D DXF/SVG cross-section import.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileImportOptions {
    /// Target datum plane for the imported 2D sketch.
    pub plane: SketchPlaneSpec,
    /// Optional DXF layer filter (case-insensitive). Ignored for SVG.
    pub layer_filter: Option<String>,
    /// Endpoint welding tolerance in millimetres when chaining open curves into closed loops.
    pub weld_tolerance_mm: f64,
    /// When true, translate the imported bounding-box center to `[0.0, 0.0]`.
    pub center_origin: bool,
}

impl Default for ProfileImportOptions {
    fn default() -> Self {
        Self {
            plane: SketchPlaneSpec::datum(cad_ir::DatumPlane::Xy),
            layer_filter: None,
            weld_tolerance_mm: 1.0e-2,
            center_origin: false,
        }
    }
}

/// Error returned when a 2D DXF/SVG cross section cannot be parsed or closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileImportError {
    message: String,
}

impl ProfileImportError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ProfileImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for ProfileImportError {}

#[derive(Debug, Clone)]
enum RawCurve {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        center: [f64; 2],
        start: [f64; 2],
        end: [f64; 2],
        ccw: bool,
    },
    Circle {
        center: [f64; 2],
        radius: f64,
    },
    Ellipse {
        center: [f64; 2],
        rx: f64,
        ry: f64,
    },
}

#[derive(Debug, Clone)]
enum OpenSeg {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        center: [f64; 2],
        start: [f64; 2],
        end: [f64; 2],
        ccw: bool,
    },
}

impl OpenSeg {
    fn start(&self) -> [f64; 2] {
        match *self {
            Self::Line { start, .. } | Self::Arc { start, .. } => start,
        }
    }

    fn end(&self) -> [f64; 2] {
        match *self {
            Self::Line { end, .. } | Self::Arc { end, .. } => end,
        }
    }

    fn reversed(&self) -> Self {
        match *self {
            Self::Line { start, end } => Self::Line {
                start: end,
                end: start,
            },
            Self::Arc {
                center,
                start,
                end,
                ccw,
            } => Self::Arc {
                center,
                start: end,
                end: start,
                ccw: !ccw,
            },
        }
    }

    fn set_start(&mut self, p: [f64; 2]) {
        match self {
            Self::Line { start, .. } | Self::Arc { start, .. } => *start = p,
        }
    }

    fn set_end(&mut self, p: [f64; 2]) {
        match self {
            Self::Line { end, .. } | Self::Arc { end, .. } => *end = p,
        }
    }
}

fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn round6(value: f64) -> f64 {
    (value * 1.0e6).round() / 1.0e6
}

fn pt(x: f64, y: f64) -> [f64; 2] {
    [round6(x), round6(y)]
}

/// Parse an ASCII DXF document (`LINE`, `CIRCLE`, `ARC`, `LWPOLYLINE`, `POLYLINE`/`VERTEX`)
/// into a [`StructuredSketch2D`], scaling by `$INSUNITS` into millimetres.
pub fn parse_dxf_to_sketch(
    dxf_text: &str,
    options: &ProfileImportOptions,
) -> Result<StructuredSketch2D, ProfileImportError> {
    let pairs = read_dxf_pairs(dxf_text);
    if pairs.is_empty() {
        return Err(ProfileImportError::new("DXF input is empty"));
    }
    let scale_mm = detect_dxf_insunits_scale(&pairs);
    let entities_slice = find_entities_section(&pairs).unwrap_or(&pairs);
    let layer_filter = options
        .layer_filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut raw_curves: Vec<RawCurve> = Vec::new();
    let mut records: Vec<(String, Vec<(i32, &str)>)> = Vec::new();
    let mut current_kind: Option<String> = None;
    let mut current_fields: Vec<(i32, &str)> = Vec::new();

    for &(code, val) in entities_slice {
        if code == 0 {
            if let Some(kind) = current_kind.take() {
                records.push((kind, std::mem::take(&mut current_fields)));
            }
            current_kind = Some(val.trim().to_ascii_uppercase());
        } else if current_kind.is_some() {
            current_fields.push((code, val.trim()));
        }
    }
    if let Some(kind) = current_kind {
        records.push((kind, current_fields));
    }

    let mut idx = 0usize;
    while idx < records.len() {
        let (kind, fields) = &records[idx];
        let layer_matches = match &layer_filter {
            None => true,
            Some(want) => field_str(fields, 8)
                .map(|got| got.to_ascii_lowercase() == *want)
                .unwrap_or(false),
        };
        match kind.as_str() {
            "LINE" if layer_matches => {
                if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                    field_f64(fields, 10),
                    field_f64(fields, 20),
                    field_f64(fields, 11),
                    field_f64(fields, 21),
                ) {
                    raw_curves.push(RawCurve::Line {
                        start: [x0 * scale_mm, y0 * scale_mm],
                        end: [x1 * scale_mm, y1 * scale_mm],
                    });
                }
            }
            "CIRCLE" if layer_matches => {
                if let (Some(cx), Some(cy), Some(r)) = (
                    field_f64(fields, 10),
                    field_f64(fields, 20),
                    field_f64(fields, 40),
                ) && r > 1.0e-7
                {
                    raw_curves.push(RawCurve::Circle {
                        center: [cx * scale_mm, cy * scale_mm],
                        radius: r * scale_mm,
                    });
                }
            }
            "ARC" if layer_matches => {
                if let (Some(cx), Some(cy), Some(r), Some(a0_deg), Some(a1_deg)) = (
                    field_f64(fields, 10),
                    field_f64(fields, 20),
                    field_f64(fields, 40),
                    field_f64(fields, 50),
                    field_f64(fields, 51),
                ) && r > 1.0e-7
                {
                    let c = [cx * scale_mm, cy * scale_mm];
                    let rad = r * scale_mm;
                    let a0 = a0_deg.to_radians();
                    let a1 = a1_deg.to_radians();
                    let sweep = (a1_deg - a0_deg).rem_euclid(360.0);
                    if sweep < 1.0e-4 || (360.0 - sweep).abs() < 1.0e-4 {
                        raw_curves.push(RawCurve::Circle {
                            center: c,
                            radius: rad,
                        });
                    } else {
                        raw_curves.push(RawCurve::Arc {
                            center: c,
                            start: [c[0] + rad * a0.cos(), c[1] + rad * a0.sin()],
                            end: [c[0] + rad * a1.cos(), c[1] + rad * a1.sin()],
                            ccw: true,
                        });
                    }
                }
            }
            "LWPOLYLINE" if layer_matches => {
                let flags = field_i32(fields, 70).unwrap_or(0);
                let closed = (flags & 1) != 0;
                let mut verts: Vec<([f64; 2], f64)> = Vec::new();
                let mut cur_x: Option<f64> = None;
                let mut cur_y: Option<f64> = None;
                let mut cur_b: f64 = 0.0;
                for &(code, val) in fields {
                    match code {
                        10 => {
                            if let (Some(x), Some(y)) = (cur_x.take(), cur_y.take()) {
                                verts.push(([x * scale_mm, y * scale_mm], cur_b));
                                cur_b = 0.0;
                            }
                            cur_x = val.parse::<f64>().ok();
                        }
                        20 => cur_y = val.parse::<f64>().ok(),
                        42 => cur_b = val.parse::<f64>().unwrap_or(0.0),
                        _ => {}
                    }
                }
                if let (Some(x), Some(y)) = (cur_x, cur_y) {
                    verts.push(([x * scale_mm, y * scale_mm], cur_b));
                }
                push_bulge_polyline(&verts, closed, &mut raw_curves);
            }
            "POLYLINE" => {
                let flags = field_i32(fields, 70).unwrap_or(0);
                let closed = (flags & 1) != 0;
                let mut verts: Vec<([f64; 2], f64)> = Vec::new();
                idx += 1;
                while idx < records.len() && records[idx].0 != "SEQEND" {
                    if records[idx].0 == "VERTEX" {
                        let vfields = &records[idx].1;
                        if let (Some(x), Some(y)) = (field_f64(vfields, 10), field_f64(vfields, 20))
                        {
                            let b = field_f64(vfields, 42).unwrap_or(0.0);
                            verts.push(([x * scale_mm, y * scale_mm], b));
                        }
                    }
                    idx += 1;
                }
                if layer_matches {
                    push_bulge_polyline(&verts, closed, &mut raw_curves);
                }
            }
            _ => {}
        }
        idx += 1;
    }

    if raw_curves.is_empty() {
        return Err(ProfileImportError::new(
            "DXF contained no supported 2D profile entities (LINE/CIRCLE/ARC/LWPOLYLINE/POLYLINE)",
        ));
    }
    assemble_sketch(raw_curves, options)
}

fn read_dxf_pairs(text: &str) -> Vec<(i32, &str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut pairs = Vec::with_capacity(lines.len() / 2);
    let mut i = 0usize;
    while i + 1 < lines.len() {
        if let Ok(code) = lines[i].trim().parse::<i32>() {
            pairs.push((code, lines[i + 1]));
        }
        i += 2;
    }
    pairs
}

fn detect_dxf_insunits_scale(pairs: &[(i32, &str)]) -> f64 {
    for i in 0..pairs.len() {
        if pairs[i].0 == 9 && pairs[i].1.trim().eq_ignore_ascii_case("$INSUNITS") {
            for j in (i + 1)..pairs.len().min(i + 4) {
                if pairs[j].0 == 70
                    && let Ok(code) = pairs[j].1.trim().parse::<i32>()
                {
                    return match code {
                        1 => 25.4,   // Inches
                        2 => 304.8,  // Feet
                        4 => 1.0,    // Millimetres
                        5 => 10.0,   // Centimetres
                        6 => 1000.0, // Metres
                        _ => 1.0,
                    };
                }
            }
        }
    }
    1.0
}

fn find_entities_section<'a>(pairs: &'a [(i32, &'a str)]) -> Option<&'a [(i32, &'a str)]> {
    let mut i = 0usize;
    while i + 1 < pairs.len() {
        if pairs[i].0 == 0
            && pairs[i].1.trim().eq_ignore_ascii_case("SECTION")
            && pairs[i + 1].0 == 2
            && pairs[i + 1].1.trim().eq_ignore_ascii_case("ENTITIES")
        {
            let start = i + 2;
            let mut end = start;
            while end < pairs.len() {
                if pairs[end].0 == 0 && pairs[end].1.trim().eq_ignore_ascii_case("ENDSEC") {
                    break;
                }
                end += 1;
            }
            return Some(&pairs[start..end]);
        }
        i += 1;
    }
    None
}

fn field_str<'a>(fields: &'a [(i32, &'a str)], code: i32) -> Option<&'a str> {
    fields.iter().find(|&&(c, _)| c == code).map(|&(_, v)| v)
}

fn field_f64(fields: &[(i32, &str)], code: i32) -> Option<f64> {
    field_str(fields, code)?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

fn field_i32(fields: &[(i32, &str)], code: i32) -> Option<i32> {
    field_str(fields, code)?.parse::<i32>().ok()
}

fn segment_from_bulge(p0: [f64; 2], p1: [f64; 2], bulge: f64) -> Option<RawCurve> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let chord = dx.hypot(dy);
    if chord <= 1.0e-7 {
        return None;
    }
    if bulge.abs() <= 1.0e-7 {
        return Some(RawCurve::Line { start: p0, end: p1 });
    }
    let nx = -dy / chord;
    let ny = dx / chord;
    let signed_h = chord * (1.0 - bulge * bulge) / (4.0 * bulge);
    let mx = 0.5 * (p0[0] + p1[0]);
    let my = 0.5 * (p0[1] + p1[1]);
    Some(RawCurve::Arc {
        center: [mx + nx * signed_h, my + ny * signed_h],
        start: p0,
        end: p1,
        ccw: bulge > 0.0,
    })
}

fn push_bulge_polyline(verts: &[([f64; 2], f64)], closed: bool, out: &mut Vec<RawCurve>) {
    if verts.len() < 2 {
        return;
    }
    let edge_count = if closed { verts.len() } else { verts.len() - 1 };
    for i in 0..edge_count {
        let (p0, bulge) = verts[i];
        let (p1, _) = verts[(i + 1) % verts.len()];
        if let Some(seg) = segment_from_bulge(p0, p1, bulge) {
            out.push(seg);
        }
    }
}

/// Parse an SVG document (`<path>`, `<rect>`, `<circle>`, `<ellipse>`, `<polygon>`,
/// `<polyline>`, `<line>`, and nested `<g transform="...">`) into a
/// [`StructuredSketch2D`] in millimetres (`+Y` pointing upward).
pub fn parse_svg_to_sketch(
    svg_text: &str,
    options: &ProfileImportOptions,
) -> Result<StructuredSketch2D, ProfileImportError> {
    let elements = scan_svg_elements(svg_text)?;
    let (scale_mm, flip_ref_y) = detect_svg_scale_and_height(&elements);
    let mut transform_stack: Vec<[f64; 6]> = vec![[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]];
    let mut raw_curves: Vec<RawCurve> = Vec::new();

    for elem in &elements {
        match elem.kind {
            SvgTokenKind::CloseGroup => {
                if transform_stack.len() > 1 {
                    transform_stack.pop();
                }
            }
            SvgTokenKind::OpenGroup => {
                let local = elem
                    .attr("transform")
                    .map(parse_svg_transform)
                    .unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
                let top = *transform_stack.last().unwrap();
                transform_stack.push(mul_mat2x3(top, local));
            }
            SvgTokenKind::Shape => {
                let parent = *transform_stack.last().unwrap();
                let local = elem
                    .attr("transform")
                    .map(parse_svg_transform)
                    .unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
                let xform = mul_mat2x3(parent, local);
                let map_pt = |p: [f64; 2]| -> [f64; 2] {
                    let tp = apply_mat2x3(xform, p);
                    [tp[0] * scale_mm, (flip_ref_y - tp[1]) * scale_mm]
                };
                // Y-flip inverts determinant sign; include transform parity.
                let det = xform[0] * xform[3] - xform[1] * xform[2];
                let flipped = det > 0.0;

                match elem.tag.as_str() {
                    "rect" => parse_svg_rect(elem, &map_pt, xform, flipped, scale_mm, &mut raw_curves),
                    "circle" => {
                        if let Some(r) = elem.attr_f64("r")
                            && r > 1.0e-7
                        {
                            let cx = elem.attr_f64("cx").unwrap_or(0.0);
                            let cy = elem.attr_f64("cy").unwrap_or(0.0);
                            let (sx, sy) = mat_axis_scales(xform);
                            if (sx - sy).abs() <= 1.0e-4 {
                                raw_curves.push(RawCurve::Circle {
                                    center: map_pt([cx, cy]),
                                    radius: r * sx * scale_mm,
                                });
                            } else {
                                raw_curves.push(RawCurve::Ellipse {
                                    center: map_pt([cx, cy]),
                                    rx: r * sx * scale_mm,
                                    ry: r * sy * scale_mm,
                                });
                            }
                        }
                    }
                    "ellipse" => {
                        if let (Some(rx), Some(ry)) = (elem.attr_f64("rx"), elem.attr_f64("ry"))
                            && rx > 1.0e-7
                            && ry > 1.0e-7
                        {
                            let cx = elem.attr_f64("cx").unwrap_or(0.0);
                            let cy = elem.attr_f64("cy").unwrap_or(0.0);
                            let (sx, sy) = mat_axis_scales(xform);
                            raw_curves.push(RawCurve::Ellipse {
                                center: map_pt([cx, cy]),
                                rx: rx * sx * scale_mm,
                                ry: ry * sy * scale_mm,
                            });
                        }
                    }
                    "line" => {
                        let x1 = elem.attr_f64("x1").unwrap_or(0.0);
                        let y1 = elem.attr_f64("y1").unwrap_or(0.0);
                        let x2 = elem.attr_f64("x2").unwrap_or(0.0);
                        let y2 = elem.attr_f64("y2").unwrap_or(0.0);
                        raw_curves.push(RawCurve::Line {
                            start: map_pt([x1, y1]),
                            end: map_pt([x2, y2]),
                        });
                    }
                    "polygon" | "polyline" => {
                        if let Some(pts_str) = elem.attr("points") {
                            let nums = parse_number_list(pts_str);
                            let pts: Vec<[f64; 2]> = nums
                                .chunks_exact(2)
                                .map(|c| map_pt([c[0], c[1]]))
                                .collect();
                            let closed = elem.tag == "polygon";
                            let edge_count = if closed { pts.len() } else { pts.len().saturating_sub(1) };
                            for i in 0..edge_count {
                                let a = pts[i];
                                let b = pts[(i + 1) % pts.len()];
                                if dist2(a, b) > 1.0e-7 {
                                    raw_curves.push(RawCurve::Line { start: a, end: b });
                                }
                            }
                        }
                    }
                    "path" => {
                        if let Some(d) = elem.attr("d") {
                            parse_svg_path(d, &map_pt, xform, flipped, scale_mm, &mut raw_curves)?;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if raw_curves.is_empty() {
        return Err(ProfileImportError::new(
            "SVG contained no supported 2D profile geometry (<path>/<rect>/<circle>/<ellipse>/<polygon>)",
        ));
    }
    assemble_sketch(raw_curves, options)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SvgTokenKind {
    OpenGroup,
    CloseGroup,
    Shape,
}

#[derive(Debug, Clone)]
struct SvgElement {
    kind: SvgTokenKind,
    tag: String,
    attrs: Vec<(String, String)>,
}

impl SvgElement {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn attr_f64(&self, name: &str) -> Option<f64> {
        parse_css_length(self.attr(name)?).map(|(v, _)| v)
    }
}

fn scan_svg_elements(svg: &str) -> Result<Vec<SvgElement>, ProfileImportError> {
    if !svg.contains('<') {
        return Err(ProfileImportError::new("SVG input is not valid XML markup"));
    }
    let bytes = svg.as_bytes();
    let mut elements = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if svg[i..].starts_with("<!--") {
            i = svg[i + 4..].find("-->").map(|p| i + 4 + p + 3).unwrap_or(bytes.len());
            continue;
        }
        if svg[i..].starts_with("<?") || svg[i..].starts_with("<!") {
            i = svg[i + 2..].find('>').map(|p| i + 2 + p + 1).unwrap_or(bytes.len());
            continue;
        }
        let Some(rel_end) = find_tag_end(&svg[i + 1..]) else {
            return Err(ProfileImportError::new("unterminated XML tag in SVG"));
        };
        let raw_tag = svg[i + 1..i + 1 + rel_end].trim();
        i += 1 + rel_end + 1;
        if let Some(closing) = raw_tag.strip_prefix('/') {
            let tag = closing.trim().to_ascii_lowercase();
            if tag == "g" {
                elements.push(SvgElement {
                    kind: SvgTokenKind::CloseGroup,
                    tag,
                    attrs: Vec::new(),
                });
            }
            continue;
        }
        let self_closing = raw_tag.ends_with('/');
        let body = raw_tag.trim_end_matches('/').trim();
        let mut parts = body.splitn(2, char::is_whitespace);
        let tag = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("");
        let attrs = parse_xml_attrs(rest);
        if tag == "g" && !self_closing {
            elements.push(SvgElement {
                kind: SvgTokenKind::OpenGroup,
                tag,
                attrs,
            });
        } else {
            elements.push(SvgElement {
                kind: SvgTokenKind::Shape,
                tag,
                attrs,
            });
        }
    }
    Ok(elements)
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in s.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

fn parse_xml_attrs(mut s: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    while !s.is_empty() {
        s = s.trim_start();
        if s.is_empty() {
            break;
        }
        let Some(eq) = s.find('=') else { break };
        let key = s[..eq].trim().to_owned();
        s = s[eq + 1..].trim_start();
        let quote = match s.as_bytes().first() {
            Some(&b'"') => '"',
            Some(&b'\'') => '\'',
            _ => break,
        };
        s = &s[1..];
        let Some(end_q) = s.find(quote) else { break };
        let val = s[..end_q].to_owned();
        attrs.push((key, val));
        s = &s[end_q + 1..];
    }
    attrs
}

fn parse_css_length(raw: &str) -> Option<(f64, &str)> {
    let trimmed = raw.trim();
    let split_idx = trimmed
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E'))
        .unwrap_or(trimmed.len());
    let num = trimmed[..split_idx].parse::<f64>().ok()?;
    let unit = trimmed[split_idx..].trim();
    Some((num, unit))
}

fn unit_to_mm(unit: &str) -> Option<f64> {
    match unit.to_ascii_lowercase().as_str() {
        "mm" => Some(1.0),
        "cm" => Some(10.0),
        "in" => Some(25.4),
        "pt" => Some(25.4 / 72.0),
        "pc" => Some(25.4 / 6.0),
        "px" => Some(25.4 / 96.0),
        _ => None,
    }
}

fn detect_svg_scale_and_height(elements: &[SvgElement]) -> (f64, f64) {
    let Some(svg_root) = elements.iter().find(|e| e.tag == "svg") else {
        return (1.0, 0.0);
    };
    let vb: Option<[f64; 4]> = svg_root.attr("viewBox").and_then(|s| {
        let n = parse_number_list(s);
        (n.len() == 4).then(|| [n[0], n[1], n[2], n[3]])
    });
    let width_attr = svg_root.attr("width").and_then(parse_css_length);
    let height_attr = svg_root.attr("height").and_then(parse_css_length);

    let scale_mm = match (vb, width_attr, height_attr) {
        (Some([_, _, vb_w, _]), Some((w, unit)), _) if vb_w > 0.0 => {
            let w_mm = w * unit_to_mm(unit).unwrap_or(1.0);
            w_mm / vb_w
        }
        (Some([_, _, _, vb_h]), _, Some((h, unit))) if vb_h > 0.0 => {
            let h_mm = h * unit_to_mm(unit).unwrap_or(1.0);
            h_mm / vb_h
        }
        (None, Some((_, unit)), _) => unit_to_mm(unit).unwrap_or(1.0),
        _ => 1.0,
    };
    let flip_ref_y = match (vb, height_attr) {
        (Some([_, min_y, _, h]), _) => min_y + h,
        (None, Some((h, _))) => h,
        _ => 0.0,
    };
    (scale_mm, flip_ref_y)
}

fn mul_mat2x3(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

fn apply_mat2x3(m: [f64; 6], p: [f64; 2]) -> [f64; 2] {
    [
        m[0] * p[0] + m[2] * p[1] + m[4],
        m[1] * p[0] + m[3] * p[1] + m[5],
    ]
}

fn mat_axis_scales(m: [f64; 6]) -> (f64, f64) {
    (m[0].hypot(m[1]), m[2].hypot(m[3]))
}

fn parse_svg_transform(raw: &str) -> [f64; 6] {
    let mut acc = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut rest = raw;
    while let Some(open) = rest.find('(') {
        let op = rest[..open].trim().to_ascii_lowercase();
        let after = &rest[open + 1..];
        let Some(close) = after.find(')') else { break };
        let args = parse_number_list(&after[..close]);
        let m = match op.as_str() {
            "translate" => {
                let tx = args.first().copied().unwrap_or(0.0);
                let ty = args.get(1).copied().unwrap_or(0.0);
                [1.0, 0.0, 0.0, 1.0, tx, ty]
            }
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                [sx, 0.0, 0.0, sy, 0.0, 0.0]
            }
            "rotate" => {
                let deg = args.first().copied().unwrap_or(0.0).to_radians();
                let (s, c) = deg.sin_cos();
                let cx = args.get(1).copied().unwrap_or(0.0);
                let cy = args.get(2).copied().unwrap_or(0.0);
                let mut r = [c, s, -s, c, 0.0, 0.0];
                if cx != 0.0 || cy != 0.0 {
                    r = mul_mat2x3(
                        [1.0, 0.0, 0.0, 1.0, cx, cy],
                        mul_mat2x3(r, [1.0, 0.0, 0.0, 1.0, -cx, -cy]),
                    );
                }
                r
            }
            "matrix" if args.len() == 6 => {
                [args[0], args[1], args[2], args[3], args[4], args[5]]
            }
            _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        };
        acc = mul_mat2x3(acc, m);
        rest = &after[close + 1..];
    }
    acc
}

fn parse_number_list(s: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        if bytes[i] == b'+' || bytes[i] == b'-' {
            i += 1;
        }
        let mut seen_dot = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                i += 1;
            } else if b == b'.' && !seen_dot {
                seen_dot = true;
                i += 1;
            } else if (b == b'e' || b == b'E') && i > start {
                i += 1;
                if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
            } else {
                break;
            }
        }
        if i > start
            && let Ok(val) = s[start..i].parse::<f64>()
            && val.is_finite()
        {
            out.push(val);
        } else if i == start {
            i += 1;
        }
    }
    out
}

fn parse_svg_rect(
    elem: &SvgElement,
    map_pt: &dyn Fn([f64; 2]) -> [f64; 2],
    xform: [f64; 6],
    flipped: bool,
    scale_mm: f64,
    out: &mut Vec<RawCurve>,
) {
    let Some(w) = elem.attr_f64("width") else { return };
    let Some(h) = elem.attr_f64("height") else { return };
    if w <= 1.0e-7 || h <= 1.0e-7 {
        return;
    }
    let x = elem.attr_f64("x").unwrap_or(0.0);
    let y = elem.attr_f64("y").unwrap_or(0.0);
    let mut rx = elem.attr_f64("rx").unwrap_or(0.0);
    let mut ry = elem.attr_f64("ry").unwrap_or(rx);
    if rx == 0.0 && ry > 0.0 {
        rx = ry;
    }
    rx = rx.min(0.5 * w).max(0.0);
    ry = ry.min(0.5 * h).max(0.0);
    let (sx, sy) = mat_axis_scales(xform);
    if rx > 1.0e-6 && (rx * sx - ry * sy).abs() <= 1.0e-4 * scale_mm.max(1.0) {
        let r = rx;
        let corners = [
            ([x + r, y], [x + w - r, y], [x + w - r, y + r], [x + w, y + r]),
            ([x + w, y + r], [x + w, y + h - r], [x + w - r, y + h - r], [x + w - r, y + h]),
            ([x + w - r, y + h], [x + r, y + h], [x + r, y + h - r], [x, y + h - r]),
            ([x, y + h - r], [x, y + r], [x + r, y + r], [x + r, y]),
        ];
        for (l0, l1, c, a1) in corners {
            let p0 = map_pt(l0);
            let p1 = map_pt(l1);
            if dist2(p0, p1) > 1.0e-7 {
                out.push(RawCurve::Line { start: p0, end: p1 });
            }
            out.push(RawCurve::Arc {
                center: map_pt(c),
                start: p1,
                end: map_pt(a1),
                ccw: !flipped,
            });
        }
    } else {
        let p = [
            map_pt([x, y]),
            map_pt([x + w, y]),
            map_pt([x + w, y + h]),
            map_pt([x, y + h]),
        ];
        for i in 0..4 {
            out.push(RawCurve::Line {
                start: p[i],
                end: p[(i + 1) % 4],
            });
        }
    }
}

fn parse_svg_path(
    d: &str,
    map_pt: &dyn Fn([f64; 2]) -> [f64; 2],
    xform: [f64; 6],
    flipped: bool,
    scale_mm: f64,
    out: &mut Vec<RawCurve>,
) -> Result<(), ProfileImportError> {
    let mut cur = [0.0_f64, 0.0_f64];
    let mut sub_start = [0.0_f64, 0.0_f64];
    let mut last_ctrl: Option<[f64; 2]> = None;
    let mut last_cmd = ' ';

    let bytes = d.as_bytes();
    let mut i = 0usize;
    let skip_sep = |idx: &mut usize| {
        while *idx < bytes.len() && (bytes[*idx].is_ascii_whitespace() || bytes[*idx] == b',') {
            *idx += 1;
        }
    };
    let read_num = |idx: &mut usize| -> Option<f64> {
        skip_sep(idx);
        if *idx >= bytes.len() || bytes[*idx].is_ascii_alphabetic() {
            return None;
        }
        let slice = &d[*idx..];
        let mut consumed = 0usize;
        let sb = slice.as_bytes();
        if sb[0] == b'+' || sb[0] == b'-' {
            consumed += 1;
        }
        let mut dot = false;
        while consumed < sb.len() {
            let b = sb[consumed];
            if b.is_ascii_digit() {
                consumed += 1;
            } else if b == b'.' && !dot {
                dot = true;
                consumed += 1;
            } else if (b == b'e' || b == b'E') && consumed > 0 {
                consumed += 1;
                if consumed < sb.len() && (sb[consumed] == b'+' || sb[consumed] == b'-') {
                    consumed += 1;
                }
            } else {
                break;
            }
        }
        let val = slice[..consumed].parse::<f64>().ok()?;
        *idx += consumed;
        Some(val)
    };
    let read_flag = |idx: &mut usize| -> Option<bool> {
        skip_sep(idx);
        match bytes.get(*idx) {
            Some(b'0') => {
                *idx += 1;
                Some(false)
            }
            Some(b'1') => {
                *idx += 1;
                Some(true)
            }
            _ => None,
        }
    };

    let (sx, sy) = mat_axis_scales(xform);
    let mut active_cmd = None::<char>;

    while i < bytes.len() {
        skip_sep(&mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            active_cmd = Some(bytes[i] as char);
            i += 1;
        }
        let Some(cmd) = active_cmd else {
            return Err(ProfileImportError::new("invalid SVG path data before first command"));
        };
        let is_rel = cmd.is_ascii_lowercase();
        let up = cmd.to_ascii_uppercase();
        let abs = |x: f64, y: f64, cur: [f64; 2]| -> [f64; 2] {
            if is_rel { [cur[0] + x, cur[1] + y] } else { [x, y] }
        };

        match up {
            'M' => {
                let (Some(x), Some(y)) = (read_num(&mut i), read_num(&mut i)) else {
                    return Err(ProfileImportError::new("SVG path 'M' missing coordinates"));
                };
                cur = abs(x, y, cur);
                sub_start = cur;
                last_ctrl = None;
                active_cmd = Some(if is_rel { 'l' } else { 'L' });
            }
            'L' => {
                let Some(x) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let y = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'L' missing y"))?;
                let next = abs(x, y, cur);
                if dist2(cur, next) > 1.0e-7 {
                    out.push(RawCurve::Line {
                        start: map_pt(cur),
                        end: map_pt(next),
                    });
                }
                cur = next;
                last_ctrl = None;
            }
            'H' => {
                let Some(x) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let next = [if is_rel { cur[0] + x } else { x }, cur[1]];
                if dist2(cur, next) > 1.0e-7 {
                    out.push(RawCurve::Line {
                        start: map_pt(cur),
                        end: map_pt(next),
                    });
                }
                cur = next;
                last_ctrl = None;
            }
            'V' => {
                let Some(y) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let next = [cur[0], if is_rel { cur[1] + y } else { y }];
                if dist2(cur, next) > 1.0e-7 {
                    out.push(RawCurve::Line {
                        start: map_pt(cur),
                        end: map_pt(next),
                    });
                }
                cur = next;
                last_ctrl = None;
            }
            'C' => {
                let Some(x1) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let y1 = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'C' missing y1"))?;
                let x2 = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'C' missing x2"))?;
                let y2 = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'C' missing y2"))?;
                let x = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'C' missing x"))?;
                let y = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'C' missing y"))?;
                let c1 = abs(x1, y1, cur);
                let c2 = abs(x2, y2, cur);
                let end = abs(x, y, cur);
                push_cubic_chords(cur, c1, c2, end, map_pt, out);
                cur = end;
                last_ctrl = Some(c2);
            }
            'S' => {
                let Some(x2) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let y2 = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'S' missing y2"))?;
                let x = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'S' missing x"))?;
                let y = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'S' missing y"))?;
                let c1 = match (last_cmd.to_ascii_uppercase(), last_ctrl) {
                    ('C' | 'S', Some(prev)) => [2.0 * cur[0] - prev[0], 2.0 * cur[1] - prev[1]],
                    _ => cur,
                };
                let c2 = abs(x2, y2, cur);
                let end = abs(x, y, cur);
                push_cubic_chords(cur, c1, c2, end, map_pt, out);
                cur = end;
                last_ctrl = Some(c2);
            }
            'Q' => {
                let Some(x1) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let y1 = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'Q' missing y1"))?;
                let x = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'Q' missing x"))?;
                let y = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'Q' missing y"))?;
                let c1 = abs(x1, y1, cur);
                let end = abs(x, y, cur);
                push_quad_chords(cur, c1, end, map_pt, out);
                cur = end;
                last_ctrl = Some(c1);
            }
            'T' => {
                let Some(x) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let y = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'T' missing y"))?;
                let c1 = match (last_cmd.to_ascii_uppercase(), last_ctrl) {
                    ('Q' | 'T', Some(prev)) => [2.0 * cur[0] - prev[0], 2.0 * cur[1] - prev[1]],
                    _ => cur,
                };
                let end = abs(x, y, cur);
                push_quad_chords(cur, c1, end, map_pt, out);
                cur = end;
                last_ctrl = Some(c1);
            }
            'A' => {
                let Some(rx) = read_num(&mut i) else {
                    active_cmd = None;
                    continue;
                };
                let ry = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'A' missing ry"))?;
                let rot = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'A' missing rot"))?;
                let large_arc = read_flag(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'A' missing large_arc"))?;
                let sweep = read_flag(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'A' missing sweep"))?;
                let x = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'A' missing x"))?;
                let y = read_num(&mut i).ok_or_else(|| ProfileImportError::new("SVG 'A' missing y"))?;
                let end = abs(x, y, cur);
                if dist2(cur, end) > 1.0e-7 {
                    let (center, start_theta, dtheta, eff_rx, eff_ry) =
                        svg_arc_center(cur, end, rx, ry, rot, large_arc, sweep);
                    if (eff_rx * sx - eff_ry * sy).abs() <= 1.0e-3 * scale_mm.max(1.0)
                        && (sx - sy).abs() <= 1.0e-4
                    {
                        let ccw_svg = dtheta > 0.0;
                        out.push(RawCurve::Arc {
                            center: map_pt(center),
                            start: map_pt(cur),
                            end: map_pt(end),
                            ccw: if flipped { !ccw_svg } else { ccw_svg },
                        });
                    } else {
                        let steps = 16;
                        let rot_r = rot.to_radians();
                        let (sr, cr) = rot_r.sin_cos();
                        let mut prev_p = map_pt(cur);
                        for s in 1..=steps {
                            let th = start_theta + dtheta * (s as f64) / (steps as f64);
                            let lx = eff_rx * th.cos();
                            let ly = eff_ry * th.sin();
                            let world = map_pt([center[0] + cr * lx - sr * ly, center[1] + sr * lx + cr * ly]);
                            if dist2(prev_p, world) > 1.0e-7 {
                                out.push(RawCurve::Line {
                                    start: prev_p,
                                    end: world,
                                });
                            }
                            prev_p = world;
                        }
                    }
                }
                cur = end;
                last_ctrl = None;
            }
            'Z' => {
                if dist2(cur, sub_start) > 1.0e-7 {
                    out.push(RawCurve::Line {
                        start: map_pt(cur),
                        end: map_pt(sub_start),
                    });
                }
                cur = sub_start;
                last_ctrl = None;
                active_cmd = None;
            }
            _ => {
                return Err(ProfileImportError::new(format!(
                    "unsupported SVG path command `{cmd}`"
                )));
            }
        }
        last_cmd = cmd;
    }
    Ok(())
}

fn push_cubic_chords(
    p0: [f64; 2],
    p1: [f64; 2],
    p2: [f64; 2],
    p3: [f64; 2],
    map_pt: &dyn Fn([f64; 2]) -> [f64; 2],
    out: &mut Vec<RawCurve>,
) {
    let steps = 12usize;
    let mut prev = map_pt(p0);
    for s in 1..=steps {
        let t = (s as f64) / (steps as f64);
        let u = 1.0 - t;
        let x = u * u * u * p0[0] + 3.0 * u * u * t * p1[0] + 3.0 * u * t * t * p2[0] + t * t * t * p3[0];
        let y = u * u * u * p0[1] + 3.0 * u * u * t * p1[1] + 3.0 * u * t * t * p2[1] + t * t * t * p3[1];
        let next = map_pt([x, y]);
        if dist2(prev, next) > 1.0e-7 {
            out.push(RawCurve::Line {
                start: prev,
                end: next,
            });
            prev = next;
        }
    }
}

fn push_quad_chords(
    p0: [f64; 2],
    p1: [f64; 2],
    p2: [f64; 2],
    map_pt: &dyn Fn([f64; 2]) -> [f64; 2],
    out: &mut Vec<RawCurve>,
) {
    let steps = 10usize;
    let mut prev = map_pt(p0);
    for s in 1..=steps {
        let t = (s as f64) / (steps as f64);
        let u = 1.0 - t;
        let x = u * u * p0[0] + 2.0 * u * t * p1[0] + t * t * p2[0];
        let y = u * u * p0[1] + 2.0 * u * t * p1[1] + t * t * p2[1];
        let next = map_pt([x, y]);
        if dist2(prev, next) > 1.0e-7 {
            out.push(RawCurve::Line {
                start: prev,
                end: next,
            });
            prev = next;
        }
    }
}

fn svg_arc_center(
    p0: [f64; 2],
    p1: [f64; 2],
    rx_in: f64,
    ry_in: f64,
    phi_deg: f64,
    large_arc: bool,
    sweep: bool,
) -> ([f64; 2], f64, f64, f64, f64) {
    let mut rx = rx_in.abs().max(1.0e-6);
    let mut ry = ry_in.abs().max(1.0e-6);
    let phi = phi_deg.to_radians();
    let (s_phi, c_phi) = phi.sin_cos();
    let dx2 = 0.5 * (p0[0] - p1[0]);
    let dy2 = 0.5 * (p0[1] - p1[1]);
    let x1p = c_phi * dx2 + s_phi * dy2;
    let y1p = -s_phi * dx2 + c_phi * dy2;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let root = lambda.sqrt();
        rx *= root;
        ry *= root;
    }
    let num = (rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p).max(0.0);
    let den = (rx * rx * y1p * y1p + ry * ry * x1p * x1p).max(1.0e-18);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let factor = sign * (num / den).sqrt();
    let cxp = factor * (rx * y1p / ry);
    let cyp = factor * (-ry * x1p / rx);
    let cx = c_phi * cxp - s_phi * cyp + 0.5 * (p0[0] + p1[0]);
    let cy = s_phi * cxp + c_phi * cyp + 0.5 * (p0[1] + p1[1]);

    let vec_angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
        let dot = ux * vx + uy * vy;
        let cross = ux * vy - uy * vx;
        cross.atan2(dot)
    };
    let u = [(x1p - cxp) / rx, (y1p - cyp) / ry];
    let v = [(-x1p - cxp) / rx, (-y1p - cyp) / ry];
    let theta1 = vec_angle(1.0, 0.0, u[0], u[1]);
    let mut dtheta = vec_angle(u[0], u[1], v[0], v[1]);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f64::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f64::consts::TAU;
    }
    ([cx, cy], theta1, dtheta, rx, ry)
}

fn assemble_sketch(
    mut curves: Vec<RawCurve>,
    options: &ProfileImportOptions,
) -> Result<StructuredSketch2D, ProfileImportError> {
    if options.center_origin {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut include = |p: [f64; 2]| {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        };
        for curve in &curves {
            match *curve {
                RawCurve::Line { start, end } => {
                    include(start);
                    include(end);
                }
                RawCurve::Arc { start, end, .. } => {
                    include(start);
                    include(end);
                }
                RawCurve::Circle { center, radius } => {
                    include([center[0] - radius, center[1] - radius]);
                    include([center[0] + radius, center[1] + radius]);
                }
                RawCurve::Ellipse { center, rx, ry } => {
                    include([center[0] - rx, center[1] - ry]);
                    include([center[0] + rx, center[1] + ry]);
                }
            }
        }
        let cx = 0.5 * (min_x + max_x);
        let cy = 0.5 * (min_y + max_y);
        for curve in &mut curves {
            match curve {
                RawCurve::Line { start, end } => {
                    start[0] -= cx;
                    start[1] -= cy;
                    end[0] -= cx;
                    end[1] -= cy;
                }
                RawCurve::Arc { center, start, end, .. } => {
                    center[0] -= cx;
                    center[1] -= cy;
                    start[0] -= cx;
                    start[1] -= cy;
                    end[0] -= cx;
                    end[1] -= cy;
                }
                RawCurve::Circle { center, .. } | RawCurve::Ellipse { center, .. } => {
                    center[0] -= cx;
                    center[1] -= cy;
                }
            }
        }
    }

    let weld_tol = options.weld_tolerance_mm.max(1.0e-5);
    let mut closed_loops: Vec<(Vec<SketchEntity2D>, Vec<[f64; 2]>)> = Vec::new();
    let mut open_segs: Vec<OpenSeg> = Vec::new();
    let mut next_id = 0usize;

    for curve in curves {
        match curve {
            RawCurve::Circle { center, radius } => {
                let id = format!("imp_c_{next_id}");
                next_id += 1;
                let mut poly = Vec::with_capacity(48);
                for k in 0..48 {
                    let th = std::f64::consts::TAU * (k as f64) / 48.0;
                    poly.push([center[0] + radius * th.cos(), center[1] + radius * th.sin()]);
                }
                closed_loops.push((
                    vec![SketchEntity2D::Circle {
                        id,
                        center_mm: pt(center[0], center[1]),
                        radius_mm: round6(radius),
                        construction: false,
                    }],
                    poly,
                ));
            }
            RawCurve::Ellipse { center, rx, ry } => {
                let id = format!("imp_e_{next_id}");
                next_id += 1;
                let mut poly = Vec::with_capacity(48);
                for k in 0..48 {
                    let th = std::f64::consts::TAU * (k as f64) / 48.0;
                    poly.push([center[0] + rx * th.cos(), center[1] + ry * th.sin()]);
                }
                closed_loops.push((
                    vec![SketchEntity2D::Ellipse {
                        id,
                        center_mm: pt(center[0], center[1]),
                        rx_mm: round6(rx),
                        ry_mm: round6(ry),
                        rotation_deg: 0.0,
                        start_angle_deg: None,
                        end_angle_deg: None,
                        segments: Some(48),
                        construction: false,
                    }],
                    poly,
                ));
            }
            RawCurve::Line { start, end } if dist2(start, end) > 1.0e-7 => {
                open_segs.push(OpenSeg::Line { start, end });
            }
            RawCurve::Arc {
                center,
                start,
                end,
                ccw,
            } if dist2(start, end) > 1.0e-7 => {
                open_segs.push(OpenSeg::Arc {
                    center,
                    start,
                    end,
                    ccw,
                });
            }
            _ => {}
        }
    }

    // Weld open segments greedily into closed contours.
    while !open_segs.is_empty() {
        let first = open_segs.remove(0);
        let mut chain = vec![first];
        let loop_start = chain[0].start();
        loop {
            let cur_end = chain.last().unwrap().end();
            if chain.len() >= 2 && dist2(cur_end, loop_start) <= weld_tol {
                let snap = pt(loop_start[0], loop_start[1]);
                chain[0].set_start(snap);
                chain.last_mut().unwrap().set_end(snap);
                break;
            }
            let mut best: Option<(usize, bool, f64)> = None;
            for (i, seg) in open_segs.iter().enumerate() {
                let d_start = dist2(cur_end, seg.start());
                if d_start <= weld_tol && best.is_none_or(|b| d_start < b.2) {
                    best = Some((i, false, d_start));
                }
                let d_end = dist2(cur_end, seg.end());
                if d_end <= weld_tol && best.is_none_or(|b| d_end < b.2) {
                    best = Some((i, true, d_end));
                }
            }
            let Some((best_idx, flip, _)) = best else {
                return Err(ProfileImportError::new(format!(
                    "imported 2D profile loop is open near ({:.3}, {:.3}) mm (gap exceeds {:.3} mm weld tolerance)",
                    cur_end[0], cur_end[1], weld_tol
                )));
            };
            let mut seg = open_segs.remove(best_idx);
            if flip {
                seg = seg.reversed();
            }
            let snapped = pt(cur_end[0], cur_end[1]);
            chain.last_mut().unwrap().set_end(snapped);
            seg.set_start(snapped);
            chain.push(seg);
        }

        let mut entities = Vec::with_capacity(chain.len());
        let mut poly = Vec::new();
        for seg in chain {
            let eid = format!("imp_s_{next_id}");
            next_id += 1;
            match seg {
                OpenSeg::Line { start, end } => {
                    poly.push(start);
                    entities.push(SketchEntity2D::Line {
                        id: eid,
                        start_mm: pt(start[0], start[1]),
                        end_mm: pt(end[0], end[1]),
                        construction: false,
                    });
                }
                OpenSeg::Arc {
                    center,
                    start,
                    end,
                    ccw,
                } => {
                    sample_arc_points(center, start, end, ccw, &mut poly);
                    entities.push(SketchEntity2D::Arc {
                        id: eid,
                        center_mm: pt(center[0], center[1]),
                        start_mm: pt(start[0], start[1]),
                        end_mm: pt(end[0], end[1]),
                        ccw,
                        construction: false,
                    });
                }
            }
        }
        closed_loops.push((entities, poly));
    }

    let areas: Vec<f64> = closed_loops
        .iter()
        .map(|(_, poly)| signed_area_2d(poly).abs())
        .collect();
    let mut is_outers = Vec::with_capacity(closed_loops.len());
    for i in 0..closed_loops.len() {
        let poly_i = &closed_loops[i].1;
        let probe = interior_probe_point(poly_i).unwrap_or_else(|| poly_i.first().copied().unwrap_or([0.0, 0.0]));
        let mut depth = 0usize;
        for j in 0..closed_loops.len() {
            if i == j || areas[j] <= areas[i] + 1.0e-6 {
                continue;
            }
            if point_in_polygon_2d(probe, &closed_loops[j].1) {
                depth += 1;
            }
        }
        is_outers.push(depth % 2 == 0);
    }

    let mut sketch = StructuredSketch2D::new(options.plane.clone());
    let mut seen_ids = BTreeSet::new();
    for (loop_idx, ((entities, _), is_outer)) in
        closed_loops.into_iter().zip(is_outers).enumerate()
    {
        let mut entity_ids = Vec::with_capacity(entities.len());
        for entity in entities {
            let eid = entity.id().to_owned();
            if seen_ids.insert(eid.clone()) {
                entity_ids.push(eid);
                sketch.entities.push(entity);
            }
        }
        sketch.profiles.push(SketchProfileLoop {
            id: format!("loop_{loop_idx}"),
            entity_ids,
            is_outer,
        });
    }
    Ok(sketch)
}

fn sample_arc_points(center: [f64; 2], start: [f64; 2], end: [f64; 2], ccw: bool, out: &mut Vec<[f64; 2]>) {
    let r = dist2(center, start);
    let a0 = (start[1] - center[1]).atan2(start[0] - center[0]);
    let a1 = (end[1] - center[1]).atan2(end[0] - center[0]);
    let mut dtheta = a1 - a0;
    if ccw {
        if dtheta <= 1.0e-9 {
            dtheta += std::f64::consts::TAU;
        }
    } else if dtheta >= -1.0e-9 {
        dtheta -= std::f64::consts::TAU;
    }
    for s in 0..12 {
        let th = a0 + dtheta * (s as f64) / 12.0;
        out.push([center[0] + r * th.cos(), center[1] + r * th.sin()]);
    }
}

fn signed_area_2d(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let j = (i + 1) % poly.len();
        sum += poly[i][0] * poly[j][1] - poly[j][0] * poly[i][1];
    }
    0.5 * sum
}

fn interior_probe_point(poly: &[[f64; 2]]) -> Option<[f64; 2]> {
    if poly.len() < 3 {
        return poly.first().copied();
    }
    let n = poly.len();
    let sign = if signed_area_2d(poly) >= 0.0 { 1.0 } else { -1.0 };
    for i in 0..n {
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let c = poly[(i + 1) % n];
        let cross = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
        if cross * sign > 1.0e-9 {
            let mid = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0];
            if point_in_polygon_2d(mid, poly) {
                return Some(mid);
            }
        }
    }
    poly.first().copied()
}

fn point_in_polygon_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let xi = poly[i][0];
        let yi = poly[i][1];
        let xj = poly[j][0];
        let yj = poly[j][1];
        let hits = ((yi > pt[1]) != (yj > pt[1]))
            && (pt[0] < (xj - xi) * (pt[1] - yi) / ((yj - yi) + 1.0e-30) + xi);
        if hits {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Convert a [`cad_stdlib::ExtrusionCrossSection2D`] into a [`StructuredSketch2D`]
/// on the requested sketch plane.
pub fn extrusion_profile_to_sketch(
    section: &cad_stdlib::ExtrusionCrossSection2D,
    plane: SketchPlaneSpec,
) -> StructuredSketch2D {
    let mut sketch = StructuredSketch2D::new(plane);
    for entity in &section.entities {
        let ir = match entity {
            ProfileEntity2D::Line {
                id,
                start_mm,
                end_mm,
            } => SketchEntity2D::Line {
                id: id.clone(),
                start_mm: *start_mm,
                end_mm: *end_mm,
                construction: false,
            },
            ProfileEntity2D::Arc {
                id,
                center_mm,
                start_mm,
                end_mm,
                ccw,
            } => SketchEntity2D::Arc {
                id: id.clone(),
                center_mm: *center_mm,
                start_mm: *start_mm,
                end_mm: *end_mm,
                ccw: *ccw,
                construction: false,
            },
            ProfileEntity2D::Circle {
                id,
                center_mm,
                radius_mm,
            } => SketchEntity2D::Circle {
                id: id.clone(),
                center_mm: *center_mm,
                radius_mm: *radius_mm,
                construction: false,
            },
        };
        sketch.entities.push(ir);
    }
    for loop_spec in &section.loops {
        sketch.profiles.push(SketchProfileLoop {
            id: loop_spec.id.clone(),
            entity_ids: loop_spec.entity_ids.clone(),
            is_outer: loop_spec.is_outer,
        });
    }
    sketch
}

/// Emit `CreateSketch` (+ optional `ExtrudeSketch`) semantic commands from an
/// imported [`StructuredSketch2D`].
pub fn build_profile_import_commands(
    sketch: StructuredSketch2D,
    sketch_node_id: &str,
    sketch_name: &str,
    extrude: Option<(&str, f64, bool)>,
) -> Result<Vec<SemanticCommand>, ProfileImportError> {
    let mut cmds = vec![SemanticCommand::CreateSketch(CreateSketch {
        node_id: Some(NodeId::from(sketch_node_id)),
        name: sketch_name.to_owned(),
        plane: sketch.plane,
        entities: sketch.entities,
        profiles: sketch.profiles,
        constraints: sketch.constraints,
        patterns: sketch.patterns,
    })];
    if let Some((extrude_id, distance_mm, symmetric)) = extrude {
        let dist = DimInput::mm(distance_mm)
            .map_err(|err| ProfileImportError::new(format!("invalid extrude distance: {err}")))?;
        cmds.push(SemanticCommand::ExtrudeSketch(ExtrudeSketch {
            node_id: Some(NodeId::from(extrude_id)),
            name: format!("{sketch_name} Extrude"),
            sketch: NodeId::from(sketch_node_id),
            distance: dist,
            depth_spec: None,
            direction: None,
            symmetric,
            operation: FeatureBodyOp::NewBody,
            target: None,
        }));
    }
    Ok(cmds)
}
