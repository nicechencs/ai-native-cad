use super::{ViewKind, bbox_corners, hlr};
use cad_kernel_occt::{
    BBox3, CheckReport, GeometryKernel, PmiRecord, SolidShape, hlr::HlrProjection,
};
use std::{collections::BTreeMap, fmt::Write};

#[derive(Debug, Clone, Copy, Default)]
pub struct DrawingOptions<'a> {
    pub material: Option<&'a str>,
    pub manufacturing: Option<&'a str>,
    pub additional_pmi: &'a [PmiRecord],
}

impl DrawingOptions<'_> {
    /// Resolve a catalog material designation to a name suitable for a drawing.
    pub fn localized_material_name(material: &str, locale: &str) -> Option<String> {
        localized_material_name(material, locale)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawingSvgMetadata {
    pub used_exact_hlr: bool,
    pub hlr_view_count: usize,
    pub total_views: usize,
    pub deflection_mm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawingSvgOutput {
    pub svg: String,
    pub metadata: DrawingSvgMetadata,
}

/// Produces the legacy third-angle wireframe engineering sheet. Use
/// [`try_render_drawing_svg`] to use exact HLR on native B-Reps.
pub fn render_drawing_svg(
    shape: &SolidShape,
    check: &CheckReport,
    options: DrawingOptions<'_>,
) -> String {
    render_sheet(shape, check, options, [None, None, None, None])
}

/// Produces a third-angle engineering sheet using exact HLR when available.
/// Analytic and mesh payloads retain the legacy projections.
pub fn try_render_drawing_svg(
    shape: &SolidShape,
    check: &CheckReport,
    options: DrawingOptions<'_>,
) -> Result<String, String> {
    try_render_drawing_svg_with_kernel(
        &*cad_kernel_occt::default_brep_kernel(),
        shape,
        check,
        options,
    )
}

/// Renders a third-angle sheet using HLR projections from the supplied kernel.
/// Views without an HLR projection use the wireframe renderer.
pub fn try_render_drawing_svg_with_kernel(
    kernel: &dyn GeometryKernel,
    shape: &SolidShape,
    check: &CheckReport,
    options: DrawingOptions<'_>,
) -> Result<String, String> {
    try_render_drawing_svg_with_metadata(kernel, shape, check, options).map(|out| out.svg)
}

/// Renders a third-angle sheet using HLR projections from the supplied kernel,
/// returning metadata indicating whether exact HLR was used for all views.
pub fn try_render_drawing_svg_with_metadata(
    kernel: &dyn GeometryKernel,
    shape: &SolidShape,
    check: &CheckReport,
    options: DrawingOptions<'_>,
) -> Result<DrawingSvgOutput, String> {
    let project_view = |view: ViewKind| -> Result<Option<HlrProjection>, String> {
        let proj = hlr::project_with_kernel(kernel, shape, view)?;
        if proj.is_none() {
            cad_observe::tracing::warn!(
                component = "cad-render.drawing",
                operation = "hlr_projection",
                error_type = "HlrWireframeFallback",
                "exact HLR unavailable for {}; falling back to orthographic wireframe",
                view.title()
            );
        }
        Ok(proj)
    };
    let projections = [
        project_view(ViewKind::Top)?,
        project_view(ViewKind::Front)?,
        project_view(ViewKind::Right)?,
        project_view(ViewKind::Iso)?,
    ];
    let total_views = projections.len();
    let hlr_view_count = projections.iter().filter(|p| p.is_some()).count();
    let used_exact_hlr = hlr_view_count == total_views;
    let svg = render_sheet(shape, check, options, projections);
    Ok(DrawingSvgOutput {
        svg,
        metadata: DrawingSvgMetadata {
            used_exact_hlr,
            hlr_view_count,
            total_views,
            deflection_mm: used_exact_hlr.then_some(hlr::DEFLECTION_MM),
        },
    })
}

fn render_sheet(
    shape: &SolidShape,
    check: &CheckReport,
    options: DrawingOptions<'_>,
    projections: [Option<HlrProjection>; 4],
) -> String {
    let mut pmi: Vec<_> = shape.pmi.iter().chain(options.additional_pmi).collect();
    pmi.dedup();
    let pmi_rows: Vec<_> = pmi
        .into_iter()
        .map(|r| {
            let kind = r.kind.strip_prefix("pmi::").unwrap_or(&r.kind);
            let value = r
                .tolerance_mm
                .map(|v| {
                    if kind == "thread" {
                        format!("Drill Ø{v:.3} mm")
                    } else {
                        format!("{v:.3} mm")
                    }
                })
                .unwrap_or_default();
            vec![
                kind.into(),
                r.label.clone(),
                value,
                r.datum.clone().unwrap_or_default(),
                r.target_tags.join(", "),
            ]
        })
        .collect();
    let bom_rows: Vec<_> = shape
        .components
        .iter()
        .enumerate()
        .map(|(i, c)| {
            vec![
                (i + 1).to_string(),
                c.component_id.clone(),
                c.part_name.clone(),
                format!("{:.2}", c.volume_mm3),
            ]
        })
        .collect();
    let table_space = [pmi_rows.len(), bom_rows.len()]
        .iter()
        .map(|&n| if n == 0 { 0 } else { 14 + 7 * n })
        .sum::<usize>() as f64;
    let height = (254.0 + table_space + 42.0).max(297.0);
    let mut svg = String::new();
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="420mm" height="{height}mm" viewBox="0 0 420 {height}" role="img">"#
    );
    let _ = writeln!(
        svg,
        "<title>{} engineering drawing</title>",
        escape_xml(&shape.part_name)
    );
    svg.push_str(r##"<defs><marker id="arrow" markerWidth="4" markerHeight="4" refX="3" refY="2" orient="auto-start-reverse" markerUnits="userSpaceOnUse"><path d="M0 0.7 L3 2 L0 3.3" fill="none" stroke="#324050" stroke-width="0.35"/></marker></defs>
<style>text{font-family:Arial,sans-serif;fill:#142130;font-size:3.6px}.title{font-size:6px;font-weight:bold}.heading{font-weight:bold}.minor{font-size:3.2px}.frame,.table-line,.edge,.outline,.extension,.dimension{fill:none;stroke:#142130}.frame{stroke-width:.55}.table-line{stroke-width:.25}.edge,.outline{stroke-linejoin:round;stroke-linecap:round}.edge{stroke:#687584;stroke-width:.28}.outline{stroke-width:.45}.visible,.hidden{fill:none;stroke:#142130;stroke-linejoin:round;stroke-linecap:round}.visible{stroke-width:.45}.hidden{stroke-width:.25;stroke-dasharray:2 1}.extension,.dimension{stroke:#324050;stroke-width:.25}.dimension{marker-start:url(#arrow);marker-end:url(#arrow)}</style>
<rect width="100%" height="100%" fill="white"/>"##);
    let _ = writeln!(
        svg,
        r#"<rect class="frame" x="10" y="10" width="400" height="{}"/>"#,
        height - 20.0
    );
    let _ = writeln!(
        svg,
        "<text class=\"title\" x=\"16\" y=\"22\">{}</text>",
        escape_xml(&shape.part_name)
    );
    text(
        &mut svg,
        16.0,
        29.0,
        if projections.iter().any(Option::is_some) {
            "Third-angle projection · Exact B-Rep hidden-line drawing"
        } else {
            "Third-angle projection · Orthographic wireframe"
        },
    );

    let bbox = check.bbox_mm;
    let size = bbox.size();
    let scale = fit_scale(
        (154.0 / size[0].max(size[1]).max(1e-9)).min(66.0 / size[1].max(size[2]).max(1e-9)),
    );
    let projected = [
        ("top", ViewKind::Top, [108.0, 87.0], scale, 42.0),
        ("front", ViewKind::Front, [108.0, 195.0], scale, 150.0),
        ("right", ViewKind::Right, [309.0, 195.0], scale, 150.0),
        ("iso", ViewKind::Iso, [309.0, 87.0], iso_scale(bbox), 42.0),
    ];
    for ((id, view, center, s, label_y), exact) in projected.into_iter().zip(&projections) {
        let _ = writeln!(svg, r#"<g id="view-{id}">"#);
        let _ = writeln!(
            svg,
            r#"<text class="heading" x="{}" y="{label_y}">{}{}</text>"#,
            center[0] - 92.0,
            view.title(),
            if id == "iso" { " · NTS" } else { "" }
        );
        let bounds = draw_view(&mut svg, shape, bbox, view, center, s, exact.as_ref());
        match view {
            ViewKind::Front => horizontal_dimension(&mut svg, bounds, size[0], "Length"),
            ViewKind::Top => vertical_dimension(&mut svg, bounds, size[1], "Width"),
            ViewKind::Right => vertical_dimension(&mut svg, bounds, size[2], "Height"),
            ViewKind::Iso => {}
        }
        svg.push_str("</g>\n");
    }

    let mut y = 251.0;
    if !pmi_rows.is_empty() {
        table(
            &mut svg,
            "pmi",
            "PMI / tolerances and threads",
            &[
                ("Kind", 45.0),
                ("Specification", 102.0),
                ("Value", 55.0),
                ("Datum", 38.0),
                ("Target", 160.0),
            ],
            &pmi_rows,
            y,
        );
        y += (14 + 7 * pmi_rows.len()) as f64;
    }
    if !bom_rows.is_empty() {
        table(
            &mut svg,
            "bom",
            "Bill of materials (one row per instance)",
            &[
                ("Item", 30.0),
                ("Component ID", 145.0),
                ("Part", 145.0),
                ("Volume (mm³)", 80.0),
            ],
            &bom_rows,
            y,
        );
    }

    let y = height - 40.0;
    svg.push_str("<g id=\"title-block\">\n");
    for d in [
        [10.0, y, 410.0, y],
        [10.0, y + 15.0, 410.0, y + 15.0],
        [158.0, y, 158.0, y + 30.0],
        [302.0, y, 302.0, y + 30.0],
    ] {
        line(&mut svg, "table-line", d);
    }
    let title = format!("Part / assembly: {}", shape.part_name);
    let material = format!("Material: {}", options.material.unwrap_or("Not specified"));
    let manufacturing = format!(
        "Process: {}",
        options.manufacturing.unwrap_or("Not specified")
    );
    let view_scale = if scale >= 1.0 {
        format!("{scale:.0}:1")
    } else {
        format!("1:{:.0}", 1.0 / scale)
    };
    let volume = format!("Volume: {:.2} mm³", check.volume_mm3);
    let mass = match options.material.and_then(known_density) {
        Some(density) => format!("Est. mass: {:.2} g", check.volume_mm3 * density / 1000.0),
        None => "Est. mass: unavailable".into(),
    };
    for (x, row, w, value) in [
        (13.0, 8.5, 142.0, title.as_str()),
        (161.0, 8.5, 138.0, material.as_str()),
        (
            305.0,
            6.0,
            102.0,
            &format!("Scale {view_scale} · Dimensions: mm"),
        ),
        (
            305.0,
            11.0,
            102.0,
            "General tolerance reference: ISO 2768-mK",
        ),
        (13.0, 23.5, 142.0, manufacturing.as_str()),
        (161.0, 23.5, 138.0, volume.as_str()),
        (305.0, 23.5, 102.0, mass.as_str()),
    ] {
        fitted_text(&mut svg, x, y + row, w, value);
    }
    svg.push_str("</g>\n</svg>\n");
    svg
}

fn fit_scale(max: f64) -> f64 {
    [20.0, 10.0, 5.0, 2.0, 1.0, 0.5, 0.2, 0.1, 0.05, 0.02, 0.01]
        .into_iter()
        .find(|&s| s <= max)
        .unwrap_or_else(|| 1.0 / (1.0 / max).ceil())
}

fn iso_scale(bb: BBox3) -> f64 {
    let projected = bbox_corners(bb).map(|p| ViewKind::Iso.project(p));
    let range = |axis: fn((f64, f64, f64)) -> f64| {
        let min = projected
            .iter()
            .copied()
            .map(axis)
            .fold(f64::INFINITY, f64::min);
        let max = projected
            .iter()
            .copied()
            .map(axis)
            .fold(f64::NEG_INFINITY, f64::max);
        (max - min).max(1e-9)
    };
    (154.0 / range(|p| p.0)).min(66.0 / range(|p| p.1))
}

// Screen bounds are [left, top, right, bottom].
fn draw_view(
    svg: &mut String,
    shape: &SolidShape,
    bb: BBox3,
    view: ViewKind,
    center: [f64; 2],
    scale: f64,
    exact: Option<&HlrProjection>,
) -> [f64; 4] {
    let mid = std::array::from_fn(|i| (bb.min[i] + bb.max[i]) * 0.5);
    let project = |p| {
        if exact.is_some() {
            hlr::project_point(view, p)
        } else {
            let (x, y, _) = view.project(p);
            [x, y]
        }
    };
    let [ox, oy] = project(mid);
    let projected_to_svg = |[x, y]: [f64; 2]| {
        [center[0] + (x - ox) * scale, center[1] - (y - oy) * scale]
    };
    let to_svg = |p| projected_to_svg(project(p));
    if let Some(projection) = exact {
        hlr::draw_svg(svg, projection, &projected_to_svg);
        // Only the top view uses these profiles. Front, right, and iso HLR
        // already has occlusion; a cut profile there would draw hidden holes.
        // Iso HLR flips X and these profiles do not, so they must not share
        // that view's frame.
        if view == ViewKind::Top {
            draw_projected_outlines(svg, shape, view, &projected_to_svg);
        }
    } else {
        draw_wireframe(svg, shape, view, to_svg, &projected_to_svg);
    }
    bbox_corners(bb).map(to_svg).iter().fold(
        [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ],
        |r, p| {
            [
                r[0].min(p[0]),
                r[1].min(p[1]),
                r[2].max(p[0]),
                r[3].max(p[1]),
            ]
        },
    )
}

fn draw_projected_outlines(
    svg: &mut String,
    shape: &SolidShape,
    view: ViewKind,
    projected_to_svg: &impl Fn([f64; 2]) -> [f64; 2],
) {
    match super::dxf::projected_profiles(shape, view) {
        Ok(profiles) => {
            for profile in profiles {
                svg.push_str("<polygon class=\"outline\" points=\"");
                for [x, y] in profile.into_iter().map(projected_to_svg) {
                    let _ = write!(svg, "{x:.3},{y:.3} ");
                }
                svg.push_str("\"/>\n");
            }
        }
        Err(err) => {
            let _ = write!(svg, "<!-- projected_profiles failed: {err} -->\n");
        }
    }
}

fn draw_wireframe(
    svg: &mut String,
    shape: &SolidShape,
    view: ViewKind,
    to_svg: impl Fn([f64; 3]) -> [f64; 2],
    projected_to_svg: &impl Fn([f64; 2]) -> [f64; 2],
) {
    for edge in &shape.edges {
        let points: Vec<_> = edge
            .polyline
            .as_chunks::<3>()
            .0
            .iter()
            .copied()
            .map(&to_svg)
            .collect();
        if points.len() < 2 || points.iter().all(|p| *p == points[0]) {
            continue;
        }
        svg.push_str("<polyline class=\"edge\" points=\"");
        for [x, y] in points {
            let _ = write!(svg, "{x:.3},{y:.3} ");
        }
        svg.push_str("\"/>\n");
    }
    // Tangent silhouettes (for example the sides of a cylinder when seen
    // from the front) are not topological B-Rep edges.
    draw_projected_outlines(svg, shape, view, projected_to_svg);
}

fn horizontal_dimension(svg: &mut String, [l, _, r, b]: [f64; 4], value: f64, label: &str) {
    let y = b + 10.0;
    line(svg, "extension", [l, b + 1.0, l, y + 2.0]);
    line(svg, "extension", [r, b + 1.0, r, y + 2.0]);
    line(svg, "dimension", [l, y, r, y]);
    let x = (l + r) * 0.5;
    let _ = writeln!(
        svg,
        r#"<text text-anchor="middle" x="{x:.3}" y="{:.3}">{label} {value:.2} mm</text>"#,
        y - 1.5
    );
}

fn vertical_dimension(svg: &mut String, [_, t, r, b]: [f64; 4], value: f64, label: &str) {
    let x = r + 10.0;
    line(svg, "extension", [r + 1.0, t, x + 2.0, t]);
    line(svg, "extension", [r + 1.0, b, x + 2.0, b]);
    line(svg, "dimension", [x, t, x, b]);
    let y = (t + b) * 0.5;
    let _ = writeln!(
        svg,
        r#"<text text-anchor="middle" transform="translate({:.3} {y:.3}) rotate(-90)">{label} {value:.2} mm</text>"#,
        x + 4.5
    );
}

fn table(
    svg: &mut String,
    id: &str,
    name: &str,
    columns: &[(&str, f64)],
    rows: &[Vec<String>],
    y: f64,
) {
    let _ = writeln!(
        svg,
        "<g id=\"{id}\"><text class=\"heading\" x=\"13\" y=\"{}\">{name}</text>",
        y - 1.0
    );
    let header_y = y + 1.0;
    for (i, values) in std::iter::once(columns.iter().map(|(h, _)| *h).collect::<Vec<_>>())
        .chain(rows.iter().map(|r| r.iter().map(String::as_str).collect()))
        .enumerate()
    {
        let row_y = header_y + 7.0 * i as f64;
        line(svg, "table-line", [10.0, row_y, 410.0, row_y]);
        let mut x = 10.0;
        for (&(_, width), value) in columns.iter().zip(values) {
            line(svg, "table-line", [x, row_y, x, row_y + 7.0]);
            fitted_text(svg, x + 3.0, row_y + 4.9, width - 5.0, value);
            x += width;
        }
    }
    let bottom = header_y + 7.0 * (rows.len() + 1) as f64;
    line(svg, "table-line", [10.0, bottom, 410.0, bottom]);
    svg.push_str("</g>\n");
}

fn line(svg: &mut String, class: &str, [x1, y1, x2, y2]: [f64; 4]) {
    let _ = writeln!(
        svg,
        r#"<line class="{class}" x1="{x1:.3}" y1="{y1:.3}" x2="{x2:.3}" y2="{y2:.3}"/>"#
    );
}
fn text(svg: &mut String, x: f64, y: f64, value: &str) {
    let _ = writeln!(
        svg,
        r#"<text x="{x:.3}" y="{y:.3}">{}</text>"#,
        escape_xml(value)
    );
}
fn fitted_text(svg: &mut String, x: f64, y: f64, width: f64, value: &str) {
    let estimated = value
        .chars()
        .map(|c| if c.is_ascii() { 2.0 } else { 3.5 })
        .sum::<f64>();
    if estimated > width {
        let _ = writeln!(
            svg,
            r#"<text x="{x:.3}" y="{y:.3}" textLength="{width:.3}" lengthAdjust="spacingAndGlyphs">{}</text>"#,
            escape_xml(value)
        );
    } else {
        text(svg, x, y, value);
    }
}

#[derive(serde::Deserialize)]
struct MaterialCatalog {
    materials: Vec<MaterialCatalogEntry>,
}

#[derive(serde::Deserialize)]
struct MaterialCatalogEntry {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    english_name: Option<String>,
    #[serde(default)]
    display_names: BTreeMap<String, String>,
    density_g_cm3: f64,
}

fn material_catalog() -> &'static [MaterialCatalogEntry] {
    static CATALOG: std::sync::OnceLock<Vec<MaterialCatalogEntry>> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        let parsed: MaterialCatalog =
            serde_json::from_str(include_str!("../../../schemas/materials.json"))
                .expect("schemas/materials.json must be valid JSON");
        parsed.materials
    })
}

fn find_material(material: &str) -> Option<&'static MaterialCatalogEntry> {
    let key = material.trim();
    if key.is_empty() {
        return None;
    }
    material_catalog().iter().find(|entry| {
        entry.id.eq_ignore_ascii_case(key)
            || entry
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(key))
    })
}

