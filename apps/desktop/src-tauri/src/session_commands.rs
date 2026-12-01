//! Tauri IPC for reading `.cadpack` sessions and seeding the built-in demo.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use cad_cadpack::{
    AssemblyTreeNode, BINARY_INSTANCE_RECORD_BYTES, CadpackReader, CadpackWriter, ChunkId,
    ChunkKind, HlodLevel, PrototypeHlodChunk, VirtualAssemblyIndex, build_roi_interface_digest,
    decode_binary_instance_records,
};
use serde::{Deserialize, Serialize};
use tauri::{State, ipc::Response};

use crate::{
    DesktopWorkspace,
    live_attach::inspect_cadpack_roi_digest,
    project_commands::resolve_project_path,
};

const DEFAULT_SEARCH_LIMIT: usize = 100;
const MAX_HLOD_CHUNK_BYTES: u64 = 16 * 1024 * 1024;
const CADPACK_CACHE_ENTRIES: usize = 8;

#[derive(Clone, PartialEq, Eq)]
struct CadpackFileStamp {
    modified: SystemTime,
    len: u64,
}

struct SessionTreeIndex {
    tree: VirtualAssemblyIndex,
    prototype_chunks: Option<BTreeMap<String, PrototypeHlodChunkIds>>,
    poses: Vec<(Option<[f64; 3]>, Option<[f64; 3]>)>,
    position_by_instance_id: HashMap<u32, usize>,
    duplicate_positions: HashMap<u32, Vec<usize>>,
}

impl SessionTreeIndex {
    fn new(
        tree: VirtualAssemblyIndex,
        prototype_chunks: Option<BTreeMap<String, PrototypeHlodChunkIds>>,
        poses: Vec<(Option<[f64; 3]>, Option<[f64; 3]>)>,
    ) -> Self {
        let mut position_by_instance_id = HashMap::with_capacity(tree.len());
        let mut duplicate_positions = HashMap::<u32, Vec<usize>>::new();
        for (position, node) in tree.nodes().iter().enumerate() {
            if let Some(&first_pos) = position_by_instance_id.get(&node.instance_id) {
                duplicate_positions
                    .entry(node.instance_id)
                    .or_insert_with(|| vec![first_pos])
                    .push(position);
            } else {
                position_by_instance_id.insert(node.instance_id, position);
            }
        }
        Self {
            tree,
            prototype_chunks,
            poses,
            position_by_instance_id,
            duplicate_positions,
        }
    }
}

pub struct CachedCadpackSession {
    path: PathBuf,
    stamp: CadpackFileStamp,
    index: Arc<SessionTreeIndex>,
}

pub type CadpackSessionCache = Arc<Mutex<VecDeque<CachedCadpackSession>>>;

