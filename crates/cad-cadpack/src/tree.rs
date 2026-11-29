//! A flat, paginatable representation of a virtual assembly tree.
//!
//! The index deliberately keeps the insertion order of the source assembly.
//! This makes page cursors stable while a caller is walking the tree and also
//! gives deterministic results for search and ROI queries.

use std::{collections::HashMap, ops::Range};

use serde::{Deserialize, Serialize};

use crate::search_index::TrigramIndex;

/// A single lightweight assembly instance.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct AssemblyTreeNode {
    pub instance_id: u32,
    pub parent_id: Option<u32>,
    pub prototype_id: u32,
    pub name: String,
    pub part_number: String,
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub frozen_lightweight: bool,
}

/// Byte stride of each little-endian assembly instance record.
pub const BINARY_INSTANCE_RECORD_BYTES: usize = 192;

/// Encode fixed-stride records in source order. Each label is truncated at a
/// UTF-8 character boundary within its 63-byte inline slot. The parent ID
/// `u32::MAX` is reserved for a missing parent.
pub fn encode_binary_instance_records(nodes: &[AssemblyTreeNode]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(nodes.len() * BINARY_INSTANCE_RECORD_BYTES);
    for node in nodes {
        bytes.extend_from_slice(&node.instance_id.to_le_bytes());
        bytes.extend_from_slice(&node.parent_id.unwrap_or(u32::MAX).to_le_bytes());
        bytes.extend_from_slice(&node.prototype_id.to_le_bytes());
        bytes.extend_from_slice(&u32::from(node.frozen_lightweight).to_le_bytes());
        for coordinate in node.bbox_min_mm.into_iter().chain(node.bbox_max_mm) {
            bytes.extend_from_slice(&coordinate.to_le_bytes());
        }
        for label in [&node.name, &node.part_number] {
            let length = label.floor_char_boundary(63);
            bytes.push(length as u8);
            bytes.extend_from_slice(&label.as_bytes()[..length]);
            bytes.extend_from_slice(&[0; 63][length..]);
        }
    }
    bytes
}

/// Decode complete records, rejecting invalid inline lengths or UTF-8.
pub fn decode_binary_instance_records(bytes: &[u8]) -> Result<Vec<AssemblyTreeNode>, String> {
    let records = bytes.chunks_exact(BINARY_INSTANCE_RECORD_BYTES);
    if !records.remainder().is_empty() {
        return Err("incomplete binary instance record".into());
    }
    records
        .enumerate()
        .map(|(index, record)| {
            let read_u32 =
                |offset| u32::from_le_bytes(record[offset..offset + 4].try_into().unwrap());
            let read_bbox = |offset| {
                std::array::from_fn(|axis| {
                    let start = offset + axis * 8;
                    f64::from_le_bytes(record[start..start + 8].try_into().unwrap())
                })
            };
            let read_label = |offset: usize, field: &str| {
                let length = usize::from(record[offset]);
                if length > 63 {
                    return Err(format!("record {index}: {field} exceeds 63 bytes"));
                }
                std::str::from_utf8(&record[offset + 1..offset + 1 + length])
                    .map(str::to_owned)
                    .map_err(|error| format!("record {index}: invalid {field} UTF-8: {error}"))
            };
            let parent = read_u32(4);
            Ok(AssemblyTreeNode {
                instance_id: read_u32(0),
                parent_id: (parent != u32::MAX).then_some(parent),
                prototype_id: read_u32(8),
                frozen_lightweight: read_u32(12) & 1 != 0,
                bbox_min_mm: read_bbox(16),
                bbox_max_mm: read_bbox(40),
                name: read_label(64, "name")?,
                part_number: read_label(128, "part_number")?,
            })
        })
        .collect()
}

/// A borrowed page from a [`VirtualAssemblyIndex`].
///
/// The node slice borrows the index, so obtaining a page does not clone the
/// potentially large tree. A page operation only constructs this small view
/// and takes O(1) time. Iterating the returned slice is O(limit).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TreePageSlice<'a> {
    pub offset: usize,
    pub total: usize,
    pub nodes: &'a [AssemblyTreeNode],
}

