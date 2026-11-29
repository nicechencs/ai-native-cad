//! Deterministic 3MF Core, Production, and Beam Lattice writers.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{Cursor, Write as _};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use crate::{Mesh, MeshError, ThreeMfBuildItem, cross, dot, normalized};

const CORE_NS: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const OPC_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const MODEL_RELATIONSHIP: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";
const BEAM_LATTICE_NS: &str = "http://schemas.microsoft.com/3dmanufacturing/beamlattice/2017/02";
// Keep these in sync with the corresponding reader limits in threemf.rs.
const MAX_MODEL_PART_BYTES: usize = 32 * 1024 * 1024;
const MAX_MODEL_XML_NODES: usize = 1_000_000;

const PRODUCTION_NS: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";
const ROOT_MODEL_PATH: &str = "3D/3dmodel.model";
const MAX_XML_BYTES: usize = 64 * 1024 * 1024;
const MAX_PARTS: usize = 256;
const MAX_BUILD_METADATA_BYTES: usize = 32 * 1024 * 1024;
// The XML document node and the model, resources, and build elements.
const MODEL_NODES: usize = 4;
// The object, mesh, vertices, and triangles elements.
const OBJECT_NODES: usize = 4;

/// A named mesh resource with a positive, package-local ID.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreeMfMeshObject {
    pub id: u32,
    pub name: String,
    pub mesh: Mesh,
}

/// An occurrence of a mesh object in the build.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreeMfBuildItemSpec {
    pub object_id: u32,
    /// Row-vector affine matrix with three linear rows followed by translation in mm.
    /// `None` represents the identity transform and omits the XML attribute.
    pub transform: Option<[f64; 12]>,
}

/// Controls mesh validation for the multi-object writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreeMfExportOptions {
    pub validate_manifold: bool,
}

impl Default for ThreeMfExportOptions {
    fn default() -> Self {
        Self {
            validate_manifold: true,
        }
    }
}

/// A single beam connecting two vertices in a beam lattice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreeMfBeam {
    pub v1: u32,
    pub v2: u32,
    pub r1_mm: f64,
    pub r2_mm: f64,
}

/// Beam lattice data in millimeters.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreeMfBeamLattice {
    pub min_length_mm: f64,
    pub default_radius_mm: f64,
    pub vertices_mm: Vec<[f64; 3]>,
    pub beams: Vec<ThreeMfBeam>,
}

/// Write a deterministic 3MF Core mesh package to memory.
///
/// Rejects open, non-manifold, or degenerate meshes so 3MF exports always
/// represent closed oriented two-manifold solids.
pub fn write_3mf_mesh_bytes(mesh: &Mesh, model_name: &str) -> Result<Vec<u8>, MeshError> {
    mesh.validate_closed_manifold()?;
    check_model_limits(mesh, None)?;
    let model = model_xml(mesh, model_name, None)?;
    write_archive(model.as_bytes())
}

/// Write a deterministic 3MF Core mesh package to a file.
pub fn write_3mf_mesh_file(path: &Path, mesh: &Mesh, model_name: &str) -> Result<(), MeshError> {
    let bytes = write_3mf_mesh_bytes(mesh, model_name)?;
    fs::write(path, bytes)
        .map_err(|error| MeshError::InvalidFormat(format!("cannot write 3MF file: {error}")))
}

/// Write a 3MF package containing a Core mesh and a Beam Lattice extension.
///
/// The lattice vertices are appended to the optional mesh vertices. Beam vertex
/// indices are adjusted accordingly when a mesh is present.
pub fn write_3mf_with_beam_lattice_bytes(
    mesh: Option<&Mesh>,
    lattice: &ThreeMfBeamLattice,
    model_name: &str,
) -> Result<Vec<u8>, MeshError> {
    if let Some(mesh) = mesh {
        mesh.validate_geometry()?;
    }
    validate_lattice(lattice)?;
    let empty_mesh = Mesh::default();
    let mesh = mesh.unwrap_or(&empty_mesh);
    check_model_limits(mesh, Some(lattice))?;
    let model = model_xml(mesh, model_name, Some(lattice))?;
    write_archive(model.as_bytes())
}

