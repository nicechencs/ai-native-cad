//! Cadpack export and queries, plus mesh-based manufacturing checks.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
#[cfg(windows)]
use std::io::ErrorKind;
use std::path::Path;
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use cad_cadpack::{
    AssemblyTreeNode, BINARY_INSTANCE_RECORD_BYTES, CadpackReader, CadpackStreamWriter, ChunkKind,
    HlodLevel, PrototypeHlodChunk, VirtualAssemblyIndex, build_roi_interface_digest,
    build_roi_interface_digest_sorted, decode_binary_instance_records,
};
use cad_container::AicadProject;
use cad_evaluator::{GraphEvalReport, GraphEvaluator};
use cad_gpu_compute::{
    DfmConfig, DfmViolationKind, GpuComputeBackend, TriRef, evaluate_raybeam_dfm,
};
use cad_ir::{CanonicalGraph, IrNode, IrType, IrValue, NodeId, NodeKind, NodeState};
use cad_kernel_occt::{BRepFace, GeometryKernel, Mat4, SolidShape};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::project::{CommandOutput, ProjectFormat, input_vec3};

type Point = [f64; 3];

const MAX_CADPACK_INSTANCES: usize = 1_000_000;
const MAX_DFM_INSTANCES: usize = 4_096;
const VIRTUAL_TREE_PAGE_LIMIT: usize = 16_384;

pub(super) fn parse_vec3(value: &str) -> Result<Point, String> {
    let coordinates = value
        .split(',')
        .map(|coordinate| coordinate.trim().parse::<f64>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "expected three finite coordinates separated by commas")?;
    match coordinates.as_slice() {
        &[x, y, z] if x.is_finite() && y.is_finite() && z.is_finite() => Ok([x, y, z]),
        _ => Err("expected three finite coordinates separated by commas".into()),
    }
}

pub(super) fn export(
    path: &Path,
    out: &Path,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    let (scene, _cache_hits) = evaluate_scene(path, kernel)?;
    ensure!(
        out.canonicalize().ok().as_ref() != Some(&path.canonicalize()?),
        "cadpack output must differ from the input project"
    );

    let prototype_count = scene.prototypes.len();
    let instance_count = scene.instances.len();
    let (chunk_count, digest_size) = write_pack(out, |file| {
        let mut stream = CadpackStreamWriter::start(file)?;
        let mut chunk_count = 0_usize;
        let mut prototype_chunks = BTreeMap::new();
        for (proto_idx, body) in scene.prototypes.into_iter().enumerate() {
            let proto_id = u32::try_from(proto_idx).context("too many cadpack prototypes")?;
            let body_bounds = body.mesh.bounds();
            let mut hlods = [0_u32; 3];
            for (slot, (level, kind, divisions)) in [
                (HlodLevel::Hlod0Fine, ChunkKind::Hlod0, None),
                (HlodLevel::Hlod1Medium, ChunkKind::Hlod1, Some(16)),
                (HlodLevel::Hlod2Coarse, ChunkKind::Hlod2, Some(4)),
            ]
            .into_iter()
            .enumerate()
            {
                let chunk_id = u32::try_from(chunk_count).context("too many cadpack chunks")?;
                let mesh = body.mesh.hlod(proto_id, level, body_bounds, divisions)?;
                stream.write_chunk(chunk_id, kind, &mesh.encode()?)?;
                chunk_count += 1;
                hlods[slot] = chunk_id;
            }
            prototype_chunks.insert(
                proto_id.to_string(),
                PrototypeHlodChunkIds {
                    hlod0: hlods[0],
                    hlod1: hlods[1],
                    hlod2: hlods[2],
                },
            );
        }

        let mut nodes = Vec::with_capacity(instance_count);
        let mut poses = Vec::with_capacity(instance_count);
        let mut bounds = Bounds::empty();
        for (index, instance) in scene.instances.into_iter().enumerate() {
            let instance_id = u32::try_from(index).context("too many cadpack instances")?;
            bounds.include(instance.bounds.min);
            bounds.include(instance.bounds.max);
            nodes.push(AssemblyTreeNode {
                instance_id,
                parent_id: None,
                prototype_id: instance.prototype_id,
                name: instance.name,
                part_number: instance.part_number,
                bbox_min_mm: instance.bounds.min,
                bbox_max_mm: instance.bounds.max,
                frozen_lightweight: true,
            });
            poses.push((instance.origin_mm, instance.rotation_deg));
        }

        let index = VirtualAssemblyIndex::new(nodes);
        let digest = build_roi_interface_digest_sorted(&index, bounds.min, bounds.max, None);
        let digest_bytes = digest.to_json_bytes()?;

        let all_nodes = index.page_slice(0, index.len()).nodes;
        let total = all_nodes.len();
        let mut offset = 0_usize;
        while offset < total || offset == 0 {
            let end = (offset + VIRTUAL_TREE_PAGE_LIMIT).min(total);
            let page_nodes = all_nodes[offset..end]
                .iter()
                .zip(&poses[offset..end])
                .map(|(node, (origin_mm, rotation_deg))| VirtualTreeExportNode {
                    node,
                    origin_mm: *origin_mm,
                    rotation_deg: *rotation_deg,
                })
                .collect();
            let page = VirtualTreeExportPage {
                schema_version: "1.1",
                offset,
                total,
                prototype_chunks: (offset == 0).then_some(&prototype_chunks),
                nodes: page_nodes,
            };
            let chunk_id = u32::try_from(chunk_count).context("too many cadpack chunks")?;
            stream.write_chunk(chunk_id, ChunkKind::VirtualTree, &serde_json::to_vec(&page)?)?;
            chunk_count += 1;
            offset = end;
            if total == 0 {
                break;
            }
        }

        let digest_chunk_id = u32::try_from(chunk_count).context("too many cadpack chunks")?;
        stream.write_chunk(digest_chunk_id, ChunkKind::InterfaceDigest, &digest_bytes)?;
        chunk_count += 1;

        let finished_file = stream.finish()?;
        finished_file.sync_all()?;
        drop(finished_file);
        Ok((chunk_count, digest_bytes.len()))
    })
    .with_context(|| format!("cannot write cadpack `{}`", out.display()))?;

    Ok(CommandOutput::report(
        format!(
            "Wrote cadpack with {instance_count} instances ({prototype_count} prototypes) to {}",
            out.display()
        ),
        json!({
            "status": "ok",
            "out": out,
            "instance_count": instance_count,
            "prototype_count": prototype_count,
            "chunk_count": chunk_count,
            "digest_bytes": digest_size,
        }),
    ))
}