impl<'a> TreePageSlice<'a> {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// An in-memory, flat virtual assembly tree index.
///
/// Auxiliary indexes speed up text search, tree navigation and spatial queries
/// without reordering the source nodes.
#[derive(Clone, Debug, Default)]
pub struct VirtualAssemblyIndex {
    nodes: Vec<AssemblyTreeNode>,
    search: TrigramIndex,
    by_instance_id: HashMap<u32, usize>,
    by_parent_id: HashMap<Option<u32>, Vec<usize>>,
    spatial: SpatialIndex,
}

impl VirtualAssemblyIndex {
    /// Construct an index while preserving the supplied node order.
    pub fn new(nodes: Vec<AssemblyTreeNode>) -> Self {
        let search = TrigramIndex::new(
            nodes
                .iter()
                .map(|node| (node.name.as_str(), node.part_number.as_str())),
        );
        let mut by_instance_id = HashMap::with_capacity(nodes.len());
        let mut by_parent_id = HashMap::<Option<u32>, Vec<usize>>::new();
        for (position, node) in nodes.iter().enumerate() {
            by_instance_id.entry(node.instance_id).or_insert(position);
            by_parent_id
                .entry(node.parent_id)
                .or_default()
                .push(position);
        }
        let spatial = SpatialIndex::new(&nodes);
        Self {
            nodes,
            search,
            by_instance_id,
            by_parent_id,
            spatial,
        }
    }

    /// Encode all nodes in insertion order using the fixed-stride format.
    pub fn to_binary_records(&self) -> Vec<u8> {
        encode_binary_instance_records(&self.nodes)
    }

    /// Decode records and rebuild the search and spatial indexes.
    pub fn from_binary_records(bytes: &[u8]) -> Result<Self, String> {
        decode_binary_instance_records(bytes).map(Self::new)
    }

    /// Number of nodes in this index.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Return a node by its insertion-order index.
    pub fn get(&self, index: usize) -> Option<&AssemblyTreeNode> {
        self.nodes.get(index)
    }

    /// Return the first node with this ID, or `None` if it does not exist.
    pub fn get_by_instance_id(&self, instance_id: u32) -> Option<&AssemblyTreeNode> {
        self.by_instance_id
            .get(&instance_id)
            .map(|&position| &self.nodes[position])
    }

    /// Borrow a parent's direct children in insertion order; `None` selects roots.
    ///
    /// The parent need not occur in the source nodes (for example, in a partial tree).
    pub fn children_of(
        &self,
        parent_id: impl Into<Option<u32>>,
    ) -> impl ExactSizeIterator<Item = &AssemblyTreeNode> {
        self.by_parent_id
            .get(&parent_id.into())
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|&position| &self.nodes[position])
    }

    /// Borrow all nodes in insertion order.
    pub fn nodes(&self) -> &[AssemblyTreeNode] {
        &self.nodes
    }

    /// Return one page without copying its nodes.
    ///
    /// Offsets beyond the end produce an empty page. `limit == 0` is valid and
    /// also produces an empty page. Arithmetic is intentionally performed with
    /// checked addition so a caller-supplied `usize::MAX` cannot wrap.
    pub fn page_slice(&self, offset: usize, limit: usize) -> TreePageSlice<'_> {
        let start = offset.min(self.nodes.len());
        let end = start
            .checked_add(limit)
            .map_or(self.nodes.len(), |candidate| {
                candidate.min(self.nodes.len())
            });
        TreePageSlice {
            offset,
            total: self.nodes.len(),
            nodes: &self.nodes[start..end],
        }
    }

    /// Find node IDs whose name or part number contains `query`, case-insensitively.
    ///
    /// Results retain insertion order and are capped at `limit`. An empty query
    /// matches every node, which is useful for implementing an initial tree
    /// window without a separate code path.
    pub fn search_by_name(&self, query: &str, limit: usize) -> Vec<u32> {
        self.search
            .search(query, limit)
            .into_iter()
            .map(|position| self.nodes[position].instance_id)
            .collect()
    }

    /// Find node IDs whose axis-aligned boxes intersect an ROI.
    ///
    /// Intersection is inclusive, so touching faces, edges, or corners count
    /// as a match. Reversed or non-finite ROI endpoints return no matches.
    /// Nodes with reversed or non-finite endpoints are skipped. Results retain
    /// insertion order.
    pub fn query_roi_bbox(&self, roi_min: [f64; 3], roi_max: [f64; 3]) -> Vec<u32> {
        let mut matches = Vec::new();
        self.visit_roi_hits(roi_min, roi_max, |node| matches.push(node.instance_id));
        matches
    }

    /// Visit valid boxes intersecting an ROI in source insertion order and
    /// return the exact number of matches, retaining the identity of nodes
    /// with duplicate IDs.
    pub(crate) fn visit_roi_hits<'a, F>(
        &'a self,
        roi_min: [f64; 3],
        roi_max: [f64; 3],
        mut visitor: F,
    ) -> usize
    where
        F: FnMut(&'a AssemblyTreeNode),
    {
        let roi = Aabb {
            min: roi_min,
            max: roi_max,
        };
        let Some(root_index) = self.spatial.bvh.len().checked_sub(1) else {
            return 0;
        };
        if !roi.is_valid() {
            return 0;
        }
        if roi.contains(self.spatial.bvh[root_index].bounds) {
            // A whole-assembly query already covers every valid box. Skip the
            // BVH traversal and position sort for this common broad query.
            let all_valid = self.spatial.positions.len() == self.nodes.len();
            for node in &self.nodes {
                if all_valid || Aabb::of_node(node).is_valid() {
                    visitor(node);
                }
            }
            return self.spatial.positions.len();
        }
        let mut hits = Vec::new();
        self.spatial
            .collect_hits(&self.nodes, root_index, roi, &mut hits);
        hits.sort_unstable();
        for &position in &hits {
            visitor(&self.nodes[position]);
        }
        hits.len()
    }
}

