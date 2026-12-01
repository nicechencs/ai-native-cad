//! View coordinates are in model millimetres, +X right and +Y up. The camera
//! normal points toward the eye and the camera Y axis is normal × X. Normal
//! projections start at the model origin and sections at their cutting origin.
//! Sheet placement is the center of the unmasked view bounds. A detail center
//! is an offset from the front view bounds center and becomes its sheet anchor.

use std::collections::{BTreeMap, BTreeSet};

use cad_ir::{DrawingViewKind, ExtendedViewKind, SectionPlaneSegment};
use cad_kernel_occt::hlr::{HlrAnalyticCurve, HlrProjection, SectionHatchLoop, SectionHlrProjection};
use cad_kernel_occt::{CurveType, GeometryKernel, KernelError, SolidShape};
use cad_math::tolerance::LINEAR_TOLERANCE_MM;
use cad_math::{
    add2, add3, cross2, cross3, dot2, dot3, finite2, finite3, lerp3, norm2, norm3, normalize2,
    normalize3, scale2, scale3, sub2, sub3,
};

use super::{
    GbtDrawingDocument, HalfClipMode, TextAnchor, VectorLayer, VectorSheet, ViewRenderOptions,
    positive,
};

const DEFLECTION_MM: f64 = 0.05;
const EPS: f64 = LINEAR_TOLERANCE_MM;
const PARAM_EPS: f64 = 1.0e-12;
const MAX_HATCH_ROWS: f64 = 100_000.0;
const FRONT: [f64; 3] = [0.0, -1.0, 0.0];
const UP: [f64; 3] = [0.0, 0.0, 1.0];
const TOP_UP: [f64; 3] = [0.0, 1.0, 0.0];

type Point = [f64; 2];
type Segment = [Point; 2];