/// Write named mesh resources and their build occurrences as a 3MF package.
/// Large models use separate Production Extension object parts.
pub fn write_3mf_objects_bytes(
    objects: &[ThreeMfMeshObject],
    build_items: &[ThreeMfBuildItemSpec],
    options: ThreeMfExportOptions,
) -> Result<Vec<u8>, MeshError> {
    let by_id = validate_objects(objects, build_items, options)?;
    let (root, parts) = match objects_model_xml(objects, build_items, false) {
        Ok(root) => (root, Vec::new()),
        Err(MeshError::ResourceLimit(_)) if objects.len() > 1 => {
            if objects.len() >= MAX_PARTS {
                return Err(MeshError::ResourceLimit("3MF model part count"));
            }
            let root = objects_model_xml(&[], build_items, true)?;
            let mut total_bytes = root.len() + relationships().len();
            let mut parts = Vec::with_capacity(objects.len());
            for object in objects {
                let mut xml = model_start(false);
                append_mesh_object(&mut xml, object, 1)?;
                xml.push_str("</resources><build/></model>");
                check_part_bytes(xml.len())?;
                total_bytes += xml.len();
                if total_bytes > MAX_XML_BYTES {
                    return Err(MeshError::ResourceLimit("3MF total XML bytes"));
                }
                parts.push((object_part_path(object.id), xml));
            }
            (root, parts)
        }
        Err(error) => return Err(error),
    };
    let mut metadata_bytes = 0;
    for item in build_items {
        let path_len = if parts.is_empty() {
            ROOT_MODEL_PATH.len()
        } else {
            object_part_path(item.object_id).len()
        };
        metadata_bytes +=
            size_of::<ThreeMfBuildItem>() + path_len + by_id[&item.object_id].name.len();
        if metadata_bytes > MAX_BUILD_METADATA_BYTES {
            return Err(MeshError::ResourceLimit("3MF build metadata bytes"));
        }
    }
    write_archive_with_parts(root.as_bytes(), &parts)
}

/// Write a multi-object 3MF package to a file.
pub fn write_3mf_objects_file(
    path: &Path,
    objects: &[ThreeMfMeshObject],
    build_items: &[ThreeMfBuildItemSpec],
    options: ThreeMfExportOptions,
) -> Result<(), MeshError> {
    let bytes = write_3mf_objects_bytes(objects, build_items, options)?;
    fs::write(path, bytes)
        .map_err(|error| MeshError::InvalidFormat(format!("cannot write 3MF file: {error}")))
}

fn validate_objects<'a>(
    objects: &'a [ThreeMfMeshObject],
    build_items: &[ThreeMfBuildItemSpec],
    options: ThreeMfExportOptions,
) -> Result<HashMap<u32, &'a ThreeMfMeshObject>, MeshError> {
    if objects.is_empty() || build_items.is_empty() {
        return Err(MeshError::InvalidFormat(
            "3MF export requires at least one object and one build item".to_owned(),
        ));
    }
    let mut by_id = HashMap::with_capacity(objects.len());
    for object in objects {
        if object.id == 0 || by_id.insert(object.id, object).is_some() {
            return Err(MeshError::InvalidFormat(format!(
                "3MF object ID {} must be positive and unique",
                object.id
            )));
        }
        validate_model_name(&object.name)?;
        check_part_bytes(object.name.len())?;
        if options.validate_manifold {
            object.mesh.validate_closed_manifold()?;
        } else {
            object.mesh.validate_geometry()?;
        }
        if MODEL_NODES + object_nodes(object) > MAX_MODEL_XML_NODES {
            return Err(MeshError::ResourceLimit("3MF XML node count"));
        }
    }
    let (mut vertices, mut triangles) = (0, 0);
    for item in build_items {
        let object = by_id.get(&item.object_id).ok_or_else(|| {
            MeshError::InvalidFormat(format!(
                "3MF build item references undefined object ID {}",
                item.object_id
            ))
        })?;
        if let Some(transform) = item.transform {
            validate_transform(transform)?;
        }
        vertices += object.mesh.vertices.len();
        triangles += object.mesh.triangles.len();
        crate::check_size(vertices, triangles)?;
    }
    Ok(by_id)
}

