//! URDF export for rigid bodies with mesh geometry and mass properties in SI units.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{
    Mesh, MeshError, Vec3, add, cross, dot, invalid, mul, normalized, sub, triangle_normal,
};

pub(crate) const MM_TO_M: f64 = 1e-3;

/// Mass properties in link coordinates. The inertia tensor is about the center
/// of mass, in kg·m², with axes aligned to the link frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RigidLinkInertial {
    pub mass_kg: f64,
    pub volume_m3: f64,
    pub com_m: [f64; 3],
    pub ixx: f64,
    pub ixy: f64,
    pub ixz: f64,
    pub iyy: f64,
    pub iyz: f64,
    pub izz: f64,
}

impl RigidLinkInertial {
    pub(crate) fn tensor(self) -> [[f64; 3]; 3] {
        [
            [self.ixx, self.ixy, self.ixz],
            [self.ixy, self.iyy, self.iyz],
            [self.ixz, self.iyz, self.izz],
        ]
    }

    fn validate(self) -> Result<Self, MeshError> {
        if !self.mass_kg.is_finite() || self.mass_kg <= 0.0 || !all_finite(self.com_m) {
            return Err(invalid(
                "expected finite positive mass and finite center of mass",
            ));
        }
        let tensor = self.tensor();
        if !tensor.into_iter().all(all_finite)
            || self.ixx <= 0.0
            || self.iyy <= 0.0
            || self.izz <= 0.0
        {
            return Err(invalid(
                "expected finite inertia with positive diagonal entries",
            ));
        }
        // Scaling leaves the signs of Sylvester's leading minors unchanged and
        // avoids cubing the magnitude of the original tensor in the determinant.
        let scale = self.ixx.max(self.iyy).max(self.izz);
        let [a, b, c] = tensor.map(|row| row.map(|value| value / scale));
        let minor = a[0] * b[1] - a[1] * a[1];
        let determinant = dot(a, cross(b, c));
        if !minor.is_finite() || !determinant.is_finite() || minor <= 0.0 || determinant <= 0.0 {
            return Err(invalid("expected a positive-definite inertia tensor"));
        }
        Ok(self)
    }
}

/// Integrate the signed tetrahedra of an oriented, closed solid with uniform
/// density. Mesh positions are in millimeters. Nested cavity shells must have
/// opposite winding to the enclosing shell. A globally reversed winding is accepted.
pub fn compute_mesh_inertial(
    mesh: &Mesh,
    density_kg_m3: f64,
) -> Result<RigidLinkInertial, MeshError> {
    if !density_kg_m3.is_finite() || density_kg_m3 <= 0.0 {
        return Err(invalid("expected finite positive material density"));
    }
    mesh.validate_closed_manifold()
        .map_err(|error| invalid(format!("inertia requires a closed solid mesh: {error}")))?;

    // Put the integration origin at the bounding-box center of the solid. The
    // signed tetrahedra still integrate a closed shell even if this point is outside it.
    let first = mesh.vertices[mesh.triangles[0][0] as usize];
    let mut min = first;
    let mut max = first;
    for &index in mesh.triangles.iter().flatten() {
        for (i, value) in mesh.vertices[index as usize].into_iter().enumerate() {
            min[i] = min[i].min(value);
            max[i] = max[i].max(value);
        }
    }
    let origin: Vec3 = std::array::from_fn(|i| min[i].midpoint(max[i]));
    const PRODUCTS: [(usize, usize); 6] = [(0, 0), (0, 1), (0, 2), (1, 1), (1, 2), (2, 2)];
    let mut moments = [CompensatedSum::default(); 10];
    for triangle in &mesh.triangles {
        let [a, b, c] = triangle.map(|i| mul(sub(mesh.vertices[i as usize], origin), MM_TO_M));
        let volume = dot(a, cross(b, c)) / 6.0;
        let sum = add(add(a, b), c);
        moments[0].add(volume);
        for i in 0..3 {
            moments[i + 1].add(volume * (sum[i] / 4.0));
        }
        // Exact integrals of x_i x_j over the tetrahedron (0, a, b, c).
        for (moment, (i, j)) in moments[4..].iter_mut().zip(PRODUCTS) {
            let product = sum[i] * sum[j] + a[i] * a[j] + b[i] * b[j] + c[i] * c[j];
            moment.add(volume * (product / 20.0));
        }
    }

    let [signed_volume, x, y, z, xx, xy, xz, yy, yz, zz] = moments.map(CompensatedSum::total);
    let volume_m3 = signed_volume.abs();
    if !volume_m3.is_finite() || volume_m3 == 0.0 {
        return Err(invalid("expected finite nonzero solid volume"));
    }
    let mass_kg = volume_m3 * density_kg_m3;
    let center = [x, y, z].map(|moment| moment / signed_volume);
    // Shift the second moments to the center of mass (parallel-axis theorem).
    // Dividing by signed volume makes all moments independent of global winding.
    let [xx, xy, xz, yy, yz, zz] = std::array::from_fn(|index| {
        let (i, j) = PRODUCTS[index];
        [xx, xy, xz, yy, yz, zz][index] / signed_volume - center[i] * center[j]
    });
    RigidLinkInertial {
        mass_kg,
        volume_m3,
        com_m: add(mul(origin, MM_TO_M), center),
        ixx: mass_kg * (yy + zz),
        ixy: -mass_kg * xy,
        ixz: -mass_kg * xz,
        iyy: mass_kg * (xx + zz),
        iyz: -mass_kg * yz,
        izz: mass_kg * (xx + yy),
    }
    .validate()
}

