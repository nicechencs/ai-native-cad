//! Shared scene mesh DTOs and builder decoupled from rendering backends.

use std::collections::BTreeMap;

use cad_kernel_occt::{ComponentMeta, CurveType, SolidShape, SurfaceType};
use cad_syntax::Span;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceMesh {
    pub face_id: String,
    pub surface_type: SurfaceType,
    pub vertices: Vec<f64>,
    pub normals: Vec<f64>,
    pub indices: Vec<u32>,
    pub provenance_tags: Vec<String>,
    pub exact_interface: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_id: Option<String>,
    pub ast_span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopoEdge {
    pub edge_id: String,
    pub curve_type: CurveType,
    pub polyline: Vec<f64>,
    pub provenance_tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_id: Option<String>,
    pub ast_span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditHandle {
    pub handle_id: String,
    pub param_name: String,
    pub tier: u8,
    pub current_value: f64,
    pub unit: String,
    pub ast_span: Span,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_param: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset_value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HoleOffsetHandle {
    pub face_id: String,
    pub radius_mm: f64,
    pub selector: String,
    pub return_start: usize,
    pub expression_end: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatumFrameOverlay {
    pub node_id: String,
    pub name: String,
    pub origin_mm: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatumPlaneOverlay {
    pub node_id: String,
    pub name: String,
    pub origin_mm: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub normal: [f64; 3],
    pub half_extent_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatumPointOverlay {
    pub node_id: String,
    pub name: String,
    pub position_mm: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Curve3DOverlay {
    pub node_id: String,
    pub name: String,
    pub closed: bool,
    pub points_mm: Vec<[f64; 3]>,
    pub start_tangent: [f64; 3],
    pub arc_length_mm: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DatumOverlay3D {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<DatumFrameOverlay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planes: Vec<DatumPlaneOverlay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<DatumPointOverlay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curves: Vec<Curve3DOverlay>,
}

impl DatumOverlay3D {
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
            && self.planes.is_empty()
            && self.points.is_empty()
            && self.curves.is_empty()
    }
}

fn default_kind() -> String {
    "part".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneMeshPayload {
    pub format_version: String,
    pub part_name: String,
    /// Omitted on the wire means a single part, matching `scene-mesh.schema.json`.
    #[serde(default = "default_kind")]
    pub kind: String,
    pub units: String,
    pub faces: Vec<FaceMesh>,
    pub edges: Vec<TopoEdge>,
    /// Unambiguous source feature owners keyed by the original viewport face/edge IDs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub topo_node_ids: BTreeMap<String, String>,
    pub edit_handles: Vec<EditHandle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hole_offsets: Vec<HoleOffsetHandle>,
    /// Omitted for a single part. Present only when `kind` is `assembly`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ComponentMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pmi_annotations: Vec<cad_ir::PmiAnnotation3D>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datum_overlay: Option<DatumOverlay3D>,
}

pub fn build_scene_mesh(shape: &SolidShape, edit_handles: Vec<EditHandle>) -> SceneMeshPayload {
    build_scene_mesh_with_pmi(shape, edit_handles, Vec::new())
}

pub fn build_scene_mesh_with_pmi(
    shape: &SolidShape,
    edit_handles: Vec<EditHandle>,
    pmi_annotations: Vec<cad_ir::PmiAnnotation3D>,
) -> SceneMeshPayload {
    let faces = shape
        .faces
        .iter()
        .map(|f| FaceMesh {
            face_id: f.face_id.clone(),
            surface_type: f.surface_type,
            vertices: f.vertices.clone(),
            normals: f.normals.clone(),
            indices: f.indices.clone(),
            provenance_tags: f.provenance_tags.clone(),
            exact_interface: f.exact_interface,
            component_id: f.component_id.clone(),
            ast_span: f.ast_span,
        })
        .collect();

    let edges = shape
        .edges
        .iter()
        .map(|e| TopoEdge {
            edge_id: e.edge_id.clone(),
            curve_type: e.curve_type,
            polyline: e.polyline.clone(),
            provenance_tags: e.provenance_tags.clone(),
            component_id: e.component_id.clone(),
            ast_span: e.ast_span,
        })
        .collect();

    let kind = if shape.components.is_empty() {
        "part".to_string()
    } else {
        "assembly".to_string()
    };

    SceneMeshPayload {
        format_version: "0.1".to_string(),
        part_name: shape.part_name.clone(),
        kind,
        units: "mm".to_string(),
        faces,
        edges,
        topo_node_ids: BTreeMap::new(),
        edit_handles,
        hole_offsets: Vec::new(),
        components: shape.components.clone(),
        pmi_annotations,
        datum_overlay: None,
    }
}
