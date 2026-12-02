use cad_kernel_occt::{BBox3, CheckReport, GeometryKernel, SolidShape};
use std::fmt::Write;

pub mod associative_drawing;
mod bvh;
mod camera;
mod compact_scene;
mod drawing;
pub mod drawing_sheet;
mod dxf;
#[cfg(feature = "wgpu-renderer")]
mod gpu;
mod hlr;
mod picking;
pub mod sheet_metal_dxf;
pub mod tpms_raymarch;

pub use associative_drawing::{
    DimensionStatus, LabelBox, PlacedDimension, ResolvedDimension, ResolvedDrawingSheet,
    render_associative_sheet_svg, resolve_drawing_sheet, resolve_label_overlaps,
};
pub use bvh::PrototypeBvh;
pub use cad_scene_mesh::{
    EditHandle, FaceMesh, HoleOffsetHandle, SceneMeshPayload, TopoEdge, build_scene_mesh,
};
pub use camera::{
    Camera, ProjectionMode, ViewPreset, camera_relative_position_mm, camera_relative_translation,
};
pub use compact_scene::{
    CMS2_ENVELOPE_MAGIC, CadEdgeSegment, CadVertex, CompactScene, EdgeRecord, FaceRecord,
    PartPrototype, SceneInstance, decode_cms2_envelope, encode_cms2_envelope,
};
pub use drawing::{
    DrawingOptions, DrawingSvgMetadata, DrawingSvgOutput, render_drawing_svg,
    try_render_drawing_svg, try_render_drawing_svg_with_kernel,
    try_render_drawing_svg_with_metadata,
};
pub use drawing_sheet::{
    AutoDraftOptions, AutoDraftOutput, DrawingBundle, DrawingStandard, PdfFontMode,
    PdfRenderOptions, ProjectionStandard, RefreshReport, auto_dimension_existing_document,
    auto_draft_drawing_sheet, refresh_drawing_document, register_bundled_font_dir,
    render_drawing_bundle_with_kernel, render_drawing_bundle_with_options, render_dxf_for_locale,
    render_gbt_sheet_dxf_with_kernel, render_gbt_sheet_pdf_with_kernel,
    render_gbt_sheet_pdf_with_options, render_gbt_sheet_svg_with_kernel, render_pdf_with_options,
    render_svg_to_pdf_with_options,
};
pub use dxf::{
    DxfExportMetadata, DxfExportOutput, DxfProjectionKind, render_dxf, render_dxf_view,
    render_dxf_view_with_kernel, render_dxf_view_with_metadata, render_dxf_with_metadata,
};
#[cfg(feature = "wgpu-renderer")]
pub use gpu::{
    ClipPlane, CustomRenderContext, CustomRenderPass, RenderEngine, RenderImage, RenderOptions,
    RenderedFrame, SemanticEntry,
};
pub use picking::{
    PickHit, PickRay, PickTargetMode, RenderPassOptions, ScenePicker, SectionPlane, pick_pixel,
    pick_pixel_with_options, pixel_ray, project_world_point_to_pixel,
    project_world_point_to_pixel_with_options,
};
pub use sheet_metal_dxf::render_flat_pattern_dxf;
#[cfg(feature = "wgpu-renderer")]
pub use tpms_raymarch::GpuTpmsRaymarcher;
pub use tpms_raymarch::{
    TpmsClipPlane, TpmsRenderDomain, TpmsRenderSpec, TpmsRgbaImage, WGSL_TPMS_RAYMARCH_SHADER,
    render_tpms_cpu_raymarch,
};

#[derive(Debug, Clone)]
pub struct RenderedViews {
    pub front_svg: String,
    pub top_svg: String,
    pub right_svg: String,
    pub iso_svg: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewKind {
    Front,
    Top,
    Right,
    Iso,
}

impl ViewKind {
    fn title(self) -> &'static str {
        match self {
            ViewKind::Front => "FRONT VIEW (X-Z)",
            ViewKind::Top => "TOP VIEW (X-Y)",
            ViewKind::Right => "RIGHT VIEW (Y-Z)",
            ViewKind::Iso => "ISOMETRIC VIEW (3D)",
        }
    }