#[derive(Clone, Copy, Default)]
struct CompensatedSum {
    sum: f64,
    correction: f64,
}

impl CompensatedSum {
    fn add(&mut self, value: f64) {
        let total = self.sum + value;
        self.correction += if self.sum.abs() >= value.abs() {
            (self.sum - total) + value
        } else {
            (value - total) + self.sum
        };
        self.sum = total;
    }

    fn total(self) -> f64 {
        self.sum + self.correction
    }
}

/// Joint axes are expressed in the joint frame. Bounds and motion parameters
/// are in meters or radians, newtons or newton-meters, and seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SimJointKind {
    Fixed,
    Revolute {
        axis: [f64; 3],
        lower_rad: f64,
        upper_rad: f64,
        effort_nm: f64,
        velocity_rad_s: f64,
    },
    Continuous {
        axis: [f64; 3],
    },
    Prismatic {
        axis: [f64; 3],
        lower_m: f64,
        upper_m: f64,
        effort_n: f64,
        velocity_m_s: f64,
    },
}

impl SimJointKind {
    fn axis(self) -> Option<Vec3> {
        match self {
            Self::Fixed => None,
            Self::Revolute { axis, .. }
            | Self::Continuous { axis }
            | Self::Prismatic { axis, .. } => Some(axis),
        }
    }