pub(super) fn render_views(
    scene: &mut VectorSheet,
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    kernel: &dyn GeometryKernel,
) -> Result<(), KernelError> {
    let source = ViewSource { solid, kernel };
    let defaults = ViewRenderOptions::default();
    let options = |id: &str| {
        Config(
            doc.view_options
                .iter()
                .find(|options| options.view_id == id)
                .unwrap_or(&defaults),
        )
    };
    for view in &doc.sheet.base.views {
        let config = options(&view.view_id);
        let drawing = source.base_view(&view.kind, config)?;
        drawing.draw(scene, view.placement_mm, view.scale, config);
    }
    for view in &doc.sheet.extended_views {
        let config = options(&view.view_id);
        let drawing = source.extended_view(&view.kind, config)?;
        drawing.draw(scene, view.placement_mm, view.scale, config);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Config<'a>(&'a ViewRenderOptions);

impl Config<'_> {
    fn up(self, fallback: [f64; 3]) -> [f64; 3] {
        self.0.up_vector.unwrap_or(fallback)
    }

    fn hatch(self) -> (f64, f64) {
        (
            self.0.hatch_angle_deg.unwrap_or(45.0),
            self.0.hatch_spacing_mm.unwrap_or(3.0),
        )
    }

    fn clip(self, center: Point) -> Option<Mask> {
        let direction = match self.0.clip_half.as_ref()? {
            HalfClipMode::Left => [-1.0, 0.0],
            HalfClipMode::Right => [1.0, 0.0],
            HalfClipMode::Bottom => [0.0, -1.0],
            HalfClipMode::Top => [0.0, 1.0],
        };
        Some(Mask::inside(Region::HalfPlane { center, direction }))
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Camera {
    pub(crate) origin: [f64; 3],
    pub(crate) normal: [f64; 3],
    pub(crate) x: [f64; 3],
    pub(crate) y: [f64; 3],
}

impl Camera {
    pub(crate) fn new(
        origin: [f64; 3],
        normal: [f64; 3],
        up: [f64; 3],
    ) -> Result<Self, KernelError> {
        let normal =
            normalize3(normal).map_err(|error| KernelError::OperationFailed(error.to_string()))?;
        if !finite3(origin) || !finite3(up) {
            return Err(KernelError::OperationFailed(
                "non-finite drawing camera".into(),
            ));
        }
        let x = normalize3(cross3(up, normal))
            .or_else(|_| {
                let fallback = if normal[2].abs() < 0.9 { UP } else { TOP_UP };
                normalize3(cross3(fallback, normal))
            })
            .map_err(|error| KernelError::OperationFailed(error.to_string()))?;
        Ok(Self {
            origin,
            normal,
            x,
            y: cross3(normal, x),
        })
    }

    pub(crate) fn vector(self, vector: [f64; 3]) -> Point {
        [dot3(vector, self.x), dot3(vector, self.y)]
    }

    pub(crate) fn project(self, point: [f64; 3]) -> Point {
        self.vector(sub3(point, self.origin))
    }

    pub(crate) fn depth(self, point: [f64; 3]) -> f64 {
        dot3(sub3(point, self.origin), self.normal)
    }

    pub(crate) fn lift(self, [x, y]: Point) -> [f64; 3] {
        add3(self.origin, add3(scale3(self.x, x), scale3(self.y, y)))
    }
}

/// Shared projected view geometry and exact camera frame for auto-dimensioning
/// and associative 3D-to-2D re-projection.
#[derive(Debug, Clone)]
pub(crate) struct ProjectedViewContext {
    pub(crate) view_id: String,
    pub(crate) is_isometric: bool,
    pub(crate) is_section: bool,
    pub(crate) section_plane_origin_mm: Option<[f64; 3]>,
    pub(crate) section_plane_normal: Option<[f64; 3]>,
    pub(crate) camera: Camera,
    pub(crate) placement_mm: Point,
    pub(crate) scale: f64,
    pub(crate) projected_min: Point,
    pub(crate) projected_max: Point,
    pub(crate) projected_center: Point,
    pub(crate) visible_paths: Vec<Vec<Point>>,
    pub(crate) hidden_paths: Vec<Vec<Point>>,
    pub(crate) hatch_loops: Vec<Vec<Point>>,
    /// Exact projected circles/arcs `(center_2d, radius_mm, hidden)` supplied by OCCT analytic HLR.
    pub(crate) exact_circles: Vec<(Point, f64, bool)>,
}

impl ProjectedViewContext {
    /// Convert a 3D model point into view-relative paper millimetres (matching
    /// `ExplicitDimensionSpec` coordinate conventions).
    pub(crate) fn project_model_to_view_rel(&self, point_3d: [f64; 3]) -> Point {
        let mut p2 = self.camera.project(point_3d);
        if self.is_isometric {
            p2 = [-p2[0], p2[1]];
        }
        scale2(sub2(p2, self.projected_center), self.scale)
    }

    /// Convert a raw projected-model 2D point (from `visible_paths` / `hidden_paths`)
    /// into lower-left paper millimetres.
    pub(crate) fn projected_to_paper(&self, point_2d: Point) -> Point {
        add2(
            self.placement_mm,
            scale2(sub2(point_2d, self.projected_center), self.scale),
        )
    }

    /// View-relative bounds `[min, max]` in paper millimetres.
    pub(crate) fn view_rel_bounds(&self) -> (Point, Point) {
        (
            scale2(sub2(self.projected_min, self.projected_center), self.scale),
            scale2(sub2(self.projected_max, self.projected_center), self.scale),
        )
    }

    /// Paper-space bounds `[min, max]` in millimetres.
    pub(crate) fn paper_bounds(&self) -> (Point, Point) {
        let (min_rel, max_rel) = self.view_rel_bounds();
        (
            add2(self.placement_mm, min_rel),
            add2(self.placement_mm, max_rel),
        )
    }
}

/// Project all base and extended views using the exact same camera, HLR, and
/// bounds-centering pipeline as [`render_views`].
pub(crate) fn project_views_for_auto_dim(
    doc: &GbtDrawingDocument,
    solid: &SolidShape,
    kernel: &dyn GeometryKernel,
) -> Result<Vec<ProjectedViewContext>, KernelError> {
    let source = ViewSource { solid, kernel };
    let defaults = ViewRenderOptions::default();
    let options = |id: &str| {
        Config(
            doc.view_options
                .iter()
                .find(|options| options.view_id == id)
                .unwrap_or(&defaults),
        )
    };
    let mut contexts =
        Vec::with_capacity(doc.sheet.base.views.len() + doc.sheet.extended_views.len());
    for view in &doc.sheet.base.views {
        let config = options(&view.view_id);
        let camera = base_view_camera(&view.kind, config)?;
        let drawing = source.base_view(&view.kind, config)?;
        let (is_isometric, is_section, section_origin, section_normal) = match &view.kind {
            DrawingViewKind::Isometric => (true, false, None, None),
            DrawingViewKind::Section {
                plane_origin_mm,
                plane_normal,
                ..
            } => (false, true, Some(*plane_origin_mm), Some(*plane_normal)),
            _ => (false, false, None, None),
        };
        contexts.push(build_projected_context(
            view.view_id.clone(),
            camera,
            view.placement_mm,
            view.scale,
            drawing,
            is_isometric,
            is_section,
            section_origin,
            section_normal,
        ));
    }
    for view in &doc.sheet.extended_views {
        let config = options(&view.view_id);
        let camera = extended_view_camera(&view.kind, config)?;
        let drawing = source.extended_view(&view.kind, config)?;
        let (is_section, section_origin, section_normal) = match &view.kind {
            ExtendedViewKind::HalfSection {
                plane_origin_mm,
                plane_normal,
                ..
            }
            | ExtendedViewKind::SteppedSection {
                plane_origin_mm,
                plane_normal,
                ..
            }
            | ExtendedViewKind::LocalSection {
                plane_origin_mm,
                plane_normal,
                ..
            }
            | ExtendedViewKind::RemovedSection {
                plane_origin_mm,
                plane_normal,
                ..
            } => (true, Some(*plane_origin_mm), Some(*plane_normal)),
            _ => (false, None, None),
        };
        contexts.push(build_projected_context(
            view.view_id.clone(),
            camera,
            view.placement_mm,
            view.scale,
            drawing,
            false,
            is_section,
            section_origin,
            section_normal,
        ));
    }
    Ok(contexts)
}

fn base_view_camera(kind: &DrawingViewKind, config: Config<'_>) -> Result<Camera, KernelError> {
    match kind {
        DrawingViewKind::Front | DrawingViewKind::Detail { .. } => {
            Camera::new([0.0; 3], FRONT, config.up(UP))
        }
        DrawingViewKind::Top => Camera::new([0.0; 3], UP, config.up(TOP_UP)),
        DrawingViewKind::Right => Camera::new([0.0; 3], [1.0, 0.0, 0.0], config.up(UP)),
        DrawingViewKind::Isometric => Camera::new([0.0; 3], [1.0, 1.0, 1.0], config.up(UP)),
        DrawingViewKind::Section {
            plane_origin_mm,
            plane_normal,
            ..
        } => Camera::new(*plane_origin_mm, *plane_normal, config.up(UP)),
    }
}

fn extended_view_camera(kind: &ExtendedViewKind, config: Config<'_>) -> Result<Camera, KernelError> {
    match kind {
        ExtendedViewKind::Left => Camera::new([0.0; 3], [-1.0, 0.0, 0.0], config.up(UP)),
        ExtendedViewKind::Bottom => {
            Camera::new([0.0; 3], [0.0, 0.0, -1.0], config.up([0.0, -1.0, 0.0]))
        }
        ExtendedViewKind::Back => Camera::new([0.0; 3], [0.0, 1.0, 0.0], config.up(UP)),
        ExtendedViewKind::Auxiliary { direction, up, .. } => {
            Camera::new([0.0; 3], *direction, config.up(*up))
        }
        ExtendedViewKind::HalfSection {
            plane_origin_mm,
            plane_normal,
            ..
        }
        | ExtendedViewKind::LocalSection {
            plane_origin_mm,
            plane_normal,
            ..
        } => Camera::new(*plane_origin_mm, *plane_normal, config.up(UP)),
        ExtendedViewKind::SteppedSection {
            plane_origin_mm,
            plane_normal,
            view_up,
            ..
        }
        | ExtendedViewKind::RemovedSection {
            plane_origin_mm,
            plane_normal,
            view_up,
            ..
        } => Camera::new(*plane_origin_mm, *plane_normal, config.up(*view_up)),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_projected_context(
    view_id: String,
    camera: Camera,
    placement_mm: Point,
    base_scale: f64,
    drawing: ViewDrawing,
    is_isometric: bool,
    is_section: bool,
    section_plane_origin_mm: Option<[f64; 3]>,
    section_plane_normal: Option<[f64; 3]>,
) -> ProjectedViewContext {
    let bounds = drawing.bounds();
    let scale = usable_scale(
        usable_scale(base_scale)
            * drawing
                .detail
                .as_ref()
                .map_or(1.0, |detail| usable_scale(detail.scale)),
    );
    let projected_center = drawing
        .detail
        .as_ref()
        .map(|detail| detail.center)
        .or_else(|| bounds.map(Bounds::center))
        .unwrap_or([0.0; 2]);
    let (projected_min, projected_max) = bounds.map_or(([0.0; 2], [0.0; 2]), |b| (b.min, b.max));
    let mut visible_paths = Vec::new();
    let mut hidden_paths = Vec::new();
    let mut hatch_loops = Vec::new();
    let mut exact_circles = Vec::new();
    for piece in drawing.pieces {
        for item in &piece.projection.paths.curves {
            match item.curve {
                HlrAnalyticCurve::Circle { center, radius }
                | HlrAnalyticCurve::Arc { center, radius, .. } => {
                    exact_circles.push((center, radius, item.hidden));
                }
                _ => {}
            }
        }
        visible_paths.extend(piece.projection.paths.visible);
        hidden_paths.extend(piece.projection.paths.hidden);
        for contour in piece.projection.contours {
            hatch_loops.push(contour.points);
        }
    }
    ProjectedViewContext {
        view_id,
        is_isometric,
        is_section,
        section_plane_origin_mm,
        section_plane_normal,
        camera,
        placement_mm,
        scale,
        projected_min,
        projected_max,
        projected_center,
        visible_paths,
        hidden_paths,
        hatch_loops,
        exact_circles,
    }
}

struct ViewSource<'a> {
    solid: &'a SolidShape,
    kernel: &'a dyn GeometryKernel,
}

impl ViewSource<'_> {
    fn base_view(
        &self,
        kind: &DrawingViewKind,
        config: Config<'_>,
    ) -> Result<ViewDrawing, KernelError> {
        let (normal, up) = match kind {
            DrawingViewKind::Front | DrawingViewKind::Detail { .. } => (FRONT, UP),
            DrawingViewKind::Top => (UP, TOP_UP),
            DrawingViewKind::Right => ([1.0, 0.0, 0.0], UP),
            DrawingViewKind::Isometric => ([1.0, 1.0, 1.0], UP),
            DrawingViewKind::Section {
                label,
                plane_origin_mm,
                plane_normal,
            } => {
                let camera = Camera::new(*plane_origin_mm, *plane_normal, config.up(UP))?;
                return Ok(ViewDrawing::section(
                    self.section(camera, config.0.section_only)?,
                    label,
                ));
            }
        };
        let camera = Camera::new([0.0; 3], normal, config.up(up))?;
        let mut projection = self.normal(camera)?;
        if matches!(kind, DrawingViewKind::Isometric) {
            // Match the existing engineering isometric convention (model X right).
            projection.transform(|[x, y]| [-x, y]);
        }
        let mut view = ViewDrawing::from(projection);
        if let DrawingViewKind::Detail {
            scale,
            center_mm,
            radius_mm,
        } = kind
        {
            let center = add2(view.bounds().map_or([0.0; 2], Bounds::center), *center_mm);
            let size = config.0.detail_size_mm;
            let frame = match size {
                Some([w, h]) if positive(w) && positive(h) => {
                    let [x, y] = center;
                    let (w, h) = (w / 2.0, h / 2.0);
                    Region::Polygon(vec![
                        [x - w, y - h],
                        [x + w, y - h],
                        [x + w, y + h],
                        [x - w, y + h],
                    ])
                }
                _ if positive(*radius_mm) => Region::Circle {
                    center,
                    radius: *radius_mm,
                },
                _ => {
                    return Err(KernelError::OperationFailed(
                        "invalid detail window size".into(),
                    ));
                }
            };
            if !finite2(center) {
                return Err(KernelError::OperationFailed(
                    "non-finite detail center".into(),
                ));
            }
            view.pieces[0].masks.push(Mask::inside(frame.clone()));
            view.detail = Some(Detail {
                center,
                frame,
                scale: *scale,
            });
        }
        Ok(view)
    }

    fn extended_view(
        &self,
        kind: &ExtendedViewKind,
        config: Config<'_>,
    ) -> Result<ViewDrawing, KernelError> {
        let (normal, up, label) = match kind {
            ExtendedViewKind::Left => ([-1.0, 0.0, 0.0], UP, ""),
            ExtendedViewKind::Bottom => ([0.0, 0.0, -1.0], [0.0, -1.0, 0.0], ""),
            ExtendedViewKind::Back => ([0.0, 1.0, 0.0], UP, ""),
            ExtendedViewKind::Auxiliary {
                label,
                direction,
                up,
            } => (*direction, *up, label.as_str()),
            ExtendedViewKind::RemovedSection {
                label,
                plane_origin_mm,
                plane_normal,
                view_up,
            } => {
                let camera = Camera::new(*plane_origin_mm, *plane_normal, config.up(*view_up))?;
                return Ok(ViewDrawing::section(self.section(camera, true)?, label));
            }
            ExtendedViewKind::HalfSection {
                label,
                plane_origin_mm,
                plane_normal,
                split_axis,
                keep_section_positive,
            } => {
                let camera = Camera::new(*plane_origin_mm, *plane_normal, config.up(UP))?;
                let direction = normalize2(camera.vector(*split_axis)).map_err(|_| {
                    KernelError::OperationFailed(
                        "half-section split axis has no in-plane direction".into(),
                    )
                })?;
                let region = Region::HalfPlane {
                    center: [0.0; 2],
                    direction,
                };
                return self.mixed_section(
                    camera,
                    config,
                    label,
                    Mask {
                        region,
                        inside: *keep_section_positive,
                    },
                );
            }
            ExtendedViewKind::LocalSection {
                label,
                plane_origin_mm,
                plane_normal,
                boundary_2d_mm,
            } => {
                let camera = Camera::new(*plane_origin_mm, *plane_normal, config.up(UP))?;
                if !valid_loop(boundary_2d_mm) {
                    return Err(KernelError::OperationFailed(
                        "invalid local-section boundary".into(),
                    ));
                }
                let mut view = self.mixed_section(
                    camera,
                    config,
                    label,
                    Mask::inside(Region::Polygon(boundary_2d_mm.clone())),
                )?;
                view.local_boundary = Some(boundary_2d_mm.clone());
                return Ok(view);
            }
            ExtendedViewKind::SteppedSection {
                label,
                plane_origin_mm,
                plane_normal,
                step_planes,
                view_up,
            } => {
                let camera = Camera::new(*plane_origin_mm, *plane_normal, config.up(*view_up))?;
                return self.stepped_section(camera, step_planes, config.0.section_only, label);
            }
        };
        let projection = self.normal(Camera::new([0.0; 3], normal, config.up(up))?)?;
        Ok(ViewDrawing {
            label: label.into(),
            ..ViewDrawing::from(projection)
        })
    }

    fn normal(&self, camera: Camera) -> Result<Projection, KernelError> {
        let exact = self
            .kernel
            .compute_hlr(self.solid, camera.normal, camera.x, DEFLECTION_MM)?;
        let paths = match exact {
            Some(mut exact) => {
                let offset = camera.vector(camera.origin);
                for point in exact.visible.iter_mut().chain(&mut exact.hidden).flatten() {
                    *point = sub2(*point, offset);
                }
                for item in &mut exact.curves {
                    match &mut item.curve {
                        HlrAnalyticCurve::Line { p0, p1 } => {
                            *p0 = sub2(*p0, offset);
                            *p1 = sub2(*p1, offset);
                        }
                        HlrAnalyticCurve::Circle { center, .. }
                        | HlrAnalyticCurve::Arc { center, .. } => {
                            *center = sub2(*center, offset);
                        }
                        HlrAnalyticCurve::Polyline(pts) => {
                            for p in pts {
                                *p = sub2(*p, offset);
                            }
                        }
                    }
                }
                exact
            }
            None => HlrProjection {
                visible: wireframe(self.solid, camera, false),
                hidden: Vec::new(),
                curves: Vec::new(),
            },
        };
        Ok(Projection {
            paths,
            contours: Vec::new(),
        })
    }

    fn section(&self, camera: Camera, section_only: bool) -> Result<Projection, KernelError> {
        let result = self.kernel.compute_section_hlr(
            self.solid,
            camera.origin,
            camera.normal,
            camera.x,
            DEFLECTION_MM,
            section_only,
        )?;
        Ok(match result {
            Some(SectionHlrProjection {
                visible,
                hidden,
                curves,
                hatch_loops,
            }) => {
                let paths = if section_only {
                    HlrProjection::default()
                } else {
                    HlrProjection {
                        visible,
                        hidden,
                        curves,
                    }
                };
                Projection {
                    paths,
                    contours: hatch_loops,
                }
            }
            None => {
                let (contours, open) = analytic_contours(self.solid, camera);
                let mut paths = HlrProjection {
                    visible: open,
                    hidden: Vec::new(),
                    curves: Vec::new(),
                };
                if !section_only {
                    paths.visible.extend(wireframe(self.solid, camera, true));
                }
                Projection { paths, contours }
            }
        })
    }

    fn mixed_section(
        &self,
        camera: Camera,
        config: Config<'_>,
        label: &str,
        mask: Mask,
    ) -> Result<ViewDrawing, KernelError> {
        let mut view = ViewDrawing::section(self.section(camera, config.0.section_only)?, label);
        if !config.0.section_only {
            view.pieces.push(Piece {
                projection: self.normal(camera)?,
                masks: vec![Mask {
                    region: mask.region.clone(),
                    inside: !mask.inside,
                }],
            });
        }
        view.pieces[0].masks.push(mask);
        Ok(view)
    }

    fn stepped_section(
        &self,
        base: Camera,
        steps: &[SectionPlaneSegment],
        section_only: bool,
        label: &str,
    ) -> Result<ViewDrawing, KernelError> {
        let mut cuts = vec![(base, [0.0; 2])];
        for step in steps {
            let camera = Camera::new(step.origin_mm, step.normal, base.y)?;
            let seed = base.project(step.origin_mm);
            if !cuts.iter().any(|&(other_camera, other_seed)| {
                near(seed, other_seed) && norm3(sub3(camera.origin, other_camera.origin)) <= EPS
            }) {
                cuts.push((camera, seed));
            }
        }
        let mut view = ViewDrawing {
            label: section_label(label),
            ..ViewDrawing::default()
        };
        for (i, &(camera, seed)) in cuts.iter().enumerate() {
            // The IR supplies origins and normals without segment endpoints.
            // Partition the view by nearest projected origins. Depth-offset cuts at
            // the same projected origin share its region.
            // For tilted cuts only the plane contours can be mapped to the common frame.
            let tilted = norm2(base.vector(camera.normal)) > EPS;
            let mut projection = self.section(camera, section_only || tilted)?;
            projection.transform(|point| base.project(camera.lift(point)));
            let masks = cuts
                .iter()
                .enumerate()
                .filter_map(|(j, &(_, other))| {
                    (!near(seed, other)).then(|| Mask {
                        region: Region::HalfPlane {
                            center: mix(seed, other, 0.5),
                            direction: if i < j {
                                sub2(seed, other)
                            } else {
                                sub2(other, seed)
                            },
                        },
                        inside: i < j,
                    })
                })
                .collect();
            view.pieces.push(Piece { projection, masks });
        }
        Ok(view)
    }
}

#[derive(Default)]
struct Projection {
    paths: HlrProjection,
    contours: Vec<SectionHatchLoop>,
}

impl Projection {
    fn transform(&mut self, map: impl Fn(Point) -> Point) {
        let contours = self.contours.iter_mut().map(|contour| &mut contour.points);
        for point in self
            .paths
            .visible
            .iter_mut()
            .chain(&mut self.paths.hidden)
            .chain(contours)
            .flatten()
        {
            *point = map(*point);
        }
        // Reflections (such as isometric X-flip) invalidate analytic arc orientation;
        // fall back cleanly to the transformed polylines.
        self.paths.curves.clear();
    }
}

struct Piece {
    projection: Projection,
    masks: Vec<Mask>,
}

struct Detail {
    center: Point,
    frame: Region,
    scale: f64,
}

#[derive(Default)]
struct ViewDrawing {
    pieces: Vec<Piece>,
    detail: Option<Detail>,
    local_boundary: Option<Vec<Point>>,
    label: String,
}

impl From<Projection> for ViewDrawing {
    fn from(projection: Projection) -> Self {
        Self {
            pieces: vec![Piece {
                projection,
                masks: Vec::new(),
            }],
            ..Self::default()
        }
    }
}

impl ViewDrawing {
    fn section(projection: Projection, label: &str) -> Self {
        Self {
            label: section_label(label),
            ..Self::from(projection)
        }
    }

    fn bounds(&self) -> Option<Bounds> {
        Bounds::new(self.pieces.iter().flat_map(|piece| {
            let projection = &piece.projection;
            projection
                .paths
                .visible
                .iter()
                .chain(&projection.paths.hidden)
                .chain(projection.contours.iter().map(|contour| &contour.points))
                .flatten()
                .copied()
        }))
    }

    fn draw(self, scene: &mut VectorSheet, placement: Point, scale: f64, config: Config<'_>) {
        let bounds = self.bounds();
        let scale = usable_scale(
            usable_scale(scale)
                * self
                    .detail
                    .as_ref()
                    .map_or(1.0, |detail| usable_scale(detail.scale)),
        );
        let center = self
            .detail
            .as_ref()
            .map(|detail| detail.center)
            .or_else(|| bounds.map(Bounds::center))
            .unwrap_or([0.0; 2]);
        let place = |point| add2(placement, scale2(sub2(point, center), scale));
        let half = config.clip(center);
        let show_hidden = config.0.show_hidden_lines;
        let show_center = config.0.show_centerlines;
        let (angle, spacing) = config.hatch();
        let mut circle_marks = Vec::new();
        for mut piece in self.pieces {
            let projection = piece.projection;
            piece.masks.extend(half.iter().cloned());
            let masks = &piece.masks;
            let mut bodies = BTreeMap::<_, Vec<_>>::new();
            for contour in projection.contours {
                if !valid_loop(&contour.points) {
                    continue;
                }
                bodies
                    .entry(contour.body_index)
                    .or_default()
                    .push(contour.points);
            }
            if let Some(boundary) = &self.local_boundary {
                for span in local_break_spans(boundary, &bodies) {
                    draw_local_break(scene, span, half.as_slice(), &place, scale);
                }
            }
            for (&body_index, loops) in &bodies {
                // Adjacent bodies alternate directions. When a direction repeats,
                // vary its spacing, keeping the same pattern across stepped cuts.
                let body_angle = angle + 90.0 * (body_index % 2) as f64;
                let body_spacing = spacing * [1.0, 5.0 / 6.0, 7.0 / 6.0][(body_index / 2) % 3];
                for segment in hatch_polygon_loops(loops, body_angle, body_spacing / scale) {
                    for [a, b] in clip_segment(segment, masks) {
                        scene.line(VectorLayer::Hatch, place(a), place(b));
                    }
                }
            }
            if masks.is_empty() && !projection.paths.curves.is_empty() {
                for item in &projection.paths.curves {
                    if item.hidden && !show_hidden {
                        continue;
                    }
                    let layer = if item.hidden {
                        VectorLayer::Hidden
                    } else {
                        VectorLayer::Visible
                    };
                    match &item.curve {
                        HlrAnalyticCurve::Line { p0, p1 } => {
                            scene.line(layer, place(*p0), place(*p1));
                        }
                        HlrAnalyticCurve::Circle { center, radius } => {
                            scene.circle(layer, place(*center), radius * scale, false);
                            if !item.hidden && show_center {
                                emit_center_mark(
                                    scene,
                                    *center,
                                    *radius,
                                    masks,
                                    &place,
                                    &mut circle_marks,
                                    scale,
                                );
                            }
                        }
                        HlrAnalyticCurve::Arc {
                            center,
                            radius,
                            start_rad,
                            end_rad,
                        } => {
                            scene.arc(
                                layer,
                                place(*center),
                                radius * scale,
                                start_rad.to_degrees(),
                                end_rad.to_degrees(),
                            );
                            if !item.hidden && show_center && (end_rad - start_rad) >= 1.5 {
                                emit_center_mark(
                                    scene,
                                    *center,
                                    *radius,
                                    masks,
                                    &place,
                                    &mut circle_marks,
                                    scale,
                                );
                            }
                        }
                        HlrAnalyticCurve::Polyline(points) => {
                            draw_curve(
                                scene,
                                layer,
                                points,
                                false,
                                masks,
                                &place,
                                (!item.hidden && show_center).then_some(&mut circle_marks),
                                scale,
                            );
                        }
                    }
                }
            } else {
                if show_hidden {
                    for points in projection.paths.hidden {
                        draw_curve(
                            scene,
                            VectorLayer::Hidden,
                            &points,
                            false,
                            masks,
                            &place,
                            None,
                            scale,
                        );
                    }
                }
                for points in projection.paths.visible {
                    draw_curve(
                        scene,
                        VectorLayer::Visible,
                        &points,
                        false,
                        masks,
                        &place,
                        show_center.then_some(&mut circle_marks),
                        scale,
                    );
                }
            }
            for points in bodies.values().flatten() {
                draw_curve(
                    scene,
                    VectorLayer::Visible,
                    points,
                    true,
                    masks,
                    &place,
                    show_center.then_some(&mut circle_marks),
                    scale,
                );
            }
        }
        if let Some(detail) = &self.detail {
            match &detail.frame {
                Region::Circle { center, radius } if half.is_none() => {
                    scene.circle(VectorLayer::Visible, place(*center), radius * scale, false);
                }
                Region::Circle { center, radius } => {
                    let points: Vec<_> = (0..128)
                        .map(|i| {
                            let (s, c) = (f64::from(i) * std::f64::consts::TAU / 128.0).sin_cos();
                            add2(*center, scale2([c, s], *radius))
                        })
                        .collect();
                    draw_path(
                        scene,
                        VectorLayer::Visible,
                        &points,
                        true,
                        half.as_slice(),
                        &place,
                    );
                }
                Region::Polygon(points) => draw_path(
                    scene,
                    VectorLayer::Visible,
                    points,
                    true,
                    half.as_slice(),
                    &place,
                ),
                Region::HalfPlane { .. } => unreachable!("a half-plane is not a detail window"),
            }
        }
        if !self.label.is_empty() {
            let y = bounds.map_or(placement[1], |bounds| place([center[0], bounds.min[1]])[1]);
            scene.text(
                VectorLayer::Text,
                [placement[0], y - 5.0],
                self.label,
                3.5,
                TextAnchor::Middle,
                true,
            );
        }
    }
}

fn section_label(label: &str) -> String {
    let label = label.trim();
    if label.is_empty() || label.contains('-') {
        label.into()
    } else {
        format!("{label}-{label}")
    }
}

fn local_break_spans(
    boundary: &[Point],
    bodies: &BTreeMap<usize, Vec<Vec<Point>>>,
) -> Vec<Segment> {
    let mut spans = Vec::new();
    if bodies.is_empty() {
        return spans;
    }
    let mut cuts = Vec::new();
    for [a, b] in ring_edges(boundary).filter(|&[a, b]| !near(a, b)) {
        cuts.clear();
        cuts.extend([0.0, 1.0]);
        for ring in bodies.values().flatten() {
            polygon_crossings(a, b, ring, &mut cuts);
        }
        sort_cuts(&mut cuts);
        spans.extend(cuts.windows(2).filter_map(|pair| {
            let midpoint = mix(a, b, f64::midpoint(pair[0], pair[1]));
            bodies
                .values()
                .any(|rings| inside_section_material(midpoint, rings))
                .then(|| [mix(a, b, pair[0]), mix(a, b, pair[1])])
        }));
    }
    spans
}

fn inside_section_material([x, y]: Point, rings: &[Vec<Point>]) -> bool {
    let mut inside = false;
    // Use the same even-odd fill as hatching, treating the contour itself as an outline.
    for [a, b] in rings.iter().flat_map(|ring| ring_edges(ring)) {
        if point_on_edge([x, y], a, b) {
            return false;
        }
        if horizontal_crossing(a, b, y).is_some_and(|crossing| crossing > x) {
            inside = !inside;
        }
    }
    inside
}

fn draw_local_break(
    scene: &mut VectorSheet,
    [a, b]: Segment,
    masks: &[Mask],
    place: &impl Fn(Point) -> Point,
    scale: f64,
) {
    let delta = sub2(b, a);
    let length = norm2(delta);
    if length <= EPS {
        return;
    }
    let [dx, dy] = scale2(delta, 1.0 / length);
    let waves = (length * scale / 6.0).round().clamp(1.0, 64.0) as usize;
    let amplitude = (0.6 / scale).min(length / (4.0 * waves as f64));
    let samples = waves * 8;
    let mut path = Vec::with_capacity(samples + 1);
    path.push(a);
    for i in 1..samples {
        let t = i as f64 / samples as f64;
        let offset = amplitude * (std::f64::consts::TAU * waves as f64 * t).sin();
        path.push(add2(mix(a, b, t), scale2([-dy, dx], offset)));
    }
    path.push(b);
    draw_path(scene, VectorLayer::Visible, &path, false, masks, place);
}

fn usable_scale(scale: f64) -> f64 {
    if positive(scale) { scale } else { 1.0 }
}

#[derive(Clone, Copy)]
struct Bounds {
    min: Point,
    max: Point,
}

impl Bounds {
    fn new(points: impl IntoIterator<Item = Point>) -> Option<Self> {
        let mut points = points.into_iter().filter(|&point| finite2(point));
        let first = points.next()?;
        let mut bounds = Self {
            min: first,
            max: first,
        };
        for [x, y] in points {
            bounds.min = [bounds.min[0].min(x), bounds.min[1].min(y)];
            bounds.max = [bounds.max[0].max(x), bounds.max[1].max(y)];
        }
        Some(bounds)
    }

    fn center(self) -> Point {
        mix(self.min, self.max, 0.5)
    }
}

fn mix(a: Point, b: Point, t: f64) -> Point {
    add2(scale2(a, 1.0 - t), scale2(b, t))
}

fn near(a: Point, b: Point) -> bool {
    norm2(sub2(a, b)) <= EPS
}

fn valid_loop(points: &[Point]) -> bool {
    points.len() >= 3 && points.iter().copied().all(finite2)
}

fn ring_edges(points: &[Point]) -> impl Iterator<Item = Segment> + '_ {
    points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
        .map(|(a, b)| [a, b])
}

#[derive(Clone)]
enum Region {
    HalfPlane { center: Point, direction: Point },
    Circle { center: Point, radius: f64 },
    Polygon(Vec<Point>),
}

#[derive(Clone)]
struct Mask {
    region: Region,
    inside: bool,
}

impl Mask {
    fn inside(region: Region) -> Self {
        Self {
            region,
            inside: true,
        }
    }
}

impl Region {
    fn contains(&self, point: Point) -> bool {
        match self {
            Self::HalfPlane { center, direction } => dot2(sub2(point, *center), *direction) >= 0.0,
            Self::Circle { center, radius } => norm2(sub2(point, *center)) <= *radius,
            Self::Polygon(points) => {
                let [x, y] = point;
                let mut inside = false;
                for [a, b] in ring_edges(points) {
                    if point_on_edge(point, a, b) {
                        return true;
                    }
                    if horizontal_crossing(a, b, y).is_some_and(|crossing| crossing > x) {
                        inside = !inside;
                    }
                }
                inside
            }
        }
    }

    fn crossings(&self, a: Point, b: Point, cuts: &mut Vec<f64>) {
        let delta = sub2(b, a);
        match self {
            Self::HalfPlane { center, direction } => {
                let t = dot2(sub2(*center, a), *direction) / dot2(delta, *direction);
                cuts.push(t);
            }
            Self::Circle { center, radius } => {
                let length = norm2(delta);
                let unit = scale2(delta, 1.0 / length);
                let offset = sub2(*center, a);
                let along = dot2(offset, unit);
                let across = cross2(offset, unit).abs();
                if across <= *radius {
                    let span = ((radius - across) * (radius + across)).sqrt();
                    cuts.extend([(along - span) / length, (along + span) / length]);
                }
            }
            Self::Polygon(points) => polygon_crossings(a, b, points, cuts),
        }
    }
}

fn point_on_edge(point: Point, a: Point, b: Point) -> bool {
    let edge = sub2(b, a);
    let length = norm2(edge);
    length > EPS
        && cross2(edge, sub2(point, a)).abs() <= EPS * length
        && dot2(sub2(point, a), sub2(point, b)) <= EPS * length
}

fn polygon_crossings(a: Point, b: Point, points: &[Point], cuts: &mut Vec<f64>) {
    let delta = sub2(b, a);
    let length = norm2(delta);
    for [c, d] in ring_edges(points) {
        let edge = sub2(d, c);
        let offset = sub2(c, a);
        let denom = cross2(delta, edge);
        if denom.abs() > PARAM_EPS * length * norm2(edge) {
            let u = cross2(offset, delta) / denom;
            if (-PARAM_EPS..=1.0 + PARAM_EPS).contains(&u) {
                cuts.push(cross2(offset, edge) / denom);
            }
        } else if cross2(offset, delta).abs() <= EPS * length {
            let length_sq = dot2(delta, delta);
            cuts.extend([
                dot2(offset, delta) / length_sq,
                dot2(sub2(d, a), delta) / length_sq,
            ]);
        }
    }
}

fn sort_cuts(cuts: &mut Vec<f64>) {
    cuts.retain(|t| (0.0..=1.0).contains(t));
    cuts.sort_unstable_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() <= PARAM_EPS);
}