/// Handbook density in g/cm³ for the drawing title block.
///
/// Loaded from `schemas/materials.json`, the single source of truth shared with
/// the Studio workbench presets. Unknown designations stay unavailable.
pub(crate) fn known_density(material: &str) -> Option<f64> {
    find_material(material).map(|entry| entry.density_g_cm3)
}

/// Resolve a catalog material by its id or alias, with a locale fallback.
pub fn localized_material_name(material: &str, locale: &str) -> Option<String> {
    let entry = find_material(material)?;
    let locale = locale.trim().replace('_', "-");
    let language = locale.split('-').next().unwrap_or_default();
    let base = if language.eq_ignore_ascii_case("zh") {
        "zh-CN"
    } else {
        language
    };
    let find = |tag: &str| {
        entry
            .display_names
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(tag))
            .map(|(_, name)| name.as_str())
    };
    let name = find(&locale)
        .or_else(|| find(base))
        .or_else(|| find("en"))
        .or(entry.english_name.as_deref())
        .unwrap_or(&entry.name);
    Some(name.to_owned())
}

pub(super) fn escape_xml(value: &str) -> String {
    value.chars().filter(|&c| matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'))
        .fold(String::new(), |mut out, ch| {
            match ch {
                '&' => out.push_str("&amp;"), '<' => out.push_str("&lt;"), '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"), '\'' => out.push_str("&apos;"), _ => out.push(ch),
            }
            out
        })
}
