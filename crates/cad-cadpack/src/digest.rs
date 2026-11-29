//! Compact JSON summaries for AI agents working on a spatial ROI.

use serde::{Deserialize, Serialize};

use crate::tree::{AssemblyTreeNode, VirtualAssemblyIndex};

/// Maximum serialized size of a generated interface digest.
pub const MAX_DIGEST_JSON_BYTES: usize = 12 * 1024;
const MAX_COMPONENTS: usize = 10;
const MAX_MATING_HINTS: usize = 6;
const MAX_MATING_CLEARANCE_MM: f64 = 5.0;
// 32 raw bytes leave ample headroom for JSON escaping, six f64 coordinates,
// and object keys while keeping ten summaries well below 12 KiB.
const MAX_LABEL_BYTES: usize = 32;

/// A compact, tree-derived component summary.
///
/// The bounding box is the lightweight assembly box and does not claim that a
/// component's exact B-Rep has been loaded. Consumers can use
/// `frozen_lightweight` to decide whether a precise wake-up is needed.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RoiComponentSummary {
    pub instance_id: u32,
    pub prototype_id: u32,
    pub name: String,
    pub part_number: String,
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub frozen_lightweight: bool,
}

/// Proximity between two lightweight bounding boxes. The axis is the direction
/// of greatest separation, or least overlap when the boxes intersect.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MatingHint {
    pub instance_a: u32,
    pub instance_b: u32,
    pub clearance_mm: f64,
    pub axis: String,
}

/// JSON-friendly context for a single ROI query.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RoiInterfaceDigest {
    pub schema_version: String,
    pub roi_min_mm: [f64; 3],
    pub roi_max_mm: [f64; 3],
    pub components: Vec<RoiComponentSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mating_hints: Vec<MatingHint>,
    pub total_matches: usize,
    /// True when a component label was shortened to keep this digest compact.
    pub labels_truncated: bool,
    /// True when either labels or matching components were omitted.
    pub truncated: bool,
}

impl RoiInterfaceDigest {
    /// Serialize this digest as compact JSON.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Serialize this digest as compact UTF-8 JSON bytes.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }
}

/// Build a deterministic, bounded JSON digest for components intersecting an
/// ROI. Components are retained in source insertion order and capped at ten,
/// which keeps the summary focused on the local neighborhood. Component labels
/// are capped at 32 UTF-8 bytes. These bounds keep generated JSON below 12 KiB
/// even with worst-case JSON escaping. `truncated` records either kind of
/// omission, while `labels_truncated` identifies label shortening specifically.
/// An invalid ROI (reversed or non-finite endpoint) produces an empty digest
/// with `total_matches == 0`. Its endpoint arrays retain the caller's values,
/// so `to_json` may return a serde error for non-finite values.
pub fn build_roi_interface_digest(
    index: &VirtualAssemblyIndex,
    roi_min: [f64; 3],
    roi_max: [f64; 3],
) -> RoiInterfaceDigest {
    let mut selected = Vec::with_capacity(MAX_COMPONENTS);
    let total_matches = index.visit_roi_hits(roi_min, roi_max, |node| {
        if selected.len() < MAX_COMPONENTS {
            selected.push(node);
        }
    });
    make_digest(roi_min, roi_max, total_matches, selected, Vec::new())
}