fn validate_transform(transform: [f64; 12]) -> Result<(), MeshError> {
    if !transform.iter().all(|value| value.is_finite()) {
        return Err(MeshError::InvalidFormat(
            "3MF transform must contain 12 finite numbers".to_owned(),
        ));
    }
    let (rows, _) = transform.as_chunks::<3>();
    // Normalize each row before taking the determinant, as the reader does.
    let det = normalized(rows[0])
        .zip(normalized(rows[1]))
        .zip(normalized(rows[2]))
        .map_or(0.0, |((a, b), c)| dot(a, cross(b, c)));
    if det == 0.0 {
        return Err(MeshError::InvalidFormat(
            "singular 3MF transform".to_owned(),
        ));
    }
    Ok(())
}

fn object_nodes(object: &ThreeMfMeshObject) -> usize {
    OBJECT_NODES + object.mesh.vertices.len() + object.mesh.triangles.len()
}

fn check_part_bytes(bytes: usize) -> Result<(), MeshError> {
    if bytes > MAX_MODEL_PART_BYTES {
        return Err(MeshError::ResourceLimit("3MF model part bytes"));
    }
    Ok(())
}

fn model_start(production: bool) -> String {
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model xmlns="{CORE_NS}" unit="millimeter""#
    );
    if production {
        write!(xml, r#" xmlns:p="{PRODUCTION_NS}" requiredextensions="p""#)
            .expect("writing XML to a string");
    }
    xml.push_str("><resources>");
    xml
}

fn object_part_path(id: u32) -> String {
    format!("3D/Objects/object_{id}.model")
}