const BVH_LEAF_SIZE: usize = 16;

#[derive(Clone, Debug, Default)]
struct SpatialIndex {
    positions: Vec<usize>,
    // Children are placed before their parent, so the root is the last entry.
    bvh: Vec<BvhNode>,
}

#[derive(Clone, Debug)]
struct BvhNode {
    bounds: Aabb,
    range: Range<usize>,
    children: Option<[usize; 2]>,
}

impl SpatialIndex {
    fn new(nodes: &[AssemblyTreeNode]) -> Self {
        let mut positions: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter_map(|(position, node)| Aabb::of_node(node).is_valid().then_some(position))
            .collect();
        let mut bvh = Vec::new();
        if !positions.is_empty() {
            Self::build(nodes, &mut positions, 0, &mut bvh);
        }
        Self { positions, bvh }
    }

    fn build(
        nodes: &[AssemblyTreeNode],
        positions: &mut [usize],
        start: usize,
        bvh: &mut Vec<BvhNode>,
    ) -> usize {
        let first = Aabb::of_node(&nodes[positions[0]]);
        let center = first.center();
        let mut bounds = first;
        let mut centers = Aabb {
            min: center,
            max: center,
        };
        for &position in &positions[1..] {
            let next = Aabb::of_node(&nodes[position]);
            let center = next.center();
            bounds.extend(next);
            centers.extend(Aabb {
                min: center,
                max: center,
            });
        }

        let range = start..start + positions.len();
        let children = if positions.len() <= BVH_LEAF_SIZE {
            None
        } else {
            let axis = centers.longest_axis();
            let median = positions.len() / 2;
            positions.select_nth_unstable_by(median, |&a, &b| {
                let center = |position: usize| {
                    let node = &nodes[position];
                    node.bbox_min_mm[axis].midpoint(node.bbox_max_mm[axis])
                };
                center(a).total_cmp(&center(b)).then_with(|| a.cmp(&b))
            });
            let (left, right) = positions.split_at_mut(median);
            Some([
                Self::build(nodes, left, start, bvh),
                Self::build(nodes, right, start + median, bvh),
            ])
        };
        let index = bvh.len();
        bvh.push(BvhNode {
            bounds,
            range,
            children,
        });
        index
    }

    fn collect_hits(
        &self,
        nodes: &[AssemblyTreeNode],
        index: usize,
        roi: Aabb,
        hits: &mut Vec<usize>,
    ) {
        let node = &self.bvh[index];
        if !roi.intersects(node.bounds) {
            return;
        }
        if roi.contains(node.bounds) {
            hits.extend_from_slice(&self.positions[node.range.clone()]);
        } else if let Some([left, right]) = node.children {
            self.collect_hits(nodes, left, roi, hits);
            self.collect_hits(nodes, right, roi, hits);
        } else {
            hits.extend(
                self.positions[node.range.clone()]
                    .iter()
                    .copied()
                    .filter(|&position| roi.intersects(Aabb::of_node(&nodes[position]))),
            );
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Aabb {
    min: [f64; 3],
    max: [f64; 3],
}

impl Aabb {
    fn of_node(node: &AssemblyTreeNode) -> Self {
        Self {
            min: node.bbox_min_mm,
            max: node.bbox_max_mm,
        }
    }

    fn is_valid(self) -> bool {
        (0..3).all(|a| {
            self.min[a].is_finite() && self.max[a].is_finite() && self.min[a] <= self.max[a]
        })
    }

    fn intersects(self, other: Self) -> bool {
        (0..3).all(|a| self.max[a] >= other.min[a] && self.min[a] <= other.max[a])
    }

    fn contains(self, other: Self) -> bool {
        (0..3).all(|a| self.min[a] <= other.min[a] && self.max[a] >= other.max[a])
    }

    fn extend(&mut self, other: Self) {
        for axis in 0..3 {
            self.min[axis] = self.min[axis].min(other.min[axis]);
            self.max[axis] = self.max[axis].max(other.max[axis]);
        }
    }

    fn center(self) -> [f64; 3] {
        std::array::from_fn(|axis| self.min[axis].midpoint(self.max[axis]))
    }

    fn longest_axis(self) -> usize {
        let extent = |axis: usize| self.max[axis] - self.min[axis];
        (0..3)
            .max_by(|&a, &b| extent(a).total_cmp(&extent(b)))
            .expect("AABB has three axes")
    }
}
