use cad_math::{Mat3, Mat4 as SpatialMat4, norm_sq3};

use crate::types::{BBox3, BRepEdge, BRepFace, ComponentMeta, MateRecord, PmiRecord, SketchPlane};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4 {
    pub m: [[f64; 4]; 4],
}

impl From<SpatialMat4> for Mat4 {
    fn from(mat: SpatialMat4) -> Self {
        Self { m: mat.m }
    }
}

impl From<Mat4> for SpatialMat4 {
    fn from(mat: Mat4) -> Self {
        Self::from_rows(mat.m)
    }
}

impl Mat4 {
    pub fn identity() -> Self {
        SpatialMat4::identity().into()
    }

    pub fn translate(dx: f64, dy: f64, dz: f64) -> Self {
        SpatialMat4::from_translation([dx, dy, dz]).into()
    }

    pub fn reflect(plane: SketchPlane) -> Self {
        SpatialMat4::from_reflection([0.0; 3], plane.normal())
            .expect("sketch plane has a unit normal")
            .into()
    }

    pub fn rotate_axis(axis: [f64; 3], angle_rad: f64) -> Self {
        if let Ok(rotation) = SpatialMat4::from_axis_angle(axis, angle_rad) {
            return rotation.into();
        }
        // The legacy constructor clamps the divisor for degenerate axes.
        let len = norm_sq3(axis).sqrt().max(1e-12);
        let [x, y, z] = axis.map(|v| v / len);
        let (s, c) = angle_rad.sin_cos();
        let t = 1.0 - c;
        SpatialMat4::from_rotation_translation(
            Mat3::from_rows([
                [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
                [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
                [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
            ]),
            [0.0; 3],
        )
        .into()
    }

    pub fn rotate_euler_deg(rx_deg: f64, ry_deg: f64, rz_deg: f64) -> Self {
        SpatialMat4::from_euler_zyx_deg([rx_deg, ry_deg, rz_deg]).into()
    }

    pub fn mul_mat(self, rhs: Mat4) -> Mat4 {
        SpatialMat4::from(self).mul_mat(rhs.into()).into()
    }

    pub fn transform_point(&self, p: [f64; 3]) -> [f64; 3] {
        SpatialMat4::from(*self).transform_point(p)
    }

    pub fn transform_dir(&self, d: [f64; 3]) -> [f64; 3] {
        let v = SpatialMat4::from(*self).transform_vector(d);
        let len = norm_sq3(v).sqrt().max(1e-12);
        v.map(|x| x / len)
    }

    pub(crate) fn linear_determinant(&self) -> f64 {
        SpatialMat4::from(*self).linear_determinant()
    }

    pub fn inverse_rigid(&self) -> Mat4 {
        SpatialMat4::from(*self).inverse_rigid().into()
    }
}

#[derive(Debug, Clone)]
pub enum CsgNode {
    Empty,
    Box {
        min: [f64; 3],
        max: [f64; 3],
    },
    ChamferedBox {
        min: [f64; 3],
        max: [f64; 3],
        chamfer_d: f64,
    },
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        radius: f64,
        height: f64,
    },
    Counterbore {
        origin: [f64; 3],
        r_through: f64,
        r_cbore: f64,
        depth_through: f64,
        depth_cbore: f64,
    },
    Prism {
        plane: SketchPlane,
        polygon_2d: Vec<[f64; 2]>,
        offset_min: f64,
        offset_max: f64,
    },
    Revolve {
        plane: SketchPlane,
        polygon_2d: Vec<[f64; 2]>,
        axis: [f64; 3],
        angle_deg: f64,
    },
    Union(Vec<CsgNode>),
    Subtract {
        base: Box<CsgNode>,
        tools: Vec<CsgNode>,
    },
    Transform {
        child: Box<CsgNode>,
        fwd: Mat4,
        inv: Mat4,
    },
    Reflect {
        child: Box<CsgNode>,
        plane: SketchPlane,
    },
    Mesh {
        bbox: BBox3,
        triangles: Vec<[[f64; 3]; 3]>,
        closed: bool,
    },
    /// Native envelope and exact volume; the triangles are only for point queries
    /// and never used to reconstruct the native B-Rep. `native` keeps the exact
    /// shape this node was built from, so groups of native nodes (assemblies)
    /// can still be checked and exported through OCCT.
    Occt {
        bbox: BBox3,
        volume_mm3: f64,
        triangles: std::sync::Arc<[[[f64; 3]; 3]]>,
        native: Option<std::sync::Arc<crate::OcctShapeGuard>>,
    },
}

// Full turns of radial profiles are also used for axial cones and bores.
fn axial_profile_bbox(profile: &[[f64; 2]], frame: Mat4) -> BBox3 {
    let mut bbox = BBox3::empty();
    for &[radius, z] in profile {
        let center = frame.transform_point([0.0, 0.0, z]);
        let extent: [f64; 3] =
            std::array::from_fn(|i| radius.abs() * frame.m[i][0].hypot(frame.m[i][1]));
        bbox.expand_point(std::array::from_fn(|i| center[i] - extent[i]));
        bbox.expand_point(std::array::from_fn(|i| center[i] + extent[i]));
    }
    bbox
}

impl CsgNode {
    pub fn transformed(self, fwd: Mat4) -> Self {
        let inv = SpatialMat4::from(fwd)
            .try_inverse()
            .map(Mat4::from)
            .unwrap_or_else(|_| fwd.inverse_rigid());
        CsgNode::Transform {
            child: Box::new(self),
            fwd,
            inv,
        }
    }

    pub(crate) fn full_axial_profile(&self) -> Option<&[[f64; 2]]> {
        match self {
            Self::Revolve {
                plane: SketchPlane::Xz,
                polygon_2d,
                axis: [0.0, 0.0, 1.0],
                angle_deg: 360.0,
            } => Some(polygon_2d),
            _ => None,
        }
    }

    pub fn bbox(&self) -> BBox3 {
        match self {
            CsgNode::Empty => BBox3::default(),
            CsgNode::Box { min, max } | CsgNode::ChamferedBox { min, max, .. } => BBox3 {
                min: *min,
                max: *max,
            },
            CsgNode::Counterbore {
                origin,
                r_through,
                r_cbore,
                depth_through,
                depth_cbore,
            } => {
                let r = r_through.max(*r_cbore);
                let z_min = origin[2] - depth_through;
                let z_max = origin[2] + 1.0;
                let _ = depth_cbore;
                BBox3 {
                    min: [origin[0] - r, origin[1] - r, z_min],
                    max: [origin[0] + r, origin[1] + r, z_max],
                }
            }
            CsgNode::Cylinder {
                origin,
                axis,
                radius,
                height,
            } => {
                let end = [
                    origin[0] + axis[0] * height,
                    origin[1] + axis[1] * height,
                    origin[2] + axis[2] * height,
                ];
                let mut bb = BBox3::empty();
                // Tight radial extents perpendicular to axis
                let rx = radius * (1.0 - axis[0] * axis[0]).max(0.0).sqrt();
                let ry = radius * (1.0 - axis[1] * axis[1]).max(0.0).sqrt();
                let rz = radius * (1.0 - axis[2] * axis[2]).max(0.0).sqrt();
                for c in [origin, &end] {
                    bb.expand_point([c[0] - rx, c[1] - ry, c[2] - rz]);
                    bb.expand_point([c[0] + rx, c[1] + ry, c[2] + rz]);
                }
                bb
            }
            CsgNode::Prism {
                plane,
                polygon_2d,
                offset_min,
                offset_max,
            } => {
                let mut bb = BBox3::empty();
                for &[u, v] in polygon_2d {
                    bb.expand_point(plane.to_3d(u, v, *offset_min));
                    bb.expand_point(plane.to_3d(u, v, *offset_max));
                }
                bb
            }
            CsgNode::Revolve {
                plane,
                polygon_2d,
                axis,
                ..
            } => {
                let mut bb = BBox3::empty();
                let mut max_r = 0.0f64;
                let mut z_min = f64::INFINITY;
                let mut z_max = f64::NEG_INFINITY;
                for &[u, v] in polygon_2d {
                    let p3 = plane.to_3d(u, v, 0.0);
                    let axial = p3[0] * axis[0] + p3[1] * axis[1] + p3[2] * axis[2];
                    let perp2 = (p3[0] - axial * axis[0]).powi(2)
                        + (p3[1] - axial * axis[1]).powi(2)
                        + (p3[2] - axial * axis[2]).powi(2);
                    max_r = max_r.max(perp2.sqrt());
                    z_min = z_min.min(axial);
                    z_max = z_max.max(axial);
                }
                if axis[2].abs() > 0.9 {
                    bb.expand_point([-max_r, -max_r, z_min]);
                    bb.expand_point([max_r, max_r, z_max]);
                } else if axis[0].abs() > 0.9 {
                    bb.expand_point([z_min, -max_r, -max_r]);
                    bb.expand_point([z_max, max_r, max_r]);
                } else {
                    bb.expand_point([-max_r, z_min, -max_r]);
                    bb.expand_point([max_r, z_max, max_r]);
                }
                bb
            }
            CsgNode::Union(items) => {
                let mut bb = BBox3::empty();
                for it in items {
                    bb = bb.union(it.bbox());
                }
                if bb.is_valid() {
                    bb
                } else {
                    BBox3::default()
                }
            }
            CsgNode::Subtract { base, .. } => base.bbox(),
            CsgNode::Transform { child, fwd, .. } => {
                if let Some(profile) = child.full_axial_profile() {
                    return axial_profile_bbox(profile, *fwd);
                }
                let cbb = child.bbox();
                if !cbb.is_valid() {
                    return cbb;
                }
                let mut bb = BBox3::empty();
                for sx in [cbb.min[0], cbb.max[0]] {
                    for sy in [cbb.min[1], cbb.max[1]] {
                        for sz in [cbb.min[2], cbb.max[2]] {
                            bb.expand_point(fwd.transform_point([sx, sy, sz]));
                        }
                    }
                }
                bb
            }
            CsgNode::Reflect { child, plane } => {
                let cbb = child.bbox();
                if !cbb.is_valid() {
                    return cbb;
                }
                match plane {
                    SketchPlane::Yz => BBox3 {
                        min: [-cbb.max[0], cbb.min[1], cbb.min[2]],
                        max: [-cbb.min[0], cbb.max[1], cbb.max[2]],
                    },
                    SketchPlane::Xz => BBox3 {
                        min: [cbb.min[0], -cbb.max[1], cbb.min[2]],
                        max: [cbb.max[0], -cbb.min[1], cbb.max[2]],
                    },
                    SketchPlane::Xy => BBox3 {
                        min: [cbb.min[0], cbb.min[1], -cbb.max[2]],
                        max: [cbb.max[0], cbb.max[1], -cbb.min[2]],
                    },
                }
            }
            CsgNode::Mesh { bbox, .. } | CsgNode::Occt { bbox, .. } => *bbox,
        }
    }

    pub fn contains(&self, p: [f64; 3]) -> bool {
        match self {
            CsgNode::Empty => false,
            CsgNode::Box { min, max } => {
                p[0] >= min[0]
                    && p[0] <= max[0]
                    && p[1] >= min[1]
                    && p[1] <= max[1]
                    && p[2] >= min[2]
                    && p[2] <= max[2]
            }
            CsgNode::ChamferedBox { min, max, chamfer_d } => {
                if p[0] < min[0]
                    || p[0] > max[0]
                    || p[1] < min[1]
                    || p[1] > max[1]
                    || p[2] < min[2]
                    || p[2] > max[2]
                {
                    return false;
                }
                let d = *chamfer_d;
                let dx_out = (min[0] + d - p[0]).max(0.0).max((p[0] - (max[0] - d)).max(0.0));
                let dy_out = (min[1] + d - p[1]).max(0.0).max((p[1] - (max[1] - d)).max(0.0));
                let dz_out = (min[2] + d - p[2]).max(0.0).max((p[2] - (max[2] - d)).max(0.0));
                dx_out.max(dy_out) + dz_out <= d + 1e-9
            }
            CsgNode::Counterbore {
                origin,
                r_through,
                r_cbore,
                depth_through,
                depth_cbore,
            } => {
                let dx = p[0] - origin[0];
                let dy = p[1] - origin[1];
                let r2 = dx * dx + dy * dy;
                let z_bot = origin[2] - depth_through;
                let z_shelf = origin[2] - depth_cbore;
                let z_top = origin[2] + 1.0;
                if p[2] < z_bot || p[2] > z_top {
                    false
                } else if p[2] >= z_shelf {
                    r2 <= r_cbore * r_cbore
                } else {
                    r2 <= r_through * r_through
                }
            }
            CsgNode::Cylinder {
                origin,
                axis,
                radius,
                height,
            } => {
                let d = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
                let t = d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2];
                if t < 0.0 || t > *height {
                    return false;
                }
                let px = d[0] - t * axis[0];
                let py = d[1] - t * axis[1];
                let pz = d[2] - t * axis[2];
                px * px + py * py + pz * pz <= radius * radius
            }
            CsgNode::Prism {
                plane,
                polygon_2d,
                offset_min,
                offset_max,
            } => {
                let (u, v, w) = match plane {
                    SketchPlane::Xy => (p[0], p[1], p[2]),
                    SketchPlane::Xz => (p[0], p[2], p[1]),
                    SketchPlane::Yz => (p[1], p[2], p[0]),
                };
                if w < *offset_min || w > *offset_max {
                    return false;
                }
                point_in_polygon_2d(u, v, polygon_2d)
            }
            CsgNode::Revolve {
                plane,
                polygon_2d,
                axis,
                angle_deg,
            } => {
                // Project p into (r, axial) around `axis`
                let axial = p[0] * axis[0] + p[1] * axis[1] + p[2] * axis[2];
                let rx = p[0] - axial * axis[0];
                let ry = p[1] - axial * axis[1];
                let rz = p[2] - axial * axis[2];
                let r = (rx * rx + ry * ry + rz * rz).sqrt();
                if *angle_deg < 359.99 {
                    let theta = if axis[2].abs() > 0.9 {
                        p[1].atan2(p[0]).to_degrees()
                    } else if axis[0].abs() > 0.9 {
                        p[2].atan2(p[1]).to_degrees()
                    } else {
                        p[0].atan2(p[2]).to_degrees()
                    };
                    let t = ((theta % 360.0) + 360.0) % 360.0;
                    if t > *angle_deg {
                        return false;
                    }
                }
                // Check in sketch plane coordinates (u = r, v = axial)
                let (u, v) = match plane {
                    SketchPlane::Xz | SketchPlane::Yz => (r, axial),
                    SketchPlane::Xy => (r, axial),
                };
                if let Some(profile) = self.full_axial_profile() {
                    // The boundary is part of the solid, including the caps and apex.
                    if profile
                        .iter()
                        .zip(profile.iter().cycle().skip(1))
                        .any(|(&a, &b)| {
                            cad_math::distance::point_segment_dist_sq_2d([u, v], a, b) <= 1e-20
                        })
                    {
                        return true;
                    }
                }
                point_in_polygon_2d(u, v, polygon_2d) || point_in_polygon_2d(-u, v, polygon_2d)
            }
            CsgNode::Union(items) => items.iter().any(|c| c.contains(p)),
            CsgNode::Subtract { base, tools } => {
                base.contains(p) && !tools.iter().any(|t| t.contains(p))
            }
            CsgNode::Transform { child, inv, .. } => child.contains(inv.transform_point(p)),
            CsgNode::Reflect { child, plane } => {
                let rp = match plane {
                    SketchPlane::Yz => [-p[0], p[1], p[2]],
                    SketchPlane::Xz => [p[0], -p[1], p[2]],
                    SketchPlane::Xy => [p[0], p[1], -p[2]],
                };
                child.contains(rp)
            }
            CsgNode::Mesh {
                bbox,
                triangles,
                closed,
            } => *closed && mesh_contains(p, bbox, triangles),
            CsgNode::Occt {
                bbox,
                triangles,
                volume_mm3,
                #[cfg(feature = "occt-ffi")]
                native,
                ..
            } => {
                let tol = cad_math::tolerance::LINEAR_TOLERANCE_MM;
                if !(0..3).all(|i| (bbox.min[i] - tol..=bbox.max[i] + tol).contains(&p[i])) {
                    return false;
                }
                #[cfg(feature = "occt-ffi")]
                if let Some(inside) = native.as_ref().and_then(|guard| guard.contains_point(p)) {
                    return inside;
                }
                *volume_mm3 > 0.0 && mesh_contains(p, bbox, triangles)
            }
        }
    }

    pub(crate) fn is_closed_mesh(&self) -> bool {
        match self {
            Self::Mesh { closed, .. } => *closed,
            Self::Transform { child, .. } | Self::Reflect { child, .. } => child.is_closed_mesh(),
            _ => false,
        }
    }

    pub fn compute_volume(&self) -> f64 {
        match self {
            CsgNode::Empty => 0.0,
            CsgNode::Box { min, max } => {
                (max[0] - min[0]).max(0.0)
                    * (max[1] - min[1]).max(0.0)
                    * (max[2] - min[2]).max(0.0)
            }
            CsgNode::ChamferedBox { min, max, chamfer_d } => {
                let w = (max[0] - min[0]).max(0.0);
                let d_len = (max[1] - min[1]).max(0.0);
                let h = (max[2] - min[2]).max(0.0);
                let c = *chamfer_d;
                // Middle prism [z_min+c .. z_max-c] + 2 octagonal-frustum caps of height c
                let mid = w * d_len * (h - 2.0 * c).max(0.0);
                let a_base = w * d_len;
                let a_top = (w - 2.0 * c).max(0.0) * (d_len - 2.0 * c).max(0.0);
                let cap = (c / 3.0) * (a_base + a_top + (a_base * a_top).sqrt());
                mid + 2.0 * cap
            }
            CsgNode::Counterbore {
                r_through,
                r_cbore,
                depth_through,
                depth_cbore,
                ..
            } => {
                let h_low = (depth_through - depth_cbore).max(0.0);
                std::f64::consts::PI * r_through * r_through * h_low
                    + std::f64::consts::PI * r_cbore * r_cbore * (depth_cbore + 1.0)
            }
            CsgNode::Cylinder { radius, height, .. } => {
                std::f64::consts::PI * radius * radius * height.max(0.0)
            }
            CsgNode::Prism {
                polygon_2d,
                offset_min,
                offset_max,
                ..
            } => polygon_area_2d(polygon_2d) * (offset_max - offset_min).max(0.0),
            CsgNode::Revolve {
                polygon_2d,
                angle_deg,
                ..
            } => {
                let (area, cx) = polygon_area_and_centroid_x(polygon_2d);
                2.0 * std::f64::consts::PI * cx.abs() * area * (angle_deg / 360.0).clamp(0.0, 1.0)
            }
            CsgNode::Transform { child, fwd, .. } => {
                child.compute_volume() * fwd.linear_determinant().abs()
            }
            CsgNode::Reflect { child, .. } => child.compute_volume(),
            CsgNode::Mesh {
                triangles, closed, ..
            } => {
                if *closed {
                    closed_mesh_volume(triangles)
                } else {
                    0.0
                }
            }
            CsgNode::Occt { volume_mm3, .. } => *volume_mm3,
            CsgNode::Union(_) => self.compute_union_volume(),
            CsgNode::Subtract { .. } => self
                .exact_subtraction_volume()
                .unwrap_or_else(|| self.estimate_boolean_volume()),
        }
    }

    pub(crate) fn exact_subtraction_volume(&self) -> Option<f64> {
        let Self::Subtract { base, tools } = self else {
            return None;
        };
        // The revolved cutter used for countersinks has a closed-form volume
        // that can be removed in full when its envelope fits inside the box.
        let [tool @ Self::Transform { child, .. }] = tools.as_slice() else {
            return None;
        };
        if !matches!(base.as_ref(), Self::Box { .. }) || child.full_axial_profile().is_none() {
            return None;
        }
        let stock = base.bbox();
        let cut = tool.bbox();
        let tol = cad_math::tolerance::LINEAR_TOLERANCE_MM;
        (0..3)
            .all(|i| cut.min[i] >= stock.min[i] - tol && cut.max[i] <= stock.max[i] + tol)
            .then(|| (base.compute_volume() - tool.compute_volume()).max(0.0))
    }

    fn compute_union_volume(&self) -> f64 {
        fn collect<'a>(node: &'a CsgNode, out: &mut Vec<(&'a CsgNode, BBox3)>) {
            match node {
                CsgNode::Empty => {}
                CsgNode::Union(items) => {
                    for item in items {
                        collect(item, out);
                    }
                }
                other => {
                    let bb = other.bbox();
                    let sz = bb.size();
                    if bb.is_valid() && sz[0] * sz[1] * sz[2] > 1e-12 {
                        out.push((other, bb));
                    }
                }
            }
        }
        fn bb_overlap(a: &BBox3, b: &BBox3) -> bool {
            const EPS: f64 = 1e-9;
            a.min[0].max(b.min[0]) < a.max[0].min(b.max[0]) + EPS
                && a.min[1].max(b.min[1]) < a.max[1].min(b.max[1]) + EPS
                && a.min[2].max(b.min[2]) < a.max[2].min(b.max[2]) + EPS
        }
        fn bb_contains_pt(bb: &BBox3, p: [f64; 3]) -> bool {
            const EPS: f64 = 1e-9;
            p[0] >= bb.min[0] - EPS
                && p[0] <= bb.max[0] + EPS
                && p[1] >= bb.min[1] - EPS
                && p[1] <= bb.max[1] + EPS
                && p[2] >= bb.min[2] - EPS
                && p[2] <= bb.max[2] + EPS
        }
        fn find(parent: &mut [usize], mut x: usize) -> usize {
            let mut root = x;
            while parent[root] != root {
                root = parent[root];
            }
            while parent[x] != root {
                let next = parent[x];
                parent[x] = root;
                x = next;
            }
            root
        }

        let mut leaves = Vec::new();
        collect(self, &mut leaves);
        let n = leaves.len();
        if n == 0 {
            return 0.0;
        }
        if n == 1 {
            return leaves[0].0.compute_volume();
        }

        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&i, &j| leaves[i].1.min[0].total_cmp(&leaves[j].1.min[0]));

        let mut parent: Vec<usize> = (0..n).collect();
        for pos_a in 0..n {
            let ia = order[pos_a];
            let ba = leaves[ia].1;
            for &ib in &order[(pos_a + 1)..] {
                let bb = leaves[ib].1;
                if bb.min[0] > ba.max[0] + 1e-9 {
                    break;
                }
                if bb_overlap(&ba, &bb) {
                    let ra = find(&mut parent, ia);
                    let rb = find(&mut parent, ib);
                    if ra != rb {
                        parent[rb] = ra;
                    }
                }
            }
        }

        let mut groups: std::collections::BTreeMap<usize, Vec<usize>> =
            std::collections::BTreeMap::new();
        for i in 0..n {
            let r = find(&mut parent, i);
            groups.entry(r).or_default().push(i);
        }

        let mut total_vol = 0.0;
        for group in groups.into_values() {
            if group.len() == 1 {
                total_vol += leaves[group[0]].0.compute_volume();
            } else if group.len() <= 32 {
                // Multiplicity-weighted integration: Vol(U C_i) = sum_i int_{C_i} 1/k(p) dp
                const GRID: usize = 32;
                let total_cells = (GRID * GRID * GRID) as f64;
                let mut cluster_vol = 0.0;
                for &idx in &group {
                    let (node, bb) = leaves[idx];
                    let sz = bb.size();
                    let box_vol = sz[0] * sz[1] * sz[2];
                    if box_vol <= 1e-12 {
                        continue;
                    }
                    let dx = sz[0] / GRID as f64;
                    let dy = sz[1] / GRID as f64;
                    let dz = sz[2] / GRID as f64;
                    let mut acc = 0.0;
                    for ix in 0..GRID {
                        let x = bb.min[0] + (ix as f64 + 0.5) * dx;
                        for iy in 0..GRID {
                            let y = bb.min[1] + (iy as f64 + 0.5) * dy;
                            for iz in 0..GRID {
                                let z = bb.min[2] + (iz as f64 + 0.5) * dz;
                                let p = [x, y, z];
                                if !node.contains(p) {
                                    continue;
                                }
                                let mut k = 1usize;
                                for &other_idx in &group {
                                    if other_idx == idx {
                                        continue;
                                    }
                                    let (other_node, other_bb) = leaves[other_idx];
                                    if bb_contains_pt(&other_bb, p) && other_node.contains(p) {
                                        k += 1;
                                    }
                                }
                                acc += 1.0 / (k as f64);
                            }
                        }
                    }
                    cluster_vol += box_vol * (acc / total_cells);
                }
                total_vol += cluster_vol;
            } else {
                let mut cluster_bb = BBox3::empty();
                for &idx in &group {
                    cluster_bb = cluster_bb.union(leaves[idx].1);
                }
                let sz = cluster_bb.size();
                let box_vol = sz[0] * sz[1] * sz[2];
                if box_vol <= 1e-9 {
                    continue;
                }
                const GRID: usize = 64;
                let total_cells = (GRID * GRID * GRID) as f64;
                let dx = sz[0] / GRID as f64;
                let dy = sz[1] / GRID as f64;
                let dz = sz[2] / GRID as f64;
                let mut inside = 0usize;
                for ix in 0..GRID {
                    let x = cluster_bb.min[0] + (ix as f64 + 0.5) * dx;
                    for iy in 0..GRID {
                        let y = cluster_bb.min[1] + (iy as f64 + 0.5) * dy;
                        for iz in 0..GRID {
                            let z = cluster_bb.min[2] + (iz as f64 + 0.5) * dz;
                            let p = [x, y, z];
                            if group.iter().any(|&idx| {
                                let (node, bb) = leaves[idx];
                                bb_contains_pt(&bb, p) && node.contains(p)
                            }) {
                                inside += 1;
                            }
                        }
                    }
                }
                total_vol += box_vol * (inside as f64 / total_cells);
            }
        }
        total_vol
    }

