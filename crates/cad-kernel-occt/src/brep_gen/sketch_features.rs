use super::sweep_loft::{profile_frame_axes, sample_profile_segments};
use crate::ProfileFrame3D;
use crate::types::{ProfileSegment2D, chord_angle};

use super::{
    BRepEdge, BRepFace, CsgNode, CurveType, KernelPayload, Mat4, PROFILE_CHORD_TOL_MM, SketchPlane,
    SolidShape, Span, SurfaceType, cross, cross_norm, dot3, norm, ortho_basis, project_to_2d,
    signed_area_2d, sub, transform_preview, triangle_area, triangulate_polygon_2d,
};

pub fn extrude_polygon_shape(
    plane: SketchPlane,
    polygon_2d: &[[f64; 2]],
    offset_min: f64,
    offset_max: f64,
    span: Span,
) -> SolidShape {
    let mut poly = polygon_2d.to_vec();
    // Ensure 3D polygon winding is CCW around +plane.normal():
    // XY (+X x +Y = +Z) and YZ (+Y x +Z = +X) need signed_area > 0;
    // XZ (+X x +Z = -Y) needs signed_area < 0 so 3D loop is CCW around +Y.
    let want_positive = !matches!(plane, SketchPlane::Xz);
    let area_2d = signed_area_2d(&poly);
    if (want_positive && area_2d < 0.0) || (!want_positive && area_2d > 0.0) {
        poly.reverse();
    }
    let n = poly.len();
    if n < 3 {
        return SolidShape::empty("empty_extrude");
    }

    let n_plane = plane.normal();
    // Triangulate in a right-handed 2D basis matching +plane.normal()
    let tris_2d: Vec<[f64; 2]> = if matches!(plane, SketchPlane::Xz) {
        poly.iter().map(|&[x, z]| [-x, z]).collect()
    } else {
        poly.clone()
    };
    let tris = triangulate_polygon_2d(&tris_2d);
    let area = area_2d.abs();

    let mut bot_verts = Vec::with_capacity(n * 3);
    let mut bot_norms = Vec::with_capacity(n * 3);
    let mut top_verts = Vec::with_capacity(n * 3);
    let mut top_norms = Vec::with_capacity(n * 3);
    let mut bot_loop_3d = Vec::with_capacity(n);
    let mut top_loop_3d = Vec::with_capacity(n);
    let mut bot_center = [0.0; 3];
    let mut top_center = [0.0; 3];

    for &[u, v] in &poly {
        let pb = plane.to_3d(u, v, offset_min);
        let pt = plane.to_3d(u, v, offset_max);
        bot_verts.extend_from_slice(&pb);
        bot_norms.extend_from_slice(&[-n_plane[0], -n_plane[1], -n_plane[2]]);
        top_verts.extend_from_slice(&pt);
        top_norms.extend_from_slice(&n_plane);
        bot_loop_3d.push(pb);
        top_loop_3d.push(pt);
        for k in 0..3 {
            bot_center[k] += pb[k] / n as f64;
            top_center[k] += pt[k] / n as f64;
        }
    }

    let mut bot_indices = Vec::with_capacity(tris.len() * 3);
    let mut top_indices = Vec::with_capacity(tris.len() * 3);
    for [a, b, c] in tris {
        top_indices.extend_from_slice(&[a as u32, b as u32, c as u32]);
        bot_indices.extend_from_slice(&[a as u32, c as u32, b as u32]);
    }
    let mut bot_outer_rev = bot_loop_3d.clone();
    bot_outer_rev.reverse();

    let mut faces = vec![
        BRepFace {
            face_id: "extrude_cap_bot".to_string(),
            surface_type: SurfaceType::Plane,
            normal_hint: [-n_plane[0], -n_plane[1], -n_plane[2]],
            center_hint: bot_center,
            radius_hint: None,
            area_mm2: area,
            vertices: bot_verts,
            normals: bot_norms,
            indices: bot_indices,
            outer_loop: bot_outer_rev,
            top_loop: None,
            inner_loops: Vec::new(),
            provenance_tags: Vec::new(),
            exact_interface: true,
            component_id: None,
            ast_span: span,
        },
        BRepFace {
            face_id: "extrude_cap_top".to_string(),
            surface_type: SurfaceType::Plane,
            normal_hint: n_plane,
            center_hint: top_center,
            radius_hint: None,
            area_mm2: area,
            vertices: top_verts,
            normals: top_norms,
            indices: top_indices,
            outer_loop: top_loop_3d,
            top_loop: None,
            inner_loops: Vec::new(),
            provenance_tags: Vec::new(),
            exact_interface: true,
            component_id: None,
            ast_span: span,
        },
    ];

    let mut edges = Vec::new();
    let mut bot_loop_poly = Vec::with_capacity((n + 1) * 3);
    let mut top_loop_poly = Vec::with_capacity((n + 1) * 3);

    for i in 0..n {
        let j = (i + 1) % n;
        let pb0 = plane.to_3d(poly[i][0], poly[i][1], offset_min);
        let pb1 = plane.to_3d(poly[j][0], poly[j][1], offset_min);
        let pt0 = plane.to_3d(poly[i][0], poly[i][1], offset_max);
        let pt1 = plane.to_3d(poly[j][0], poly[j][1], offset_max);

        bot_loop_poly.extend_from_slice(&pb0);
        top_loop_poly.extend_from_slice(&pt0);

        let side_normal = cross_norm(sub(pb1, pb0), sub(pt0, pb0));
        let side_area = triangle_area(pb0, pb1, pt1) + triangle_area(pb0, pt1, pt0);
        let mut verts = Vec::with_capacity(12);
        let mut norms = Vec::with_capacity(12);
        for p in [pb0, pb1, pt1, pt0] {
            verts.extend_from_slice(&p);
            norms.extend_from_slice(&side_normal);
        }
        let center = [
            0.25 * (pb0[0] + pb1[0] + pt1[0] + pt0[0]),
            0.25 * (pb0[1] + pb1[1] + pt1[1] + pt0[1]),
            0.25 * (pb0[2] + pb1[2] + pt1[2] + pt0[2]),
        ];
        faces.push(BRepFace {
            face_id: format!("extrude_side_{i}"),
            surface_type: SurfaceType::Plane,
            normal_hint: side_normal,
            center_hint: center,
            radius_hint: None,
            area_mm2: side_area,
            vertices: verts,
            normals: norms,
            indices: vec![0, 1, 2, 0, 2, 3],
            outer_loop: vec![pb0, pb1, pt1, pt0],
            top_loop: None,
            inner_loops: Vec::new(),
            provenance_tags: Vec::new(),
            exact_interface: true,
            component_id: None,
            ast_span: span,
        });
    }

    let p0b = plane.to_3d(poly[0][0], poly[0][1], offset_min);
    let p0t = plane.to_3d(poly[0][0], poly[0][1], offset_max);
    bot_loop_poly.extend_from_slice(&p0b);
    top_loop_poly.extend_from_slice(&p0t);

    edges.push(BRepEdge {
        edge_id: "extrude_edge_bot".to_string(),
        curve_type: CurveType::Polyline,
        polyline: bot_loop_poly,
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });
    edges.push(BRepEdge {
        edge_id: "extrude_edge_top".to_string(),
        curve_type: CurveType::Polyline,
        polyline: top_loop_poly,
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });

    SolidShape {
        payload: KernelPayload::Analytic,
        part_name: "extrude".to_string(),
        csg: CsgNode::Prism {
            plane,
            polygon_2d: poly,
            offset_min,
            offset_max,
        },
        faces,
        edges,
        pmi: Vec::new(),
        exact_brep: true,
        components: Vec::new(),
        mates: Vec::new(),
    }
}

