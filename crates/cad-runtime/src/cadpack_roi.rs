//! Shared `.cadpack` virtual assembly tree loading and ROI digest queries.

use std::fs::File;
use std::path::Path;

use cad_cadpack::{
    AssemblyTreeNode, BINARY_INSTANCE_RECORD_BYTES, CadpackReader, ChunkKind, RoiInterfaceDigest,
    VirtualAssemblyIndex, build_roi_interface_digest_sorted, decode_binary_instance_records,
};
use serde::Deserialize;

use crate::error::RuntimeError;
use crate::sandbox::resolve_in_workspace;

#[derive(Deserialize)]
struct VirtualTreePage {
    offset: usize,
    total: usize,
    nodes: Vec<AssemblyTreeNode>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum VirtualTreeChunk {
    Page(VirtualTreePage),
    Nodes(Vec<AssemblyTreeNode>),
}

/// Load and validate all `VirtualTree` chunks of a `.cadpack` file into a [`VirtualAssemblyIndex`].
pub fn load_cadpack_index(path: &Path) -> Result<VirtualAssemblyIndex, RuntimeError> {
    let file = File::open(path)?;
    let mut reader = CadpackReader::new(file)
        .map_err(|err| RuntimeError::Invalid(format!("cannot read cadpack `{}`: {err}", path.display())))?;
    let chunk_ids: Vec<_> = reader
        .directory()
        .iter()
        .filter(|entry| entry.kind == ChunkKind::VirtualTree)
        .map(|entry| entry.chunk_id)
        .collect();
    if chunk_ids.is_empty() {
        return Err(RuntimeError::Invalid(
            "cadpack has no virtual assembly tree".into(),
        ));
    }
    let mut pages = Vec::with_capacity(chunk_ids.len());
    let mut binary_nodes = Vec::new();
    for chunk_id in chunk_ids {
        let bytes = reader.read_chunk_bytes(chunk_id).map_err(|err| {
            RuntimeError::Invalid(format!("cannot read virtual tree chunk {chunk_id}: {err}"))
        })?;
        let json_chunk = serde_json::from_slice::<VirtualTreeChunk>(&bytes);
        if json_chunk.is_err()
            && !bytes.starts_with(b"{")
            && !bytes.starts_with(b"[")
            && bytes.len().is_multiple_of(BINARY_INSTANCE_RECORD_BYTES)
        {
            let decoded = decode_binary_instance_records(&bytes).map_err(|err| {
                RuntimeError::Invalid(format!(
                    "cannot decode virtual tree chunk {chunk_id}: {err}"
                ))
            })?;
            binary_nodes.extend(decoded);
            continue;
        }
        let chunk: VirtualTreeChunk = json_chunk.map_err(|err| {
            RuntimeError::Invalid(format!(
                "cannot decode virtual tree chunk {chunk_id}: {err}"
            ))
        })?;
        pages.push(match chunk {
            VirtualTreeChunk::Page(page) => page,
            VirtualTreeChunk::Nodes(nodes) => VirtualTreePage {
                offset: 0,
                total: nodes.len(),
                nodes,
            },
        });
    }
    pages.sort_by_key(|page| page.offset);
    let total = pages.first().map_or(0, |page| page.total);
    let json_node_count = pages.iter().map(|page| page.nodes.len()).sum::<usize>();
    let mut nodes = Vec::with_capacity(json_node_count + binary_nodes.len());
    for page in pages {
        if page.offset != nodes.len()
            || page.total != total
            || page.nodes.len() > total.saturating_sub(page.offset)
        {
            return Err(RuntimeError::Invalid(
                "cadpack virtual assembly tree pages are inconsistent".into(),
            ));
        }
        nodes.extend(page.nodes);
    }
    if nodes.len() != total {
        return Err(RuntimeError::Invalid(
            "cadpack virtual assembly tree is incomplete".into(),
        ));
    }
    nodes.extend(binary_nodes);
    Ok(VirtualAssemblyIndex::new(nodes))
}

/// Resolve `cadpack_path` inside `workspace_root` and compute a bounded spatial ROI digest.
pub fn inspect_cadpack_roi_digest(
    workspace_root: &Path,
    cadpack_path: &Path,
    min_mm: [f64; 3],
    max_mm: [f64; 3],
) -> Result<RoiInterfaceDigest, RuntimeError> {
    if min_mm
        .into_iter()
        .chain(max_mm)
        .any(|value| !value.is_finite())
    {
        return Err(RuntimeError::Invalid(
            "ROI coordinates must be finite".into(),
        ));
    }
    if min_mm.into_iter().zip(max_mm).any(|(min, max)| min > max) {
        return Err(RuntimeError::Invalid(
            "ROI minimum must not exceed its maximum".into(),
        ));
    }
    let resolved = resolve_in_workspace(workspace_root, cadpack_path)?;
    let meta = std::fs::symlink_metadata(&resolved)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(RuntimeError::Invalid(
            "cadpack path must be a regular file inside the workspace".into(),
        ));
    }
    let index = load_cadpack_index(&resolved)?;
    Ok(build_roi_interface_digest_sorted(
        &index, min_mm, max_mm, None,
    ))
}