fn write_pack<T>(out: &Path, write: impl FnOnce(File) -> Result<T>) -> Result<T> {
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let temporary = out.with_file_name(format!(".cadpack-{}-{nonce}.tmp", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = write(file).and_then(|output| {
        replace_pack_file(&temporary, out)?;
        Ok(output)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn replace_pack_file(tmp_path: &Path, target: &Path) -> std::io::Result<()> {
    match fs::rename(tmp_path, target) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(err) if err.kind() == ErrorKind::AlreadyExists && target.is_file() => {
            static NEXT_BACKUP: AtomicU64 = AtomicU64::new(0);
            let parent = target
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let stem = target
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .unwrap_or("cadpack");
            let seq = NEXT_BACKUP.fetch_add(1, Ordering::Relaxed);
            let backup = parent.join(format!(".{stem}.bak.{}.{seq}", std::process::id()));
            fs::rename(target, &backup)?;
            match fs::rename(tmp_path, target) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup);
                    Ok(())
                }
                Err(rename_err) => {
                    let _ = fs::rename(&backup, target);
                    Err(rename_err)
                }
            }
        }
        Err(err) => Err(err),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct PrototypeHlodChunkIds {
    hlod0: u32,
    hlod1: u32,
    hlod2: u32,
}

#[derive(Serialize)]
struct VirtualTreeExportNode<'a> {
    #[serde(flatten)]
    node: &'a AssemblyTreeNode,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin_mm: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation_deg: Option<Point>,
}

#[derive(Serialize)]
struct VirtualTreeExportPage<'a> {
    schema_version: &'static str,
    offset: usize,
    total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    prototype_chunks: Option<&'a BTreeMap<String, PrototypeHlodChunkIds>>,
    nodes: Vec<VirtualTreeExportNode<'a>>,
}

#[derive(Serialize)]
struct TreePageOutput<'a> {
    offset: usize,
    total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    prototype_chunks: Option<&'a BTreeMap<String, PrototypeHlodChunkIds>>,
    nodes: Vec<VirtualTreeExportNode<'a>>,
}

#[derive(Clone, Debug, Deserialize)]
struct VirtualTreeNodePayload {
    #[serde(flatten)]
    node: AssemblyTreeNode,
    #[serde(default)]
    origin_mm: Option<Point>,
    #[serde(default)]
    rotation_deg: Option<Point>,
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

struct ReadTreeData {
    index: VirtualAssemblyIndex,
    prototype_chunks: BTreeMap<String, PrototypeHlodChunkIds>,
    poses: Vec<(Option<Point>, Option<Point>)>,
}

fn read_tree_data(path: &Path) -> Result<ReadTreeData> {
    let file =
        File::open(path).with_context(|| format!("cannot open cadpack `{}`", path.display()))?;
    let mut reader = CadpackReader::new(file)
        .with_context(|| format!("cannot read cadpack `{}`", path.display()))?;
    let chunk_ids: Vec<_> = reader
        .directory()
        .iter()
        .filter(|entry| entry.kind == ChunkKind::VirtualTree)
        .map(|entry| entry.chunk_id)
        .collect();
    ensure!(
        !chunk_ids.is_empty(),
        "cadpack has no virtual assembly tree"
    );
    let mut pages = Vec::with_capacity(chunk_ids.len());
    let mut node_count = 0;
    for chunk_id in chunk_ids {
        let bytes = reader.read_chunk_bytes(chunk_id)?;
        let (offset, total, page_chunks, page_nodes) = match serde_json::from_slice(&bytes) {
            Ok(VirtualTreeChunk::Page(page)) => {
                (page.offset, Some(page.total), page.prototype_chunks, page.nodes)
            }
            Ok(VirtualTreeChunk::Nodes(nodes)) => (0, Some(nodes.len()), None, nodes),
            // The binary format has no header or page metadata. Its records are
            // contiguous in directory order, and a valid JSON chunk takes precedence.
            Err(_) if bytes.len().is_multiple_of(BINARY_INSTANCE_RECORD_BYTES) => {
                let nodes = decode_binary_instance_records(&bytes)
                    .map_err(|error| {
                        anyhow::anyhow!("cannot decode virtual assembly tree chunk {chunk_id}: {error}")
                    })?
                    .into_iter()
                    .map(|node| VirtualTreeNodePayload {
                        node,
                        origin_mm: None,
                        rotation_deg: None,
                    })
                    .collect::<Vec<_>>();
                (node_count, None, None, nodes)
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("cannot decode virtual assembly tree chunk {chunk_id}")
                });
            }
        };
        node_count += page_nodes.len();
        pages.push((offset, total, page_chunks, page_nodes));
    }
    pages.sort_by_key(|(offset, _, _, _)| *offset);
    let total = pages
        .iter()
        .find_map(|(_, total, _, _)| *total)
        .unwrap_or(node_count);
    let mut nodes = Vec::with_capacity(total);
    let mut poses = Vec::with_capacity(total);
    let mut prototype_chunks = BTreeMap::new();
    for (offset, page_total, page_chunks, page_nodes) in pages {
        ensure!(
            offset == nodes.len()
                && page_total.is_none_or(|page_total| page_total == total)
                && page_nodes.len() <= total.saturating_sub(offset),
            "cadpack virtual assembly tree pages are inconsistent"
        );
        if let Some(chunks) = page_chunks {
            prototype_chunks.extend(chunks);
        }
        for payload in page_nodes {
            nodes.push(payload.node);
            poses.push((payload.origin_mm, payload.rotation_deg));
        }
    }
    ensure!(
        nodes.len() == total,
        "cadpack virtual assembly tree is incomplete"
    );
    Ok(ReadTreeData {
        index: VirtualAssemblyIndex::new(nodes),
        prototype_chunks,
        poses,
    })
}

