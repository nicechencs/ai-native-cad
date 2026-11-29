//! Shared in-memory shaded and semantic rendering for sessions and CLI export.

#[cfg(feature = "wgpu-renderer")]
use std::fs;
use std::path::Path;
#[cfg(feature = "wgpu-renderer")]
use std::path::PathBuf;

use cad_kernel_occt::{BBox3, SolidShape};
use cad_render::ViewPreset;
use cad_syntax::Span;
use serde::Serialize;

use crate::RuntimeError;

const RENDERER_DISABLED: &str = "cad-runtime was built without the wgpu-renderer feature";

/// Return a public-safe explanation for recognized renderer availability failures.
/// Other failures may contain backend details and should not be relayed verbatim.
pub fn render_availability_diagnostic(error: &RuntimeError) -> Option<&'static str> {
    match error {
        RuntimeError::Eval(message) if message == RENDERER_DISABLED => {
            Some("Shaded rendering is disabled in this build.")
        }
        RuntimeError::Eval(message)
            if message == "no hardware GPU adapter; software fallback: no software GPU adapter" =>
        {
            Some("No hardware or software GPU adapter is available for shaded rendering.")
        }
        _ => None,
    }
}

/// Render an evaluated solid to PNGs in memory without creating any files.
pub fn render_views_in_memory(
    solid: &SolidShape,
    bbox: &BBox3,
    views: &[&str],
    width: u32,
    height: u32,
    include_semantic: bool,
) -> Result<Vec<RenderedView>, RuntimeError> {
    RenderRequest::new(views, width, height)?.render_solid(solid, bbox, include_semantic)
}

/// Paths written by an on-disk render export.
pub struct RenderPaths {
    pub output: String,
    pub semantic: Option<String>,
}

/// One shaded PNG, with an optional matching semantic mask and legend.
#[derive(Debug)]
pub struct RenderedView {
    pub view: String,
    pub png: Vec<u8>,
    pub semantic: Option<RenderedSemantic>,
}

#[derive(Debug)]
pub struct RenderedSemantic {
    pub mask_png: Vec<u8>,
    pub entries: Vec<RenderedSemanticEntry>,
}

/// Links a semantic mask color to a visible face or edge.
#[derive(Debug, Serialize)]
pub struct RenderedSemanticEntry {
    pub color: String,
    pub instance_index: u32,
    pub component_id: Option<String>,
    pub face_id: String,
    pub is_edge: bool,
    pub ast_span: Span,
}

/// Validated render parameters; view names are normalized and kept in request order.
pub struct RenderRequest {
    views: Vec<(&'static str, ViewPreset)>,
    width: u32,
    height: u32,
}

impl RenderRequest {
    pub fn new(views: &[&str], width: u32, height: u32) -> Result<Self, RuntimeError> {
        if views.is_empty() {
            return Err(RuntimeError::Invalid(
                "choose at least one render view".into(),
            ));
        }
        let mut presets = Vec::new();
        for raw in views {
            let name = raw.trim().to_ascii_lowercase();
            let (name, preset) = match name.as_str() {
                "iso" => ("iso", ViewPreset::Iso),
                "front" => ("front", ViewPreset::Front),
                "top" => ("top", ViewPreset::Top),
                "right" => ("right", ViewPreset::Right),
                "" => return Err(RuntimeError::Invalid("render view name is empty".into())),
                other => {
                    return Err(RuntimeError::Invalid(format!(
                        "unknown render view `{other}`; use iso, front, top, right"
                    )));
                }
            };
            if presets.iter().any(|(seen, _)| *seen == name) {
                return Err(RuntimeError::Invalid(format!(
                    "render view `{name}` is listed twice"
                )));
            }
            presets.push((name, preset));
        }
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(RuntimeError::Invalid(
                "render size must be between 1 and 4096 pixels".into(),
            ));
        }
        Ok(Self {
            views: presets,
            width,
            height,
        })
    }

    pub fn view_names(&self) -> impl ExactSizeIterator<Item = &'static str> + '_ {
        self.views.iter().map(|(name, _)| *name)
    }