fn objects_model_xml(
    objects: &[ThreeMfMeshObject],
    build_items: &[ThreeMfBuildItemSpec],
    production: bool,
) -> Result<String, MeshError> {
    let nodes = objects
        .iter()
        .try_fold(MODEL_NODES + build_items.len(), |nodes, object| {
            nodes.checked_add(object_nodes(object))
        });
    if nodes.is_none_or(|nodes| nodes > MAX_MODEL_XML_NODES) {
        return Err(MeshError::ResourceLimit("3MF XML node count"));
    }
    let mut xml = model_start(production);
    for object in objects {
        append_mesh_object(&mut xml, object, object.id)?;
    }
    xml.push_str("</resources><build>");
    for item in build_items {
        if production {
            let path = object_part_path(item.object_id);
            write!(xml, r#"<item objectid="1" p:path="/{path}""#).expect("writing XML to a string");
        } else {
            write!(xml, r#"<item objectid="{}""#, item.object_id).expect("writing XML to a string");
        }
        if let Some(transform) = item.transform {
            xml.push_str(" transform=\"");
            for (i, value) in transform.iter().enumerate() {
                if i != 0 {
                    xml.push(' ');
                }
                write!(xml, "{value:?}").expect("writing XML to a string");
            }
            xml.push('"');
        }
        xml.push_str("/>");
        check_part_bytes(xml.len())?;
    }
    xml.push_str("</build></model>");
    check_part_bytes(xml.len())?;
    Ok(xml)
}

fn append_mesh_object(
    xml: &mut String,
    object: &ThreeMfMeshObject,
    id: u32,
) -> Result<(), MeshError> {
    write!(xml, "<object id=\"{id}\" name=\"").expect("writing XML to a string");
    escape_xml(xml, &object.name);
    xml.push_str("\"><mesh><vertices>");
    for vertex in &object.mesh.vertices {
        append_vertex(xml, vertex);
        check_part_bytes(xml.len())?;
    }
    xml.push_str("</vertices><triangles>");
    for triangle in &object.mesh.triangles {
        append_triangle(xml, triangle);
        check_part_bytes(xml.len())?;
    }
    xml.push_str("</triangles></mesh></object>");
    check_part_bytes(xml.len())
}

fn check_model_limits(mesh: &Mesh, lattice: Option<&ThreeMfBeamLattice>) -> Result<(), MeshError> {
    let lattice_vertices = lattice.map_or(0, |lattice| lattice.vertices_mm.len());
    let total_vertices = mesh
        .vertices
        .len()
        .checked_add(lattice_vertices)
        .ok_or(MeshError::ResourceLimit("3MF vertex count"))?;
    if total_vertices > u32::MAX as usize {
        return Err(MeshError::ResourceLimit("3MF vertex index range"));
    }
    let mut nodes = 10_usize
        .checked_add(mesh.vertices.len())
        .and_then(|nodes| nodes.checked_add(mesh.triangles.len()))
        .and_then(|nodes| nodes.checked_add(lattice_vertices))
        .ok_or(MeshError::ResourceLimit("3MF XML node count"))?;
    if let Some(lattice) = lattice {
        nodes = nodes
            .checked_add(lattice.beams.len())
            .ok_or(MeshError::ResourceLimit("3MF XML node count"))?;
    }
    if nodes > MAX_MODEL_XML_NODES {
        return Err(MeshError::ResourceLimit("3MF XML node count"));
    }
    Ok(())
}

fn validate_lattice(lattice: &ThreeMfBeamLattice) -> Result<(), MeshError> {
    if !lattice.min_length_mm.is_finite() || lattice.min_length_mm <= 0.0 {
        return Err(MeshError::InvalidFormat(
            "beam lattice minimum length must be finite and positive".to_owned(),
        ));
    }
    if !lattice.default_radius_mm.is_finite() || lattice.default_radius_mm <= 0.0 {
        return Err(MeshError::InvalidFormat(
            "beam lattice default radius must be finite and positive".to_owned(),
        ));
    }
    for (vertex, coordinates) in lattice.vertices_mm.iter().enumerate() {
        if coordinates.iter().any(|coordinate| !coordinate.is_finite()) {
            return Err(MeshError::NonFiniteVertex { vertex });
        }
    }
    for (beam, data) in lattice.beams.iter().enumerate() {
        if data.v1 as usize >= lattice.vertices_mm.len() {
            return Err(MeshError::InvalidFormat(format!(
                "beam {beam} references vertex {} outside the lattice",
                data.v1
            )));
        }
        if data.v2 as usize >= lattice.vertices_mm.len() {
            return Err(MeshError::InvalidFormat(format!(
                "beam {beam} references vertex {} outside the lattice",
                data.v2
            )));
        }
        if data.v1 == data.v2 {
            return Err(MeshError::InvalidFormat(format!(
                "beam {beam} references the same vertex twice"
            )));
        }
        if !data.r1_mm.is_finite() || data.r1_mm <= 0.0 {
            return Err(MeshError::InvalidFormat(format!(
                "beam {beam} first radius must be finite and positive"
            )));
        }
        if !data.r2_mm.is_finite() || data.r2_mm <= 0.0 {
            return Err(MeshError::InvalidFormat(format!(
                "beam {beam} second radius must be finite and positive"
            )));
        }
    }
    Ok(())
}

fn model_xml(
    mesh: &Mesh,
    model_name: &str,
    lattice: Option<&ThreeMfBeamLattice>,
) -> Result<String, MeshError> {
    let mut xml = String::new();
    validate_model_name(model_name)?;
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    write!(xml, "<model xmlns=\"{CORE_NS}\" unit=\"millimeter\"").expect("writing XML to a string");
    if lattice.is_some() {
        write!(
            xml,
            " xmlns:b=\"{BEAM_LATTICE_NS}\" requiredextensions=\"b\""
        )
        .expect("writing XML to a string");
    }
    xml.push_str("><resources><object id=\"1\" name=\"");
    escape_xml(&mut xml, model_name);
    xml.push_str("\"><mesh><vertices>");
    for vertex in &mesh.vertices {
        append_vertex(&mut xml, vertex);
    }
    if let Some(lattice) = lattice {
        for vertex in &lattice.vertices_mm {
            append_vertex(&mut xml, vertex);
        }
    }
    xml.push_str("</vertices><triangles>");
    for triangle in &mesh.triangles {
        append_triangle(&mut xml, triangle);
    }
    xml.push_str("</triangles>");
    if let Some(lattice) = lattice {
        write!(
            xml,
            "<b:beamlattice minlength=\"{:?}\" radius=\"{:?}\" clippingmode=\"none\"><b:beams>",
            lattice.min_length_mm, lattice.default_radius_mm
        )
        .expect("writing XML to a string");
        let offset = mesh.vertices.len() as u32;
        for beam in &lattice.beams {
            write!(
                xml,
                "<b:beam v1=\"{}\" v2=\"{}\" r1=\"{:?}\" r2=\"{:?}\"/>",
                beam.v1 + offset,
                beam.v2 + offset,
                beam.r1_mm,
                beam.r2_mm
            )
            .expect("writing XML to a string");
        }
        xml.push_str("</b:beams></b:beamlattice>");
    }
    xml.push_str("</mesh></object></resources><build><item objectid=\"1\"/></build></model>");
    if xml.len() > MAX_MODEL_PART_BYTES {
        return Err(MeshError::ResourceLimit("3MF model part bytes"));
    }
    Ok(xml)
}

fn append_vertex(xml: &mut String, [x, y, z]: &[f64; 3]) {
    write!(xml, "<vertex x=\"{x:?}\" y=\"{y:?}\" z=\"{z:?}\"/>").expect("writing XML to a string");
}

fn append_triangle(xml: &mut String, [a, b, c]: &[u32; 3]) {
    write!(xml, "<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>").expect("writing XML to a string");
}

fn escape_xml(output: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '\t' => output.push_str("&#x9;"),
            '\n' => output.push_str("&#xA;"),
            '\r' => output.push_str("&#xD;"),
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '\"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            character => output.push(character),
        }
    }
}