pub(super) fn tree(
    path: &Path,
    offset: usize,
    limit: usize,
    query: Option<&str>,
) -> Result<CommandOutput> {
    let data = read_tree_data(path)?;
    if let Some(query) = query {
        let instance_ids = data
            .index
            .search_by_name(query, offset.saturating_add(limit));
        let instance_ids = &instance_ids[offset.min(instance_ids.len())..];
        return Ok(CommandOutput::report(
            format!(
                "{} matches for {query:?} from offset {offset}: {instance_ids:?}",
                instance_ids.len()
            ),
            json!({ "query": query, "offset": offset, "instance_ids": instance_ids }),
        ));
    }

    let page = data.index.page_slice(offset, limit);
    let mut lines = vec![format!(
        "{} of {} instances from offset {}",
        page.nodes.len(),
        page.total,
        page.offset,
    )];
    lines.extend(page.nodes.iter().map(|node| {
        format!(
            "{}  {}  ({})",
            node.instance_id, node.name, node.part_number
        )
    }));
    let end = page.offset + page.nodes.len();
    let export_nodes = page
        .nodes
        .iter()
        .zip(&data.poses[page.offset..end])
        .map(|(node, (origin_mm, rotation_deg))| VirtualTreeExportNode {
            node,
            origin_mm: *origin_mm,
            rotation_deg: *rotation_deg,
        })
        .collect();
    let output = TreePageOutput {
        offset: page.offset,
        total: page.total,
        prototype_chunks: (!data.prototype_chunks.is_empty()).then_some(&data.prototype_chunks),
        nodes: export_nodes,
    };
    Ok(CommandOutput::report(
        lines.join("\n"),
        serde_json::to_value(output)?,
    ))
}

pub(super) fn digest(path: &Path, min: Point, max: Point) -> Result<CommandOutput> {
    ensure!(
        min.into_iter().zip(max).all(|(min, max)| min <= max),
        "--min must be less than or equal to --max on every axis"
    );
    let data = read_tree_data(path)?;
    let digest = build_roi_interface_digest(&data.index, min, max);
    let text = format!(
        "ROI intersects {} instances ({} summarized)",
        digest.total_matches,
        digest.components.len()
    );
    Ok(CommandOutput::report(text, serde_json::to_value(digest)?))
}

