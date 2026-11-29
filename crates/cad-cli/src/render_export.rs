//! Write runtime-rendered PNGs and optional semantic sidecars to CLI output paths.

use cad_kernel_occt::{BBox3, SolidShape};
use cad_runtime::{RenderPaths, RenderRequest, RuntimeError};
use std::path::Path;

pub fn export(
    solid: &SolidShape,
    bbox: &BBox3,
    output: &Path,
    views_text: &str,
    size_text: &str,
    semantic: bool,
) -> Result<RenderPaths, String> {
    let views: Vec<_> = views_text.split(',').collect();
    let (width, height) = parse_size(size_text)?;
    let request = RenderRequest::new(&views, width, height).map_err(render_message)?;
    #[cfg(not(feature = "wgpu-renderer"))]
    {
        let _ = (solid, bbox, output, semantic, request);
        Err(
            "this cad-cli was built without --features wgpu-renderer, so shaded images cannot be written"
                .into(),
        )
    }
    #[cfg(feature = "wgpu-renderer")]
    request.export_solid(solid, bbox, output, semantic)
}

fn render_message(err: RuntimeError) -> String {
    match err {
        RuntimeError::Invalid(message) | RuntimeError::Eval(message) => message,
        other => other.to_string(),
    }
}

fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let trimmed = text.trim();
    let Some((width_text, height_text)) =
        trimmed.split_once('x').or_else(|| trimmed.split_once('X'))
    else {
        return Err(format!("render size `{text}` must look like 1024x768"));
    };
    let width = width_text
        .trim()
        .parse()
        .map_err(|_| format!("bad render width `{width_text}`"))?;
    let height = height_text
        .trim()
        .parse()
        .map_err(|_| format!("bad render height `{height_text}`"))?;
    Ok((width, height))
}