/// Rank ROI matches by distance from the focus to each bounding-box center.
/// Equal distances retain insertion order. A missing or non-finite focus
/// defaults to the ROI center. Hints cover at most six of the closest pairs
/// in the selected components, within a 5 mm Euclidean box-to-box gap.
pub fn build_roi_interface_digest_sorted(
    index: &VirtualAssemblyIndex,
    roi_min: [f64; 3],
    roi_max: [f64; 3],
    focus_point_mm: Option<[f64; 3]>,
) -> RoiInterfaceDigest {
    let focus = focus_point_mm
        .filter(|point| point.iter().all(|value| value.is_finite()))
        .unwrap_or_else(|| std::array::from_fn(|axis| roi_min[axis].midpoint(roi_max[axis])));
    let mut nearest = Vec::<(f64, usize, &AssemblyTreeNode)>::with_capacity(MAX_COMPONENTS);
    let mut position = 0;
    let total_matches = index.visit_roi_hits(roi_min, roi_max, |node| {
        let delta = std::array::from_fn(|axis| {
            node.bbox_min_mm[axis].midpoint(node.bbox_max_mm[axis]) - focus[axis]
        });
        let distance = norm(delta);
        let rank = nearest.partition_point(|&(other, other_position, _)| {
            other
                .total_cmp(&distance)
                .then(other_position.cmp(&position))
                .is_lt()
        });
        if rank < MAX_COMPONENTS {
            if nearest.len() == MAX_COMPONENTS {
                nearest.pop();
            }
            nearest.insert(rank, (distance, position, node));
        }
        position += 1;
    });
    let selected: Vec<_> = nearest.into_iter().map(|(_, _, node)| node).collect();
    let hints = mating_hints(&selected);
    make_digest(roi_min, roi_max, total_matches, selected, hints)
}

fn mating_hints(nodes: &[&AssemblyTreeNode]) -> Vec<MatingHint> {
    let mut pairs = Vec::new();
    for (i, a) in nodes.iter().enumerate() {
        for (j, b) in nodes.iter().enumerate().skip(i + 1) {
            let separation: [f64; 3] = std::array::from_fn(|axis| {
                a.bbox_min_mm[axis].max(b.bbox_min_mm[axis])
                    - a.bbox_max_mm[axis].min(b.bbox_max_mm[axis])
            });
            let clearance = norm(separation.map(|gap| gap.max(0.0)));
            if clearance <= MAX_MATING_CLEARANCE_MM {
                // Equal separations favor X, then Y, then Z.
                let axis = (1..3).fold(0, |best, next| {
                    if separation[next] > separation[best] {
                        next
                    } else {
                        best
                    }
                });
                pairs.push((clearance, i, j, axis));
            }
        }
    }
    pairs.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    pairs
        .into_iter()
        .take(MAX_MATING_HINTS)
        .map(|(clearance_mm, i, j, axis)| MatingHint {
            instance_a: nodes[i].instance_id,
            instance_b: nodes[j].instance_id,
            clearance_mm,
            axis: ["x", "y", "z"][axis].to_owned(),
        })
        .collect()
}

fn norm([x, y, z]: [f64; 3]) -> f64 {
    x.hypot(y).hypot(z)
}

fn make_digest(
    roi_min: [f64; 3],
    roi_max: [f64; 3],
    total_matches: usize,
    selected: Vec<&AssemblyTreeNode>,
    mating_hints: Vec<MatingHint>,
) -> RoiInterfaceDigest {
    let mut labels_truncated = false;
    let components = selected
        .into_iter()
        .map(|node| {
            let (name, name_was_truncated) = bounded_text_with_flag(&node.name);
            let (part_number, part_number_was_truncated) =
                bounded_text_with_flag(&node.part_number);
            labels_truncated |= name_was_truncated || part_number_was_truncated;
            RoiComponentSummary {
                instance_id: node.instance_id,
                prototype_id: node.prototype_id,
                name,
                part_number,
                bbox_min_mm: node.bbox_min_mm,
                bbox_max_mm: node.bbox_max_mm,
                frozen_lightweight: node.frozen_lightweight,
            }
        })
        .collect();

    // Each component has at most 384 escaped label bytes (two 32-byte labels
    // at six JSON bytes per input byte) and under 400 bytes of fixed fields.
    // Six hints and the outer metadata add under 1500 bytes combined.
    RoiInterfaceDigest {
        schema_version: "1.0".to_owned(),
        roi_min_mm: roi_min,
        roi_max_mm: roi_max,
        components,
        mating_hints,
        total_matches,
        labels_truncated,
        truncated: labels_truncated || total_matches > MAX_COMPONENTS,
    }
}

fn bounded_text_with_flag(text: &str) -> (String, bool) {
    let end = text.floor_char_boundary(MAX_LABEL_BYTES);
    (text[..end].to_owned(), end < text.len())
}