pub(super) fn dfm_check(
    path: &Path,
    min_wall_mm: f64,
    min_draft_deg: f64,
    pull_dir: Point,
    kernel: &dyn GeometryKernel,
) -> Result<CommandOutput> {
    ensure!(
        min_wall_mm.is_finite() && min_wall_mm >= 0.0,
        "--min-wall-mm must be finite and nonnegative"
    );
    ensure!(min_draft_deg.is_finite(), "--min-draft-deg must be finite");
    let (bodies, kept_node_cache_hits) = evaluate_bodies(path, kernel)?;
    let mut triangles = Vec::new();
    let mut face_instances = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        let instance_id = u32::try_from(index).context("too many DFM instances")?;
        let base = u32::try_from(face_instances.len()).context("too many DFM face slots")?;
        for &corners in &body.mesh.triangles {
            let [a, b, c] = corners.map(|index| body.mesh.vertices[index as usize]);
            triangles.push(TriRef {
                instance_id,
                face_slot_id: base
                    .checked_add(a.face_slot)
                    .context("too many DFM face slots")?,
                a: a.position,
                b: b.position,
                c: c.position,
            });
        }
        face_instances.extend((0..body.mesh.face_count).map(|slot| (instance_id, slot)));
    }

    let gpu = GpuComputeBackend::shared_auto();
    let interference = gpu.check_interference(&triangles, 0.0);
    let direction_scale = pull_dir.into_iter().map(f64::abs).fold(0.0, f64::max);
    let dfm_config = DfmConfig {
        min_wall_thickness_mm: min_wall_mm,
        min_draft_angle_deg: min_draft_deg,
        pull_dir: if direction_scale > 0.0 {
            pull_dir.map(|coordinate| coordinate / direction_scale)
        } else {
            pull_dir
        },
        tool_axes: Vec::new(),
        samples_per_face: 16,
    };
    let (dfm, dfm_backend) = match gpu.analyze_dfm_raybeams(&triangles, &dfm_config) {
        Ok(report) => (report, gpu.backend_name()),
        Err(_) => (evaluate_raybeam_dfm(&triangles, &dfm_config), "cpu-lbvh"),
    };
    let pairs: Vec<_> = interference
        .pairs
        .iter()
        .map(|pair| {
            json!({
                "instance_a": pair.instance_a,
                "instance_b": pair.instance_b,
                "face_a": face_instances[pair.face_a as usize].1,
                "face_b": face_instances[pair.face_b as usize].1,
                "min_distance_mm": pair.min_distance_mm,
                "penetrating": pair.penetrating,
            })
        })
        .collect();
    let faces: Vec<_> = dfm
        .faces
        .iter()
        .map(|face| {
            let (instance_id, face_slot_id) = face_instances[face.face_slot_id as usize];
            let violations: Vec<_> = face
                .violations
                .iter()
                .map(|kind| match kind {
                    DfmViolationKind::ThinWall => "thin_wall",
                    DfmViolationKind::DraftAngle => "draft_angle",
                    DfmViolationKind::ToolAccessibility => "tool_accessibility",
                })
                .collect();
            json!({
                "instance_id": instance_id,
                "face_slot_id": face_slot_id,
                "min_thickness_mm": face.min_thickness_mm,
                "rolling_sphere_min_thickness_mm": face.rolling_sphere_min_thickness_mm,
                "undercut_count": face.undercut_count,
                "draft_angle_deg": face.draft_angle_deg,
                "accessible": face.accessible,
                "violations": violations,
            })
        })
        .collect();

    Ok(CommandOutput::report(
        format!(
            "DFM checked {} instances and {} triangles. {} interference pairs, {} faces with violations.",
            bodies.len(),
            triangles.len(),
            pairs.len(),
            dfm.violation_count()
        ),
        json!({
            "status": "ok",
            "passed": interference.is_clear() && dfm.is_clear(),
            "backend": dfm_backend,
            "instance_count": bodies.len(),
            "triangle_count": triangles.len(),
            "kept_node_cache_hits": kept_node_cache_hits,
            "instances": bodies.iter().enumerate().map(|(index, body)| {
                json!({ "instance_id": index, "name": body.name, "part_number": body.part_number })
            }).collect::<Vec<_>>(),
            "config": { "min_wall_mm": min_wall_mm, "min_draft_deg": min_draft_deg, "pull_dir": pull_dir },
            "interference": { "pair_count": pairs.len(), "pairs": pairs },
            "dfm": { "violation_count": dfm.violation_count(), "faces": faces },
        }),
    ))
}

struct CadpackInstance {
    prototype_id: u32,
    name: String,
    part_number: String,
    bounds: Bounds,
    origin_mm: Option<Point>,
    rotation_deg: Option<Point>,
}

struct CadpackScene {
    prototypes: Vec<Body>,
    instances: Vec<CadpackInstance>,
}

struct EvaluatedProjectReport {
    project: AicadProject,
    instances: Vec<(NodeId, NodeId)>,
    outputs: Vec<NodeId>,
    report: GraphEvalReport,
    cache_hits: usize,
}

fn evaluate_project_report(
    path: &Path,
    kernel: &dyn GeometryKernel,
) -> Result<EvaluatedProjectReport> {
    let mut project = ProjectFormat::detect(path)?.load(path)?;
    let graph = &mut project.graph;
    let instances: Vec<_> = graph
        .nodes
        .values()
        .filter_map(|node| {
            if node.kind == NodeKind::AssemblyComponent
                && node.state != NodeState::Suppressed
                && let Some(IrValue::NodeRef { node_id, .. }) = node.inputs.get("geometry")
            {
                Some((node.id.clone(), node_id.clone()))
            } else {
                None
            }
        })
        .collect();
    let instanced_geometry: BTreeSet<_> = instances.iter().map(|(_, id)| id.clone()).collect();
    let mut seen = BTreeSet::new();
    let outputs: Vec<_> = graph
        .outputs
        .iter()
        .filter(|id| !instanced_geometry.contains(*id) && seen.insert((*id).clone()))
        .cloned()
        .collect();
    // GraphEvaluator only publishes meshes for declared outputs. Include
    // component geometry for this evaluation without modifying the saved graph.
    let original_output_len = graph.outputs.len();
    let mut requested: BTreeSet<_> = graph.outputs.iter().cloned().collect();
    graph.outputs.extend(
        instanced_geometry
            .into_iter()
            .filter(|id| requested.insert(id.clone())),
    );
    let mut evaluator = GraphEvaluator::new(kernel);
    let report = if graph.outputs.len() == original_output_len && storage_is_sqlite(path) {
        evaluator
            .evaluate_project_at_path(path, None)
            .context("cannot evaluate project meshes")?
    } else {
        evaluator.set_external_ref_roots(Some(path.to_path_buf()), None);
        evaluator
            .evaluate_graph_with_blobs(graph, &project.blobs, kernel)
            .context("cannot evaluate project meshes")?
    };
    let cache_hits = evaluator.merkle_cache().cache_hits();
    Ok(EvaluatedProjectReport {
        project,
        instances,
        outputs,
        report,
        cache_hits,
    })
}