    fn project(self, p: [f64; 3]) -> (f64, f64, f64) {
        match self {
            ViewKind::Front => (p[0], p[2], -p[1]),
            ViewKind::Top => (p[0], p[1], p[2]),
            ViewKind::Right => (p[1], p[2], p[0]),
            ViewKind::Iso => {
                // Standard isometric projection (yaw 45deg, pitch ~35.264deg)
                let yaw = std::f64::consts::FRAC_PI_4;
                let pitch = (1.0_f64 / 2.0_f64.sqrt()).atan();
                let (sy, cy) = yaw.sin_cos();
                let (sp, cp) = pitch.sin_cos();
                let x1 = p[0] * cy - p[1] * sy;
                let y1 = p[0] * sy + p[1] * cy;
                let u = x1;
                let v = p[2] * cp - y1 * sp;
                let depth = y1 * cp + p[2] * sp;
                (u, v, depth)
            }
        }
    }
}

/// Renders shaded mesh previews (including for native B-Reps).
pub fn render_views_svg(shape: &SolidShape, check: &CheckReport) -> RenderedViews {
    RenderedViews {
        front_svg: render_single_view(shape, check, ViewKind::Front),
        top_svg: render_single_view(shape, check, ViewKind::Top),
        right_svg: render_single_view(shape, check, ViewKind::Right),
        iso_svg: render_single_view(shape, check, ViewKind::Iso),
    }
}

/// Uses exact HLR for native engineering views; analytic and mesh geometry
/// keep the existing preview renderer. Reports native failures to the caller.
pub fn try_render_views_svg(
    shape: &SolidShape,
    check: &CheckReport,
) -> Result<RenderedViews, String> {
    try_render_views_svg_with_kernel(&*cad_kernel_occt::default_brep_kernel(), shape, check)
}

/// Renders engineering views using the supplied kernel's HLR projections.
/// Views without an HLR projection use the shaded preview renderer.
pub fn try_render_views_svg_with_kernel(
    kernel: &dyn GeometryKernel,
    shape: &SolidShape,
    check: &CheckReport,
) -> Result<RenderedViews, String> {
    let render = |view: ViewKind| {
        Ok::<_, String>(match hlr::project_with_kernel(kernel, shape, view)? {
            Some(projection) => render_hlr_view(shape, check, view, &projection),
            None => {
                cad_observe::tracing::warn!(
                    component = "cad-render",
                    operation = "hlr_projection",
                    error_type = "HlrMeshFallback",
                    "exact HLR unavailable for {}; falling back to shaded mesh preview",
                    view.title()
                );
                render_single_view(shape, check, view)
            }
        })
    };
    Ok(RenderedViews {
        front_svg: render(ViewKind::Front)?,
        top_svg: render(ViewKind::Top)?,
        right_svg: render(ViewKind::Right)?,
        iso_svg: render(ViewKind::Iso)?,
    })
}

