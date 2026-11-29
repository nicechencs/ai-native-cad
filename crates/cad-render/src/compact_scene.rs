//! 紧凑场景：相同零件只存一份网格，实例只记录位置和转角。
//! 顶点相对原型基准点，避免十万毫米外的小孔被 f32 吃掉精度。

use cad_kernel_occt::{BRepEdge, BRepFace, CurveType, Mat4, SolidShape, SurfaceType};
use cad_syntax::Span;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

const CMS2_MAGIC: &[u8; 4] = b"CMS2";
const CMS2_VERSION: u32 = 1;
const HEADER_BYTES: usize = 32;
const DIRECTORY_BYTES: usize = 32;
pub const CMS2_VERSION_V2: u32 = 2;
pub const CMS2_V2_HEADER_BYTES: usize = 64;
pub const CMS2_V2_DIRECTORY_BYTES: usize = 64;
pub const CMS2_V2_INSTANCE_STRIDE_BYTES: usize = 64;
pub const CMS2_DELTA_MAGIC: &[u8; 4] = b"CM2D";
const DELTA_HEADER_BYTES: usize = 64;
const DELTA_UPDATE_BYTES: usize = 4 + CMS2_V2_INSTANCE_STRIDE_BYTES;
const NO_SOURCE: u32 = u32::MAX;

/// Companion transport envelope magic (`CM2E`) pairing a 16-byte-aligned `CMS2`
/// payload with UTF-8 JSON compile/diagnostics metadata for IPC/HTTP transport.
pub const CMS2_ENVELOPE_MAGIC: &[u8; 4] = b"CM2E";
const CMS2_ENVELOPE_VERSION: u32 = 1;
const CMS2_ENVELOPE_HEADER_BYTES: usize = 32;

const _: () = assert!(std::mem::size_of::<CadVertex>() == 32);
const _: () = assert!(std::mem::size_of::<CadEdgeSegment>() == 32);

/// 32 字节顶点。坐标是「零件局部位置 − 原型基准」，不是世界坐标。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "wgpu-renderer", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct CadVertex {
    pub position: [f32; 3],
    /// 指向 [`PartPrototype::face_table`] 的下标。
    pub face_slot_id: u32,
    pub normal: [f32; 3],
    /// bit0 精确配合面，bit1 精密孔，bit2..7 表面类型。
    pub flags: u32,
}

/// 一条折线段。宽线和虚线以后用 `style_flags`，这里只负责把折线拆开。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "wgpu-renderer", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct CadEdgeSegment {
    pub point_a: [f32; 3],
    pub edge_slot_id: u32,
    pub point_b: [f32; 3],
    /// bit0 隐藏线，bit1 轮廓线，bit2 精密边。
    pub style_flags: u32,
}