fn evaluate_scene(path: &Path, kernel: &dyn GeometryKernel) -> Result<(CadpackScene, usize)> {
    let eval = evaluate_project_report(path, kernel)?;
    let graph = &eval.project.graph;
    let report = &eval.report;
    let (terminal_solid_vec, terminal_pattern_vec) = report.terminal_solid_and_pattern_ids(graph);
    let terminal_solids: BTreeSet<NodeId> = terminal_solid_vec.into_iter().collect();
    let terminal_patterns: BTreeSet<NodeId> = terminal_pattern_vec.into_iter().collect();

    let mut scene = CadpackScene {
        prototypes: Vec::new(),
        instances: Vec::new(),
    };
    let push_single = |scene: &mut CadpackScene, body: Body| -> Result<()> {
        let proto_id = u32::try_from(scene.prototypes.len()).context("too many cadpack prototypes")?;
        ensure!(
            scene.instances.len() < MAX_CADPACK_INSTANCES,
            "CADPack export instance count exceeds cap of {MAX_CADPACK_INSTANCES}"
        );
        let bounds = body.mesh.bounds();
        let name = body.name.clone();
        let part_number = body.part_number.clone();
        scene.prototypes.push(body);
        scene.instances.push(CadpackInstance {
            prototype_id: proto_id,
            name,
            part_number,
            bounds,
            origin_mm: None,
            rotation_deg: None,
        });
        Ok(())
    };

    for id in eval.outputs {
        let node = &graph.nodes[&id.0];
        if node.state == NodeState::Suppressed {
            continue;
        }
        if let Some(pat) = report.output_instanced_patterns.get(&id) {
            require_valid(&id, report)?;
            if !terminal_patterns.contains(&id) {
                continue;
            }
            let count = usize::try_from(pat.total_instances).ok();
            let within_cap = count.is_some_and(|c| {
                c <= MAX_CADPACK_INSTANCES
                    && scene
                        .instances
                        .len()
                        .checked_add(c)
                        .is_some_and(|total| total <= MAX_CADPACK_INSTANCES)
            });
            ensure!(
                within_cap,
                "instanced pattern `{id}` has {} instances (exceeds CADPack export cap of {MAX_CADPACK_INSTANCES})",
                pat.total_instances
            );
            let pat_label = if pat.part_name.trim().is_empty() {
                node.name.as_str()
            } else {
                pat.part_name.as_str()
            };
            let proto_bodies = solid_bodies(pat_label, &id.0, &pat.prototype)?;
            for proto_body in proto_bodies {
                let proto_id =
                    u32::try_from(scene.prototypes.len()).context("too many cadpack prototypes")?;
                let local_bounds = proto_body.mesh.bounds();
                let proto_name = proto_body.name.clone();
                let proto_pn = proto_body.part_number.clone();
                scene.prototypes.push(proto_body);
                ensure!(
                    scene
                        .instances
                        .len()
                        .checked_add(pat.total_instances as usize)
                        .is_some_and(|total| total <= MAX_CADPACK_INSTANCES),
                    "CADPack export instance count exceeds cap of {MAX_CADPACK_INSTANCES}"
                );
                let corners = local_bounds.corners();
                for idx in 0..pat.total_instances {
                    let (origin_mm, rotation_deg, mat) = pat.rule.pose_at(idx);
                    ensure!(
                        finite_point(origin_mm) && finite_point(rotation_deg),
                        "instanced pattern `{id}` instance {idx} has non-finite pose"
                    );
                    let mut world_bounds = Bounds::empty();
                    for corner in corners {
                        let transformed = mat.transform_point(corner);
                        ensure!(
                            finite_point(transformed),
                            "instanced pattern `{id}` instance {idx} has non-finite transformed bounds"
                        );
                        world_bounds.include(transformed);
                    }
                    scene.instances.push(CadpackInstance {
                        prototype_id: proto_id,
                        name: format!("{proto_name}#{idx}"),
                        part_number: proto_pn.clone(),
                        bounds: world_bounds,
                        origin_mm: Some(origin_mm),
                        rotation_deg: Some(rotation_deg),
                    });
                }
            }
        } else if is_mesh_type(node.output_type)
            && (report.output_implicit_meshes.contains_key(&id)
                || report.output_subd_meshes.contains_key(&id))
        {
            for body in mesh_bodies(node, report)? {
                push_single(&mut scene, body)?;
            }
        } else if is_mesh_type(node.output_type) && report.output_solids.contains_key(&id) {
            require_valid(&id, report)?;
            if !terminal_solids.contains(&id) {
                continue;
            }
            for body in mesh_bodies(node, report)? {
                push_single(&mut scene, body)?;
            }
        } else if node.kind == NodeKind::AssemblyMate {
            require_valid(&id, report)?;
        } else if is_mesh_type(node.output_type) {
            let _ = mesh_bodies(node, report)?;
        }
    }

    for (id, geometry) in eval.instances {
        require_valid(&id, report)?;
        let component = &graph.nodes[&id.0];
        let transform = component_transform(graph, component, report)?;
        for mut body in mesh_bodies(&graph.nodes[&geometry.0], report)? {
            if body.mesh.vertices.iter_mut().any(|vertex| {
                vertex.position = transform.transform_point(vertex.position);
                vertex.normal = transform.transform_dir(vertex.normal);
                !finite_point(vertex.position)
            }) {
                bail!("component `{id}` has non-finite transformed mesh coordinates");
            }
            body.name = if body.name == graph.nodes[&geometry.0].name {
                component.name.clone()
            } else {
                format!("{}/{}", component.name, body.name)
            };
            push_single(&mut scene, body)?;
        }
    }

    for (id, solid) in &report.component_solids {
        let Some(component) = graph.nodes.get(&id.0) else {
            continue;
        };
        // Local geometry instances are already emitted above, including each
        // sub-body of imported meshes. Only external B-Reps need this path.
        if component.state == NodeState::Suppressed
            || matches!(component.inputs.get("geometry"), Some(IrValue::NodeRef { .. }))
        {
            continue;
        }
        let mut body = Body::new(&component.name, &id.0);
        for face in &solid.faces {
            if !face.indices.is_empty() {
                body.mesh.append_brep_face(face).with_context(|| {
                    format!("cannot read mesh for external component `{id}` face `{}`", face.face_id)
                })?;
            }
        }
        if !body.mesh.triangles.is_empty() {
            push_single(&mut scene, body)?;
        }
    }

    ensure!(
        !scene.instances.is_empty() && !scene.prototypes.is_empty(),
        "project graph has no evaluated mesh bodies"
    );
    Ok((scene, eval.cache_hits))
}