    /// Render an already evaluated solid without writing files.
    pub fn render_solid(
        &self,
        solid: &SolidShape,
        bbox: &BBox3,
        include_semantic: bool,
    ) -> Result<Vec<RenderedView>, RuntimeError> {
        self.render_solids([(None, solid)], bbox, include_semantic)
    }

    /// Write PNGs and optional semantic sidecars to a caller-selected path.
    /// Only pass trusted paths here; this standalone writer does not apply a workspace sandbox.
    pub fn export_solid(
        &self,
        solid: &SolidShape,
        bbox: &BBox3,
        output: &Path,
        include_semantic: bool,
    ) -> Result<RenderPaths, String> {
        #[cfg(feature = "wgpu-renderer")]
        {
            write_views(solid, bbox, output, self, include_semantic)
        }
        #[cfg(not(feature = "wgpu-renderer"))]
        {
            let _ = (solid, bbox, output, include_semantic);
            Err(RENDERER_DISABLED.into())
        }
    }

    pub(crate) fn render_solids<'a>(
        &self,
        solids: impl IntoIterator<Item = (Option<&'a str>, &'a SolidShape)>,
        bbox: &BBox3,
        include_semantic: bool,
    ) -> Result<Vec<RenderedView>, RuntimeError> {
        #[cfg(not(feature = "wgpu-renderer"))]
        {
            let _ = (solids, bbox, include_semantic, self.width, self.height);
            Err(RuntimeError::Eval(RENDERER_DISABLED.into()))
        }
        #[cfg(feature = "wgpu-renderer")]
        {
            let mut scenes = solids.into_iter().map(|(node_id, solid)| {
                let mut scene = cad_render::CompactScene::from_solid(solid);
                if let Some(node_id) = node_id {
                    for instance in &mut scene.instances {
                        if instance.component_id.is_none() {
                            instance.component_id = Some(node_id.to_owned());
                        }
                    }
                }
                scene
            });
            let mut scene = scenes.next().ok_or_else(|| {
                RuntimeError::ValidationFailed("document has no evaluated solid".into())
            })?;
            for other in scenes {
                let offset = scene.prototypes.len() as u32;
                scene.prototypes.extend(other.prototypes);
                scene
                    .instances
                    .extend(other.instances.into_iter().map(|mut instance| {
                        instance.prototype_index += offset;
                        instance
                    }));
                scene.kind = "assembly".into();
            }
            self.render_scene(&scene, bbox, include_semantic)
                .map_err(RuntimeError::Eval)
        }
    }

    #[cfg(feature = "wgpu-renderer")]
    fn render_scene(
        &self,
        scene: &cad_render::CompactScene,
        bbox: &BBox3,
        include_semantic: bool,
    ) -> Result<Vec<RenderedView>, String> {
        use cad_render::{RenderEngine, RenderPassOptions};

        let engine = RenderEngine::new(self.width, self.height)?;
        let options = RenderPassOptions::default();
        let portrait_scale = (f64::from(self.height) / f64::from(self.width)).max(1.0);
        self.views
            .iter()
            .map(|&(name, preset)| {
                let camera = framed_camera(preset, bbox, portrait_scale);
                let (png, semantic) = if include_semantic {
                    let frame = engine.render_with_options(scene, &camera, &options)?;
                    let (mask, entries) = frame.semantic_mask(scene);
                    let semantic = RenderedSemantic {
                        mask_png: mask.to_png()?,
                        entries: entries
                            .into_iter()
                            .map(|entry| RenderedSemanticEntry {
                                color: entry.color,
                                instance_index: entry.instance_index,
                                component_id: entry.component_id,
                                face_id: entry.face_id,
                                is_edge: entry.is_edge,
                                ast_span: entry.ast_span,
                            })
                            .collect(),
                    };
                    (frame.image.to_png()?, Some(semantic))
                } else {
                    (
                        engine
                            .render_image_only(scene, &camera, &options)?
                            .to_png()?,
                        None,
                    )
                };
                Ok(RenderedView {
                    view: name.to_owned(),
                    png,
                    semantic,
                })
            })
            .collect()
    }
}