    pub(crate) fn limits(self) -> Option<[f64; 4]> {
        match self {
            Self::Revolute {
                lower_rad,
                upper_rad,
                effort_nm,
                velocity_rad_s,
                ..
            } => Some([lower_rad, upper_rad, effort_nm, velocity_rad_s]),
            Self::Prismatic {
                lower_m,
                upper_m,
                effort_n,
                velocity_m_s,
                ..
            } => Some([lower_m, upper_m, effort_n, velocity_m_s]),
            Self::Fixed | Self::Continuous { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SimLinkSpec {
    pub name: String,
    /// Triangle mesh in local link coordinates, in millimeters.
    pub mesh: Mesh,
    pub density_kg_m3: f64,
    pub color_rgba: Option<[f64; 4]>,
    /// Optional portable `.stl` basename within the URDF package's `meshes` directory.
    pub mesh_filename: Option<String>,
    /// Supplied mass properties allow rendering meshes with open surfaces.
    pub inertial_override: Option<RigidLinkInertial>,
}

impl SimLinkSpec {
    pub(crate) fn inertial(&self) -> Result<RigidLinkInertial, MeshError> {
        if let Some(inertial) = self.inertial_override {
            self.mesh.validate_geometry()?;
            inertial.validate()
        } else {
            compute_mesh_inertial(&self.mesh, self.density_kg_m3)
        }
    }
}

/// At zero joint displacement the joint frame coincides with the child link frame.
#[derive(Debug, Clone, PartialEq)]
pub struct SimJointSpec {
    pub name: String,
    pub kind: SimJointKind,
    pub parent_link: String,
    pub child_link: String,
    pub origin_xyz_m: [f64; 3],
    pub origin_rpy_rad: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct SimRobotSpec {
    pub name: String,
    pub links: Vec<SimLinkSpec>,
    pub joints: Vec<SimJointSpec>,
}

pub(crate) struct ValidatedJoint {
    pub(crate) parent: usize,
    pub(crate) child: usize,
    pub(crate) axis: Option<Vec3>,
}

pub(crate) struct RobotTree {
    pub(crate) joints: Vec<ValidatedJoint>,
    pub(crate) parent_first: Vec<usize>,
}

/// Validate and index the shared robot contract in input order.
pub(crate) fn validate_robot(robot: &SimRobotSpec) -> Result<RobotTree, MeshError> {
    if robot.name.trim().is_empty() || robot.links.is_empty() {
        return Err(invalid("expected a named robot with at least one link"));
    }
    let mut links = HashMap::with_capacity(robot.links.len());
    for (index, link) in robot.links.iter().enumerate() {
        if link.name.trim().is_empty() || links.insert(link.name.as_str(), index).is_some() {
            return Err(invalid(format!(
                "empty or duplicate link name {:?}",
                link.name
            )));
        }
        if link
            .color_rgba
            .is_some_and(|color| color.iter().any(|v| !(0.0..=1.0).contains(v)))
        {
            return Err(invalid(format!(
                "invalid RGBA color for link {:?}",
                link.name
            )));
        }
    }

    let mut names = HashSet::new();
    let mut has_parent = vec![false; links.len()];
    let mut children = vec![Vec::new(); links.len()];
    let mut joints = Vec::with_capacity(robot.joints.len());
    for (index, joint) in robot.joints.iter().enumerate() {
        if joint.name.trim().is_empty() || !names.insert(joint.name.as_str()) {
            return Err(invalid(format!(
                "empty or duplicate joint name {:?}",
                joint.name
            )));
        }
        let lookup = |name: &str| {
            links
                .get(name)
                .copied()
                .ok_or_else(|| invalid(format!("unknown joint link {name:?}")))
        };
        let parent = lookup(&joint.parent_link)?;
        let child = lookup(&joint.child_link)?;
        if parent == child || std::mem::replace(&mut has_parent[child], true) {
            return Err(invalid(format!(
                "joint {:?} makes its child its own parent or gives it multiple parents",
                joint.name
            )));
        }
        if !all_finite(joint.origin_xyz_m) || !all_finite(joint.origin_rpy_rad) {
            return Err(invalid(format!(
                "non-finite origin for joint {:?}",
                joint.name
            )));
        }
        let axis = joint
            .kind
            .axis()
            .map(|axis| {
                let scale = axis.into_iter().map(f64::abs).fold(0.0, f64::max);
                normalized(axis.map(|value| value / scale)).ok_or_else(|| {
                    invalid(format!(
                        "expected a finite nonzero axis for joint {:?}",
                        joint.name
                    ))
                })
            })
            .transpose()?;
        if let Some(limits @ [lower, upper, effort, velocity]) = joint.kind.limits()
            && (!all_finite(limits) || lower > upper || effort < 0.0 || velocity < 0.0)
        {
            return Err(invalid(format!(
                "invalid limits for joint {:?}",
                joint.name
            )));
        }
        children[parent].push(index);
        joints.push(ValidatedJoint {
            parent,
            child,
            axis,
        });
    }

    let mut roots = (0..links.len()).filter(|&index| !has_parent[index]);
    let root = roots
        .next()
        .filter(|_| roots.next().is_none())
        .ok_or_else(|| invalid("robot joints must form a tree with one root link"))?;
    let mut pending = vec![root];
    let mut parent_first = Vec::with_capacity(joints.len());
    while let Some(link) = pending.pop() {
        for &index in &children[link] {
            parent_first.push(index);
            pending.push(joints[index].child);
        }
    }
    if parent_first.len() != joints.len() {
        return Err(invalid(
            "robot joints contain a cycle outside the root tree",
        ));
    }
    Ok(RobotTree {
        joints,
        parent_first,
    })
}

fn all_finite<const N: usize>(values: [f64; N]) -> bool {
    values.into_iter().all(f64::is_finite)
}

/// Write a binary STL with positions multiplied by `scale`. Use `1e-3` to
/// convert millimeter mesh positions to meters for simulation.
pub fn write_binary_stl_bytes(mesh: &Mesh, scale: f64) -> Result<Vec<u8>, MeshError> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(invalid("expected finite positive STL scale"));
    }
    mesh.validate_geometry()?;
    let count = mesh.triangles.len();
    let mut output = Vec::with_capacity(84 + count * 50);
    output.resize(80, 0);
    output.extend_from_slice(&(count as u32).to_le_bytes());
    for triangle in &mesh.triangles {
        let points =
            triangle.map(|index| mul(mesh.vertices[index as usize], scale).map(|v| v as f32));
        // Get the normal from the stored vertices and reject triangles that collapse
        // or overflow when encoded as binary STL's single-precision coordinates.
        let normal =
            triangle_normal(points.map(|point| point.map(f64::from))).ok_or_else(|| {
                invalid("triangle is not representable in binary STL at the requested scale")
            })?;
        for point in std::iter::once(normal.map(|v| v as f32)).chain(points) {
            for value in point {
                output.extend_from_slice(&value.to_le_bytes());
            }
        }
        output.extend_from_slice(&0_u16.to_le_bytes());
    }
    Ok(output)
}

/// Generate URDF referencing meter-scaled STL assets in `meshes/`.
pub fn write_urdf_xml(robot: &SimRobotSpec) -> Result<String, MeshError> {
    let filenames = mesh_filenames(robot)?;
    render_urdf(robot, &filenames)
}

fn render_urdf(robot: &SimRobotSpec, filenames: &[String]) -> Result<String, MeshError> {
    let tree = validate_robot(robot)?;
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    writeln!(xml, "<robot name=\"{}\">", xml_attr(&robot.name)?).unwrap();
    // MuJoCo versions that strip URDF mesh paths by default need the subdirectory preserved.
    xml.push_str("  <mujoco>\n    <compiler strippath=\"false\"/>\n  </mujoco>\n");
    for (link, filename) in robot.links.iter().zip(filenames) {
        let name = xml_attr(&link.name)?;
        let filename = xml_attr(filename)?;
        let inertia = link.inertial()?;
        writeln!(xml, "  <link name=\"{name}\">\n    <inertial>").unwrap();
        writeln!(
            xml,
            "      <origin xyz=\"{}\" rpy=\"0 0 0\"/>",
            xml_vector(inertia.com_m)
        )
        .unwrap();
        writeln!(xml, "      <mass value=\"{}\"/>", inertia.mass_kg).unwrap();
        writeln!(
            xml,
            "      <inertia ixx=\"{}\" ixy=\"{}\" ixz=\"{}\" iyy=\"{}\" iyz=\"{}\" izz=\"{}\"/>",
            inertia.ixx, inertia.ixy, inertia.ixz, inertia.iyy, inertia.iyz, inertia.izz
        )
        .unwrap();
        xml.push_str("    </inertial>\n");
        for element in ["visual", "collision"] {
            writeln!(xml, "    <{element}>\n      <geometry>\n        <mesh filename=\"meshes/{filename}\"/>\n      </geometry>").unwrap();
            if let Some([r, g, b, a]) = link.color_rgba.filter(|_| element == "visual") {
                writeln!(xml, "      <material name=\"{name}_material\">\n        <color rgba=\"{r} {g} {b} {a}\"/>\n      </material>").unwrap();
            }
            writeln!(xml, "    </{element}>").unwrap();
        }
        xml.push_str("  </link>\n");
    }
    for (joint, validated) in robot.joints.iter().zip(tree.joints) {
        let kind = match joint.kind {
            SimJointKind::Fixed => "fixed",
            SimJointKind::Revolute { .. } => "revolute",
            SimJointKind::Continuous { .. } => "continuous",
            SimJointKind::Prismatic { .. } => "prismatic",
        };
        let name = xml_attr(&joint.name)?;
        let parent = xml_attr(&joint.parent_link)?;
        let child = xml_attr(&joint.child_link)?;
        writeln!(xml, "  <joint name=\"{name}\" type=\"{kind}\">").unwrap();
        writeln!(
            xml,
            "    <parent link=\"{parent}\"/>\n    <child link=\"{child}\"/>"
        )
        .unwrap();
        writeln!(
            xml,
            "    <origin xyz=\"{}\" rpy=\"{}\"/>",
            xml_vector(joint.origin_xyz_m),
            xml_vector(joint.origin_rpy_rad)
        )
        .unwrap();
        if let Some(axis) = validated.axis {
            writeln!(xml, "    <axis xyz=\"{}\"/>", xml_vector(axis)).unwrap();
        }
        if let Some([lower, upper, effort, velocity]) = joint.kind.limits() {
            writeln!(xml, "    <limit lower=\"{lower}\" upper=\"{upper}\" effort=\"{effort}\" velocity=\"{velocity}\"/>").unwrap();
        }
        xml.push_str("  </joint>\n");
    }
    xml.push_str("</robot>\n");
    Ok(xml)
}

/// Write a URDF and its companion STL files, returning the URDF path.
pub fn write_urdf_package(output_dir: &Path, robot: &SimRobotSpec) -> Result<PathBuf, io::Error> {
    let filenames = mesh_filenames(robot).map_err(invalid_input)?;
    let xml = render_urdf(robot, &filenames).map_err(invalid_input)?;
    let assets = robot
        .links
        .iter()
        .map(|link| write_binary_stl_bytes(&link.mesh, MM_TO_M))
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid_input)?;
    let meshes = output_dir.join("meshes");
    fs::create_dir_all(&meshes)?;
    for (filename, bytes) in filenames.iter().zip(assets) {
        fs::write(meshes.join(filename), bytes)?;
    }
    let path = output_dir.join(format!("{}.urdf", portable_stem(&robot.name)));
    fs::write(&path, xml)?;
    Ok(path)
}

pub(crate) fn invalid_input(error: MeshError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error)
}

fn xml_vector([x, y, z]: Vec3) -> String {
    format!("{x} {y} {z}")
}

fn xml_attr(text: &str) -> Result<String, MeshError> {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t' => escaped.push_str("&#x9;"),
            '\n' => escaped.push_str("&#xA;"),
            '\r' => escaped.push_str("&#xD;"),
            '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}' => {
                escaped.push(ch)
            }
            _ => return Err(invalid("name contains an invalid XML character")),
        }
    }
    Ok(escaped)
}