    fn estimate_boolean_volume(&self) -> f64 {
        let bb = self.bbox();
        let sz = bb.size();
        let box_vol = sz[0] * sz[1] * sz[2];
        if box_vol <= 1e-9 {
            return 0.0;
        }
        let nx = 64usize;
        let ny = 64usize;
        let nz = 64usize;
        let total = (nx * ny * nz) as f64;
        let mut inside = 0usize;
        let dx = sz[0] / nx as f64;
        let dy = sz[1] / ny as f64;
        let dz = sz[2] / nz as f64;
        for ix in 0..nx {
            let x = bb.min[0] + (ix as f64 + 0.5) * dx;
            for iy in 0..ny {
                let y = bb.min[1] + (iy as f64 + 0.5) * dy;
                for iz in 0..nz {
                    let z = bb.min[2] + (iz as f64 + 0.5) * dz;
                    if self.contains([x, y, z]) {
                        inside += 1;
                    }
                }
            }
        }
        box_vol * (inside as f64 / total)
    }
}

pub fn polygon_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        sum += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    0.5 * sum.abs()
}

fn polygon_area_and_centroid_x(pts: &[[f64; 2]]) -> (f64, f64) {
    if pts.len() < 3 {
        return (0.0, 0.0);
    }
    let mut a2 = 0.0;
    let mut cx_acc = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        let cross = pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
        a2 += cross;
        cx_acc += (pts[i][0] + pts[j][0]) * cross;
    }
    let area = 0.5 * a2.abs();
    if area < 1e-12 {
        (0.0, 0.0)
    } else {
        (area, (cx_acc / (3.0 * a2)).abs())
    }
}