#[cfg(feature = "wgpu-renderer")]
fn framed_camera(preset: ViewPreset, bbox: &BBox3, portrait_scale: f64) -> cad_render::Camera {
    let (center, span) = if bbox.is_valid() {
        let [x, y, z] = bbox.size();
        let diagonal = x.hypot(y).hypot(z).max(1.0);
        (
            std::array::from_fn(|axis| bbox.min[axis].midpoint(bbox.max[axis])),
            diagonal,
        )
    } else {
        ([0.0; 3], 100.0)
    };
    let mut camera = cad_render::Camera::preset(preset, center, span * 4.0);
    camera.ortho_height_mm = span * 1.35 * portrait_scale;
    camera
}

#[cfg(feature = "wgpu-renderer")]
fn is_png(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

#[cfg(feature = "wgpu-renderer")]
struct Shot {
    image: PathBuf,
    mask: PathBuf,
}

#[cfg(feature = "wgpu-renderer")]
fn shots(output: &Path, request: &RenderRequest) -> Result<(Vec<Shot>, PathBuf), String> {
    let views = request.view_names();
    if is_png(output) {
        if views.len() != 1 {
            return Err(
                "pass a directory to --out-render when exporting more than one view".into(),
            );
        }
        let stem = output
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("render path `{}` is not valid UTF-8", output.display()))?;
        let mask = output.with_file_name(format!("{stem}.mask.png"));
        let legend = output.with_file_name(format!("{stem}.semantic.json"));
        return Ok((
            vec![Shot {
                image: output.to_path_buf(),
                mask,
            }],
            legend,
        ));
    }
    Ok((
        views
            .map(|name| Shot {
                image: output.join(format!("{name}.png")),
                mask: output.join(format!("{name}.mask.png")),
            })
            .collect(),
        output.join("semantic.json"),
    ))
}

#[cfg(feature = "wgpu-renderer")]
fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create `{}`: {err}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|err| format!("write `{}`: {err}", path.display()))
}

#[cfg(feature = "wgpu-renderer")]
fn write_views(
    solid: &SolidShape,
    bbox: &BBox3,
    output: &Path,
    request: &RenderRequest,
    semantic: bool,
) -> Result<RenderPaths, String> {
    let (shots, legend_path) = shots(output, request)?;
    if !is_png(output) {
        fs::create_dir_all(output)
            .map_err(|err| format!("create `{}`: {err}", output.display()))?;
    }
    let views = request
        .render_solid(solid, bbox, semantic)
        .map_err(|err| match err {
            RuntimeError::Eval(message) => message,
            other => other.to_string(),
        })?;
    let mut legends = Vec::new();
    for (shot, rendered) in shots.iter().zip(views) {
        write_bytes(&shot.image, &rendered.png)?;
        if let Some(semantic) = rendered.semantic {
            write_bytes(&shot.mask, &semantic.mask_png)?;
            legends.push(ViewLegend {
                view: rendered.view,
                image: shot.image.to_string_lossy().into_owned(),
                mask: shot.mask.to_string_lossy().into_owned(),
                entries: semantic.entries,
            });
        }
    }
    let semantic_path = if semantic {
        #[derive(Serialize)]
        struct SemanticDocument {
            width: u32,
            height: u32,
            views: Vec<ViewLegend>,
        }
        let json = serde_json::to_string_pretty(&SemanticDocument {
            width: request.width,
            height: request.height,
            views: legends,
        })
        .map_err(|err| format!("semantic legend: {err}"))?;
        write_bytes(&legend_path, json.as_bytes())?;
        Some(legend_path.to_string_lossy().into_owned())
    } else {
        None
    };
    Ok(RenderPaths {
        output: output.to_string_lossy().into_owned(),
        semantic: semantic_path,
    })
}

#[cfg(feature = "wgpu-renderer")]
#[derive(serde::Serialize)]
struct ViewLegend {
    view: String,
    image: String,
    mask: String,
    entries: Vec<RenderedSemanticEntry>,
}