pub fn new_cadpack_session_cache() -> CadpackSessionCache {
    Arc::new(Mutex::new(VecDeque::new()))
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct PrototypeHlodChunkIds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlod0: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlod1: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlod2: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct VirtualTreeNode {
    pub instance_id: u32,
    pub parent_id: Option<u32>,
    pub prototype_id: u32,
    pub name: String,
    pub part_number: String,
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub frozen_lightweight: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_mm: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_deg: Option<[f64; 3]>,
}

impl From<AssemblyTreeNode> for VirtualTreeNode {
    fn from(node: AssemblyTreeNode) -> Self {
        Self {
            instance_id: node.instance_id,
            parent_id: node.parent_id,
            prototype_id: node.prototype_id,
            name: node.name,
            part_number: node.part_number,
            bbox_min_mm: node.bbox_min_mm,
            bbox_max_mm: node.bbox_max_mm,
            frozen_lightweight: node.frozen_lightweight,
            origin_mm: None,
            rotation_deg: None,
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub struct TreePageSlice {
    pub offset: usize,
    pub limit: usize,
    pub total_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prototype_chunks: Option<BTreeMap<String, PrototypeHlodChunkIds>>,
    pub nodes: Vec<VirtualTreeNode>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct RoiInterfaceDigest {
    pub roi_min_mm: [f64; 3],
    pub roi_max_mm: [f64; 3],
    pub component_count: usize,
    pub summary_json: String,
}

#[derive(Debug, Deserialize)]
pub struct FetchTreeSliceRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub session_id: String,
    pub offset: usize,
    pub limit: usize,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SearchAssemblyTreeRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub session_id: String,
    pub query: String,
    pub limit: Option<usize>,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FetchHlodChunkRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub session_id: String,
    pub chunk_id: ChunkId,
    pub byte_range: Option<[u64; 2]>,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FetchInterfaceDigestRequest {
    #[serde(default)]
    pub trace_id: Option<String>,
    pub session_id: String,
    pub roi_min_mm: [f64; 3],
    pub roi_max_mm: [f64; 3],
    pub workspace_root: Option<String>,
}

#[tauri::command]
pub async fn fetch_tree_slice(
    request: FetchTreeSliceRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<TreePageSlice, String> {
    let trace_id = request.trace_id.clone();
    let cache = workspace.cadpack_cache().clone();
    in_workspace(&workspace, request.workspace_root.clone(), move |root| {
        crate::observe::traced("fetch_tree_slice", trace_id.as_deref(), |_| {
            fetch_tree_slice_cached(
                root,
                &request.session_id,
                request.offset,
                request.limit,
                Some(&cache),
            )
        })
    })
    .await
}

// The TypeScript transport parses the IPC search result as instance IDs.
#[tauri::command]
pub async fn search_assembly_tree(
    request: SearchAssemblyTreeRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<Vec<u32>, String> {
    let trace_id = request.trace_id.clone();
    let cache = workspace.cadpack_cache().clone();
    in_workspace(&workspace, request.workspace_root.clone(), move |root| {
        crate::observe::traced("search_assembly_tree", trace_id.as_deref(), |_| {
            let query = assembly_search_query(&request.query)?;
            let index = load_tree_index(root, &request.session_id, Some(&cache))?;
            Ok(index
                .tree
                .search_by_name(query, request.limit.unwrap_or(DEFAULT_SEARCH_LIMIT)))
        })
    })
    .await
}

#[tauri::command]
pub async fn fetch_hlod_chunk(
    request: FetchHlodChunkRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<Response, String> {
    let trace_id = request.trace_id.clone();
    in_workspace(&workspace, request.workspace_root.clone(), move |root| {
        crate::observe::traced("fetch_hlod_chunk", trace_id.as_deref(), |_| {
            fetch_hlod_chunk_in(
                root,
                &request.session_id,
                request.chunk_id,
                request.byte_range,
            )
        })
    })
    .await
    .map(Response::new)
}

#[tauri::command]
pub async fn fetch_interface_digest(
    request: FetchInterfaceDigestRequest,
    workspace: State<'_, DesktopWorkspace>,
) -> Result<RoiInterfaceDigest, String> {
    let cache = workspace.cadpack_cache().clone();
    in_workspace(&workspace, request.workspace_root, move |root| {
        fetch_interface_digest_cached(
            root,
            &request.session_id,
            request.roi_min_mm,
            request.roi_max_mm,
            Some(&cache),
        )
    })
    .await
}

async fn in_workspace<T: Send + 'static>(
    workspace: &DesktopWorkspace,
    requested_root: Option<String>,
    read: impl FnOnce(&Path) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let workspace = workspace.clone();
    tauri::async_runtime::spawn_blocking(move || {
        read(workspace.root_for(requested_root.as_deref())?)
    })
    .await
    .map_err(|err| err.to_string())?
}

pub fn fetch_tree_slice_in(
    root: &Path,
    session_id: &str,
    offset: usize,
    limit: usize,
) -> Result<TreePageSlice, String> {
    fetch_tree_slice_cached(root, session_id, offset, limit, None)
}

fn build_virtual_tree_node(
    node: &AssemblyTreeNode,
    (origin_mm, rotation_deg): (Option<[f64; 3]>, Option<[f64; 3]>),
) -> VirtualTreeNode {
    VirtualTreeNode {
        instance_id: node.instance_id,
        parent_id: node.parent_id,
        prototype_id: node.prototype_id,
        name: node.name.clone(),
        part_number: node.part_number.clone(),
        bbox_min_mm: node.bbox_min_mm,
        bbox_max_mm: node.bbox_max_mm,
        frozen_lightweight: node.frozen_lightweight,
        origin_mm,
        rotation_deg,
    }
}

pub fn fetch_tree_slice_cached(
    root: &Path,
    session_id: &str,
    offset: usize,
    limit: usize,
    cache: Option<&CadpackSessionCache>,
) -> Result<TreePageSlice, String> {
    let index = load_tree_index(root, session_id, cache)?;
    let page = index.tree.page_slice(offset, limit);
    let start = page.offset.min(index.tree.len());
    let nodes = page
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| {
            let pose = index.poses.get(start + idx).copied().unwrap_or((None, None));
            build_virtual_tree_node(node, pose)
        })
        .collect();
    Ok(TreePageSlice {
        offset: page.offset,
        limit,
        total_count: page.total,
        prototype_chunks: index.prototype_chunks.clone(),
        nodes,
    })
}

pub fn search_assembly_tree_in(
    root: &Path,
    session_id: &str,
    query: &str,
    limit: Option<usize>,
) -> Result<TreePageSlice, String> {
    search_assembly_tree_cached(root, session_id, query, limit, None)
}

pub fn search_assembly_tree_cached(
    root: &Path,
    session_id: &str,
    query: &str,
    limit: Option<usize>,
    cache: Option<&CadpackSessionCache>,
) -> Result<TreePageSlice, String> {
    let query = assembly_search_query(query)?;
    let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
    let index = load_tree_index(root, session_id, cache)?;
    let ids = index.tree.search_by_name(query, usize::MAX);
    let query = query.to_lowercase();
    let mut duplicate_cursors = HashMap::new();
    let nodes = ids
        .iter()
        .take(limit)
        .map(|&id| {
            let position = if let Some(positions) = index.duplicate_positions.get(&id) {
                // Search returns IDs. Recover the matching occurrence when a pack reuses an ID.
                let remaining = duplicate_cursors
                    .entry(id)
                    .or_insert_with(|| positions.iter());
                remaining
                    .copied()
                    .find(|&position| {
                        let node = &index.tree.nodes()[position];
                        node.name.to_lowercase().contains(&query)
                            || node.part_number.to_lowercase().contains(&query)
                    })
                    .expect("indexed search match")
            } else {
                index.position_by_instance_id[&id]
            };
            let node = &index.tree.nodes()[position];
            let pose = index.poses.get(position).copied().unwrap_or((None, None));
            build_virtual_tree_node(node, pose)
        })
        .collect();
    Ok(TreePageSlice {
        offset: 0,
        limit,
        total_count: ids.len(),
        prototype_chunks: index.prototype_chunks.clone(),
        nodes,
    })
}

fn assembly_search_query(query: &str) -> Result<&str, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Assembly search query must be non-empty".into());
    }
    Ok(query)
}

pub fn fetch_hlod_chunk_in(
    root: &Path,
    session_id: &str,
    chunk_id: ChunkId,
    byte_range: Option<[u64; 2]>,
) -> Result<Vec<u8>, String> {
    let range = byte_range.map(hlod_range).transpose()?;
    let mut file = open_session(root, session_id)?;
    let mut reader = CadpackReader::new(&mut file).map_err(|err| err.to_string())?;
    let entry = reader
        .directory()
        .iter()
        .find(|entry| entry.chunk_id == chunk_id)
        .copied()
        .ok_or_else(|| format!("Chunk {chunk_id} was not found"))?;
    if !matches!(
        entry.kind,
        ChunkKind::Hlod0 | ChunkKind::Hlod1 | ChunkKind::Hlod2
    ) {
        return Err(format!("Chunk {chunk_id} is not an HLOD mesh"));
    }
    let (start, length) = range.unwrap_or((0, entry.length));
    if length > MAX_HLOD_CHUNK_BYTES {
        return Err("HLOD chunk reads must be at most 16 MiB".into());
    }
    if length > entry.length.saturating_sub(start) {
        return Err("HLOD byte range lies outside the chunk".into());
    }
    if start == 0 && length == entry.length {
        return reader
            .read_chunk_bytes(chunk_id)
            .map_err(|err| err.to_string());
    }

    // The parsed directory bounds the chunk, so this seek cannot leave its payload.
    let mut bytes = vec![0; length as usize];
    file.seek(SeekFrom::Start(entry.offset + start))
        .and_then(|_| file.read_exact(&mut bytes))
        .map_err(|err| format!("Cannot read HLOD byte range: {err}"))?;
    Ok(bytes)
}

fn hlod_range([start, end]: [u64; 2]) -> Result<(u64, u64), String> {
    let span = end
        .checked_sub(start)
        .ok_or("HLOD byte range is reversed")?;
    if span >= MAX_HLOD_CHUNK_BYTES {
        return Err("HLOD byte range must be at most 16 MiB".into());
    }
    Ok((start, span + 1))
}

pub fn fetch_interface_digest_in(
    root: &Path,
    session_id: &str,
    roi_min_mm: [f64; 3],
    roi_max_mm: [f64; 3],
) -> Result<RoiInterfaceDigest, String> {
    fetch_interface_digest_cached(root, session_id, roi_min_mm, roi_max_mm, None)
}

pub fn fetch_interface_digest_cached(
    root: &Path,
    session_id: &str,
    roi_min_mm: [f64; 3],
    roi_max_mm: [f64; 3],
    cache: Option<&CadpackSessionCache>,
) -> Result<RoiInterfaceDigest, String> {
    if roi_min_mm
        .into_iter()
        .chain(roi_max_mm)
        .any(|value| !value.is_finite())
    {
        return Err("ROI coordinates must be finite".into());
    }
    let reversed = roi_min_mm
        .into_iter()
        .zip(roi_max_mm)
        .any(|(min, max)| min > max);
    let digest = if cache.is_some() || reversed {
        let tree = load_tree_index(root, session_id, cache)?;
        build_roi_interface_digest(&tree.tree, roi_min_mm, roi_max_mm)
    } else {
        let (path, _) = session_path_and_stamp(root, session_id)?;
        inspect_cadpack_roi_digest(root, &path, roi_min_mm, roi_max_mm)
            .map_err(|err| err.to_string())?
    };
    Ok(RoiInterfaceDigest {
        roi_min_mm,
        roi_max_mm,
        component_count: digest.total_matches,
        summary_json: digest.to_json().map_err(|err| err.to_string())?,
    })
}

#[derive(Clone, Debug, Deserialize)]
struct VirtualTreeNodePayload {
    #[serde(flatten)]
    node: AssemblyTreeNode,
    #[serde(default)]
    origin_mm: Option<[f64; 3]>,
    #[serde(default)]
    rotation_deg: Option<[f64; 3]>,
}

#[derive(Deserialize)]
struct VirtualTreePage {
    offset: usize,
    total: usize,
    #[serde(default)]
    prototype_chunks: Option<BTreeMap<String, PrototypeHlodChunkIds>>,
    nodes: Vec<VirtualTreeNodePayload>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum VirtualTreeChunk {
    Page(VirtualTreePage),
    Nodes(Vec<VirtualTreeNodePayload>),
}

const HLD1_HEADER_BYTES: usize = 56;
const HLD1_MAGIC: [u8; 4] = *b"HLD1";
const HLD1_VERSION: u32 = 1;

fn load_cadpack_tree_data(path: &Path) -> Result<SessionTreeIndex, String> {
    let mut file = File::open(path).map_err(|err| format!("Cannot open session CAD pack: {err}"))?;
    let mut reader = CadpackReader::new(&mut file)
        .map_err(|err| format!("cannot read cadpack `{}`: {err}", path.display()))?;
    let chunk_ids: Vec<_> = reader
        .directory()
        .iter()
        .filter(|entry| entry.kind == ChunkKind::VirtualTree)
        .map(|entry| entry.chunk_id)
        .collect();
    if chunk_ids.is_empty() {
        return Err("cadpack has no virtual assembly tree".into());
    }
    let hlod_entries: Vec<_> = reader
        .directory()
        .iter()
        .filter(|entry| {
            matches!(
                entry.kind,
                ChunkKind::Hlod0 | ChunkKind::Hlod1 | ChunkKind::Hlod2
            ) && entry.length >= HLD1_HEADER_BYTES as u64
        })
        .copied()
        .collect();

    let mut pages = Vec::with_capacity(chunk_ids.len());
    let mut binary_nodes = Vec::new();
    for chunk_id in chunk_ids {
        let bytes = reader
            .read_chunk_bytes(chunk_id)
            .map_err(|err| format!("cannot read virtual tree chunk {chunk_id}: {err}"))?;
        let json_chunk = serde_json::from_slice::<VirtualTreeChunk>(&bytes);
        if json_chunk.is_err()
            && !bytes.starts_with(b"{")
            && !bytes.starts_with(b"[")
            && bytes.len().is_multiple_of(BINARY_INSTANCE_RECORD_BYTES)
        {
            let decoded = decode_binary_instance_records(&bytes)
                .map_err(|err| format!("cannot decode virtual tree chunk {chunk_id}: {err}"))?;
            binary_nodes.extend(decoded);
            continue;
        }
        let chunk: VirtualTreeChunk = json_chunk
            .map_err(|err| format!("cannot decode virtual tree chunk {chunk_id}: {err}"))?;
        pages.push(match chunk {
            VirtualTreeChunk::Page(page) => page,
            VirtualTreeChunk::Nodes(nodes) => VirtualTreePage {
                offset: 0,
                total: nodes.len(),
                prototype_chunks: None,
                nodes,
            },
        });
    }
    drop(reader);

    pages.sort_by_key(|page| page.offset);
    let total = pages.first().map_or(0, |page| page.total);
    let json_node_count = pages.iter().map(|page| page.nodes.len()).sum::<usize>();
    let mut nodes = Vec::with_capacity(json_node_count + binary_nodes.len());
    let mut poses = Vec::with_capacity(json_node_count + binary_nodes.len());
    let mut prototype_chunks = BTreeMap::new();
    for page in pages {
        if page.offset != nodes.len()
            || page.total != total
            || page.nodes.len() > total.saturating_sub(page.offset)
        {
            return Err("cadpack virtual assembly tree pages are inconsistent".into());
        }
        if let Some(chunks) = page.prototype_chunks {
            prototype_chunks.extend(chunks);
        }
        for payload in page.nodes {
            nodes.push(payload.node);
            poses.push((payload.origin_mm, payload.rotation_deg));
        }
    }
    if nodes.len() != total {
        return Err("cadpack virtual assembly tree is incomplete".into());
    }
    if !binary_nodes.is_empty() {
        poses.resize(nodes.len() + binary_nodes.len(), (None, None));
        nodes.extend(binary_nodes);
    }

    if prototype_chunks.is_empty() {
        for entry in hlod_entries {
            let mut header = [0_u8; HLD1_HEADER_BYTES];
            if file.seek(SeekFrom::Start(entry.offset)).is_err()
                || file.read_exact(&mut header).is_err()
            {
                continue;
            }
            if header[0..4] != HLD1_MAGIC {
                continue;
            }
            let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
            if version != HLD1_VERSION {
                continue;
            }
            let expected_level = match entry.kind {
                ChunkKind::Hlod0 => 0_u8,
                ChunkKind::Hlod1 => 1_u8,
                ChunkKind::Hlod2 => 2_u8,
                _ => continue,
            };
            if header[12] != expected_level {
                continue;
            }
            let prototype_id = u32::from_le_bytes(header[8..12].try_into().unwrap());
            let record = prototype_chunks
                .entry(prototype_id.to_string())
                .or_default();
            match entry.kind {
                ChunkKind::Hlod0 => record.hlod0 = Some(entry.chunk_id),
                ChunkKind::Hlod1 => record.hlod1 = Some(entry.chunk_id),
                ChunkKind::Hlod2 => record.hlod2 = Some(entry.chunk_id),
                _ => {}
            }
        }
    }

    let prototype_chunks = (!prototype_chunks.is_empty()).then_some(prototype_chunks);
    Ok(SessionTreeIndex::new(
        VirtualAssemblyIndex::new(nodes),
        prototype_chunks,
        poses,
    ))
}

fn load_tree_index(
    root: &Path,
    session_id: &str,
    cache: Option<&CadpackSessionCache>,
) -> Result<Arc<SessionTreeIndex>, String> {
    let (canonical_path, stamp) = session_path_and_stamp(root, session_id)?;
    if let Some(cache) = cache {
        let mut guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = guard
            .iter()
            .position(|entry| entry.path == canonical_path && entry.stamp == stamp)
        {
            let entry = guard.remove(pos).expect("position valid");
            let index = Arc::clone(&entry.index);
            guard.push_front(entry);
            return Ok(index);
        }
    }

    let index = Arc::new(load_cadpack_tree_data(&canonical_path)?);
    let current_stamp = read_stamp(&canonical_path)?;
    if current_stamp != stamp {
        return Err("Session CAD pack changed while its virtual tree was loading".into());
    }

    if let Some(cache) = cache {
        let mut guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = guard.iter().position(|entry| entry.path == canonical_path) {
            guard.remove(pos);
        }
        guard.push_front(CachedCadpackSession {
            path: canonical_path,
            stamp,
            index: Arc::clone(&index),
        });
        guard.truncate(CADPACK_CACHE_ENTRIES);
    }
    Ok(index)
}

fn read_stamp(path: &Path) -> Result<CadpackFileStamp, String> {
    let metadata = path
        .symlink_metadata()
        .map_err(|err| format!("Cannot access session CAD pack: {err}"))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("Session CAD pack must be a regular file inside the desktop workspace".into());
    }
    let modified = metadata
        .modified()
        .map_err(|err| format!("Cannot read session CAD pack mtime: {err}"))?;
    Ok(CadpackFileStamp {
        modified,
        len: metadata.len(),
    })
}

fn resolve_session_path(root: &Path, session_id: &str) -> Result<PathBuf, String> {
    if session_id
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("cadpack"))
    {
        let direct = resolve_project_path(root, session_id)?;
        if session_id.contains(['/', '\\'])
            || !matches!(direct.symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound)
        {
            return Ok(direct);
        }
        for directory in ["sessions", "assets"] {
            let candidate = resolve_project_path(root, &format!("{directory}/{session_id}"))?;
            if !matches!(candidate.symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound)
            {
                return Ok(candidate);
            }
        }
        return Ok(direct);
    }
    if session_id.is_empty()
        || session_id == "."
        || session_id.contains("..")
        || session_id.contains(['/', '\\', ':', '?', '#'])
        || session_id.chars().any(char::is_control)
    {
        return Err("Session ID must be a single filename inside the desktop workspace".into());
    }
    let filename = format!("{session_id}.cadpack");
    let nested = resolve_project_path(root, &format!("sessions/{filename}"))?;
    if matches!(nested.symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound) {
        return resolve_project_path(root, &filename);
    }
    Ok(nested)
}

fn session_path_and_stamp(
    root: &Path,
    session_id: &str,
) -> Result<(PathBuf, CadpackFileStamp), String> {
    let path = resolve_session_path(root, session_id)?;
    if session_id == "demo"
        && matches!(path.symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound)
    {
        seed_demo_session(&path).map_err(|err| format!("Cannot seed demo CAD pack: {err}"))?;
    }
    let stamp = read_stamp(&path)?;
    let canonical = fs::canonicalize(&path)
        .map_err(|err| format!("Cannot canonicalize session CAD pack: {err}"))?;
    Ok((canonical, stamp))
}

fn open_session(root: &Path, session_id: &str) -> Result<File, String> {
    let (path, _) = session_path_and_stamp(root, session_id)?;
    File::open(&path).map_err(|err| format!("Cannot open session CAD pack: {err}"))
}

fn seed_demo_session(path: &Path) -> io::Result<()> {
    let tree = VirtualAssemblyIndex::new(vec![
        AssemblyTreeNode {
            instance_id: 1,
            parent_id: None,
            prototype_id: 0,
            name: "Stepper drive assembly".into(),
            part_number: "DRV-ASM-001".into(),
            bbox_min_mm: [0.0, 0.0, 0.0],
            bbox_max_mm: [140.0, 90.0, 78.0],
            frozen_lightweight: true,
        },
        AssemblyTreeNode {
            instance_id: 2,
            parent_id: Some(1),
            prototype_id: 1,
            name: "Aluminum mounting plate".into(),
            part_number: "DRV-PLT-140".into(),
            bbox_min_mm: [0.0, 0.0, 0.0],
            bbox_max_mm: [140.0, 90.0, 12.0],
            frozen_lightweight: true,
        },
        AssemblyTreeNode {
            instance_id: 3,
            parent_id: Some(1),
            prototype_id: 2,
            name: "NEMA 23 stepper motor".into(),
            part_number: "DRV-MTR-023".into(),
            bbox_min_mm: [42.0, 16.0, 12.0],
            bbox_max_mm: [98.0, 72.0, 70.0],
            frozen_lightweight: true,
        },
        AssemblyTreeNode {
            instance_id: 4,
            parent_id: Some(1),
            prototype_id: 3,
            name: "Terminal cover".into(),
            part_number: "DRV-CVR-080".into(),
            bbox_min_mm: [30.0, 10.0, 70.0],
            bbox_max_mm: [110.0, 80.0, 78.0],
            frozen_lightweight: true,
        },
    ]);

    let mut writer = CadpackWriter::new();
    let tree_bytes = serde_json::to_vec(&tree.page_slice(0, tree.len()))?;
    writer
        .add_chunk(40, ChunkKind::VirtualTree, tree_bytes)
        .map_err(io::Error::other)?;
    for node in tree.nodes() {
        for (level, kind) in [
            (HlodLevel::Hlod0Fine, ChunkKind::Hlod0),
            (HlodLevel::Hlod1Medium, ChunkKind::Hlod1),
            (HlodLevel::Hlod2Coarse, ChunkKind::Hlod2),
        ] {
            let chunk_id = node.prototype_id * 10 + u32::from(level.as_u8());
            let bytes = demo_hlod_box(node, level)
                .encode()
                .map_err(io::Error::other)?;
            writer
                .add_chunk(chunk_id, kind, bytes)
                .map_err(io::Error::other)?;
        }
    }

    // Publish the complete pack without replacing one created by another request.
    static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
    let (stage, file) = loop {
        let stage = path.with_file_name(format!(
            ".demo-cadpack-{}-{}",
            std::process::id(),
            NEXT_STAGE.fetch_add(1, Ordering::Relaxed),
        ));
        match File::create_new(&stage) {
            Ok(file) => break (stage, file),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };
    let result = writer
        .write_to(file)
        .map_err(io::Error::other)
        .and_then(|()| fs::hard_link(&stage, path));
    let _ = fs::remove_file(&stage);
    match result {
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

fn demo_hlod_box(node: &AssemblyTreeNode, level: HlodLevel) -> PrototypeHlodChunk {
    let anchor_mm = node.bbox_min_mm;
    let [x, y, z] = std::array::from_fn(|axis| node.bbox_max_mm[axis] - anchor_mm[axis]);
    // Separate vertices keep the winding, normals, and face slots distinct at each face.
    let faces = [
        ([0.0; 3], [0.0, 0.0, z], [0.0, y, 0.0], [-1.0, 0.0, 0.0]),
        ([x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z], [1.0, 0.0, 0.0]),
        ([0.0; 3], [x, 0.0, 0.0], [0.0, 0.0, z], [0.0, -1.0, 0.0]),
        ([0.0, y, 0.0], [0.0, 0.0, z], [x, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0; 3], [0.0, y, 0.0], [x, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, 0.0, z], [x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, 1.0]),
    ];
    let divisions = 3 - u32::from(level.as_u8());
    let stride = divisions + 1;
    let mut chunk = PrototypeHlodChunk {
        prototype_id: node.prototype_id,
        level,
        anchor_mm,
        vertices_local: Vec::new(),
        normals: Vec::new(),
        face_slot_ids: Vec::new(),
        indices: Vec::new(),
    };
    for (slot, (origin, right, up, normal)) in (0..).zip(faces) {
        let base = slot * stride * stride;
        for row in 0..=divisions {
            for col in 0..=divisions {
                chunk.vertices_local.push(std::array::from_fn(|axis| {
                    (origin[axis]
                        + right[axis] * f64::from(col) / f64::from(divisions)
                        + up[axis] * f64::from(row) / f64::from(divisions))
                        as f32
                }));
                chunk.normals.push(normal);
                chunk.face_slot_ids.push(slot);
            }
        }
        for row in 0..divisions {
            for col in 0..divisions {
                let corner = base + row * stride + col;
                chunk.indices.extend([
                    corner,
                    corner + 1,
                    corner + stride + 1,
                    corner,
                    corner + stride + 1,
                    corner + stride,
                ]);
            }
        }
    }
    chunk
}