pub fn point_in_polygon_2d(px: f64, py: f64, poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let xi = poly[i][0];
        let yi = poly[i][1];
        let xj = poly[j][0];
        let yj = poly[j][1];
        let intersect = ((yi > py) != (yj > py))
            && (px < (xj - xi) * (py - yi) / (yj - yi + 1e-30) + xi);
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[derive(Debug, Clone)]
pub enum KernelPayload {
    Analytic,
    Occt(std::sync::Arc<crate::OcctShapeGuard>),
    TriMesh,
}

#[derive(Debug, Clone)]
pub struct SolidShape {
    pub payload: KernelPayload,
    pub part_name: String,
    pub csg: CsgNode,
    pub faces: Vec<BRepFace>,
    pub edges: Vec<BRepEdge>,
    pub pmi: Vec<PmiRecord>,
    pub exact_brep: bool,
    pub components: Vec<ComponentMeta>,
    pub mates: Vec<MateRecord>,
}

impl SolidShape {
    pub fn empty(name: impl Into<String>) -> Self {
        Self {
            payload: KernelPayload::Analytic,
            part_name: name.into(),
            csg: CsgNode::Empty,
            faces: Vec::new(),
            edges: Vec::new(),
            pmi: Vec::new(),
            exact_brep: true,
            components: Vec::new(),
            mates: Vec::new(),
        }
    }
}

fn mesh_contains(p: [f64; 3], bbox: &BBox3, triangles: &[[[f64; 3]; 3]]) -> bool {
    (0..3).all(|i| (bbox.min[i]..=bbox.max[i]).contains(&p[i]))
        && point_in_closed_mesh_ray_x(p, triangles)
}

fn closed_mesh_volume(triangles: &[[[f64; 3]; 3]]) -> f64 {
    signed_mesh_volume(triangles.iter().copied()).abs()
}

pub(crate) fn signed_mesh_volume(triangles: impl IntoIterator<Item = [[f64; 3]; 3]>) -> f64 {
    use cad_math::{cross3, dot3, sub3};

    let mut triangles = triangles.into_iter().peekable();
    let Some(&[origin, _, _]) = triangles.peek() else {
        return 0.0;
    };
    // The sum on a closed boundary is independent of the reference point.
    // A local origin avoids cancellation under large translations.
    triangles
        .map(|tri| {
            let [a, b, c] = tri.map(|p| sub3(p, origin));
            dot3(cross3(a, b), c)
        })
        .sum::<f64>()
        / 6.0
}

fn point_in_closed_mesh_ray_x(p: [f64; 3], triangles: &[[[f64; 3]; 3]]) -> bool {
    let mut crossings = 0usize;
    let dir = [1.0, 0.000137, 0.000211];
    for &[v0, v1, v2] in triangles {
        let e1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
        let e2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
        let h = [
            dir[1] * e2[2] - dir[2] * e2[1],
            dir[2] * e2[0] - dir[0] * e2[2],
            dir[0] * e2[1] - dir[1] * e2[0],
        ];
        let a = e1[0] * h[0] + e1[1] * h[1] + e1[2] * h[2];
        if a.abs() < 1e-12 {
            continue;
        }
        let f = 1.0 / a;
        let s = [p[0] - v0[0], p[1] - v0[1], p[2] - v0[2]];
        let u = f * (s[0] * h[0] + s[1] * h[1] + s[2] * h[2]);
        if u < 0.0 || u > 1.0 {
            continue;
        }
        let q = [
            s[1] * e1[2] - s[2] * e1[1],
            s[2] * e1[0] - s[0] * e1[2],
            s[0] * e1[1] - s[1] * e1[0],
        ];
        let v = f * (dir[0] * q[0] + dir[1] * q[1] + dir[2] * q[2]);
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        let t = f * (e2[0] * q[0] + e2[1] * q[1] + e2[2] * q[2]);
        if t > 1e-7 {
            crossings += 1;
        }
    }
    crossings % 2 == 1
}