fn mesh_filenames(robot: &SimRobotSpec) -> Result<Vec<String>, MeshError> {
    let mut used = HashSet::new();
    for filename in robot
        .links
        .iter()
        .filter_map(|link| link.mesh_filename.as_deref())
    {
        let Some((stem, extension)) = filename.rsplit_once('.') else {
            return Err(invalid(format!(
                "expected an STL basename, got {filename:?}"
            )));
        };
        if stem.is_empty() || portable_stem(stem) != stem || !extension.eq_ignore_ascii_case("stl")
        {
            return Err(invalid(format!(
                "expected a portable STL basename, got {filename:?}"
            )));
        }
        if !used.insert(filename.to_ascii_lowercase()) {
            return Err(invalid(format!("duplicate STL filename {filename:?}")));
        }
    }
    Ok(robot
        .links
        .iter()
        .map(|link| {
            if let Some(filename) = &link.mesh_filename {
                return filename.clone();
            }
            let stem = portable_stem(&link.name);
            let mut filename = format!("{stem}.stl");
            let mut suffix = 2;
            while !used.insert(filename.to_ascii_lowercase()) {
                filename = format!("{stem}_{suffix}.stl");
                suffix += 1;
            }
            filename
        })
        .collect())
}

fn portable_stem(name: &str) -> String {
    let mut stem: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let prefix = stem.split('.').next().unwrap().to_ascii_uppercase();
    if prefix.is_empty()
        || matches!(prefix.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (prefix.len() == 4
            && (prefix.starts_with("COM") || prefix.starts_with("LPT"))
            && prefix.as_bytes()[3].is_ascii_digit())
    {
        stem.insert(0, '_');
    }
    stem
}
