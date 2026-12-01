//! OpenUSD ASCII export of rigid bodies, collision meshes, and physics joints.

use std::collections::HashSet;
use std::fmt::{Display, Write as _};
use std::fs;
use std::io;
use std::path::Path;

use crate::urdf::{
    MM_TO_M, RigidLinkInertial, SimJointKind, SimLinkSpec, SimRobotSpec, invalid_input,
    validate_robot,
};
use crate::{MeshError, Vec3, add, cross, dot, invalid, mul, norm};

/// Generate an OpenUSD stage in SI units. The joint tree defines each link's
/// rest pose, and rigid mesh colliders use the mesh's convex hull.
pub fn write_usda_text(robot: &SimRobotSpec) -> Result<String, MeshError> {
    let tree = validate_robot(robot)?;
    let root_name = identifier(&robot.name);
    let mut used = HashSet::new();
    let names: Vec<_> = robot
        .links
        .iter()
        .map(|link| unique_identifier(&link.name, &mut used))
        .collect();

    let mut poses = vec![([0.0; 3], Quaternion::IDENTITY); names.len()];
    let joint_rotations: Vec<_> = robot
        .joints
        .iter()
        .map(|joint| Quaternion::from_rpy(joint.origin_rpy_rad))
        .collect();
    for &index in &tree.parent_first {
        let joint = &tree.joints[index];
        let (position, rotation) = poses[joint.parent];
        let translation = add(position, rotation.rotate(robot.joints[index].origin_xyz_m));
        if !translation.into_iter().all(f64::is_finite) {
            return Err(invalid("non-finite link rest position"));
        }
        poses[joint.child] = (translation, rotation.compose(joint_rotations[index]));
    }

    let mut text = format!(
        "#usda 1.0\n(\n    defaultPrim = \"{root_name}\"\n    metersPerUnit = 1\n    upAxis = \"Z\"\n)\n\ndef Xform \"{root_name}\" (\n    prepend apiSchemas = [\"PhysicsArticulationRootAPI\"]\n)\n{{\n"
    );
    for ((link, name), pose) in robot.links.iter().zip(&names).zip(poses) {
        write_link(&mut text, link, name, pose)?;
    }
    for (index, joint) in robot.joints.iter().enumerate() {
        let validated = &tree.joints[index];
        let name = unique_identifier(&joint.name, &mut used);
        let parent = &names[validated.parent];
        let child = &names[validated.child];
        let schema = match joint.kind {
            SimJointKind::Fixed => "PhysicsFixedJoint",
            SimJointKind::Revolute { .. } | SimJointKind::Continuous { .. } => {
                "PhysicsRevoluteJoint"
            }
            SimJointKind::Prismatic { .. } => "PhysicsPrismaticJoint",
        };
        writeln!(text, "    def {schema} \"{name}\"\n    {{").unwrap();
        writeln!(text, "        rel physics:body0 = </{root_name}/{parent}>").unwrap();
        writeln!(text, "        rel physics:body1 = </{root_name}/{child}>").unwrap();
        writeln!(
            text,
            "        point3f physics:localPos0 = {}",
            tuple(float_values(joint.origin_xyz_m)?)
        )
        .unwrap();
        text.push_str("        point3f physics:localPos1 = (0, 0, 0)\n");
        let mut basis = Quaternion::IDENTITY;
        if let Some(axis) = validated.axis {
            let (axis_token, axis_basis) = usd_axis(axis);
            basis = axis_basis;
            writeln!(
                text,
                "        uniform token physics:axis = \"{axis_token}\""
            )
            .unwrap();
        }
        let parent_rotation = joint_rotations[index].compose(basis);
        writeln!(
            text,
            "        quatf physics:localRot0 = {}",
            tuple(float_values(parent_rotation.components())?)
        )
        .unwrap();
        writeln!(
            text,
            "        quatf physics:localRot1 = {}",
            tuple(float_values(basis.components())?)
        )
        .unwrap();
        if let Some([lower, upper, _, _]) = joint.kind.limits() {
            let mut limits = [lower, upper];
            if matches!(joint.kind, SimJointKind::Revolute { .. }) {
                limits = limits.map(f64::to_degrees);
            }
            let [lower, upper] = float_values(limits)?;
            writeln!(text, "        float physics:lowerLimit = {lower}\n        float physics:upperLimit = {upper}").unwrap();
        }
        text.push_str("    }\n");
    }
    text.push_str("}\n");
    Ok(text)
}

/// Write the OpenUSD stage to `path`.
pub fn write_usda_file(path: &Path, robot: &SimRobotSpec) -> Result<(), io::Error> {
    fs::write(path, write_usda_text(robot).map_err(invalid_input)?)
}