fn evaluate_bodies(path: &Path, kernel: &dyn GeometryKernel) -> Result<(Vec<Body>, usize)> {
    let eval = evaluate_project_report(path, kernel)?;
    let graph = &eval.project.graph;
    let report = &eval.report;
    let (terminal_solid_vec, terminal_pattern_vec) = report.terminal_solid_and_pattern_ids(graph);
    let terminal_solids: BTreeSet<NodeId> = terminal_solid_vec.into_iter().collect();
    let terminal_patterns: BTreeSet<NodeId> = terminal_pattern_vec.into_iter().collect();

    let mut bodies = Vec::new();
    for id in eval.outputs {
        let node = &graph.nodes[&id.0];
        if node.state == NodeState::Suppressed {
            continue;
        }
        if let Some(pat) = report.output_instanced_patterns.get(&id) {
            require_valid(&id, report)?;
            if !terminal_patterns.contains(&id) {
                continue;
            }
            let count = usize::try_from(pat.total_instances).ok();
            let within_cap = count.is_some_and(|c| {
                c <= MAX_DFM_INSTANCES
                    && bodies
                        .len()
                        .checked_add(c)
                        .is_some_and(|total| total <= MAX_DFM_INSTANCES)
            });
            ensure!(
                within_cap,
                "instanced pattern `{id}` has {} instances (exceeds DFM check cap of {MAX_DFM_INSTANCES})",
                pat.total_instances
            );
            let pat_label = if pat.part_name.trim().is_empty() {
                node.name.as_str()
            } else {
                pat.part_name.as_str()
            };
            let proto_bodies = solid_bodies(pat_label, &id.0, &pat.prototype)?;
            for proto_body in proto_bodies {
                ensure!(
                    bodies
                        .len()
                        .checked_add(pat.total_instances as usize)
                        .is_some_and(|total| total <= MAX_DFM_INSTANCES),
                    "DFM check instance count exceeds cap of {MAX_DFM_INSTANCES}"
                );
                for idx in 0..pat.total_instances {
                    let mat = pat.rule.mat4_at(idx);
                    let mut instance_body = proto_body.clone();
                    instance_body.name = format!("{}#{idx}", proto_body.name);
                    if instance_body.mesh.vertices.iter_mut().any(|vertex| {
                        vertex.position = mat.transform_point(vertex.position);
                        vertex.normal = mat.transform_dir(vertex.normal);
                        !finite_point(vertex.position) || !finite_point(vertex.normal)
                    }) {
                        bail!(
                            "instanced pattern `{id}` instance {idx} has non-finite transformed mesh coordinates"
                        );
                    }
                    bodies.push(instance_body);
                }
            }
        } else if is_mesh_type(node.output_type)
            && (report.output_implicit_meshes.contains_key(&id)
                || report.output_subd_meshes.contains_key(&id))
        {
            bodies.extend(mesh_bodies(node, report)?);
        } else if is_mesh_type(node.output_type) && report.output_solids.contains_key(&id) {
            require_valid(&id, report)?;
            if !terminal_solids.contains(&id) {
                continue;
            }
            bodies.extend(mesh_bodies(node, report)?);
        } else if node.kind == NodeKind::AssemblyMate {
            require_valid(&id, report)?;
        } else if is_mesh_type(node.output_type) {
            let _ = mesh_bodies(node, report)?;
        }
    }
    for (id, geometry) in eval.instances {
        require_valid(&id, report)?;
        let component = &graph.nodes[&id.0];
        let transform = component_transform(graph, component, report)?;
        for mut body in mesh_bodies(&graph.nodes[&geometry.0], report)? {
            if body.mesh.vertices.iter_mut().any(|vertex| {
                vertex.position = transform.transform_point(vertex.position);
                vertex.normal = transform.transform_dir(vertex.normal);
                !finite_point(vertex.position)
            }) {
                bail!("component `{id}` has non-finite transformed mesh coordinates");
            }
            body.name = if body.name == graph.nodes[&geometry.0].name {
                component.name.clone()
            } else {
                format!("{}/{}", component.name, body.name)
            };
            bodies.push(body);
        }
    }
    for (id, solid) in &report.component_solids {
        let Some(component) = graph.nodes.get(&id.0) else {
            continue;
        };
        // Local geometry instances are already emitted above, including each
        // sub-body of imported meshes. Only external B-Reps need this path.
        if component.state == NodeState::Suppressed
            || matches!(component.inputs.get("geometry"), Some(IrValue::NodeRef { .. }))
        {
            continue;
        }
        let mut body = Body::new(&component.name, &id.0);
        for face in &solid.faces {
            if !face.indices.is_empty() {
                body.mesh.append_brep_face(face).with_context(|| {
                    format!("cannot read mesh for external component `{id}` face `{}`", face.face_id)
                })?;
            }
        }
        if !body.mesh.triangles.is_empty() {
            bodies.push(body);
        }
    }
    ensure!(
        !bodies.is_empty(),
        "project graph has no evaluated mesh bodies"
    );
    Ok((bodies, eval.cache_hits))
}

fn storage_is_sqlite(path: &Path) -> bool {
    matches!(
        cad_container::detect_storage_kind(path),
        Ok(cad_container::StorageKind::SqliteContainer)
    )
}