/// 测量用的精确参数，单位毫米，坐标在零件自己的坐标系里。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceRecord {
    pub face_id: String,
    pub surface_type: SurfaceType,
    pub exact_interface: bool,
    pub is_exact_analytic: bool,
    pub plane_origin_mm: [f64; 3],
    pub plane_normal: [f64; 3],
    pub axis_origin_mm: [f64; 3],
    pub axis_dir: [f64; 3],
    pub radius_mm: f64,
    pub provenance_tags: Vec<String>,
    pub ast_span: Span,
    pub vertex_begin: u32,
    pub vertex_count: u32,
    pub index_begin: u32,
    pub index_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeRecord {
    pub edge_id: String,
    pub curve_type: CurveType,
    pub provenance_tags: Vec<String>,
    pub ast_span: Span,
    pub segment_begin: u32,
    pub segment_count: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartPrototype {
    pub part_name: String,
    /// 零件局部坐标系里的基准点，通常是包络盒中心。
    pub anchor_mm: [f64; 3],
    pub vertices: Vec<CadVertex>,
    pub indices: Vec<u32>,
    pub edges: Vec<CadEdgeSegment>,
    pub face_table: Vec<FaceRecord>,
    pub edge_table: Vec<EdgeRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneInstance {
    pub prototype_index: u32,
    pub component_id: Option<String>,
    pub origin_mm: [f64; 3],
    pub rotation_deg: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompactScene {
    pub part_name: String,
    pub kind: String,
    pub units: String,
    pub prototypes: Vec<PartPrototype>,
    pub instances: Vec<SceneInstance>,
}

impl PartPrototype {
    /// Compute a stable fingerprint of the GPU buffers.
    pub fn content_hash(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let words = self
            .vertices
            .iter()
            .flat_map(vertex_words)
            .chain(self.indices.iter().copied())
            .chain(self.edges.iter().flat_map(edge_words));
        for byte in words.flat_map(u32::to_le_bytes) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        hash
    }
}

impl CompactScene {
    /// Alias for [`CompactScene::from_solid`].
    pub fn from_solid_shape(shape: &SolidShape) -> Self {
        Self::from_solid(shape)
    }

    /// Alias for [`CompactScene::to_cms2`].
    pub fn encode_cms2(&self) -> Vec<u8> {
        self.to_cms2()
    }

    /// Alias for [`CompactScene::from_cms2`].
    pub fn decode_cms2(bytes: &[u8]) -> Result<Self, String> {
        Self::from_cms2(bytes)
    }

    /// 从求值结果打包。装配里的面是世界坐标，这里会按组件位姿转回零件坐标再去重。
    pub fn from_solid(shape: &SolidShape) -> Self {
        let groups = groups_of(shape);
        let mut prototypes = Vec::new();
        let mut instances = Vec::with_capacity(groups.len());
        let mut seen: HashMap<ProtoKey, u32> = HashMap::new();

        for group in &groups {
            let local = LocalPart::from_group(group, group.component_id.as_deref());
            let key = local.key(&group.part_name);
            let prototype_index = if let Some(index) = seen.get(&key) {
                *index
            } else {
                let index = prototypes.len() as u32;
                seen.insert(key, index);
                prototypes.push(local.into_prototype(&group.part_name));
                index
            };
            instances.push(SceneInstance {
                prototype_index,
                component_id: group.component_id.clone(),
                origin_mm: group.origin,
                rotation_deg: group.rotation,
            });
        }

        let kind = if shape.components.is_empty() {
            "part"
        } else {
            "assembly"
        };
        Self {
            part_name: shape.part_name.clone(),
            kind: kind.to_string(),
            units: "mm".to_string(),
            prototypes,
            instances,
        }
    }

    /// Build buffers from local geometry in the supplied prototype order.
    pub fn from_prototypes(
        part_name: &str,
        is_assembly: bool,
        prototypes: &[(u64, &str, &SolidShape)],
        mut instances: Vec<SceneInstance>,
    ) -> Self {
        let mut seen = HashMap::new();
        let mut packed = Vec::with_capacity(prototypes.len());
        let remap: Vec<_> = prototypes
            .iter()
            .map(|&(hash, name, solid)| {
                *seen.entry(hash).or_insert_with(|| {
                    let index = packed.len() as u32;
                    packed.push(LocalPart::from_local(solid).into_prototype(name));
                    index
                })
            })
            .collect();
        for instance in &mut instances {
            instance.prototype_index = remap[instance.prototype_index as usize];
        }
        Self {
            part_name: part_name.to_owned(),
            kind: if is_assembly { "assembly" } else { "part" }.to_owned(),
            units: "mm".to_owned(),
            prototypes: packed,
            instances,
        }
    }

    /// 小端 `CMS2`。网格在二进制区，名称和精确参数在末尾 JSON。
    pub fn to_cms2(&self) -> Vec<u8> {
        let blob_start = HEADER_BYTES + self.prototypes.len() * DIRECTORY_BYTES;
        let mut blob = Vec::new();
        let mut directory = Vec::with_capacity(self.prototypes.len() * DIRECTORY_BYTES);
        for prototype in &self.prototypes {
            let vertex_offset = blob_start + blob.len();
            write_vertices(&mut blob, &prototype.vertices);
            let index_offset = blob_start + blob.len();
            for index in &prototype.indices {
                write_u32(&mut blob, *index);
            }
            pad_16(&mut blob);
            let edge_offset = blob_start + blob.len();
            write_edges(&mut blob, &prototype.edges);
            write_u32(&mut directory, prototype.vertices.len() as u32);
            write_u32(&mut directory, prototype.indices.len() as u32);
            write_u32(&mut directory, prototype.edges.len() as u32);
            write_u32(&mut directory, prototype.face_table.len() as u32);
            write_u32(&mut directory, vertex_offset as u32);
            write_u32(&mut directory, index_offset as u32);
            write_u32(&mut directory, edge_offset as u32);
            write_u32(&mut directory, 0);
        }

        let meta = Cms2Meta {
            part_name: self.part_name.clone(),
            kind: self.kind.clone(),
            units: self.units.clone(),
            prototypes: self.prototypes.iter().map(ProtoMeta::from).collect(),
            instances: self.instances.clone(),
        };
        let json = serde_json::to_vec(&meta).expect("CMS2 metadata is plain data");
        let json_offset = blob_start + blob.len();

        let mut out = Vec::with_capacity(json_offset + json.len());
        out.extend_from_slice(CMS2_MAGIC);
        write_u32(&mut out, CMS2_VERSION);
        write_u32(&mut out, 0);
        write_u32(&mut out, self.prototypes.len() as u32);
        write_u32(&mut out, self.instances.len() as u32);
        write_u32(&mut out, json_offset as u32);
        write_u32(&mut out, json.len() as u32);
        write_u32(&mut out, 0);
        debug_assert_eq!(out.len(), HEADER_BYTES);
        out.extend_from_slice(&directory);
        out.extend_from_slice(&blob);
        out.extend_from_slice(&json);
        out
    }

    /// CMS2 v2 keeps instance transforms and IDs out of the JSON metadata.
    pub fn to_cms2_v2(&self) -> Vec<u8> {
        let metadata = serde_json::to_vec(&Cms2V2Meta {
            part_name: self.part_name.clone(),
            kind: self.kind.clone(),
            units: self.units.clone(),
            prototypes: self.prototypes.iter().map(ProtoMeta::from).collect(),
        })
        .expect("CMS2 metadata is plain data");
        let directory_offset = CMS2_V2_HEADER_BYTES;
        let mut out = vec![0; directory_offset + self.prototypes.len() * CMS2_V2_DIRECTORY_BYTES];
        for (i, prototype) in self.prototypes.iter().enumerate() {
            let vertex_offset = out.len();
            write_vertices(&mut out, &prototype.vertices);
            let index_offset = out.len();
            for &index in &prototype.indices {
                write_u32(&mut out, index);
            }
            pad_16(&mut out);
            let edge_offset = out.len();
            write_edges(&mut out, &prototype.edges);

            let mut entry = directory_offset + i * CMS2_V2_DIRECTORY_BYTES;
            for count in [
                prototype.vertices.len(),
                prototype.indices.len(),
                prototype.edges.len(),
                prototype.face_table.len(),
            ] {
                out[entry..entry + 4].copy_from_slice(&wire_u32(count).to_le_bytes());
                entry += 4;
            }
            for value in [
                vertex_offset as u64,
                index_offset as u64,
                edge_offset as u64,
                prototype.content_hash(),
            ] {
                out[entry..entry + 8].copy_from_slice(&value.to_le_bytes());
                entry += 8;
            }
        }

        let instance_offset = out.len();
        let mut strings = Vec::new();
        for instance in &self.instances {
            write_instance(&mut out, &mut strings, instance);
        }
        let string_offset = out.len();
        out.extend_from_slice(&strings);
        pad_16(&mut out);
        let json_offset = out.len();
        out.extend_from_slice(&metadata);

        let mut header = Vec::with_capacity(CMS2_V2_HEADER_BYTES);
        header.extend_from_slice(CMS2_MAGIC);
        write_u32(&mut header, CMS2_VERSION_V2);
        write_u32(&mut header, wire_u32(self.prototypes.len()));
        write_u32(&mut header, wire_u32(self.instances.len()));
        for offset in [
            directory_offset,
            instance_offset,
            string_offset,
            json_offset,
        ] {
            header.extend_from_slice(&(offset as u64).to_le_bytes());
        }
        write_u32(&mut header, wire_u32(strings.len()));
        write_u32(&mut header, wire_u32(metadata.len()));
        header.extend_from_slice(&[0; 8]);
        out[..CMS2_V2_HEADER_BYTES].copy_from_slice(&header);
        out
    }

    fn from_cms2_v2(bytes: &[u8]) -> Result<Self, String> {
        let prototype_count = read_u32(bytes, 8)? as usize;
        let instance_count = read_u32(bytes, 12)? as usize;
        let dir = read_offset(bytes, 16)?;
        let instance_offset = read_offset(bytes, 24)?;
        let string_offset = read_offset(bytes, 32)?;
        let json_offset = read_offset(bytes, 40)?;
        let string_len = read_u32(bytes, 48)? as usize;
        let json_len = read_u32(bytes, 52)? as usize;
        if dir != CMS2_V2_HEADER_BYTES || read_u64(bytes, 56)? != 0 {
            return Err("invalid CMS2 v2 header".into());
        }
        let directory_end = section_end(
            dir,
            prototype_count,
            CMS2_V2_DIRECTORY_BYTES,
            instance_offset,
        )?;
        let instance_end = section_end(
            instance_offset,
            instance_count,
            CMS2_V2_INSTANCE_STRIDE_BYTES,
            string_offset,
        )?;
        let string_end = section_end(string_offset, string_len, 1, json_offset)?;
        let json_end = section_end(json_offset, json_len, 1, bytes.len())?;
        if json_end != bytes.len() {
            return Err("CMS2 v2 metadata must end the file".into());
        }
        let meta: Cms2V2Meta = serde_json::from_slice(&bytes[json_offset..json_end])
            .map_err(|err| format!("CMS2 v2 metadata: {err}"))?;
        if meta.units != "mm" || meta.prototypes.len() != prototype_count {
            return Err("CMS2 v2 invalid units or prototype count".into());
        }
        let strings = &bytes[string_offset..string_end];
        std::str::from_utf8(strings).map_err(|_| "invalid CMS2 component string table")?;
        let instances = bytes[instance_offset..instance_end]
            .chunks_exact(CMS2_V2_INSTANCE_STRIDE_BYTES)
            .map(|record| read_instance(record, strings, prototype_count))
            .collect::<Result<Vec<_>, _>>()?;

        let mut prototypes = Vec::with_capacity(prototype_count);
        let mut last_end = directory_end;
        for (i, meta) in meta.prototypes.into_iter().enumerate() {
            let entry = dir + i * CMS2_V2_DIRECTORY_BYTES;
            let vertex_count = read_u32(bytes, entry)? as usize;
            let index_count = read_u32(bytes, entry + 4)? as usize;
            let edge_count = read_u32(bytes, entry + 8)? as usize;
            let face_count = read_u32(bytes, entry + 12)? as usize;
            let vertex = read_offset(bytes, entry + 16)?;
            let index = read_offset(bytes, entry + 24)?;
            let edge = read_offset(bytes, entry + 32)?;
            if vertex < last_end
                || face_count != meta.face_table.len()
                || read_u64(bytes, entry + 48)? != 0
                || read_u64(bytes, entry + 56)? != 0
            {
                return Err("invalid CMS2 v2 directory entry".into());
            }
            section_end(vertex, vertex_count, 32, index)?;
            section_end(index, index_count, 4, edge)?;
            last_end = section_end(edge, edge_count, 32, instance_offset)?;
            check_face_spans(&meta.face_table, vertex_count, index_count)?;
            check_edge_spans(&meta.edge_table, edge_count)?;
            let indices = read_indices(bytes, index, index_count)?;
            if indices.iter().any(|&i| i as usize >= vertex_count) {
                return Err("CMS2 v2 index points outside the vertex buffer".into());
            }
            let prototype = PartPrototype {
                part_name: meta.part_name,
                anchor_mm: meta.anchor_mm,
                vertices: read_vertices(bytes, vertex, vertex_count)?,
                indices,
                edges: read_edges(bytes, edge, edge_count)?,
                face_table: meta.face_table,
                edge_table: meta.edge_table,
            };
            if prototype.content_hash() != read_u64(bytes, entry + 40)? {
                return Err("CMS2 v2 prototype content hash mismatch".into());
            }
            prototypes.push(prototype);
        }
        Ok(Self {
            part_name: meta.part_name,
            kind: meta.kind,
            units: meta.units,
            prototypes,
            instances,
        })
    }

    pub fn from_cms2(bytes: &[u8]) -> Result<Self, String> {
        if bytes.get(0..4) != Some(CMS2_MAGIC.as_slice()) {
            return Err("CMS2 magic mismatch".to_string());
        }
        let version = read_u32(bytes, 4)?;
        if version == CMS2_VERSION_V2 {
            return Self::from_cms2_v2(bytes);
        }
        if version != CMS2_VERSION {
            return Err(format!("unsupported CMS2 version {version}"));
        }
        if read_u32(bytes, 8)? != 0 || read_u32(bytes, 28)? != 0 {
            return Err("unsupported CMS2 header flags".to_string());
        }
        let prototype_count = read_u32(bytes, 12)? as usize;
        let instance_count = read_u32(bytes, 16)? as usize;
        let json_offset = read_u32(bytes, 20)? as usize;
        let json_len = read_u32(bytes, 24)? as usize;
        let dir_bytes = prototype_count
            .checked_mul(DIRECTORY_BYTES)
            .ok_or_else(|| "CMS2 directory size overflow".to_string())?;
        let blob_start = HEADER_BYTES
            .checked_add(dir_bytes)
            .ok_or_else(|| "CMS2 header size overflow".to_string())?;
        if json_offset < blob_start || json_offset.checked_add(json_len) != Some(bytes.len()) {
            return Err("CMS2 metadata is outside the file".to_string());
        }
        let meta: Cms2Meta = serde_json::from_slice(&bytes[json_offset..json_offset + json_len])
            .map_err(|err| format!("CMS2 metadata: {err}"))?;
        if meta.units != "mm" {
            return Err("CMS2 units must be millimetres".to_string());
        }
        if meta.prototypes.len() != prototype_count || meta.instances.len() != instance_count {
            return Err("CMS2 counts do not match the header".to_string());
        }

        let mut prototypes = Vec::with_capacity(prototype_count);
        for (index, proto_meta) in meta.prototypes.into_iter().enumerate() {
            let entry = HEADER_BYTES + index * DIRECTORY_BYTES;
            let vertex_count = read_u32(bytes, entry)? as usize;
            let index_count = read_u32(bytes, entry + 4)? as usize;
            let edge_count = read_u32(bytes, entry + 8)? as usize;
            let face_count = read_u32(bytes, entry + 12)? as usize;
            let vertex_offset = read_u32(bytes, entry + 16)? as usize;
            let index_offset = read_u32(bytes, entry + 20)? as usize;
            let edge_offset = read_u32(bytes, entry + 24)? as usize;
            if read_u32(bytes, entry + 28)? != 0 {
                return Err("CMS2 directory reserved field must be zero".to_string());
            }
            if face_count != proto_meta.face_table.len() {
                return Err("CMS2 face table length mismatch".to_string());
            }
            let vertex_bytes = vertex_count
                .checked_mul(32)
                .ok_or_else(|| "CMS2 vertex region size overflow".to_string())?;
            let index_bytes = index_count
                .checked_mul(4)
                .ok_or_else(|| "CMS2 index region size overflow".to_string())?;
            let edge_bytes = edge_count
                .checked_mul(32)
                .ok_or_else(|| "CMS2 edge region size overflow".to_string())?;
            check_range(vertex_offset, vertex_bytes, blob_start, json_offset)?;
            check_range(index_offset, index_bytes, blob_start, json_offset)?;
            check_range(edge_offset, edge_bytes, blob_start, json_offset)?;
            let vertex_end = vertex_offset
                .checked_add(vertex_bytes)
                .ok_or_else(|| "CMS2 vertex region overflow".to_string())?;
            let index_end = index_offset
                .checked_add(index_bytes)
                .ok_or_else(|| "CMS2 index region overflow".to_string())?;
            let edge_end = edge_offset
                .checked_add(edge_bytes)
                .ok_or_else(|| "CMS2 edge region overflow".to_string())?;
            if index_offset < vertex_end || edge_offset < index_end || edge_end > json_offset {
                return Err("CMS2 prototype regions overlap".to_string());
            }
            let vertices = read_vertices(bytes, vertex_offset, vertex_count)?;
            let indices = read_indices(bytes, index_offset, index_count)?;
            let edges = read_edges(bytes, edge_offset, edge_count)?;
            check_face_spans(&proto_meta.face_table, vertices.len(), indices.len())?;
            check_edge_spans(&proto_meta.edge_table, edges.len())?;
            prototypes.push(PartPrototype {
                part_name: proto_meta.part_name,
                anchor_mm: proto_meta.anchor_mm,
                vertices,
                indices,
                edges,
                face_table: proto_meta.face_table,
                edge_table: proto_meta.edge_table,
            });
        }

        for instance in &meta.instances {
            if instance.prototype_index as usize >= prototypes.len() {
                return Err("CMS2 instance points at a missing prototype".to_string());
            }
        }

        Ok(Self {
            part_name: meta.part_name,
            kind: meta.kind,
            units: meta.units,
            prototypes,
            instances: meta.instances,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstanceUpdate {
    /// Slot in the target scene, after applying the instance source map.
    pub index: u32,
    pub instance: SceneInstance,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneDelta {
    pub part_name: String,
    pub kind: String,
    pub units: String,
    pub added_prototypes: Vec<(u64, PartPrototype)>,
    /// Target order: indices into the base prototypes followed by added prototypes.
    pub prototype_refs: Vec<u32>,
    /// Target to base instance indices; MAX consumes the next added instance.
    /// An empty map means identity (possibly truncating the base's tail).
    pub instance_sources: Vec<u32>,
    pub added_instances: Vec<SceneInstance>,
    pub updated_instances: Vec<InstanceUpdate>,
    pub target_instance_count: u32,
}

impl CompactScene {
    pub fn diff_to(&self, next: &Self) -> SceneDelta {
        let mut by_hash = HashMap::<u64, Vec<u32>>::new();
        for (i, prototype) in self.prototypes.iter().enumerate() {
            by_hash
                .entry(prototype.content_hash())
                .or_default()
                .push(wire_u32(i));
        }
        let mut added_prototypes: Vec<(u64, PartPrototype)> = Vec::new();
        let prototype_refs = next
            .prototypes
            .iter()
            .map(|prototype| {
                let hash = prototype.content_hash();
                let candidates = by_hash.entry(hash).or_default();
                // The fingerprint covers GPU bytes only. Compare the full prototype
                // to distinguish metadata changes and hash collisions.
                if let Some(&existing) = candidates.iter().find(|&&i| {
                    let i = i as usize;
                    let old = self
                        .prototypes
                        .get(i)
                        .unwrap_or_else(|| &added_prototypes[i - self.prototypes.len()].1);
                    old == prototype
                }) {
                    return existing;
                }
                let i = wire_u32(self.prototypes.len() + added_prototypes.len());
                added_prototypes.push((hash, prototype.clone()));
                candidates.push(i);
                i
            })
            .collect();

        let mut by_component = HashMap::<_, VecDeque<_>>::new();
        for (i, instance) in self.instances.iter().enumerate() {
            by_component
                .entry(instance.component_id.as_deref())
                .or_default()
                .push_back(i);
        }
        let mut instance_sources = Vec::with_capacity(next.instances.len());
        let mut added_instances = Vec::new();
        let mut updated_instances = Vec::new();
        for (i, instance) in next.instances.iter().enumerate() {
            if let Some(from) = by_component
                .get_mut(&instance.component_id.as_deref())
                .and_then(VecDeque::pop_front)
            {
                instance_sources.push(wire_u32(from));
                if self.instances[from] != *instance {
                    updated_instances.push(InstanceUpdate {
                        index: wire_u32(i),
                        instance: instance.clone(),
                    });
                }
            } else {
                instance_sources.push(NO_SOURCE);
                added_instances.push(instance.clone());
            }
        }
        if instance_sources
            .iter()
            .enumerate()
            .all(|(i, &from)| i == from as usize)
        {
            instance_sources.clear();
        }
        SceneDelta {
            part_name: next.part_name.clone(),
            kind: next.kind.clone(),
            units: next.units.clone(),
            added_prototypes,
            prototype_refs,
            instance_sources,
            added_instances,
            updated_instances,
            target_instance_count: wire_u32(next.instances.len()),
        }
    }

    /// Decode a binary delta through the crate's public `CompactScene` API.
    pub fn decode_delta(bytes: &[u8]) -> Result<SceneDelta, String> {
        SceneDelta::from_bytes(bytes)
    }

    pub fn apply_delta(&self, delta: &SceneDelta) -> Result<Self, String> {
        delta.validate_instance_plan()?;
        let prototype_pool = self
            .prototypes
            .len()
            .checked_add(delta.added_prototypes.len())
            .ok_or("CM2D prototype pool overflow")?;
        if delta
            .prototype_refs
            .iter()
            .any(|&i| i as usize >= prototype_pool)
        {
            return Err("CM2D prototype reference is outside the pool".into());
        }
        if delta
            .added_prototypes
            .iter()
            .any(|(hash, prototype)| *hash != prototype.content_hash())
        {
            return Err("CM2D added prototype content hash mismatch".into());
        }
        let count = delta.target_instance_count as usize;
        let base_count = self.instances.len();
        if (delta.instance_sources.is_empty() && count > base_count)
            || delta
                .instance_sources
                .iter()
                .any(|&i| i != NO_SOURCE && i as usize >= base_count)
        {
            return Err("CM2D instance source is outside the base".into());
        }
        let mut adds = delta.added_instances.iter();
        let mut instances = Vec::with_capacity(count);
        for i in 0..count {
            let from = delta.instance_sources.get(i).copied().unwrap_or(i as u32);
            instances.push(if from == NO_SOURCE {
                adds.next().expect("validated added instance count").clone()
            } else {
                self.instances[from as usize].clone()
            });
        }
        for update in &delta.updated_instances {
            instances[update.index as usize] = update.instance.clone();
        }
        if instances
            .iter()
            .any(|instance| instance.prototype_index as usize >= delta.prototype_refs.len())
        {
            return Err("CM2D instance points at a missing target prototype".into());
        }
        let prototypes = delta
            .prototype_refs
            .iter()
            .map(|&i| {
                let i = i as usize;
                self.prototypes
                    .get(i)
                    .unwrap_or_else(|| &delta.added_prototypes[i - self.prototypes.len()].1)
                    .clone()
            })
            .collect();
        Ok(Self {
            part_name: delta.part_name.clone(),
            kind: delta.kind.clone(),
            units: delta.units.clone(),
            prototypes,
            instances,
        })
    }
}

impl SceneDelta {
    /// CM2D v1: 64-byte header, prototype refs, instance sources, added
    /// instance rows, updated rows (target u32 + instance), UTF-8 strings,
    /// padding to 16 bytes, optional prototype-only CMS2 v2, scene JSON.
    pub fn to_bytes(&self) -> Vec<u8> {
        let block = if self.added_prototypes.is_empty() {
            Vec::new()
        } else {
            CompactScene {
                part_name: String::new(),
                kind: "part".into(),
                units: "mm".into(),
                prototypes: self
                    .added_prototypes
                    .iter()
                    .map(|(_, prototype)| prototype.clone())
                    .collect(),
                instances: Vec::new(),
            }
            .to_cms2_v2()
        };
        let metadata = serde_json::to_vec(&SceneMeta {
            part_name: self.part_name.clone(),
            kind: self.kind.clone(),
            units: self.units.clone(),
        })
        .expect("CM2D metadata is plain data");
        let mut out = vec![0; DELTA_HEADER_BYTES];
        for &i in self.prototype_refs.iter().chain(&self.instance_sources) {
            write_u32(&mut out, i);
        }
        let mut strings = Vec::new();
        for instance in &self.added_instances {
            write_instance(&mut out, &mut strings, instance);
        }
        for update in &self.updated_instances {
            write_u32(&mut out, update.index);
            write_instance(&mut out, &mut strings, &update.instance);
        }
        out.extend_from_slice(&strings);
        pad_16(&mut out);
        out.extend_from_slice(&block);
        out.extend_from_slice(&metadata);
        out[..4].copy_from_slice(CMS2_DELTA_MAGIC);
        for (i, value) in [
            1,
            self.target_instance_count,
            wire_u32(self.prototype_refs.len()),
            wire_u32(self.instance_sources.len()),
            wire_u32(self.added_instances.len()),
            wire_u32(self.updated_instances.len()),
            wire_u32(strings.len()),
            wire_u32(block.len()),
            wire_u32(metadata.len()),
        ]
        .into_iter()
        .enumerate()
        {
            let at = 4 + i * 4;
            out[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.get(..4) != Some(CMS2_DELTA_MAGIC.as_slice()) || read_u32(bytes, 4)? != 1 {
            return Err("invalid CM2D magic or version".into());
        }
        if bytes
            .get(40..DELTA_HEADER_BYTES)
            .is_none_or(|reserved| reserved.iter().any(|&b| b != 0))
        {
            return Err("invalid CM2D header reserved fields".into());
        }
        let target_instance_count = read_u32(bytes, 8)?;
        let prototype_count = read_u32(bytes, 12)? as usize;
        let source_count = read_u32(bytes, 16)? as usize;
        let add_count = read_u32(bytes, 20)? as usize;
        let update_count = read_u32(bytes, 24)? as usize;
        let string_len = read_u32(bytes, 28)? as usize;
        let block_len = read_u32(bytes, 32)? as usize;
        let meta_len = read_u32(bytes, 36)? as usize;
        let mut cursor = DELTA_HEADER_BYTES;
        let mut take = |count, stride| {
            let start = cursor;
            cursor = range_end(start, count, stride, bytes.len())?;
            Ok::<_, String>(&bytes[start..cursor])
        };
        let refs = take(prototype_count, 4)?;
        let sources = take(source_count, 4)?;
        let adds = take(add_count, CMS2_V2_INSTANCE_STRIDE_BYTES)?;
        let updates = take(update_count, DELTA_UPDATE_BYTES)?;
        let strings = take(string_len, 1)?;
        let block_offset = cursor
            .checked_next_multiple_of(16)
            .ok_or("CM2D block alignment overflow")?;
        let block_end = range_end(block_offset, block_len, 1, bytes.len())?;
        if range_end(block_end, meta_len, 1, bytes.len())? != bytes.len() {
            return Err("CM2D metadata must end the file".into());
        }
        let meta: SceneMeta = serde_json::from_slice(&bytes[block_end..])
            .map_err(|err| format!("CM2D metadata: {err}"))?;
        std::str::from_utf8(strings).map_err(|_| "invalid CM2D component string table")?;
        let added_prototypes = if block_len > 0 {
            let block = &bytes[block_offset..block_end];
            if read_u32(block, 4)? != CMS2_VERSION_V2 {
                return Err("CM2D added prototype block must be CMS2 v2".into());
            }
            let scene = CompactScene::from_cms2(block)?;
            if scene.prototypes.is_empty() || !scene.instances.is_empty() {
                return Err("CM2D added block must contain prototypes only".into());
            }
            scene
                .prototypes
                .into_iter()
                .map(|p| (p.content_hash(), p))
                .collect()
        } else {
            Vec::new()
        };
        let delta = Self {
            part_name: meta.part_name,
            kind: meta.kind,
            units: meta.units,
            added_prototypes,
            prototype_refs: read_indices(refs, 0, prototype_count)?,
            instance_sources: read_indices(sources, 0, source_count)?,
            added_instances: adds
                .chunks_exact(CMS2_V2_INSTANCE_STRIDE_BYTES)
                .map(|record| read_instance(record, strings, prototype_count))
                .collect::<Result<_, _>>()?,
            updated_instances: updates
                .chunks_exact(DELTA_UPDATE_BYTES)
                .map(|record| {
                    Ok(InstanceUpdate {
                        index: read_u32(record, 0)?,
                        instance: read_instance(&record[4..], strings, prototype_count)?,
                    })
                })
                .collect::<Result<_, String>>()?,
            target_instance_count,
        };
        delta.validate_instance_plan()?;
        Ok(delta)
    }

    fn validate_instance_plan(&self) -> Result<(), String> {
        let count = self.target_instance_count as usize;
        if self.units != "mm"
            || (!self.instance_sources.is_empty() && self.instance_sources.len() != count)
        {
            return Err("CM2D invalid units or instance source count".into());
        }
        let mut sources = HashSet::new();
        let mut add_count = 0;
        for &source in &self.instance_sources {
            if source == NO_SOURCE {
                add_count += 1;
            } else if !sources.insert(source) {
                return Err("CM2D duplicate instance source".into());
            }
        }
        if add_count != self.added_instances.len() {
            return Err("CM2D added instance count does not match source map".into());
        }
        let mut updated = HashSet::new();
        for update in &self.updated_instances {
            if update.index as usize >= count
                || self.instance_sources.get(update.index as usize) == Some(&NO_SOURCE)
                || !updated.insert(update.index)
            {
                return Err("CM2D invalid or duplicate update index".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Group {
    component_id: Option<String>,
    part_name: String,
    origin: [f64; 3],
    rotation: [f64; 3],
    faces: Vec<BRepFace>,
    edges: Vec<BRepEdge>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ProtoKey {
    part_name: String,
    words: Vec<i64>,
}

struct LocalFace<'a> {
    source: &'a BRepFace,
    local_id: &'a str,
    points: Vec<[f64; 3]>,
    normals: Vec<[f64; 3]>,
    center: [f64; 3],
    normal: [f64; 3],
    axis_origin: [f64; 3],
    axis_dir: [f64; 3],
}

struct LocalEdge<'a> {
    source: &'a BRepEdge,
    local_id: &'a str,
    points: Vec<[f64; 3]>,
}

struct LocalPart<'a> {
    anchor: [f64; 3],
    faces: Vec<LocalFace<'a>>,
    edges: Vec<LocalEdge<'a>>,
}

impl<'a> LocalPart<'a> {
    fn from_group(group: &'a Group, component_id: Option<&str>) -> Self {
        let matrix = Mat4::translate(group.origin[0], group.origin[1], group.origin[2])
            .mul_mat(Mat4::rotate_euler_deg(
                group.rotation[0],
                group.rotation[1],
                group.rotation[2],
            ))
            .inverse_rigid();
        Self::from_geometry(&group.faces, &group.edges, Some(matrix), component_id)
    }

    fn from_local(solid: &'a SolidShape) -> Self {
        Self::from_geometry(&solid.faces, &solid.edges, None, None)
    }

    fn from_geometry(
        faces: &'a [BRepFace],
        edges: &'a [BRepEdge],
        world_to_local: Option<Mat4>,
        component_id: Option<&str>,
    ) -> Self {
        let point = |p| {
            let p = finite3(p);
            world_to_local.map_or(p, |matrix| finite3(matrix.transform_point(p)))
        };
        let direction = |d| {
            let d = finite3(d);
            normalize(world_to_local.map_or(d, |matrix| {
                let [x, y, z] = d;
                std::array::from_fn(|i| {
                    matrix.m[i][0] * x + matrix.m[i][1] * y + matrix.m[i][2] * z
                })
            }))
        };
        let faces: Vec<_> = faces
            .iter()
            .map(|face| LocalFace::new(face, point, direction, component_id))
            .collect();
        let edges: Vec<_> = edges
            .iter()
            .map(|edge| LocalEdge::new(edge, point, component_id))
            .collect();
        let anchor = anchor_from(
            faces
                .iter()
                .flat_map(|face| &face.points)
                .chain(edges.iter().flat_map(|edge| &edge.points)),
        );
        Self {
            anchor,
            faces,
            edges,
        }
    }

    fn key(&self, part_name: &str) -> ProtoKey {
        let mut words = Vec::new();
        for face in &self.faces {
            face.push_key(&mut words);
        }
        for edge in &self.edges {
            edge.push_key(&mut words);
        }
        ProtoKey {
            part_name: part_name.to_owned(),
            words,
        }
    }

    fn into_prototype(self, part_name: &str) -> PartPrototype {
        let mut prototype = PartPrototype {
            part_name: part_name.to_string(),
            anchor_mm: self.anchor,
            vertices: Vec::new(),
            indices: Vec::new(),
            edges: Vec::new(),
            face_table: Vec::with_capacity(self.faces.len()),
            edge_table: Vec::with_capacity(self.edges.len()),
        };
        for face in &self.faces {
            let slot = prototype.face_table.len() as u32;
            let vertex_begin = prototype.vertices.len() as u32;
            let index_begin = prototype.indices.len() as u32;
            let flags = vertex_flags(face.source);
            for (point, normal) in face.points.iter().zip(&face.normals) {
                prototype.vertices.push(CadVertex {
                    position: sub_anchor(*point, self.anchor),
                    face_slot_id: slot,
                    normal: [normal[0] as f32, normal[1] as f32, normal[2] as f32],
                    flags,
                });
            }
            let vertex_count = face.points.len() as u32;
            for index in &face.source.indices {
                let local = *index;
                let absolute = if (local as usize) < face.points.len() {
                    vertex_begin.saturating_add(local)
                } else {
                    vertex_begin
                };
                prototype.indices.push(absolute);
            }
            prototype.face_table.push(FaceRecord {
                face_id: face.local_id.to_owned(),
                surface_type: face.source.surface_type,
                exact_interface: face.source.exact_interface,
                is_exact_analytic: matches!(
                    face.source.surface_type,
                    SurfaceType::Plane
                        | SurfaceType::Cylinder
                        | SurfaceType::Cone
                        | SurfaceType::Sphere
                        | SurfaceType::Torus
                ),
                plane_origin_mm: face.center,
                plane_normal: face.normal,
                axis_origin_mm: face.axis_origin,
                axis_dir: face.axis_dir,
                radius_mm: finite_or_zero(face.source.radius_hint.unwrap_or(0.0)),
                provenance_tags: face.source.provenance_tags.clone(),
                ast_span: face.source.ast_span,
                vertex_begin,
                vertex_count,
                index_begin,
                index_count: face.source.indices.len() as u32,
            });
        }
        for edge in &self.edges {
            let slot = prototype.edge_table.len() as u32;
            let segment_begin = prototype.edges.len() as u32;
            let style = edge_style(edge.source);
            for pair in edge.points.windows(2) {
                prototype.edges.push(CadEdgeSegment {
                    point_a: sub_anchor(pair[0], self.anchor),
                    edge_slot_id: slot,
                    point_b: sub_anchor(pair[1], self.anchor),
                    style_flags: style,
                });
            }
            prototype.edge_table.push(EdgeRecord {
                edge_id: edge.local_id.to_owned(),
                curve_type: edge.source.curve_type,
                provenance_tags: edge.source.provenance_tags.clone(),
                ast_span: edge.source.ast_span,
                segment_begin,
                segment_count: edge.points.len().saturating_sub(1) as u32,
            });
        }
        prototype
    }
}

impl<'a> LocalFace<'a> {
    fn new(
        face: &'a BRepFace,
        point: impl Fn([f64; 3]) -> [f64; 3],
        direction: impl Fn([f64; 3]) -> [f64; 3],
        component_id: Option<&str>,
    ) -> Self {
        let count = face.vertices.len() / 3;
        let mut points = Vec::with_capacity(count);
        let mut normals = Vec::with_capacity(count);
        for index in 0..count {
            points.push(point(read3(&face.vertices, index)));
            let raw = if index * 3 + 2 < face.normals.len() {
                read3(&face.normals, index)
            } else {
                face.normal_hint
            };
            normals.push(direction(raw));
        }
        let center = point(face.center_hint);
        let (axis_origin, axis_dir) = axis_from_loops(face, point).unwrap_or((center, [0.0; 3]));
        Self {
            source: face,
            local_id: local_topology_id(&face.face_id, component_id),
            points,
            normals,
            center,
            normal: direction(face.normal_hint),
            axis_origin,
            axis_dir,
        }
    }

    fn push_key(&self, words: &mut Vec<i64>) {
        words.push(surface_code(self.source.surface_type) as i64);
        words.push(i64::from(self.source.exact_interface as u8));
        words.push(q(self.source.radius_hint.unwrap_or(0.0)));
        push_point(words, self.center);
        push_point(words, self.normal);
        push_point(words, self.axis_origin);
        push_point(words, self.axis_dir);
        words.push(self.points.len() as i64);
        for point in &self.points {
            push_point(words, *point);
        }
        for normal in &self.normals {
            push_point(words, *normal);
        }
        words.push(self.source.indices.len() as i64);
        for index in &self.source.indices {
            words.push(*index as i64);
        }
        push_tags(words, &self.source.provenance_tags);
        push_span(words, self.source.ast_span);
        push_str(words, self.local_id);
    }
}

impl<'a> LocalEdge<'a> {
    fn new(
        edge: &'a BRepEdge,
        point: impl Fn([f64; 3]) -> [f64; 3],
        component_id: Option<&str>,
    ) -> Self {
        let mut points = Vec::with_capacity(edge.polyline.len() / 3);
        for index in 0..edge.polyline.len() / 3 {
            points.push(point(read3(&edge.polyline, index)));
        }
        Self {
            source: edge,
            local_id: local_topology_id(&edge.edge_id, component_id),
            points,
        }
    }

    fn push_key(&self, words: &mut Vec<i64>) {
        words.push(curve_code(self.source.curve_type) as i64);
        words.push(self.points.len() as i64);
        for point in &self.points {
            push_point(words, *point);
        }
        push_tags(words, &self.source.provenance_tags);
        push_span(words, self.source.ast_span);
        push_str(words, self.local_id);
    }
}

// CMS2 picking addresses each entity by instance and prototype slot. The table
// stores the same local ID used for deduplication, shared by all instances.
fn local_topology_id<'a>(id: &'a str, component_id: Option<&str>) -> &'a str {
    let Some(component_id) = component_id.filter(|id| !id.is_empty()) else {
        return id;
    };
    if let Some(local) = id
        .strip_prefix(component_id)
        .and_then(|suffix| suffix.strip_prefix('_'))
        .filter(|local| !local.is_empty())
    {
        return local;
    }

    // Graph assembly names the component comp_<index>_<part name> but uses
    // only comp_<index>_ for its world-space face and edge IDs.
    if let Some((index, local)) = id.strip_prefix("comp_").and_then(|id| id.split_once('_'))
        && !index.is_empty()
        && index.bytes().all(|byte| byte.is_ascii_digit())
        && !local.is_empty()
        && component_id
            .strip_prefix("comp_")
            .and_then(|id| id.strip_prefix(index))
            .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('_'))
    {
        return local;
    }
    id
}

fn groups_of(shape: &SolidShape) -> Vec<Group> {
    if shape.components.is_empty() {
        return vec![Group {
            component_id: None,
            part_name: shape.part_name.clone(),
            origin: [0.0; 3],
            rotation: [0.0; 3],
            faces: shape.faces.clone(),
            edges: shape.edges.clone(),
        }];
    }

    let mut groups: Vec<Group> = shape
        .components
        .iter()
        .map(|component| Group {
            component_id: Some(component.component_id.clone()),
            part_name: component.part_name.clone(),
            origin: component.origin_mm,
            rotation: component.rotation_deg,
            faces: Vec::new(),
            edges: Vec::new(),
        })
        .collect();
    let index_of: HashMap<String, usize> = groups
        .iter()
        .enumerate()
        .filter_map(|(index, group)| group.component_id.clone().map(|id| (id, index)))
        .collect();
    let mut residual = Group {
        component_id: None,
        part_name: shape.part_name.clone(),
        origin: [0.0; 3],
        rotation: [0.0; 3],
        faces: Vec::new(),
        edges: Vec::new(),
    };
    for face in &shape.faces {
        match face
            .component_id
            .as_ref()
            .and_then(|id| index_of.get(id))
            .copied()
        {
            Some(index) => groups[index].faces.push(face.clone()),
            None => residual.faces.push(face.clone()),
        }
    }
    for edge in &shape.edges {
        match edge
            .component_id
            .as_ref()
            .and_then(|id| index_of.get(id))
            .copied()
        {
            Some(index) => groups[index].edges.push(edge.clone()),
            None => residual.edges.push(edge.clone()),
        }
    }
    if !residual.faces.is_empty() || !residual.edges.is_empty() {
        groups.push(residual);
    }
    groups
}

fn axis_from_loops(
    face: &BRepFace,
    point: impl Fn([f64; 3]) -> [f64; 3],
) -> Option<([f64; 3], [f64; 3])> {
    let bottom = centroid(&face.outer_loop)?;
    let top = centroid(face.top_loop.as_deref()?)?;
    let bottom = point(bottom);
    let top = point(top);
    let delta = [top[0] - bottom[0], top[1] - bottom[1], top[2] - bottom[2]];
    let length = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    if length < 1e-12 {
        return None;
    }
    Some((
        [
            0.5 * (bottom[0] + top[0]),
            0.5 * (bottom[1] + top[1]),
            0.5 * (bottom[2] + top[2]),
        ],
        [delta[0] / length, delta[1] / length, delta[2] / length],
    ))
}

fn centroid(points: &[[f64; 3]]) -> Option<[f64; 3]> {
    if points.is_empty() {
        return None;
    }
    let scale = points.len() as f64;
    let mut sum = [0.0; 3];
    for point in points {
        sum[0] += point[0];
        sum[1] += point[1];
        sum[2] += point[2];
    }
    Some([sum[0] / scale, sum[1] / scale, sum[2] / scale])
}

fn anchor_from<'a>(points: impl Iterator<Item = &'a [f64; 3]>) -> [f64; 3] {
    let mut finite = points
        .copied()
        .filter(|point| point.iter().all(|v| v.is_finite()));
    let Some(first) = finite.next() else {
        return [0.0; 3];
    };
    let mut min = first;
    let mut max = first;
    for point in finite {
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
    [
        0.5 * (min[0] + max[0]),
        0.5 * (min[1] + max[1]),
        0.5 * (min[2] + max[2]),
    ]
}

fn vertex_flags(face: &BRepFace) -> u32 {
    let mut flags = (surface_code(face.surface_type) & 0x3F) << 2;
    if face.exact_interface {
        flags |= 1;
    }
    if face.provenance_tags.iter().any(|tag| {
        let lower = tag.to_ascii_lowercase();
        lower.contains("precision") || lower.contains("bore")
    }) {
        flags |= 2;
    }
    flags
}

fn edge_style(edge: &BRepEdge) -> u32 {
    let mut flags = 0;
    for tag in &edge.provenance_tags {
        let lower = tag.to_ascii_lowercase();
        if lower.contains("hidden") {
            flags |= 1;
        }
        if lower.contains("silhouette") {
            flags |= 2;
        }
        if lower.contains("precision") {
            flags |= 4;
        }
    }
    flags
}

fn surface_code(kind: SurfaceType) -> u32 {
    match kind {
        SurfaceType::Plane => 0,
        SurfaceType::Cylinder => 1,
        SurfaceType::Cone => 2,
        SurfaceType::Sphere => 3,
        SurfaceType::Torus => 4,
        SurfaceType::Bspline => 5,
        SurfaceType::Mesh => 6,
    }
}

fn curve_code(kind: CurveType) -> u32 {
    match kind {
        CurveType::Line => 0,
        CurveType::Circle => 1,
        CurveType::Arc => 2,
        CurveType::Ellipse => 3,
        CurveType::Bspline => 4,
        CurveType::Polyline => 5,
    }
}

fn sub_anchor(point: [f64; 3], anchor: [f64; 3]) -> [f32; 3] {
    [
        finite_f32(point[0] - anchor[0]),
        finite_f32(point[1] - anchor[1]),
        finite_f32(point[2] - anchor[2]),
    ]
}

fn read3(values: &[f64], index: usize) -> [f64; 3] {
    let start = index * 3;
    [values[start], values[start + 1], values[start + 2]]
}

fn push_point(words: &mut Vec<i64>, point: [f64; 3]) {
    words.push(q(point[0]));
    words.push(q(point[1]));
    words.push(q(point[2]));
}

fn push_tags(words: &mut Vec<i64>, tags: &[String]) {
    words.push(tags.len() as i64);
    for tag in tags {
        push_str(words, tag);
    }
}

fn push_span(words: &mut Vec<i64>, span: Span) {
    // A shared slot must still point to the correct source location when picked.
    words.extend(
        [
            span.start_line,
            span.start_col,
            span.end_line,
            span.end_col,
            span.start_byte,
            span.end_byte,
        ]
        .map(|value| value as i64),
    );
}

fn push_str(words: &mut Vec<i64>, text: &str) {
    words.push(text.len() as i64);
    for byte in text.bytes() {
        words.push(i64::from(byte));
    }
}

fn q(value: f64) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    (value * 1_000_000.0).round() as i64
}

fn finite3(point: [f64; 3]) -> [f64; 3] {
    if point.iter().all(|value| value.is_finite()) {
        point
    } else {
        [0.0; 3]
    }
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

fn finite_f32(value: f64) -> f32 {
    if value.is_finite() { value as f32 } else { 0.0 }
}

fn normalize(value: [f64; 3]) -> [f64; 3] {
    let length = (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt();
    if length < 1e-12 {
        [0.0; 3]
    } else {
        [value[0] / length, value[1] / length, value[2] / length]
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Cms2Meta {
    part_name: String,
    kind: String,
    units: String,
    prototypes: Vec<ProtoMeta>,
    instances: Vec<SceneInstance>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ProtoMeta {
    part_name: String,
    anchor_mm: [f64; 3],
    face_table: Vec<FaceRecord>,
    edge_table: Vec<EdgeRecord>,
}

#[derive(Serialize, Deserialize)]
struct Cms2V2Meta {
    part_name: String,
    kind: String,
    units: String,
    prototypes: Vec<ProtoMeta>,
}

#[derive(Serialize, Deserialize)]
struct SceneMeta {
    part_name: String,
    kind: String,
    units: String,
}

impl From<&PartPrototype> for ProtoMeta {
    fn from(prototype: &PartPrototype) -> Self {
        Self {
            part_name: prototype.part_name.clone(),
            anchor_mm: prototype.anchor_mm,
            face_table: prototype.face_table.clone(),
            edge_table: prototype.edge_table.clone(),
        }
    }
}

fn wire_u32(value: usize) -> u32 {
    u32::try_from(value).expect("CMS2 field exceeds u32")
}

fn write_instance(out: &mut Vec<u8>, strings: &mut Vec<u8>, instance: &SceneInstance) {
    write_u32(out, instance.prototype_index);
    if let Some(id) = &instance.component_id {
        let offset = wire_u32(strings.len());
        assert_ne!(offset, NO_SOURCE, "CMS2 string offset uses reserved value");
        write_u32(out, offset);
        write_u32(out, wire_u32(id.len()));
        strings.extend_from_slice(id.as_bytes());
    } else {
        write_u32(out, NO_SOURCE);
        write_u32(out, 0);
    }
    write_u32(out, 0);
    for coord in instance.origin_mm.into_iter().chain(instance.rotation_deg) {
        out.extend_from_slice(&coord.to_le_bytes());
    }
}

fn read_instance(
    record: &[u8],
    strings: &[u8],
    prototype_count: usize,
) -> Result<SceneInstance, String> {
    let prototype_index = read_u32(record, 0)?;
    if prototype_index as usize >= prototype_count || read_u32(record, 12)? != 0 {
        return Err("invalid CMS2 instance prototype or flags".into());
    }
    let offset = read_u32(record, 4)?;
    let len = read_u32(record, 8)? as usize;
    let component_id = if offset == NO_SOURCE {
        if len != 0 {
            return Err("absent CMS2 component ID has a nonzero length".into());
        }
        None
    } else {
        let offset = offset as usize;
        let end = range_end(offset, len, 1, strings.len())?;
        Some(
            std::str::from_utf8(&strings[offset..end])
                .map_err(|_| "invalid CMS2 component ID UTF-8")?
                .to_owned(),
        )
    };
    let mut values = [0.0; 6];
    for (i, value) in values.iter_mut().enumerate() {
        *value = f64::from_bits(read_u64(record, 16 + i * 8)?);
        if !value.is_finite() {
            return Err("non-finite CMS2 instance transform".into());
        }
    }
    let [x, y, z, rx, ry, rz] = values;
    Ok(SceneInstance {
        prototype_index,
        component_id,
        origin_mm: [x, y, z],
        rotation_deg: [rx, ry, rz],
    })
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, String> {
    let slice = bytes.get(offset..offset + 8).ok_or("truncated CMS2")?;
    Ok(u64::from_le_bytes(slice.try_into().expect("8 bytes")))
}

fn read_offset(bytes: &[u8], offset: usize) -> Result<usize, String> {
    usize::try_from(read_u64(bytes, offset)?)
        .map_err(|_| "CMS2 offset exceeds address space".into())
}

fn range_end(start: usize, count: usize, stride: usize, limit: usize) -> Result<usize, String> {
    count
        .checked_mul(stride)
        .and_then(|size| start.checked_add(size))
        .filter(|&end| end <= limit)
        .ok_or_else(|| "CMS2 binary region is outside its bounds".into())
}

fn section_end(start: usize, count: usize, stride: usize, limit: usize) -> Result<usize, String> {
    if !start.is_multiple_of(16) {
        return Err("CMS2 v2 section is not 16-byte aligned".into());
    }
    range_end(start, count, stride, limit)
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn vertex_words(vertex: &CadVertex) -> [u32; 8] {
    let [x, y, z] = vertex.position.map(f32::to_bits);
    let [nx, ny, nz] = vertex.normal.map(f32::to_bits);
    [x, y, z, vertex.face_slot_id, nx, ny, nz, vertex.flags]
}

fn edge_words(edge: &CadEdgeSegment) -> [u32; 8] {
    let [ax, ay, az] = edge.point_a.map(f32::to_bits);
    let [bx, by, bz] = edge.point_b.map(f32::to_bits);
    [ax, ay, az, edge.edge_slot_id, bx, by, bz, edge.style_flags]
}

fn write_vertices(out: &mut Vec<u8>, vertices: &[CadVertex]) {
    for word in vertices.iter().flat_map(vertex_words) {
        write_u32(out, word);
    }
}

fn write_edges(out: &mut Vec<u8>, edges: &[CadEdgeSegment]) {
    for word in edges.iter().flat_map(edge_words) {
        write_u32(out, word);
    }
}

fn pad_16(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(16) {
        out.push(0);
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| "truncated CMS2".to_string())?;
    Ok(u32::from_le_bytes(slice.try_into().expect("4 bytes")))
}

fn read_f32(bytes: &[u8], offset: usize) -> Result<f32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| "truncated CMS2".to_string())?;
    Ok(f32::from_le_bytes(slice.try_into().expect("4 bytes")))
}

fn read_vertices(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<CadVertex>, String> {
    let mut vertices = Vec::with_capacity(count);
    for index in 0..count {
        let at = offset + index * 32;
        vertices.push(CadVertex {
            position: [
                read_f32(bytes, at)?,
                read_f32(bytes, at + 4)?,
                read_f32(bytes, at + 8)?,
            ],
            face_slot_id: read_u32(bytes, at + 12)?,
            normal: [
                read_f32(bytes, at + 16)?,
                read_f32(bytes, at + 20)?,
                read_f32(bytes, at + 24)?,
            ],
            flags: read_u32(bytes, at + 28)?,
        });
    }
    Ok(vertices)
}

fn read_indices(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<u32>, String> {
    let mut indices = Vec::with_capacity(count);
    for index in 0..count {
        indices.push(read_u32(bytes, offset + index * 4)?);
    }
    Ok(indices)
}

fn read_edges(bytes: &[u8], offset: usize, count: usize) -> Result<Vec<CadEdgeSegment>, String> {
    let mut edges = Vec::with_capacity(count);
    for index in 0..count {
        let at = offset + index * 32;
        edges.push(CadEdgeSegment {
            point_a: [
                read_f32(bytes, at)?,
                read_f32(bytes, at + 4)?,
                read_f32(bytes, at + 8)?,
            ],
            edge_slot_id: read_u32(bytes, at + 12)?,
            point_b: [
                read_f32(bytes, at + 16)?,
                read_f32(bytes, at + 20)?,
                read_f32(bytes, at + 24)?,
            ],
            style_flags: read_u32(bytes, at + 28)?,
        });
    }
    Ok(edges)
}

fn check_range(
    offset: usize,
    length: usize,
    blob_start: usize,
    json_offset: usize,
) -> Result<(), String> {
    if length == 0 {
        return Ok(());
    }
    if offset < blob_start || offset.saturating_add(length) > json_offset {
        return Err("CMS2 binary region is outside the file".to_string());
    }
    Ok(())
}

fn check_face_spans(
    faces: &[FaceRecord],
    vertex_count: usize,
    index_count: usize,
) -> Result<(), String> {
    let mut vertex_cursor = 0u32;
    let mut index_cursor = 0u32;
    for face in faces {
        if face.vertex_begin != vertex_cursor || face.index_begin != index_cursor {
            return Err("CMS2 face ranges are not packed".to_string());
        }
        vertex_cursor = vertex_cursor
            .checked_add(face.vertex_count)
            .ok_or_else(|| "CMS2 face range overflow".to_string())?;
        index_cursor = index_cursor
            .checked_add(face.index_count)
            .ok_or_else(|| "CMS2 index range overflow".to_string())?;
    }
    if vertex_cursor as usize != vertex_count || index_cursor as usize != index_count {
        return Err("CMS2 face ranges do not cover the mesh".to_string());
    }
    Ok(())
}

fn check_edge_spans(edges: &[EdgeRecord], segment_count: usize) -> Result<(), String> {
    let mut cursor = 0u32;
    for edge in edges {
        if edge.segment_begin != cursor {
            return Err("CMS2 edge ranges are not packed".to_string());
        }
        cursor = cursor
            .checked_add(edge.segment_count)
            .ok_or_else(|| "CMS2 edge range overflow".to_string())?;
    }
    if cursor as usize != segment_count {
        return Err("CMS2 edge ranges do not cover the segments".to_string());
    }
    Ok(())
}

/// Packs companion UTF-8 JSON metadata (e.g. diagnostics, elapsed_ms, edit handles)
/// together with a 16-byte-aligned `CMS2` binary payload into a `CM2E` IPC envelope.
///
/// Binary layout (all integers little-endian):
/// - `0..4`:   magic `b"CM2E"`
/// - `4..8`:   version (`1`)
/// - `8..12`:  `cms2_offset` (`32`, 16-byte aligned for zero-copy typed-array views)
/// - `12..16`: `cms2_len`
/// - `16..20`: `metadata_offset` (`cms2_offset + cms2_len`)
/// - `20..24`: `metadata_len`
/// - `24..28`: flags (`0`)
/// - `28..32`: reserved (`0`)
/// - `cms2_offset..cms2_offset+cms2_len`: raw `CMS2` bytes
/// - `metadata_offset..metadata_offset+metadata_len`: UTF-8 JSON bytes
pub fn encode_cms2_envelope(metadata_json: &[u8], cms2_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if cms2_bytes.get(0..4) != Some(CMS2_MAGIC.as_slice()) {
        return Err("CMS2 envelope payload must start with CMS2 magic".to_string());
    }
    let cms2_offset = CMS2_ENVELOPE_HEADER_BYTES;
    let cms2_len =
        u32::try_from(cms2_bytes.len()).map_err(|_| "CMS2 payload exceeds u32 size limit")?;
    let metadata_offset_usize = cms2_offset
        .checked_add(cms2_bytes.len())
        .ok_or_else(|| "CMS2 envelope size overflow".to_string())?;
    let metadata_offset = u32::try_from(metadata_offset_usize)
        .map_err(|_| "CMS2 envelope metadata offset exceeds u32")?;
    let metadata_len =
        u32::try_from(metadata_json.len()).map_err(|_| "CMS2 metadata exceeds u32 size limit")?;
    let total_len = metadata_offset_usize
        .checked_add(metadata_json.len())
        .ok_or_else(|| "CMS2 envelope total size overflow".to_string())?;

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(CMS2_ENVELOPE_MAGIC);
    write_u32(&mut out, CMS2_ENVELOPE_VERSION);
    write_u32(&mut out, cms2_offset as u32);
    write_u32(&mut out, cms2_len);
    write_u32(&mut out, metadata_offset);
    write_u32(&mut out, metadata_len);
    write_u32(&mut out, 0);
    write_u32(&mut out, 0);
    debug_assert_eq!(out.len(), CMS2_ENVELOPE_HEADER_BYTES);
    out.extend_from_slice(cms2_bytes);
    out.extend_from_slice(metadata_json);
    Ok(out)
}

/// Validates and slices a `CM2E` IPC envelope into `(metadata_json, cms2_bytes)` without copying.
pub fn decode_cms2_envelope(bytes: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if bytes.len() < CMS2_ENVELOPE_HEADER_BYTES {
        return Err("truncated CMS2 envelope header".to_string());
    }
    if bytes.get(0..4) != Some(CMS2_ENVELOPE_MAGIC.as_slice()) {
        return Err("CMS2 envelope magic mismatch".to_string());
    }
    let version = read_u32(bytes, 4)?;
    if version != CMS2_ENVELOPE_VERSION {
        return Err(format!("unsupported CMS2 envelope version {version}"));
    }
    let cms2_offset = read_u32(bytes, 8)? as usize;
    let cms2_len = read_u32(bytes, 12)? as usize;
    let metadata_offset = read_u32(bytes, 16)? as usize;
    let metadata_len = read_u32(bytes, 20)? as usize;
    if read_u32(bytes, 24)? != 0 || read_u32(bytes, 28)? != 0 {
        return Err("unsupported CMS2 envelope flags".to_string());
    }
    if cms2_offset < CMS2_ENVELOPE_HEADER_BYTES || !cms2_offset.is_multiple_of(16) {
        return Err("CMS2 envelope payload offset must be >= 32 and 16-byte aligned".to_string());
    }
    let cms2_end = cms2_offset
        .checked_add(cms2_len)
        .ok_or_else(|| "CMS2 envelope payload range overflow".to_string())?;
    let metadata_end = metadata_offset
        .checked_add(metadata_len)
        .ok_or_else(|| "CMS2 envelope metadata range overflow".to_string())?;
    if cms2_end > metadata_offset || metadata_end != bytes.len() {
        return Err("CMS2 envelope regions are out of bounds".to_string());
    }
    let cms2_slice = &bytes[cms2_offset..cms2_end];
    if cms2_slice.get(0..4) != Some(CMS2_MAGIC.as_slice()) {
        return Err("CMS2 envelope payload magic mismatch".to_string());
    }
    let metadata_slice = &bytes[metadata_offset..metadata_end];
    Ok((metadata_slice, cms2_slice))
}