fn validate_model_name(value: &str) -> Result<(), MeshError> {
    if value.chars().any(|character| {
        let code = character as u32;
        (code < 0x20 && !matches!(character, '\t' | '\n' | '\r'))
            || code == 0xFFFE
            || code == 0xFFFF
    }) {
        return Err(MeshError::InvalidFormat(
            "3MF model name contains an XML-invalid character".to_owned(),
        ));
    }
    Ok(())
}

fn write_archive(model: &[u8]) -> Result<Vec<u8>, MeshError> {
    write_archive_with_parts(model, &[])
}

fn write_archive_with_parts(
    model: &[u8],
    parts: &[(String, String)],
) -> Result<Vec<u8>, MeshError> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default());
    let types = content_types(parts);
    let rels = relationships();
    let total_bytes = types.len()
        + rels.len()
        + model.len()
        + parts.iter().map(|(_, xml)| xml.len()).sum::<usize>();
    if total_bytes > MAX_XML_BYTES {
        return Err(MeshError::ResourceLimit("3MF total XML bytes"));
    }
    write_entry(&mut zip, "[Content_Types].xml", types.as_bytes(), options)?;
    write_entry(&mut zip, "_rels/.rels", &rels, options)?;
    write_entry(&mut zip, ROOT_MODEL_PATH, model, options)?;
    for (path, xml) in parts {
        write_entry(&mut zip, path, xml.as_bytes(), options)?;
    }
    zip.finish()
        .map_err(|error| MeshError::InvalidFormat(format!("cannot finish 3MF ZIP: {error}")))
        .map(|cursor| cursor.into_inner())
}

fn write_entry<W: std::io::Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    path: &str,
    content: &[u8],
    options: SimpleFileOptions,
) -> Result<(), MeshError> {
    zip.start_file(path, options)
        .map_err(|error| MeshError::InvalidFormat(format!("cannot create 3MF ZIP: {error}")))?;
    zip.write_all(content)
        .map_err(|error| MeshError::InvalidFormat(format!("cannot write 3MF ZIP entry: {error}")))
}

fn content_types(parts: &[(String, String)]) -> String {
    let mut xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#
        .to_owned();
    for path in std::iter::once(ROOT_MODEL_PATH).chain(parts.iter().map(|(path, _)| path.as_str()))
    {
        write!(xml, r#"<Override PartName="/{path}" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>"#)
            .expect("writing XML to a string");
    }
    xml.push_str("</Types>");
    xml
}

fn relationships() -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="{OPC_NS}"><Relationship Id="rel-0" Target="/3D/3dmodel.model" Type="{MODEL_RELATIONSHIP}"/></Relationships>"#
    )
    .into_bytes()
}