fn clip_segment([a, b]: Segment, masks: &[Mask]) -> Vec<Segment> {
    if !finite2(a) || !finite2(b) || near(a, b) {
        return Vec::new();
    }
    if masks.is_empty() {
        return vec![[a, b]];
    }
    let mut cuts = vec![0.0, 1.0];
    for mask in masks {
        mask.region.crossings(a, b, &mut cuts);
    }
    sort_cuts(&mut cuts);
    cuts.windows(2)
        .filter_map(|pair| {
            let midpoint = mix(a, b, f64::midpoint(pair[0], pair[1]));
            masks
                .iter()
                .all(|mask| mask.region.contains(midpoint) == mask.inside)
                .then(|| [mix(a, b, pair[0]), mix(a, b, pair[1])])
        })
        .collect()
}

fn draw_path(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    points: &[Point],
    closed: bool,
    masks: &[Mask],
    place: &impl Fn(Point) -> Point,
) {
    if points.len() < 2 {
        return;
    }
    if masks.is_empty() && points.iter().copied().all(finite2) {
        let mut paper: Vec<_> = points.iter().copied().map(place).collect();
        paper.dedup_by(|a, b| near(*a, *b));
        let closed = closed
            || paper
                .first()
                .zip(paper.last())
                .is_some_and(|(&a, &b)| near(a, b));
        if closed && paper.len() > 2 && near(paper[0], paper[paper.len() - 1]) {
            paper.pop();
        }
        if paper.len() >= 2 {
            scene.path(layer, paper, closed, false);
        }
        return;
    }
    let mut path = Vec::new();
    let len = if closed {
        points.len()
    } else {
        points.len() - 1
    };
    for segment in ring_edges(points).take(len) {
        for [a, b] in clip_segment(segment, masks) {
            let (a, b) = (place(a), place(b));
            if path.last().is_none_or(|&last| !near(last, a)) {
                if path.len() >= 2 {
                    scene.path(layer, std::mem::take(&mut path), false, false);
                }
                path.push(a);
            }
            path.push(b);
        }
    }
    if path.len() >= 2 {
        scene.path(layer, path, false, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_curve(
    scene: &mut VectorSheet,
    layer: VectorLayer,
    points: &[Point],
    closed: bool,
    masks: &[Mask],
    place: &impl Fn(Point) -> Point,
    marks: Option<&mut Vec<(Point, f64)>>,
    scale: f64,
) {
    let circle = projected_circle(points, closed);
    match circle {
        Some((center, radius)) if masks.is_empty() => {
            scene.circle(layer, place(center), radius * scale, false)
        }
        _ => draw_path(scene, layer, points, closed, masks, place),
    }
    if let (Some((center, radius)), Some(marks)) = (circle, marks) {
        if !points.iter().any(|&point| {
            masks
                .iter()
                .all(|mask| mask.region.contains(point) == mask.inside)
        }) {
            return;
        }
        emit_center_mark(scene, center, radius, masks, place, marks, scale);
    }
}

fn emit_center_mark(
    scene: &mut VectorSheet,
    center: Point,
    radius: f64,
    masks: &[Mask],
    place: &impl Fn(Point) -> Point,
    marks: &mut Vec<(Point, f64)>,
    scale: f64,
) {
    if marks
        .iter()
        .any(|&(other, r)| near(center, other) && (r - radius).abs() <= EPS)
    {
        return;
    }
    marks.push((center, radius));
    let extent = radius + 1.5 / scale;
    for offset in [[extent, 0.0], [0.0, extent]] {
        for [a, b] in clip_segment([sub2(center, offset), add2(center, offset)], masks) {
            scene.line(VectorLayer::Center, place(a), place(b));
        }
    }
}

fn projected_circle(points: &[Point], closed: bool) -> Option<(Point, f64)> {
    if points.len() < 8 || !points.iter().copied().all(finite2) {
        return None;
    }
    if !closed && !near(points[0], *points.last()?) {
        return None;
    }
    let origin = points[0];
    let u = sub2(points[points.len() / 3], origin);
    let v = sub2(points[2 * points.len() / 3], origin);
    let d = 2.0 * cross2(u, v);
    if d.abs() <= EPS * norm2(u).max(norm2(v)) {
        return None;
    }
    let center_local = scale2(
        [
            dot2(u, u) * v[1] - dot2(v, v) * u[1],
            dot2(v, v) * u[0] - dot2(u, u) * v[0],
        ],
        1.0 / d,
    );
    let radius = norm2(center_local);
    let center = add2(origin, center_local);
    let tolerance = (radius * 1.0e-5).max(EPS);
    let swept: f64 = ring_edges(points)
        .map(|[a, b]| {
            let a = sub2(a, center);
            let b = sub2(b, center);
            cross2(a, b).atan2(dot2(a, b))
        })
        .sum();
    (positive(radius)
        && (swept.abs() - std::f64::consts::TAU).abs() < 1.0e-4
        && points
            .iter()
            .all(|&point| (norm2(sub2(point, center)) - radius).abs() <= tolerance))
    .then_some((center, radius))
}

fn horizontal_crossing(a: Point, b: Point, y: f64) -> Option<f64> {
    // Half-open edges count a shared vertex once. Horizontal edges never toggle parity.
    let (lo, hi) = if a[1] <= b[1] { (a, b) } else { (b, a) };
    (lo[1] <= y && y < hi[1]).then(|| mix(lo, hi, (y - lo[1]) / (hi[1] - lo[1]))[0])
}

/// Hatch one body's contours using even-odd fill. Loop winding and repeated final
/// vertices do not affect the result. Angle is measured from +X toward +Y and
/// spacing is perpendicular to the strokes, in the same units as the input.
/// Invalid inputs and patterns requiring more than 100,000 rows yield no strokes.
pub fn hatch_polygon_loops(
    loops: &[Vec<[f64; 2]>],
    angle_deg: f64,
    spacing_mm: f64,
) -> Vec<[[f64; 2]; 2]> {
    if !angle_deg.is_finite() || !positive(spacing_mm) {
        return Vec::new();
    }
    let (s, c) = angle_deg.rem_euclid(180.0).to_radians().sin_cos();
    let rotate = |[x, y]: Point| [c * x + s * y, -s * x + c * y];
    let restore = |[x, y]: Point| [c * x - s * y, s * x + c * y];
    let rings: Vec<Vec<_>> = loops
        .iter()
        .filter(|points| valid_loop(points))
        .map(|points| points.iter().copied().map(rotate).collect())
        .collect();
    let Some(bounds) = Bounds::new(rings.iter().flatten().copied()) else {
        return Vec::new();
    };
    let first = (bounds.min[1] / spacing_mm).ceil();
    let last = (bounds.max[1] / spacing_mm).floor();
    let rows = last - first + 1.0;
    if !(1.0..=MAX_HATCH_ROWS).contains(&rows)
        || first.abs().max(last.abs()) >= (1_u64 << 53) as f64
    {
        return Vec::new();
    }
    let mut segments = Vec::new();
    let mut crossings = Vec::new();
    for index in 0..rows as usize {
        let y = (first + index as f64) * spacing_mm;
        crossings.clear();
        for ring in &rings {
            crossings.extend(ring_edges(ring).filter_map(|[a, b]| horizontal_crossing(a, b, y)));
        }
        crossings.sort_unstable_by(f64::total_cmp);
        let mut start = None;
        let mut i = 0;
        while i < crossings.len() {
            let x = crossings[i];
            let mut next = i + 1;
            while next < crossings.len() && (crossings[next] - x).abs() <= EPS {
                next += 1;
            }
            // Cancel coincident toggles, including tangencies and touching loops.
            if (next - i) % 2 == 1 {
                if let Some(from) = start.take() {
                    segments.push([restore([from, y]), restore([x, y])]);
                } else {
                    start = Some(x);
                }
            }
            i = next;
        }
    }
    segments
}

fn wireframe(solid: &SolidShape, camera: Camera, clip_depth: bool) -> Vec<Vec<Point>> {
    let mut paths = Vec::new();
    let mut add = |mut points: Vec<[f64; 3]>, closed: bool| {
        if points.len() < 2 {
            return;
        }
        if closed && points.first() != points.last() {
            points.push(points[0]);
        }
        if !clip_depth {
            paths.push(
                points
                    .into_iter()
                    .map(|point| camera.project(point))
                    .collect(),
            );
            return;
        }
        let mut current = Vec::new();
        for edge in points.windows(2) {
            let (mut a, mut b) = (edge[0], edge[1]);
            let (da, db) = (camera.depth(a), camera.depth(b));
            if da > EPS && db > EPS {
                if current.len() >= 2 {
                    paths.push(std::mem::take(&mut current));
                }
                continue;
            }
            if (da > EPS) != (db > EPS) {
                let crossing = lerp3(a, b, (da / (da - db)).clamp(0.0, 1.0));
                if da > EPS {
                    a = crossing;
                } else {
                    b = crossing;
                }
            }
            let (a, b) = (camera.project(a), camera.project(b));
            if current.last().is_none_or(|&last| !near(last, a)) {
                if current.len() >= 2 {
                    paths.push(std::mem::take(&mut current));
                }
                current.push(a);
            }
            current.push(b);
        }
        if current.len() >= 2 {
            paths.push(current);
        }
    };
    if solid.edges.iter().any(|edge| edge.polyline.len() >= 6) {
        for edge in &solid.edges {
            add(
                edge.polyline
                    .chunks_exact(3)
                    .map(|p| [p[0], p[1], p[2]])
                    .collect(),
                edge.curve_type == CurveType::Circle,
            );
        }
    } else {
        for face in &solid.faces {
            for ring in std::iter::once(&face.outer_loop)
                .chain(&face.top_loop)
                .chain(&face.inner_loops)
            {
                add(ring.clone(), true);
            }
        }
    }
    paths
}

// Mesh-plane intersections provide approximate cut contours when B-Rep HLR is unavailable.
fn analytic_contours(
    solid: &SolidShape,
    camera: Camera,
) -> (Vec<SectionHatchLoop>, Vec<Vec<Point>>) {
    let mut bodies = BTreeMap::<_, SectionGraph>::new();
    for face in &solid.faces {
        let graph = bodies.entry(face.component_id.as_deref()).or_default();
        let vertex = |i: u32| {
            let start = (i as usize).checked_mul(3)?;
            let p = face.vertices.get(start..)?.get(..3)?;
            Some([p[0], p[1], p[2]])
        };
        for indices in face.indices.chunks_exact(3) {
            if let (Some(a), Some(b), Some(c)) =
                (vertex(indices[0]), vertex(indices[1]), vertex(indices[2]))
            {
                intersect_triangle(graph, camera, [a, b, c]);
            }
        }
    }
    let (mut contours, mut open) = (Vec::new(), Vec::new());
    for (body_index, graph) in bodies.into_values().enumerate() {
        let (loops, paths) = graph.paths();
        contours.extend(loops.into_iter().map(|points| SectionHatchLoop {
            points,
            body_index,
            is_hole: false,
        }));
        open.extend(paths);
    }
    (contours, open)
}

fn intersect_triangle(graph: &mut SectionGraph, camera: Camera, points: [[f64; 3]; 3]) {
    if !points.into_iter().all(finite3) {
        return;
    }
    let depths = points.map(|p| {
        let z = camera.depth(p);
        if z.abs() <= EPS { 0.0 } else { z }
    });
    if depths == [0.0; 3] {
        for i in 0..3 {
            graph.insert(
                [
                    camera.project(points[i]),
                    camera.project(points[(i + 1) % 3]),
                ],
                true,
            );
        }
        return;
    }
    let mut hits = Vec::with_capacity(2);
    for i in 0..3 {
        let j = (i + 1) % 3;
        if depths[i] == 0.0 {
            hits.push(points[i]);
        } else if depths[j] != 0.0 && (depths[i] > 0.0) != (depths[j] > 0.0) {
            hits.push(lerp3(
                points[i],
                points[j],
                depths[i] / (depths[i] - depths[j]),
            ));
        }
    }
    if let [a, b] = hits.as_slice() {
        graph.insert([camera.project(*a), camera.project(*b)], false);
    }
}

#[derive(Default)]
struct SectionGraph {
    points: Vec<Point>,
    cells: BTreeMap<[i64; 2], Vec<usize>>,
    edges: BTreeSet<[usize; 2]>,
    coplanar: BTreeSet<[usize; 2]>,
}

impl SectionGraph {
    fn vertex(&mut self, point: Point) -> usize {
        let [x, y] = point.map(|coord| (coord / EPS).floor() as i64);
        for dx in -1..=1 {
            for dy in -1..=1 {
                let cell = [x.saturating_add(dx), y.saturating_add(dy)];
                if let Some(index) = self
                    .cells
                    .get(&cell)
                    .into_iter()
                    .flatten()
                    .copied()
                    .find(|&index| near(point, self.points[index]))
                {
                    return index;
                }
            }
        }
        let index = self.points.len();
        self.points.push(point);
        self.cells.entry([x, y]).or_default().push(index);
        index
    }

    fn insert(&mut self, [a, b]: Segment, coplanar: bool) {
        if !finite2(a) || !finite2(b) || near(a, b) {
            return;
        }
        let (a, b) = (self.vertex(a), self.vertex(b));
        if a == b {
            return;
        }
        let edge = [a.min(b), a.max(b)];
        if coplanar {
            // Coplanar mesh triangles share internal diagonals in pairs.
            if !self.coplanar.insert(edge) {
                self.coplanar.remove(&edge);
            }
        } else {
            self.edges.insert(edge);
        }
    }

    fn paths(mut self) -> (Vec<Vec<Point>>, Vec<Vec<Point>>) {
        self.edges.extend(self.coplanar);
        let mut neighbors = vec![Vec::new(); self.points.len()];
        for &[a, b] in &self.edges {
            neighbors[a].push(b);
            neighbors[b].push(a);
        }
        let mut loops = Vec::new();
        let mut open = Vec::new();
        while let Some([a, b]) = self.edges.pop_first() {
            let mut ends = [vec![a], vec![b]];
            for i in 0..2 {
                let mut previous = if i == 0 { b } else { a };
                let mut current = ends[i][0];
                while let &[left, right] = neighbors[current].as_slice() {
                    let next = if left == previous { right } else { left };
                    if !self.edges.remove(&[current.min(next), current.max(next)]) {
                        break;
                    }
                    ends[i].push(next);
                    (previous, current) = (current, next);
                }
            }
            let [front, back] = ends;
            let closed = front.last() == back.last();
            let path: Vec<_> = front
                .into_iter()
                .rev()
                .chain(back)
                .skip(usize::from(closed))
                .map(|index| self.points[index])
                .collect();
            if closed && path.len() >= 3 {
                loops.push(path);
            } else {
                open.push(path);
            }
        }
        (loops, open)
    }
}