fn render_hlr_view(
    shape: &SolidShape,
    check: &CheckReport,
    view: ViewKind,
    projection: &cad_kernel_occt::hlr::HlrProjection,
) -> String {
    let bounds = bbox_corners(check.bbox_mm).map(|p| hlr::project_point(view, p));
    let range = |axis| {
        bounds
            .iter()
            .map(|p: &[f64; 2]| p[axis])
            .fold([f64::INFINITY, f64::NEG_INFINITY], |[min, max], v| {
                [min.min(v), max.max(v)]
            })
    };
    let ([u0, u1], [v0, v1]) = (range(0), range(1));
    let scale = (512.0 / (u1 - u0).max(1.0)).min(322.0 / (v1 - v0).max(1.0));
    let mut svg = String::from(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="480" viewBox="0 0 640 480">
<rect width="100%" height="100%" fill="white"/>
<style>polyline{fill:none;stroke:#142130;stroke-linejoin:round;stroke-linecap:round}.visible{stroke-width:1.5}.hidden{stroke-width:1;stroke-dasharray:5 3}</style>
"##,
    );
    hlr::draw_svg(&mut svg, projection, |[x, y]| {
        [
            320.0 + (x - (u0 + u1) * 0.5) * scale,
            230.0 - (y - (v0 + v1) * 0.5) * scale,
        ]
    });
    write_view_footer(&mut svg, shape, check, view, 480.0, ["#142130", "#425166"]);
    svg.push_str("</svg>\n");
    svg
}

fn render_single_view(shape: &SolidShape, check: &CheckReport, view: ViewKind) -> String {
    let w = 640.0;
    let h = 480.0;
    let pad = 64.0;

    let bb = check.bbox_mm;
    let corners = bbox_corners(bb);
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for c in corners {
        let (u, v, _) = view.project(c);
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        v_min = v_min.min(v);
        v_max = v_max.max(v);
    }
    let span_u = (u_max - u_min).max(1.0);
    let span_v = (v_max - v_min).max(1.0);
    let scale = ((w - 2.0 * pad) / span_u).min((h - 2.0 * pad - 30.0) / span_v);
    let cu = 0.5 * (u_min + u_max);
    let cv = 0.5 * (v_min + v_max);
    let to_svg = |p: [f64; 3]| -> (f64, f64, f64) {
        let (u, v, d) = view.project(p);
        let sx = w * 0.5 + (u - cu) * scale;
        let sy = (h - 20.0) * 0.5 - (v - cv) * scale;
        (sx, sy, d)
    };

    // Collect depth-sorted triangles
    struct TriDraw {
        depth: f64,
        pts: [(f64, f64); 3],
        fill: String,
    }
    let mut tris = Vec::new();
    let light = [0.408, 0.408, 0.816];
    for face in &shape.faces {
        let v_count = face.vertices.len() / 3;
        let is_tagged = !face.provenance_tags.is_empty();
        for tri in face.indices.chunks_exact(3) {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= v_count || i1 >= v_count || i2 >= v_count {
                continue;
            }
            let p0 = [
                face.vertices[i0 * 3],
                face.vertices[i0 * 3 + 1],
                face.vertices[i0 * 3 + 2],
            ];
            let p1 = [
                face.vertices[i1 * 3],
                face.vertices[i1 * 3 + 1],
                face.vertices[i1 * 3 + 2],
            ];
            let p2 = [
                face.vertices[i2 * 3],
                face.vertices[i2 * 3 + 1],
                face.vertices[i2 * 3 + 2],
            ];
            let s0 = to_svg(p0);
            let s1 = to_svg(p1);
            let s2 = to_svg(p2);
            let n = [
                face.normals.get(i0 * 3).copied().unwrap_or(0.0),
                face.normals.get(i0 * 3 + 1).copied().unwrap_or(0.0),
                face.normals.get(i0 * 3 + 2).copied().unwrap_or(1.0),
            ];
            let ndotl = (n[0] * light[0] + n[1] * light[1] + n[2] * light[2]).abs();
            let shade = (120.0 + 105.0 * ndotl).clamp(90.0, 235.0) as u8;
            let fill = if is_tagged {
                format!("rgb({}, {}, {})", shade / 2, shade, 230)
            } else {
                format!("rgb({}, {}, {})", shade - 15, shade - 5, shade)
            };
            tris.push(TriDraw {
                depth: (s0.2 + s1.2 + s2.2) / 3.0,
                pts: [(s0.0, s0.1), (s1.0, s1.1), (s2.0, s2.1)],
                fill,
            });
        }
    }
    tris.sort_by(|a, b| {
        a.depth
            .partial_cmp(&b.depth)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut svg = String::with_capacity(16384);
    let _ = writeln!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
    );
    let _ = writeln!(
        svg,
        "  <rect width=\"100%\" height=\"100%\" fill=\"#0f172a\"/>"
    );

    // Dashed bounding box
    let bmin = to_svg(bb.min);
    let bmax = to_svg(bb.max);
    let bx = bmin.0.min(bmax.0);
    let by = bmin.1.min(bmax.1);
    let bw = (bmax.0 - bmin.0).abs().max(1.0);
    let bh = (bmax.1 - bmin.1).abs().max(1.0);
    let _ = writeln!(
        svg,
        "  <rect x=\"{bx:.1}\" y=\"{by:.1}\" width=\"{bw:.1}\" height=\"{bh:.1}\" fill=\"none\" stroke=\"#38bdf8\" stroke-width=\"1\" stroke-dasharray=\"5,4\" opacity=\"0.55\"/>"
    );

    // Shaded faces
    for t in &tris {
        let _ = writeln!(
            svg,
            "  <polygon points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"{}\" fill-opacity=\"0.78\" stroke=\"{}\" stroke-width=\"0.35\"/>",
            t.pts[0].0, t.pts[0].1, t.pts[1].0, t.pts[1].1, t.pts[2].0, t.pts[2].1, t.fill, t.fill
        );
    }

    // Topological edges
    for edge in &shape.edges {
        if edge.polyline.len() < 6 {
            continue;
        }
        let mut pts_str = String::new();
        for chunk in edge.polyline.chunks_exact(3) {
            let (sx, sy, _) = to_svg([chunk[0], chunk[1], chunk[2]]);
            let _ = write!(pts_str, "{sx:.1},{sy:.1} ");
        }
        let stroke = if edge.provenance_tags.is_empty() {
            "#e2e8f0"
        } else {
            "#38bdf8"
        };
        let _ = writeln!(
            svg,
            "  <polyline points=\"{}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"1.2\" stroke-linejoin=\"round\"/>",
            pts_str.trim_end()
        );
    }

    write_view_footer(&mut svg, shape, check, view, h, ["#f8fafc", "#94a3b8"]);
    let _ = writeln!(svg, "</svg>");
    svg
}

fn write_view_footer(
    svg: &mut String,
    shape: &SolidShape,
    check: &CheckReport,
    view: ViewKind,
    height: f64,
    [title_color, footer_color]: [&str; 2],
) {
    let sz = check.bbox_mm.size();
    let _ = writeln!(
        svg,
        "  <text x=\"16\" y=\"26\" fill=\"{title_color}\" font-family=\"monospace\" font-size=\"14\" font-weight=\"bold\">{} — {}</text>",
        drawing::escape_xml(&shape.part_name),
        view.title()
    );
    let _ = writeln!(
        svg,
        "  <text x=\"16\" y=\"{}\" fill=\"{footer_color}\" font-family=\"monospace\" font-size=\"12\">BBox: {:.2} x {:.2} x {:.2} mm | Vol: {:.1} mm3 | Faces: {} | Watertight: {}</text>",
        height - 14.0,
        sz[0],
        sz[1],
        sz[2],
        check.volume_mm3,
        check.face_count,
        check.watertight
    );
}

fn bbox_corners(bb: BBox3) -> [[f64; 3]; 8] {
    [
        [bb.min[0], bb.min[1], bb.min[2]],
        [bb.max[0], bb.min[1], bb.min[2]],
        [bb.max[0], bb.max[1], bb.min[2]],
        [bb.min[0], bb.max[1], bb.min[2]],
        [bb.min[0], bb.min[1], bb.max[2]],
        [bb.max[0], bb.min[1], bb.max[2]],
        [bb.max[0], bb.max[1], bb.max[2]],
        [bb.min[0], bb.max[1], bb.max[2]],
    ]
}

/// Reserved `wgpu` hybrid Raymarching + B-Rep viewport interface for desktop & WASM hosts.
pub trait WgpuViewportPipeline {
    fn upload_scene_mesh(&mut self, payload: &SceneMeshPayload);
    fn resize(&mut self, width: u32, height: u32);
    fn render_frame(&mut self) -> Result<(), String>;
}