fn is_mesh_type(output_type: IrType) -> bool {
    matches!(output_type, IrType::Solid | IrType::Surface | IrType::SubD)
}

fn require_valid(id: &NodeId, report: &GraphEvalReport) -> Result<()> {
    let node = report
        .node_reports
        .get(id)
        .with_context(|| format!("node `{id}` was not evaluated"))?;
    ensure!(
        node.status == NodeState::Valid,
        "node `{id}` failed evaluation: {}",
        node.error
            .as_deref()
            .unwrap_or("node did not produce valid geometry")
    );
    Ok(())
}

fn component_transform(
    graph: &CanonicalGraph,
    node: &IrNode,
    report: &GraphEvalReport,
) -> Result<Mat4> {
    let pose = report
        .assembly_solve_report
        .as_ref()
        .and_then(|solve| solve.solved_poses.get(&node.id.0));
    let (origin, rotation) = match pose {
        Some(pose) => (pose.translation_mm, pose.rotation_deg),
        None => (
            input_vec3(graph, node, "origin")?.context("component has no origin")?,
            input_vec3(graph, node, "rotation")?.unwrap_or([0.0; 3]),
        ),
    };
    let [x, y, z] = origin;
    let [rx, ry, rz] = rotation;
    Ok(Mat4::translate(x, y, z).mul_mat(Mat4::rotate_euler_deg(rx, ry, rz)))
}

fn solid_bodies(label: &str, part_number: &str, solid: &SolidShape) -> Result<Vec<Body>> {
    let mut bodies = BTreeMap::new();
    let parts: BTreeMap<_, _> = solid
        .components
        .iter()
        .map(|part| (part.component_id.as_str(), part.part_name.as_str()))
        .collect();
    for face in &solid.faces {
        if face.indices.is_empty() {
            continue;
        }
        let body = bodies
            .entry(face.component_id.as_deref())
            .or_insert_with(|| match face.component_id.as_deref() {
                None => Body::new(label, part_number),
                Some(comp_id) => Body::new(comp_id, parts.get(comp_id).copied().unwrap_or(comp_id)),
            });
        body.mesh.append_brep_face(face).with_context(|| {
            format!("cannot read mesh for node `{part_number}` face `{}`", face.face_id)
        })?;
    }
    ensure!(
        !bodies.is_empty() && bodies.values().all(|body| !body.mesh.triangles.is_empty()),
        "node `{part_number}` has no evaluated mesh triangles"
    );
    Ok(bodies.into_values().collect())
}

fn mesh_bodies(node: &IrNode, report: &GraphEvalReport) -> Result<Vec<Body>> {
    let id = &node.id;
    require_valid(id, report)?;
    let mut bodies = Vec::new();
    if let Some(output) = report.output_implicit_meshes.get(id) {
        if !output.materialized || (output.mesh.vertices.is_empty() && output.total_cells > 0) {
            bail!(
                "implicit TPMS output `{id}` ({} cells) is in lazy field mode and cannot be \
                 exported as a dense cadpack mesh; use `cad-cli project slice` for direct zero-mesh slicing \
                 or set an explicit small resolution",
                output.total_cells
            );
        }
        let mesh = &output.mesh;
        let (triangles, remainder) = mesh.indices.as_chunks::<3>();
        ensure!(
            remainder.is_empty(),
            "implicit mesh `{id}` has incomplete triangles"
        );
        let mut body = Body::new(&node.name, &id.0);
        body.mesh
            .append_face(&mesh.vertices, &mesh.normals, triangles)?;
        bodies.push(body);
    } else if let Some(mesh) = report.output_subd_meshes.get(id) {
        let mut body = Body::new(&node.name, &id.0);
        body.mesh
            .append_face(&mesh.vertices, &mesh.normals, &mesh.triangles)?;
        bodies.push(body);
    } else if let Some(solid) = report.output_solids.get(id) {
        return solid_bodies(&node.name, &id.0, solid);
    }
    ensure!(
        !bodies.is_empty() && bodies.iter().all(|body| !body.mesh.triangles.is_empty()),
        "node `{id}` has no evaluated mesh triangles"
    );
    Ok(bodies)
}

#[derive(Clone)]
struct Body {
    name: String,
    part_number: String,
    mesh: Mesh,
}

impl Body {
    fn new(name: &str, part_number: &str) -> Self {
        Self {
            name: name.to_owned(),
            part_number: part_number.to_owned(),
            mesh: Mesh::default(),
        }
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    min: Point,
    max: Point,
}

impl Bounds {
    fn empty() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }

    fn include(&mut self, point: Point) {
        for (axis, coordinate) in point.into_iter().enumerate() {
            self.min[axis] = self.min[axis].min(coordinate);
            self.max[axis] = self.max[axis].max(coordinate);
        }
    }

    fn corners(self) -> [Point; 8] {
        [
            [self.min[0], self.min[1], self.min[2]],
            [self.max[0], self.min[1], self.min[2]],
            [self.min[0], self.max[1], self.min[2]],
            [self.max[0], self.max[1], self.min[2]],
            [self.min[0], self.min[1], self.max[2]],
            [self.max[0], self.min[1], self.max[2]],
            [self.min[0], self.max[1], self.max[2]],
            [self.max[0], self.max[1], self.max[2]],
        ]
    }
}

#[derive(Clone, Copy)]
struct Vertex {
    position: Point,
    normal: Point,
    face_slot: u32,
}

#[derive(Clone, Default)]
struct Mesh {
    vertices: Vec<Vertex>,
    triangles: Vec<[u32; 3]>,
    face_count: u32,
}