fn write_link(
    text: &mut String,
    link: &SimLinkSpec,
    name: &str,
    (position, rotation): (Vec3, Quaternion),
) -> Result<(), MeshError> {
    let inertia = link.inertial()?;
    let (moments, principal_axes) = principal_inertia(inertia);
    let [mass] = float_values([inertia.mass_kg])?;
    let moments = float_values(moments)?;
    if mass <= 0.0 || moments.into_iter().any(|moment| moment <= 0.0) {
        return Err(invalid(
            "mass and principal inertia must be positive in USD float precision",
        ));
    }
    writeln!(text, "    def Xform \"{name}\" (\n        prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsMassAPI\"]\n    )\n    {{").unwrap();
    writeln!(
        text,
        "        double3 xformOp:translate = {}",
        tuple(position)
    )
    .unwrap();
    writeln!(
        text,
        "        quatd xformOp:orient = {}",
        tuple(rotation.components())
    )
    .unwrap();
    text.push_str(
        "        uniform token[] xformOpOrder = [\"xformOp:translate\", \"xformOp:orient\"]\n",
    );
    writeln!(text, "        float physics:mass = {mass}").unwrap();
    writeln!(
        text,
        "        point3f physics:centerOfMass = {}",
        tuple(float_values(inertia.com_m)?)
    )
    .unwrap();
    writeln!(
        text,
        "        float3 physics:diagonalInertia = {}",
        tuple(moments)
    )
    .unwrap();
    writeln!(
        text,
        "        quatf physics:principalAxes = {}",
        tuple(float_values(principal_axes.components())?)
    )
    .unwrap();

    text.push_str("        def Mesh \"Mesh\" (\n            prepend apiSchemas = [\"PhysicsCollisionAPI\", \"PhysicsMeshCollisionAPI\"]\n        )\n        {\n");
    text.push_str("            uniform token subdivisionScheme = \"none\"\n            uniform token physics:approximation = \"convexHull\"\n");
    if let Some([r, g, b, a]) = link.color_rgba {
        let [r, g, b, a] = float_values([r, g, b, a])?;
        writeln!(
            text,
            "            color3f[] primvars:displayColor = [({r}, {g}, {b})]"
        )
        .unwrap();
        writeln!(text, "            float[] primvars:displayOpacity = [{a}]").unwrap();
    }
    text.push_str("            point3f[] points = [\n");
    for &point in &link.mesh.vertices {
        let [x, y, z] = float_values(mul(point, MM_TO_M))?;
        writeln!(text, "                ({x}, {y}, {z}),").unwrap();
    }
    text.push_str("            ]\n            int[] faceVertexCounts = [");
    let count = link.mesh.triangles.len();
    for i in 0..count {
        if i != 0 {
            text.push_str(", ");
        }
        text.push('3');
    }
    text.push_str("]\n            int[] faceVertexIndices = [\n");
    for [a, b, c] in &link.mesh.triangles {
        writeln!(text, "                {a}, {b}, {c},").unwrap();
    }
    text.push_str("            ]\n        }\n    }\n");
    Ok(())
}

fn float_values<const N: usize>(values: [f64; N]) -> Result<[f32; N], MeshError> {
    let values = values.map(|value| value as f32);
    if values.into_iter().all(f32::is_finite) {
        Ok(values)
    } else {
        Err(invalid("value is outside USD's finite float range"))
    }
}

fn tuple<T: Display, const N: usize>(values: [T; N]) -> String {
    let mut text = String::from("(");
    for (i, value) in values.into_iter().enumerate() {
        if i != 0 {
            text.push_str(", ");
        }
        write!(text, "{value}").unwrap();
    }
    text.push(')');
    text
}

fn identifier(name: &str) -> String {
    let mut result: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if result.starts_with(|c: char| c.is_ascii_digit()) {
        result.insert(0, '_');
    }
    result
}

fn unique_identifier(name: &str, used: &mut HashSet<String>) -> String {
    let stem = identifier(name);
    let mut result = stem.clone();
    let mut suffix = 2;
    while !used.insert(result.clone()) {
        result = format!("{stem}_{suffix}");
        suffix += 1;
    }
    result
}

/// USD stores a positive cardinal axis token. For any other axis, express X
/// in a rotated joint frame and apply that same frame at both anchors.
fn usd_axis(axis: Vec3) -> (&'static str, Quaternion) {
    match axis {
        [1.0, 0.0, 0.0] => ("X", Quaternion::IDENTITY),
        [0.0, 1.0, 0.0] => ("Y", Quaternion::IDENTITY),
        [0.0, 0.0, 1.0] => ("Z", Quaternion::IDENTITY),
        [-1.0, 0.0, 0.0] => (
            "X",
            Quaternion {
                real: 0.0,
                imaginary: [0.0, 0.0, 1.0],
            },
        ),
        [x, y, z] => {
            let sine = y.hypot(z);
            let (half_sine, half_cosine) = (sine.atan2(x) / 2.0).sin_cos();
            (
                "X",
                Quaternion {
                    real: half_cosine,
                    imaginary: [0.0, half_sine * (-z / sine), half_sine * (y / sine)],
                },
            )
        }
    }
}

