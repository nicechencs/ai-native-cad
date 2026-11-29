//! Local geometry and assembly placement for instanced scene consumers.

use std::{collections::BTreeMap, io, sync::Arc};

use cad_kernel_occt::{BBox3, CheckReport, CsgNode, KernelPayload, SolidShape};
use serde::Serialize;

/// Deterministic 64-bit FNV-1a fingerprint of a local prototype.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrototypeHash(pub u64);

#[derive(Debug, Clone)]
pub struct EvaluatedPrototype {
    pub hash: PrototypeHash,
    pub part_name: String,
    pub solid: Arc<SolidShape>,
    pub check: CheckReport,
    pub local_bbox_mm: BBox3,
}

#[derive(Debug, Clone)]
pub struct EvaluatedInstance {
    pub instance_id: String,
    pub component_id: Option<String>,
    pub part_name: String,
    pub prototype_hash: PrototypeHash,
    pub origin_mm: [f64; 3],
    pub rotation_deg: [f64; 3],
    /// Axis-aligned envelope of the transformed local bounding box.
    pub world_bbox_mm: BBox3,
}

#[derive(Debug, Clone)]
pub struct EvaluatedScene {
    pub part_name: String,
    pub is_assembly: bool,
    pub prototypes: BTreeMap<PrototypeHash, Arc<EvaluatedPrototype>>,
    pub instances: Vec<EvaluatedInstance>,
    pub total_bbox_mm: BBox3,
    pub diagnostics: Vec<cad_hir::Diagnostic>,
}

pub(crate) fn fingerprint(solid: &SolidShape, part_name: &str) -> PrototypeHash {
    let mut hash = Fnv1a(0xcbf2_9ce4_8422_2325);
    let payload_kind = match solid.payload {
        KernelPayload::Analytic => 0,
        KernelPayload::Occt(_) => 1,
        KernelPayload::TriMesh => 2,
    };
    hash.value(&(
        part_name,
        payload_kind,
        solid.exact_brep,
        &solid.faces,
        &solid.edges,
        &solid.components,
        &solid.pmi,
        &solid.mates,
    ));
    hash.csg(&solid.csg);
    PrototypeHash(hash.0)
}

struct Fnv1a(u64);

impl Fnv1a {
    fn value(&mut self, value: &impl Serialize) {
        serde_json::to_writer(&mut *self, value).expect("geometry fields serialize into FNV-1a");
    }

    fn csg(&mut self, node: &CsgNode) {
        use CsgNode::*;
        match node {
            Empty => self.value(&"empty"),
            Box { min, max } => self.value(&("box", min, max)),
            ChamferedBox {
                min,
                max,
                chamfer_d,
            } => self.value(&("chamfered_box", min, max, chamfer_d)),
            Cylinder {
                origin,
                axis,
                radius,
                height,
            } => self.value(&("cylinder", origin, axis, radius, height)),
            Counterbore {
                origin,
                r_through,
                r_cbore,
                depth_through,
                depth_cbore,
            } => {
                self.value(&(
                    "counterbore",
                    origin,
                    r_through,
                    r_cbore,
                    depth_through,
                    depth_cbore,
                ));
            }
            Prism {
                plane,
                polygon_2d,
                offset_min,
                offset_max,
            } => {
                self.value(&("prism", plane, polygon_2d, offset_min, offset_max));
            }
            Revolve {
                plane,
                polygon_2d,
                axis,
                angle_deg,
            } => {
                self.value(&("revolve", plane, polygon_2d, axis, angle_deg));
            }
            Union(parts) => {
                self.value(&("union", parts.len()));
                for part in parts {
                    self.csg(part);
                }
            }
            Subtract { base, tools } => {
                self.value(&("subtract", tools.len()));
                self.csg(base);
                for tool in tools {
                    self.csg(tool);
                }
            }
            Transform { child, fwd, .. } => {
                self.value(&("transform", fwd.m));
                self.csg(child);
            }
            Reflect { child, plane } => {
                self.value(&("reflect", plane));
                self.csg(child);
            }
            Mesh {
                bbox,
                triangles,
                closed,
            } => self.value(&("mesh", bbox, triangles, closed)),
            Occt {
                bbox,
                volume_mm3,
                triangles,
                ..
            } => {
                self.value(&("occt", bbox, volume_mm3, triangles.as_ref()));
            }
        }
    }
}

impl io::Write for Fnv1a {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