pub(crate) fn tag_sampled_extrude(
    solid: &mut SolidShape,
    polygon: &[[f64; 2]],
    curved_edges: &[bool],
) {
    let CsgNode::Prism { polygon_2d, .. } = &solid.csg else {
        return;
    };
    if curved_edges.len() != polygon_2d.len() || solid.faces.len() != curved_edges.len() + 2 {
        return;
    }
    let reversed = polygon_2d != polygon;
    solid.exact_brep = !curved_edges.contains(&true);
    for (i, face) in solid.faces[2..].iter_mut().enumerate() {
        if edge_is_curved(curved_edges, i, reversed) {
            face.exact_interface = false;
            face.set_discretization_deflection_mm(PROFILE_CHORD_TOL_MM);
        }
    }
}

fn edge_is_curved(curved: &[bool], i: usize, reversed: bool) -> bool {
    let n = curved.len();
    n > 0 && curved[if reversed { (2 * n - i - 2) % n } else { i }]
}

pub(crate) fn revolve_profile_shape(
    frame: ProfileFrame3D,
    segments: &[ProfileSegment2D],
    axis_origin: [f64; 3],
    axis_dir: [f64; 3],
    angle_deg: f64,
    span: Span,
) -> Result<SolidShape, String> {
    use cad_math::{add3, normalize3, scale3};
    if axis_origin.iter().any(|v| !v.is_finite())
        || !angle_deg.is_finite()
        || angle_deg == 0.0
        || angle_deg.abs() > 360.0
    {
        return Err(
            "profile revolve requires a finite axis origin and a nonzero angle in ±360 degrees"
                .into(),
        );
    }
    let axis =
        normalize3(axis_dir).map_err(|_| "profile revolve requires a finite nonzero axis")?;
    let (u, v, normal) = profile_frame_axes(&frame)?;
    if dot3(axis, normal).abs() > 1e-9
        || dot3(sub(axis_origin, frame.origin_mm), normal).abs() > 1e-7
    {
        return Err("analytic profile revolve requires an axis in the profile plane".into());
    }
    let mut radial = cross_norm(normal, axis);
    let (points, curved_edges) = sample_profile_segments(segments, PROFILE_CHORD_TOL_MM / 2.0)?;
    let mut profile: Vec<_> = points
        .into_iter()
        .map(|[x, y]| {
            let p = add3(
                sub(frame.origin_mm, axis_origin),
                add3(scale3(u, x), scale3(v, y)),
            );
            [dot3(p, radial), dot3(p, axis)]
        })
        .collect();
    let (min, max) = profile
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), p| {
            (min.min(p[0]), max.max(p[0]))
        });
    if min < -1e-7 && max > 1e-7 {
        return Err("analytic profile revolve requires the profile on one side of the axis".into());
    }
    if min.abs() > max.abs() {
        radial = scale3(radial, -1.0);
        for p in &mut profile {
            p[0] = -p[0];
        }
    }
    for p in &mut profile {
        if p[0].abs() <= 1e-7 {
            p[0] = 0.0;
        }
    }
    let tangent = cross(axis, radial);
    let placement = Mat4 {
        m: [
            [radial[0], tangent[0], axis[0], axis_origin[0]],
            [radial[1], tangent[1], axis[1], axis_origin[1]],
            [radial[2], tangent[2], axis[2], axis_origin[2]],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
    let radius = min.abs().max(max.abs());
    let angular_steps =
        (angle_deg.to_radians().abs() / chord_angle(radius, PROFILE_CHORD_TOL_MM / 2.0)).ceil();
    if !angular_steps.is_finite() || angular_steps > 8192.0 {
        return Err("profile revolve exceeds the angular sampling budget".into());
    }
    let z = [0.0, 0.0, 1.0];
    let placement = if angle_deg < 0.0 {
        placement.mul_mat(Mat4::rotate_axis(z, angle_deg.to_radians()))
    } else {
        placement
    };
    let mut solid = revolve_sampled_polygon(
        SketchPlane::Xz,
        &profile,
        z,
        angle_deg.abs(),
        span,
        &curved_edges,
        angular_steps.max(8.0) as usize,
    );
    solid.exact_brep = !curved_edges.contains(&true);
    if is_approx_identity(&placement) {
        Ok(solid)
    } else {
        Ok(transform_preview(&solid, placement))
    }
}

fn is_approx_identity(mat: &Mat4) -> bool {
    (0..4).all(|r| {
        (0..4).all(|c| {
            let expected = if r == c { 1.0 } else { 0.0 };
            (mat.m[r][c] - expected).abs() <= 1e-12
        })
    })
}

pub fn revolve_polygon_shape(
    plane: SketchPlane,
    polygon_2d: &[[f64; 2]],
    axis: [f64; 3],
    angle_deg: f64,
    span: Span,
) -> SolidShape {
    let steps = ((angle_deg.abs() / 360.0) * 32.0).ceil().max(8.0) as usize;
    revolve_sampled_polygon(plane, polygon_2d, axis, angle_deg, span, &[], steps)
}

fn revolve_sampled_polygon(
    plane: SketchPlane,
    polygon_2d: &[[f64; 2]],
    axis: [f64; 3],
    angle_deg: f64,
    span: Span,
    curved_edges: &[bool],
    segs: usize,
) -> SolidShape {
    let axis_len = norm(axis);
    let axis_dir = if axis_len > 1e-12 {
        [axis[0] / axis_len, axis[1] / axis_len, axis[2] / axis_len]
    } else {
        [0.0, 0.0, 1.0]
    };

    let mut poly = polygon_2d.to_vec();
    let n = poly.len();
    if n < 3 {
        return SolidShape::empty("empty_revolve");
    }
    // Orient the profile CCW in the (r, z) half-plane so e_theta × tangent points outward.
    let area_rz: f64 = (0..n)
        .map(|i| {
            let p0 = plane.to_3d(poly[i][0], poly[i][1], 0.0);
            let p1 = plane.to_3d(poly[(i + 1) % n][0], poly[(i + 1) % n][1], 0.0);
            let r0 = radial_dist_from_axis(p0, axis_dir);
            let z0 = dot3(p0, axis_dir);
            let r1 = radial_dist_from_axis(p1, axis_dir);
            let z1 = dot3(p1, axis_dir);
            r0 * z1 - r1 * z0
        })
        .sum();
    if area_rz < 0.0 {
        poly.reverse();
    }
    let full_epsilon = if curved_edges.is_empty() { 1e-3 } else { 1e-9 };
    let is_full_rev = (angle_deg.abs() - 360.0).abs() < full_epsilon;
    let total_rad = angle_deg.to_radians();

    let mut faces = Vec::new();
    let mut edges = Vec::new();

    for i in 0..n {
        let j = (i + 1) % n;
        let a3 = plane.to_3d(poly[i][0], poly[i][1], 0.0);
        let b3 = plane.to_3d(poly[j][0], poly[j][1], 0.0);
        let seg_len = norm(sub(b3, a3));
        if seg_len < 1e-6 {
            continue;
        }
        // Skip segments lying directly on the axis of revolution (zero swept area)
        let ra = radial_dist_from_axis(a3, axis_dir);
        let rb = radial_dist_from_axis(b3, axis_dir);
        if ra < 1e-5 && rb < 1e-5 {
            continue;
        }

        let mut verts = Vec::new();
        let mut norms = Vec::new();
        let mut indices = Vec::new();
        let mut ring_poly = Vec::new();
        let mut loop_a = Vec::new();
        let mut loop_b = Vec::new();

        for s in 0..=segs {
            let eff_s = if is_full_rev && s == segs { 0 } else { s };
            let t = total_rad * (eff_s as f64) / (segs as f64);
            let rot = Mat4::rotate_axis(axis_dir, t);
            let pa = rot.transform_point(a3);
            let pb = rot.transform_point(b3);
            let tangent = sub(pb, pa);
            let radial = cross(axis_dir, pa);
            let radial2 = cross(axis_dir, pb);
            let r_use = if norm(radial) > 1e-6 { radial } else { radial2 };
            let mut nrm = cross_norm(r_use, tangent);
            if total_rad < 0.0 {
                nrm = [-nrm[0], -nrm[1], -nrm[2]];
            }
            if nrm == [0.0, 0.0, 0.0] {
                nrm = axis_dir;
            }
            verts.extend_from_slice(&pa);
            norms.extend_from_slice(&nrm);
            verts.extend_from_slice(&pb);
            norms.extend_from_slice(&nrm);
            if s < segs {
                loop_a.push(pa);
                loop_b.push(pb);
            }
            if s % 2 == 0 || s == segs {
                ring_poly.extend_from_slice(&pb);
            }
        }
        for s in 0..segs as u32 {
            let v0 = 2 * s;
            let v1 = 2 * s + 1;
            let v2 = 2 * (s + 1);
            let v3 = 2 * (s + 1) + 1;
            if total_rad >= 0.0 {
                if ra < 1e-5 {
                    indices.extend_from_slice(&[v0, v3, v1]);
                } else if rb < 1e-5 {
                    indices.extend_from_slice(&[v0, v2, v3]);
                } else {
                    indices.extend_from_slice(&[v0, v2, v3, v0, v3, v1]);
                }
            } else if ra < 1e-5 {
                indices.extend_from_slice(&[v0, v1, v3]);
            } else if rb < 1e-5 {
                indices.extend_from_slice(&[v0, v3, v2]);
            } else {
                indices.extend_from_slice(&[v0, v3, v2, v0, v1, v3]);
            }
        }

        let axial_a = dot3(a3, axis_dir);
        let axial_b = dot3(b3, axis_dir);
        let is_planar_cap = (axial_a - axial_b).abs() < 1e-5;
        let surf_ty = if is_planar_cap {
            SurfaceType::Plane
        } else if (ra - rb).abs() < 1e-5 {
            SurfaceType::Cylinder
        } else {
            SurfaceType::Cone
        };
        let (outer_loop, top_loop, inner_loops) = if ra < 1e-5 {
            (loop_b.clone(), None, Vec::new())
        } else if rb < 1e-5 {
            (loop_a.clone(), None, Vec::new())
        } else if surf_ty == SurfaceType::Plane {
            // Annular planar step face: outer ring is larger radius, inner ring is smaller radius
            if ra >= rb {
                (loop_a.clone(), None, vec![loop_b.clone()])
            } else {
                (loop_b.clone(), None, vec![loop_a.clone()])
            }
        } else {
            (loop_a.clone(), Some(loop_b.clone()), Vec::new())
        };

        let mid_pt = [
            0.5 * (a3[0] + b3[0]),
            0.5 * (a3[1] + b3[1]),
            0.5 * (a3[2] + b3[2]),
        ];
        let axial_proj = dot3(mid_pt, axis_dir);
        let cap_normal = if is_planar_cap {
            let candidate = [norms[0], norms[1], norms[2]];
            if dot3(candidate, axis_dir) >= 0.0 {
                axis_dir
            } else {
                [-axis_dir[0], -axis_dir[1], -axis_dir[2]]
            }
        } else {
            axis_dir
        };

        let mut face = BRepFace {
            face_id: format!("revolve_face_{i}"),
            surface_type: surf_ty,
            normal_hint: cap_normal,
            center_hint: if is_planar_cap {
                mid_pt
            } else {
                [
                    axis_dir[0] * axial_proj,
                    axis_dir[1] * axial_proj,
                    axis_dir[2] * axial_proj,
                ]
            },
            radius_hint: Some(ra.max(rb)),
            area_mm2: seg_len * total_rad.abs() * 0.5 * (ra + rb),
            vertices: verts,
            normals: norms,
            indices,
            outer_loop,
            top_loop,
            inner_loops,
            provenance_tags: Vec::new(),
            exact_interface: true,
            component_id: None,
            ast_span: span,
        };
        if edge_is_curved(curved_edges, i, area_rz < 0.0) {
            face.exact_interface = false;
            face.set_discretization_deflection_mm(PROFILE_CHORD_TOL_MM);
        }
        faces.push(face);

        edges.push(BRepEdge {
            edge_id: format!("revolve_edge_{i}"),
            curve_type: CurveType::Circle,
            polyline: ring_poly,
            provenance_tags: Vec::new(),
            component_id: None,
            ast_span: span,
        });
    }

    if !is_full_rev && angle_deg.abs() > 1e-6 {
        let base_pts: Vec<[f64; 3]> = poly
            .iter()
            .map(|&[u, v]| plane.to_3d(u, v, 0.0))
            .collect();
        let mut c0 = [0.0; 3];
        for p in &base_pts {
            c0[0] += p[0] / n as f64;
            c0[1] += p[1] / n as f64;
            c0[2] += p[2] / n as f64;
        }
        let sweep_sign = total_rad.signum();
        let n_start_raw = cross(c0, axis_dir);
        let n_start = if norm(n_start_raw) > 1e-9 {
            let len = norm(n_start_raw);
            [
                sweep_sign * n_start_raw[0] / len,
                sweep_sign * n_start_raw[1] / len,
                sweep_sign * n_start_raw[2] / len,
            ]
        } else {
            plane.normal()
        };
        faces.push(make_revolve_cap_face(
            "revolve_cap_start",
            &base_pts,
            n_start,
            span,
        ));

        let rot_end = Mat4::rotate_axis(axis_dir, total_rad);
        let end_pts: Vec<[f64; 3]> = base_pts
            .iter()
            .map(|p| rot_end.transform_point(*p))
            .collect();
        let c_end = rot_end.transform_point(c0);
        let n_end_raw = cross(axis_dir, c_end);
        let n_end = if norm(n_end_raw) > 1e-9 {
            let len = norm(n_end_raw);
            [
                sweep_sign * n_end_raw[0] / len,
                sweep_sign * n_end_raw[1] / len,
                sweep_sign * n_end_raw[2] / len,
            ]
        } else {
            [-plane.normal()[0], -plane.normal()[1], -plane.normal()[2]]
        };
        faces.push(make_revolve_cap_face(
            "revolve_cap_end",
            &end_pts,
            n_end,
            span,
        ));
    }

    SolidShape {
        payload: KernelPayload::Analytic,
        part_name: "revolve".to_string(),
        csg: CsgNode::Revolve {
            plane,
            polygon_2d: poly,
            axis,
            angle_deg,
        },
        faces,
        edges,
        pmi: Vec::new(),
        exact_brep: true,
        components: Vec::new(),
        mates: Vec::new(),
    }
}

fn make_revolve_cap_face(
    id: &str,
    pts_3d: &[[f64; 3]],
    outward_normal: [f64; 3],
    span: Span,
) -> BRepFace {
    let mut center = [0.0; 3];
    for p in pts_3d {
        center[0] += p[0];
        center[1] += p[1];
        center[2] += p[2];
    }
    let count = pts_3d.len().max(1) as f64;
    center = [center[0] / count, center[1] / count, center[2] / count];
    let (u_ax, v_ax) = ortho_basis(outward_normal);
    let mut outer_3d = pts_3d.to_vec();
    let mut pts_2d: Vec<[f64; 2]> = outer_3d
        .iter()
        .map(|p| project_to_2d(*p, center, u_ax, v_ax))
        .collect();
    if signed_area_2d(&pts_2d) < 0.0 {
        pts_2d.reverse();
        outer_3d.reverse();
    }
    let tris = triangulate_polygon_2d(&pts_2d);
    let mut verts = Vec::with_capacity(outer_3d.len() * 3);
    let mut norms = Vec::with_capacity(outer_3d.len() * 3);
    for p in &outer_3d {
        verts.extend_from_slice(p);
        norms.extend_from_slice(&outward_normal);
    }
    let mut indices = Vec::with_capacity(tris.len() * 3);
    for [a, b, c] in tris {
        indices.extend_from_slice(&[a as u32, b as u32, c as u32]);
    }
    BRepFace {
        face_id: id.to_owned(),
        surface_type: SurfaceType::Plane,
        normal_hint: outward_normal,
        center_hint: center,
        radius_hint: None,
        area_mm2: signed_area_2d(&pts_2d).abs(),
        vertices: verts,
        normals: norms,
        indices,
        outer_loop: outer_3d,
        top_loop: None,
        inner_loops: Vec::new(),
        provenance_tags: Vec::new(),
        exact_interface: true,
        component_id: None,
        ast_span: span,
    }
}

fn radial_dist_from_axis(p: [f64; 3], axis: [f64; 3]) -> f64 {
    let axial = p[0] * axis[0] + p[1] * axis[1] + p[2] * axis[2];
    let rx = p[0] - axial * axis[0];
    let ry = p[1] - axial * axis[1];
    let rz = p[2] - axial * axis[2];
    (rx * rx + ry * ry + rz * rz).sqrt()
}