/// Jacobi rotations diagonalize the symmetric tensor while accumulating a
/// right-handed basis in the columns of `vectors`.
fn principal_inertia(inertia: RigidLinkInertial) -> (Vec3, Quaternion) {
    let scale = inertia.ixx.max(inertia.iyy).max(inertia.izz);
    let mut matrix = inertia.tensor().map(|row| row.map(|v| v / scale));
    let mut vectors = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..24 {
        let (p, q) = [(0, 1), (0, 2), (1, 2)]
            .into_iter()
            .max_by(|&(i, j), &(k, l)| matrix[i][j].abs().total_cmp(&matrix[k][l].abs()))
            .unwrap();
        let off = matrix[p][q];
        if off.abs() <= f64::EPSILON * matrix[p][p].abs().max(matrix[q][q].abs()) {
            break;
        }
        let delta = (matrix[q][q] - matrix[p][p]) * 0.5;
        let tangent = (off.abs() / (delta.abs() + delta.hypot(off))).copysign(delta * off);
        let cosine = 1.0 / 1.0_f64.hypot(tangent);
        let sine = tangent * cosine;
        matrix[p][p] -= tangent * off;
        matrix[q][q] += tangent * off;
        matrix[p][q] = 0.0;
        matrix[q][p] = 0.0;
        let r = 3 - p - q;
        let [rp, rq] = [matrix[r][p], matrix[r][q]];
        matrix[r][p] = cosine * rp - sine * rq;
        matrix[r][q] = sine * rp + cosine * rq;
        matrix[p][r] = matrix[r][p];
        matrix[q][r] = matrix[r][q];
        for row in &mut vectors {
            let [vp, vq] = [row[p], row[q]];
            row[p] = cosine * vp - sine * vq;
            row[q] = sine * vp + cosine * vq;
        }
    }
    let diagonal = std::array::from_fn(|i| matrix[i][i] * scale);
    (diagonal, Quaternion::from_matrix(vectors))
}

#[derive(Clone, Copy)]
struct Quaternion {
    real: f64,
    imaginary: Vec3,
}

impl Quaternion {
    const IDENTITY: Self = Self {
        real: 1.0,
        imaginary: [0.0; 3],
    };

    fn from_rpy(rpy: Vec3) -> Self {
        let [(sr, cr), (sp, cp), (sy, cy)] = rpy.map(|angle| (angle / 2.0).sin_cos());
        Self {
            real: cr * cp * cy + sr * sp * sy,
            imaginary: [
                sr * cp * cy - cr * sp * sy,
                cr * sp * cy + sr * cp * sy,
                cr * cp * sy - sr * sp * cy,
            ],
        }
    }

    fn from_matrix(matrix: [[f64; 3]; 3]) -> Self {
        let trace = matrix[0][0] + matrix[1][1] + matrix[2][2];
        let (real, imaginary) = if trace > 0.0 {
            let scale = 2.0 * (1.0 + trace).sqrt();
            (
                scale / 4.0,
                [
                    (matrix[2][1] - matrix[1][2]) / scale,
                    (matrix[0][2] - matrix[2][0]) / scale,
                    (matrix[1][0] - matrix[0][1]) / scale,
                ],
            )
        } else {
            let i = (0..3)
                .max_by(|&a, &b| matrix[a][a].total_cmp(&matrix[b][b]))
                .unwrap();
            let j = (i + 1) % 3;
            let k = (i + 2) % 3;
            let scale = 2.0 * (1.0 + matrix[i][i] - matrix[j][j] - matrix[k][k]).sqrt();
            let mut imaginary = [0.0; 3];
            imaginary[i] = scale / 4.0;
            imaginary[j] = (matrix[j][i] + matrix[i][j]) / scale;
            imaginary[k] = (matrix[k][i] + matrix[i][k]) / scale;
            ((matrix[k][j] - matrix[j][k]) / scale, imaginary)
        };
        Self { real, imaginary }.normalized()
    }

    fn compose(self, other: Self) -> Self {
        Self {
            real: self.real * other.real - dot(self.imaginary, other.imaginary),
            imaginary: add(
                add(
                    mul(other.imaginary, self.real),
                    mul(self.imaginary, other.real),
                ),
                cross(self.imaginary, other.imaginary),
            ),
        }
        .normalized()
    }

    fn normalized(self) -> Self {
        let length = self.real.hypot(norm(self.imaginary));
        Self {
            real: self.real / length,
            imaginary: mul(self.imaginary, length.recip()),
        }
    }

    fn rotate(self, vector: Vec3) -> Vec3 {
        let twice_cross = mul(cross(self.imaginary, vector), 2.0);
        add(
            vector,
            add(
                mul(twice_cross, self.real),
                cross(self.imaginary, twice_cross),
            ),
        )
    }

    fn components(self) -> [f64; 4] {
        let [x, y, z] = self.imaginary;
        [self.real, x, y, z]
    }
}