impl Mesh {
    fn append_brep_face(&mut self, face: &BRepFace) -> Result<()> {
        let (positions, position_tail) = face.vertices.as_chunks::<3>();
        let (normals, normal_tail) = face.normals.as_chunks::<3>();
        let (triangles, triangle_tail) = face.indices.as_chunks::<3>();
        ensure!(
            position_tail.is_empty() && normal_tail.is_empty() && triangle_tail.is_empty(),
            "incomplete vertex or triangle triples"
        );
        if normals.is_empty() {
            return self.append_face(
                positions,
                &vec![face.normal_hint; positions.len()],
                triangles,
            );
        }
        self.append_face(positions, normals, triangles)
    }

    fn append_face(
        &mut self,
        positions: &[Point],
        normals: &[Point],
        triangles: &[[u32; 3]],
    ) -> Result<()> {
        ensure!(
            positions.len() == normals.len(),
            "mesh vertex and normal counts differ"
        );
        ensure!(
            positions.iter().chain(normals).copied().all(finite_point),
            "mesh contains non-finite coordinates or normals"
        );
        ensure!(
            triangles
                .iter()
                .flatten()
                .all(|&index| (index as usize) < positions.len()),
            "mesh triangle references a missing vertex"
        );
        let base = u32::try_from(self.vertices.len()).context("too many mesh vertices")?;
        u32::try_from(self.vertices.len().saturating_add(positions.len()))
            .context("too many mesh vertices")?;
        let face_slot = self.face_count;
        self.face_count = face_slot
            .checked_add(1)
            .context("too many mesh face slots")?;
        self.vertices.extend(
            positions
                .iter()
                .zip(normals)
                .map(|(&position, &normal)| Vertex {
                    position,
                    normal,
                    face_slot,
                }),
        );
        self.triangles.extend(
            triangles
                .iter()
                .map(|triangle| triangle.map(|index| base + index)),
        );
        Ok(())
    }

    fn bounds(&self) -> Bounds {
        let mut bounds = Bounds::empty();
        for vertex in &self.vertices {
            bounds.include(vertex.position);
        }
        bounds
    }

    fn hlod(
        &self,
        prototype_id: u32,
        level: HlodLevel,
        bounds: Bounds,
        divisions: Option<u32>,
    ) -> Result<PrototypeHlodChunk> {
        let mut chunk = PrototypeHlodChunk {
            prototype_id,
            level,
            anchor_mm: std::array::from_fn(|axis| bounds.min[axis].midpoint(bounds.max[axis])),
            vertices_local: Vec::new(),
            normals: Vec::new(),
            face_slot_ids: Vec::new(),
            indices: Vec::new(),
        };
        if let Some(divisions) = divisions {
            self.cluster_vertices(&mut chunk, bounds, divisions)?;
        }
        if chunk.indices.is_empty() {
            chunk.vertices_local.clear();
            chunk.normals.clear();
            chunk.face_slot_ids.clear();
            for &vertex in &self.vertices {
                push_vertex(&mut chunk, vertex, vertex.position)?;
            }
            chunk
                .indices
                .extend(self.triangles.iter().flatten().copied());
        }
        Ok(chunk)
    }

    fn cluster_vertices(
        &self,
        chunk: &mut PrototypeHlodChunk,
        bounds: Bounds,
        divisions: u32,
    ) -> Result<()> {
        // Snap to a shared grid while keeping normals and face IDs split at
        // topological seams. Nested grids make successive levels coarser.
        let grid_size = f64::from(divisions);
        let extents: Point = std::array::from_fn(|axis| bounds.max[axis] - bounds.min[axis]);
        let cells: Vec<[u32; 3]> = self
            .vertices
            .iter()
            .map(|vertex| {
                std::array::from_fn(|axis| {
                    if extents[axis] > 0.0 && extents[axis].is_finite() {
                        ((vertex.position[axis] - bounds.min[axis]) / extents[axis] * grid_size)
                            .round() as u32
                    } else {
                        0
                    }
                })
            })
            .collect();
        let mut slots = HashMap::new();
        for &triangle in &self.triangles {
            let [a, b, c] = triangle.map(|index| cells[index as usize]);
            if a == b || b == c || a == c {
                continue;
            }
            for (index, cell) in triangle.into_iter().zip([a, b, c]) {
                let vertex = self.vertices[index as usize];
                let slot = match slots.entry((cell, vertex.face_slot)) {
                    std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let position = std::array::from_fn(|axis| {
                            bounds.min[axis] + f64::from(cell[axis]) / grid_size * extents[axis]
                        });
                        *entry.insert(push_vertex(chunk, vertex, position)?)
                    }
                };
                chunk.indices.push(slot);
            }
        }
        Ok(())
    }
}

fn finite_point(point: Point) -> bool {
    point.into_iter().all(f64::is_finite)
}

fn push_vertex(chunk: &mut PrototypeHlodChunk, vertex: Vertex, position: Point) -> Result<u32> {
    let local = std::array::from_fn(|axis| (position[axis] - chunk.anchor_mm[axis]) as f32);
    let normal = vertex.normal.map(|coordinate| coordinate as f32);
    ensure!(
        local.into_iter().chain(normal).all(f32::is_finite),
        "mesh coordinates or normals exceed the cadpack precision range"
    );
    let index =
        u32::try_from(chunk.vertices_local.len()).context("too many cadpack mesh vertices")?;
    chunk.vertices_local.push(local);
    chunk.normals.push(normal);
    chunk.face_slot_ids.push(vertex.face_slot);
    Ok(index)
}
