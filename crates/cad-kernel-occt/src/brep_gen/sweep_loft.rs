use super::{
    BBox3, BRepEdge, BRepFace, CsgNode, CurveType, KernelPayload, Mat4, SketchPlane, SolidShape,
    Span, SurfaceType, cross, cross_norm, dot3, make_quad_face, norm, normalize_or, ortho_basis,
    point_in_polygon_2d, project_to_2d, retriangulate_face_in_place, scale3, signed_area_2d, sub,
    triangulate_polygon_2d,
};
use crate::ProfileFrame3D;
use crate::types::{ProfileLoop2D, ProfileSegment2D, SweepSpine3D};
use cad_math::{BSpline3D, CoordFrame3D};

/// Sweeps a closed 2D polygon along a 3D spine curve (`Polyline` or `BSplineInterpolate`).
pub fn sweep_profile_along_curve(
    profile_2d: &[[f64; 2]],
    spine: &SweepSpine3D,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, String> {
    let prof = orient_sweep_profile_ccw(profile_2d)?;
    match spine {
        SweepSpine3D::Polyline { points, closed } => {
            if points.iter().any(|p| p.iter().any(|v| !v.is_finite())) {
                return Err("sweep path contains non-finite coordinates".to_string());
            }
            if !*closed && !keep_normal {
                return sweep_profile_along_path(&prof, points, span);
            }
            sweep_polyline_with_options(&prof, points, *closed, keep_normal, span)
        }
        SweepSpine3D::BSplineInterpolate {
            points,
            closed,
            start_tangent,
            end_tangent,
            samples_per_span,
        } => {
            let bspline = BSpline3D::interpolate(points, *closed, *start_tangent, *end_tangent)
                .map_err(|err| format!("sweep B-spline interpolation failed: {err}"))?;
            let mut frames = bspline
                .sample_rmf_frames(*samples_per_span, None, keep_normal)
                .map_err(|err| format!("sweep frame generation failed: {err}"))?;
            let mut spine_poly = Vec::with_capacity(frames.len() * 3);
            for frame in &frames {
                spine_poly.extend_from_slice(&frame.origin);
            }
            if *closed {
                if !keep_normal && frames.len() > 2 {
                    align_closed_rmf_twist(&mut frames);
                }
                if frames.len() > 2
                    && norm(sub(frames.last().expect("non-empty frames").origin, frames[0].origin))
                        < 1e-6
                {
                    frames.pop();
                }
            }
            let rings: Vec<Vec<[f64; 3]>> = frames
                .iter()
                .map(|frame| ring_from_coord_frame(&prof, frame))
                .collect();
            let mut solid = build_ring_solid("sweep", &rings, *closed, span);
            solid.edges.push(BRepEdge {
                edge_id: "sweep_spine".to_string(),
                curve_type: CurveType::Bspline,
                polyline: spine_poly,
                provenance_tags: Vec::new(),
                component_id: None,
                ast_span: span,
            });
            Ok(solid)
        }
    }
}

fn orient_sweep_profile_ccw(profile_2d: &[[f64; 2]]) -> Result<Vec<[f64; 2]>, String> {
    if profile_2d
        .iter()
        .any(|&[u, v]| !u.is_finite() || !v.is_finite())
    {
        return Err("sweep profile contains non-finite coordinates".to_string());
    }
    let mut prof = profile_2d.to_vec();
    if prof.len() > 3 && prof.first() == prof.last() {
        prof.pop();
    }
    if prof.len() < 3 {
        return Err("sweep profile requires at least 3 vertices".to_string());
    }
    let area = signed_area_2d(&prof);
    if area.abs() < 1e-12 {
        return Err("sweep profile must have nonzero area".to_string());
    }
    if area < 0.0 {
        prof.reverse();
    }
    Ok(prof)
}

fn ring_from_axes(
    prof: &[[f64; 2]],
    origin: [f64; 3],
    x_axis: [f64; 3],
    y_axis: [f64; 3],
) -> Vec<[f64; 3]> {
    prof.iter()
        .map(|&[u, v]| {
            [
                origin[0] + u * x_axis[0] + v * y_axis[0],
                origin[1] + u * x_axis[1] + v * y_axis[1],
                origin[2] + u * x_axis[2] + v * y_axis[2],
            ]
        })
        .collect()
}

fn ring_from_coord_frame(prof: &[[f64; 2]], frame: &CoordFrame3D) -> Vec<[f64; 3]> {
    ring_from_axes(prof, frame.origin, frame.x_axis, frame.y_axis)
}

fn align_closed_rmf_twist(frames: &mut [CoordFrame3D]) {
    let n = frames.len();
    if n < 3 {
        return;
    }
    let first = frames[0];
    let last = frames[n - 1];
    let cos_t = dot3(last.x_axis, first.x_axis);
    let sin_t = dot3(last.x_axis, first.y_axis);
    let twist = sin_t.atan2(cos_t);
    if twist.abs() <= 1e-9 {
        return;
    }
    let denom = (n - 1) as f64;
    for (i, frame) in frames.iter_mut().enumerate().skip(1) {
        let angle = -twist * (i as f64 / denom);
        let (sin_a, cos_a) = angle.sin_cos();
        let x = frame.x_axis;
        let y = frame.y_axis;
        frame.x_axis = [
            cos_a * x[0] + sin_a * y[0],
            cos_a * x[1] + sin_a * y[1],
            cos_a * x[2] + sin_a * y[2],
        ];
        frame.y_axis = [
            -sin_a * x[0] + cos_a * y[0],
            -sin_a * x[1] + cos_a * y[1],
            -sin_a * x[2] + cos_a * y[2],
        ];
    }
}

fn sweep_polyline_with_options(
    prof: &[[f64; 2]],
    points: &[[f64; 3]],
    closed: bool,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, String> {
    let mut pts = points.to_vec();
    if closed && pts.len() > 2 && norm(sub(pts[pts.len() - 1], pts[0])) < 1e-6 {
        pts.pop();
    }
    let min_pts = if closed { 3 } else { 2 };
    if pts.len() < min_pts {
        return Err(if closed {
            "closed sweep path requires at least 3 distinct 3D points".to_string()
        } else {
            "sweep path requires at least 2 3D points".to_string()
        });
    }

    let n = pts.len();
    let t0_raw = sub(pts[1], pts[0]);
    if norm(t0_raw) < 1e-9 {
        return Err("sweep path contains duplicate consecutive points".to_string());
    }
    let t0 = normalize_or(t0_raw, [0.0, 0.0, 1.0]);
    let (x0, y0) = ortho_basis(t0);

    let mut rings: Vec<Vec<[f64; 3]>> = Vec::with_capacity(n);
    if keep_normal {
        for &p in &pts {
            rings.push(ring_from_axes(prof, p, x0, y0));
        }
    } else {
        // Closed polyline with parallel transport
        let mut cur_n = x0;
        let mut cur_b = y0;
        let mut prev_t = t0;
        let mut frames: Vec<CoordFrame3D> = Vec::with_capacity(n + 1);
        for i in 0..n {
            let p_prev = pts[(i + n - 1) % n];
            let p_curr = pts[i];
            let p_next = pts[(i + 1) % n];
            let t_in = normalize_or(sub(p_curr, p_prev), prev_t);
            let t_out = normalize_or(sub(p_next, p_curr), t_in);
            if i > 0 {
                let (rn, rb) = parallel_transport_frame(prev_t, t_in, cur_n, cur_b);
                cur_n = rn;
                cur_b = rb;
                prev_t = t_in;
            }
            let bis = normalize_or(
                [
                    t_in[0] + t_out[0],
                    t_in[1] + t_out[1],
                    t_in[2] + t_out[2],
                ],
                t_in,
            );
            let n_proj = normalize_or(sub(cur_n, scale3(bis, dot3(cur_n, bis))), cur_n);
            let b_proj = cross_norm(bis, n_proj);
            frames.push(CoordFrame3D {
                origin: p_curr,
                x_axis: n_proj,
                y_axis: b_proj,
                z_axis: bis,
            });
        }
        // Close transport loop to eliminate seam twist if any
        let (rn, rb) = parallel_transport_frame(prev_t, t0, cur_n, cur_b);
        let bis0 = frames[0].z_axis;
        let n_end = normalize_or(sub(rn, scale3(bis0, dot3(rn, bis0))), rn);
        let b_end = cross_norm(bis0, n_end);
        let _ = rb;
        frames.push(CoordFrame3D {
            origin: pts[0],
            x_axis: n_end,
            y_axis: b_end,
            z_axis: bis0,
        });
        align_closed_rmf_twist(&mut frames);
        frames.pop();
        for frame in &frames {
            rings.push(ring_from_coord_frame(prof, frame));
        }
    }

    let mut solid = build_ring_solid("sweep", &rings, closed, span);
    let mut path_poly = Vec::with_capacity((n + usize::from(closed)) * 3);
    for p in &pts {
        path_poly.extend_from_slice(p);
    }
    if closed {
        path_poly.extend_from_slice(&pts[0]);
    }
    solid.edges.push(BRepEdge {
        edge_id: "sweep_spine".to_string(),
        curve_type: CurveType::Polyline,
        polyline: path_poly,
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });
    Ok(solid)
}

/// Sweeps a closed 2D profile along a 3D polyline path via parallel-transport frames.
pub fn sweep_profile_along_path(
    profile_2d: &[[f64; 2]],
    path_3d: &[[f64; 3]],
    span: Span,
) -> Result<SolidShape, String> {
    if path_3d.len() < 2 {
        return Err("sweep path requires at least 2 3D points".to_string());
    }
    let mut prof = profile_2d.to_vec();
    if prof.len() < 3 {
        return Err("sweep profile requires at least 3 vertices".to_string());
    }
    if signed_area_2d(&prof) < 0.0 {
        prof.reverse();
    }

    let k = path_3d.len();
    let mut rings: Vec<Vec<[f64; 3]>> = Vec::with_capacity(k);

    let t0 = normalize_or(sub(path_3d[1], path_3d[0]), [0.0, 0.0, 1.0]);
    let (mut cur_n, mut cur_b) = ortho_basis(t0);
    let mut prev_t = t0;

    for i in 0..k {
        let tangent = if i == 0 {
            t0
        } else if i == k - 1 {
            normalize_or(sub(path_3d[k - 1], path_3d[k - 2]), prev_t)
        } else {
            let t_in = normalize_or(sub(path_3d[i], path_3d[i - 1]), prev_t);
            let t_out = normalize_or(sub(path_3d[i + 1], path_3d[i]), t_in);
            let (rn, rb) = parallel_transport_frame(prev_t, t_in, cur_n, cur_b);
            cur_n = rn;
            cur_b = rb;
            prev_t = t_in;
            let bis = [
                t_in[0] + t_out[0],
                t_in[1] + t_out[1],
                t_in[2] + t_out[2],
            ];
            normalize_or(bis, t_in)
        };
        if i == k - 1 && i > 0 {
            let (rn, rb) = parallel_transport_frame(prev_t, tangent, cur_n, cur_b);
            cur_n = rn;
            cur_b = rb;
        }
        // Project (cur_n, cur_b) onto station plane perpendicular to `tangent`
        let n_proj = normalize_or(
            sub(cur_n, scale3(tangent, dot3(cur_n, tangent))),
            cur_n,
        );
        let b_proj = cross_norm(tangent, n_proj);
        let p = path_3d[i];
        let ring: Vec<[f64; 3]> = prof
            .iter()
            .map(|&[u, v]| {
                [
                    p[0] + u * n_proj[0] + v * b_proj[0],
                    p[1] + u * n_proj[1] + v * b_proj[1],
                    p[2] + u * n_proj[2] + v * b_proj[2],
                ]
            })
            .collect();
        rings.push(ring);
    }

    let mut solid = build_lofted_ring_solid("sweep", &rings, &prof, span);
    // Add center sweep path as topological reference edge
    let mut path_poly = Vec::with_capacity(k * 3);
    for p in path_3d {
        path_poly.extend_from_slice(p);
    }
    solid.edges.push(BRepEdge {
        edge_id: "sweep_spine".to_string(),
        curve_type: CurveType::Polyline,
        polyline: path_poly,
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });
    Ok(solid)
}

/// Build a closed watertight analytic solid by skinning an ordered stack of 3D closed rings.
/// Every ring must have at least 3 vertices and all rings must have identical vertex count.
pub fn loft_rings_shape(
    name: &str,
    rings: &[Vec<[f64; 3]>],
    closed_loop: bool,
    span: Span,
) -> Result<SolidShape, String> {
    let min_rings = if closed_loop { 3 } else { 2 };
    if rings.len() < min_rings {
        return Err(format!("loft_rings requires at least {min_rings} rings"));
    }
    let m = rings[0].len();
    if m < 3 {
        return Err("loft_rings requires at least 3 vertices per ring".to_string());
    }
    for (idx, ring) in rings.iter().enumerate() {
        if ring.len() != m {
            return Err(format!(
                "loft_rings ring {idx} vertex count {} does not match expected {m}",
                ring.len()
            ));
        }
        if ring.iter().any(|p| p.iter().any(|v| !v.is_finite())) {
            return Err(format!(
                "loft_rings ring {idx} contains non-finite coordinates"
            ));
        }
    }

    let mut oriented = rings.to_vec();
    let n0_raw = ring_polygon_normal_raw(&oriented[0]);
    let n0_len = norm(n0_raw);
    if n0_len <= 1e-12 {
        return Err("loft_rings ring 0 has degenerate (zero) area".to_string());
    }
    let n0 = scale3(n0_raw, 1.0 / n0_len);
    let c0 = avg_pts(&oriented[0]);
    let c1 = avg_pts(&oriented[1]);
    let dir = sub(c1, c0);
    if dot3(dir, n0) < 0.0 {
        for r in &mut oriented {
            r.reverse();
        }
    }

    Ok(build_ring_solid(name, &oriented, closed_loop, span))
}

/// Lofts 2 or more closed 2D sketch sections into a watertight manifold solid.
pub fn loft_sections_shape(
    sections: &[(Vec<[f64; 2]>, SketchPlane, f64)],
    span: Span,
) -> Result<SolidShape, String> {
    if sections.len() < 2 {
        return Err("loft requires at least 2 sketch sections".to_string());
    }
    let m = 32usize;
    let mut rings: Vec<Vec<[f64; 3]>> = Vec::with_capacity(sections.len());
    let mut ref_2d = Vec::new();

    for (idx, (poly, plane, offset)) in sections.iter().enumerate() {
        let mut p2 = poly.clone();
        if p2.len() < 3 {
            return Err(format!("loft section {idx} has fewer than 3 vertices"));
        }
        let want_positive = !matches!(plane, SketchPlane::Xz);
        let area = signed_area_2d(&p2);
        if (want_positive && area < 0.0) || (!want_positive && area > 0.0) {
            p2.reverse();
        }
        let resampled = resample_polygon_2d(&p2, m);
        if idx == 0 {
            ref_2d = resampled.clone();
        }
        let ring3: Vec<[f64; 3]> = resampled
            .iter()
            .map(|&[u, v]| plane.to_3d(u, v, *offset))
            .collect();
        rings.push(ring3);
    }

    // Ensure rings progress along the first cap normal; if reversed, reverse ring list
    if rings.len() >= 2 {
        let c0 = avg_pts(&rings[0]);
        let c1 = avg_pts(&rings[rings.len() - 1]);
        let n0 = sections[0].1.normal();
        let d = sub(c1, c0);
        if dot3(d, n0) < 0.0 {
            rings.reverse();
        }
    }

    if ref_2d.len() != m {
        ref_2d = resample_polygon_2d(&sections[0].0, m);
    }
    Ok(build_lofted_ring_solid("loft", &rings, &ref_2d, span))
}

fn build_lofted_ring_solid(
    name: &str,
    rings: &[Vec<[f64; 3]>],
    cap_2d: &[[f64; 2]],
    span: Span,
) -> SolidShape {
    let _ = cap_2d;
    build_ring_solid(name, rings, false, span)
}

fn build_ring_solid(
    name: &str,
    rings: &[Vec<[f64; 3]>],
    closed_loop: bool,
    span: Span,
) -> SolidShape {
    let k = rings.len();
    let m = rings[0].len();
    let mut faces = Vec::new();
    let mut edges = Vec::new();
    let mut all_tris: Vec<[[f64; 3]; 3]> = Vec::new();
    let mut bbox = BBox3::empty();

    if !closed_loop {
        // Start cap (rings[0], normal = -ring_normal) and end cap (rings[k-1], normal = +ring_normal)
        let first_ring = &rings[0];
        let last_ring = &rings[k - 1];
        let n_start = scale3(ring_polygon_normal(first_ring), -1.0);
        let n_end = ring_polygon_normal(last_ring);

        let cap0 = make_ring_cap_face(&format!("{name}_cap_start"), first_ring, n_start, true, span);
        let cap1 = make_ring_cap_face(&format!("{name}_cap_end"), last_ring, n_end, false, span);
        collect_face_tris(&cap0, &mut all_tris, &mut bbox);
        collect_face_tris(&cap1, &mut all_tris, &mut bbox);
        faces.push(cap0);
        faces.push(cap1);
    }

    let seg_count = if closed_loop { k } else { k - 1 };
    for seg in 0..seg_count {
        let r0 = &rings[seg];
        let r1 = &rings[(seg + 1) % k];
        for i in 0..m {
            let j = (i + 1) % m;
            let nrm = cross_norm(sub(r0[j], r0[i]), sub(r1[i], r0[i]));
            let f = make_quad_face(
                &format!("{name}_side_{seg}_{i}"),
                [r0[i], r0[j], r1[j], r1[i]],
                nrm,
                span,
            );
            collect_face_tris(&f, &mut all_tris, &mut bbox);
            faces.push(f);
        }
    }

    for (ri, ring) in rings.iter().enumerate() {
        let mut poly = Vec::with_capacity((m + 1) * 3);
        for p in ring {
            poly.extend_from_slice(p);
        }
        poly.extend_from_slice(&ring[0]);
        edges.push(BRepEdge {
            edge_id: format!("{name}_ring_{ri}"),
            curve_type: CurveType::Polyline,
            polyline: poly,
            provenance_tags: Vec::new(),
            component_id: None,
            ast_span: span,
        });
    }

    SolidShape {
        payload: KernelPayload::Analytic,
        part_name: name.to_string(),
        csg: CsgNode::Mesh {
            bbox,
            triangles: all_tris,
            closed: true,
        },
        faces,
        edges,
        pmi: Vec::new(),
        exact_brep: false,
        components: Vec::new(),
        mates: Vec::new(),
    }
}

fn make_ring_cap_face(
    id: &str,
    ring_3d: &[[f64; 3]],
    normal: [f64; 3],
    reverse: bool,
    span: Span,
) -> BRepFace {
    let m = ring_3d.len();
    let center = avg_pts(ring_3d);
    let (u_ax, v_ax) = ortho_basis(normal);
    let mut outer_3d = ring_3d.to_vec();
    let mut pts_2d: Vec<[f64; 2]> = outer_3d
        .iter()
        .map(|p| project_to_2d(*p, center, u_ax, v_ax))
        .collect();
    if signed_area_2d(&pts_2d) < 0.0 {
        pts_2d.reverse();
        outer_3d.reverse();
    }
    let tris = triangulate_polygon_2d(&pts_2d);
    let mut verts = Vec::with_capacity(m * 3);
    let mut norms = Vec::with_capacity(m * 3);
    for p in &outer_3d {
        verts.extend_from_slice(p);
        norms.extend_from_slice(&normal);
    }
    let mut indices = Vec::with_capacity(tris.len() * 3);
    for [a, b, c] in tris {
        indices.extend_from_slice(&[a as u32, b as u32, c as u32]);
    }
    let _ = reverse;
    BRepFace {
        face_id: id.to_string(),
        surface_type: SurfaceType::Plane,
        normal_hint: normal,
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

fn resample_polygon_2d(poly: &[[f64; 2]], target_n: usize) -> Vec<[f64; 2]> {
    let n = poly.len();
    if n == 0 {
        return Vec::new();
    }
    let mut cum = Vec::with_capacity(n + 1);
    cum.push(0.0);
    let mut total = 0.0;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        total += (b[0] - a[0]).hypot(b[1] - a[1]);
        cum.push(total);
    }
    if total < 1e-9 {
        return vec![poly[0]; target_n];
    }
    let mut out = Vec::with_capacity(target_n);
    for k in 0..target_n {
        let s = total * (k as f64) / (target_n as f64);
        let mut seg = 0usize;
        while seg + 1 < n && cum[seg + 1] < s {
            seg += 1;
        }
        let seg_len = (cum[seg + 1] - cum[seg]).max(1e-12);
        let t = ((s - cum[seg]) / seg_len).clamp(0.0, 1.0);
        let a = poly[seg];
        let b = poly[(seg + 1) % n];
        out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
    }
    out
}

fn collect_face_tris(f: &BRepFace, tris: &mut Vec<[[f64; 3]; 3]>, bbox: &mut BBox3) {
    for tri in f.indices.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let p0 = [f.vertices[i0 * 3], f.vertices[i0 * 3 + 1], f.vertices[i0 * 3 + 2]];
        let p1 = [f.vertices[i1 * 3], f.vertices[i1 * 3 + 1], f.vertices[i1 * 3 + 2]];
        let p2 = [f.vertices[i2 * 3], f.vertices[i2 * 3 + 1], f.vertices[i2 * 3 + 2]];
        bbox.expand_point(p0);
        bbox.expand_point(p1);
        bbox.expand_point(p2);
        tris.push([p0, p1, p2]);
    }
}

fn ring_polygon_normal_raw(ring: &[[f64; 3]]) -> [f64; 3] {
    let c = avg_pts(ring);
    let mut sum = [0.0; 3];
    for i in 0..ring.len() {
        let a = sub(ring[i], c);
        let b = sub(ring[(i + 1) % ring.len()], c);
        let cr = cross(a, b);
        sum[0] += cr[0];
        sum[1] += cr[1];
        sum[2] += cr[2];
    }
    sum
}

fn ring_polygon_normal(ring: &[[f64; 3]]) -> [f64; 3] {
    normalize_or(ring_polygon_normal_raw(ring), [0.0, 0.0, 1.0])
}

fn avg_pts(pts: &[[f64; 3]]) -> [f64; 3] {
    if pts.is_empty() {
        return [0.0, 0.0, 0.0];
    }
    let mut s = [0.0; 3];
    for p in pts {
        s[0] += p[0];
        s[1] += p[1];
        s[2] += p[2];
    }
    [
        s[0] / pts.len() as f64,
        s[1] / pts.len() as f64,
        s[2] / pts.len() as f64,
    ]
}

fn parallel_transport_frame(
    t_prev: [f64; 3],
    t_next: [f64; 3],
    n_prev: [f64; 3],
    b_prev: [f64; 3],
) -> ([f64; 3], [f64; 3]) {
    let axis = cross(t_prev, t_next);
    let sin_a = norm(axis);
    if sin_a < 1e-7 {
        return (n_prev, b_prev);
    }
    let cos_a = dot3(t_prev, t_next).clamp(-1.0, 1.0);
    let ang = sin_a.atan2(cos_a);
    let rot = Mat4::rotate_axis(axis, ang);
    let n_next = rot.transform_dir(n_prev);
    let b_next = cross_norm(t_next, n_next);
    (n_next, b_next)
}

fn sample_arc_2d(start: [f64; 2], mid: [f64; 2], end: [f64; 2], steps: usize) -> Vec<[f64; 2]> {
    let ax = start[0];
    let ay = start[1];
    let bx = mid[0];
    let by = mid[1];
    let cx = end[0];
    let cy = end[1];
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d.abs() < 1e-12 {
        return vec![start, mid];
    }
    let a2 = ax * ax + ay * ay;
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    let r = (ax - ux).hypot(ay - uy);
    if !r.is_finite() || r < 1e-9 {
        return vec![start, mid];
    }
    let a0 = (ay - uy).atan2(ax - ux);
    let am = (by - uy).atan2(bx - ux);
    let a1 = (cy - uy).atan2(cx - ux);
    let norm_pos = |a: f64| a.rem_euclid(std::f64::consts::TAU);
    let d_am = norm_pos(am - a0);
    let d_a1 = norm_pos(a1 - a0);
    let sweep = if d_am <= d_a1 {
        d_a1
    } else {
        d_a1 - std::f64::consts::TAU
    };
    let mut out = Vec::with_capacity(steps);
    out.push(start);
    for k in 1..steps {
        let t = (k as f64) / (steps as f64);
        let ang = a0 + t * sweep;
        out.push([ux + r * ang.cos(), uy + r * ang.sin()]);
    }
    out
}

fn sample_profile_loop_2d(loop_spec: &ProfileLoop2D) -> Result<Vec<[f64; 2]>, String> {
    let mut pts = if loop_spec.polygon_2d.len() >= 3 {
        loop_spec.polygon_2d.clone()
    } else if !loop_spec.segments.is_empty() {
        let mut sampled = Vec::new();
        for seg in &loop_spec.segments {
            match *seg {
                ProfileSegment2D::Line { start, .. } => sampled.push(start),
                ProfileSegment2D::Arc { start, mid, end } => {
                    sampled.extend(sample_arc_2d(start, mid, end, 16));
                }
                ProfileSegment2D::Circle {
                    center,
                    radius,
                    ccw,
                } => {
                    if loop_spec.segments.len() != 1 {
                        return Err(
                            "full circle must appear as the sole segment of its profile loop"
                                .to_string(),
                        );
                    }
                    if !radius.is_finite() || radius <= 1e-7 {
                        return Err("circle profile radius must be finite and > 1e-7 mm".to_string());
                    }
                    let sign = if ccw { 1.0 } else { -1.0 };
                    for k in 0..32 {
                        let ang = sign * std::f64::consts::TAU * (k as f64) / 32.0;
                        sampled.push([
                            center[0] + radius * ang.cos(),
                            center[1] + radius * ang.sin(),
                        ]);
                    }
                }
            }
        }
        sampled
    } else {
        return Err("profile loop has neither polygon vertices nor curve segments".to_string());
    };
    if pts
        .iter()
        .any(|&[u, v]| !u.is_finite() || !v.is_finite())
    {
        return Err("profile loop contains non-finite coordinates".to_string());
    }
    if pts.len() > 3
        && let (Some(first), Some(last)) = (pts.first(), pts.last())
        && (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-9
    {
        pts.pop();
    }
    if pts.len() < 3 {
        return Err("profile loop requires at least 3 vertices".to_string());
    }
    let area = signed_area_2d(&pts);
    if !area.is_finite() || area.abs() < 1e-9 {
        return Err("profile loop has zero enclosed area".to_string());
    }
    if area < 0.0 {
        pts.reverse();
    }
    Ok(pts)
}

fn validate_single_outer_loops(
    loops: &[ProfileLoop2D],
) -> Result<(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>), String> {
    let outer_count = loops.iter().filter(|l| l.is_outer).count();
    if outer_count != 1 {
        return Err(format!(
            "multi-loop sweep/loft requires exactly 1 outer loop per section (got {outer_count}; multi-island outer loops are unsupported)"
        ));
    }
    let mut outer_poly: Option<Vec<[f64; 2]>> = None;
    let mut hole_polys: Vec<Vec<[f64; 2]>> = Vec::new();
    for lp in loops {
        let poly = sample_profile_loop_2d(lp)?;
        if lp.is_outer {
            outer_poly = Some(poly);
        } else {
            hole_polys.push(poly);
        }
    }
    let outer_poly = outer_poly.ok_or_else(|| "missing outer loop".to_string())?;
    let outer_area = signed_area_2d(&outer_poly).abs();
    for (hi, hole) in hole_polys.iter().enumerate() {
        let hole_area = signed_area_2d(hole).abs();
        if hole_area >= outer_area {
            return Err(format!(
                "inner hole loop {hi} area ({hole_area}) must be smaller than outer loop area ({outer_area})"
            ));
        }
        let all_vertices_inside = hole
            .iter()
            .all(|&[u, v]| point_in_polygon_2d(u, v, &outer_poly));
        let all_midpoints_inside = (0..hole.len()).all(|i| {
            let a = hole[i];
            let b = hole[(i + 1) % hole.len()];
            point_in_polygon_2d(0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), &outer_poly)
        });
        let crosses_outer = (0..hole.len()).any(|i| {
            let ha = hole[i];
            let hb = hole[(i + 1) % hole.len()];
            (0..outer_poly.len()).any(|j| {
                let oa = outer_poly[j];
                let ob = outer_poly[(j + 1) % outer_poly.len()];
                segments_properly_intersect_2d(ha, hb, oa, ob)
            })
        });
        if !all_vertices_inside || !all_midpoints_inside || crosses_outer {
            return Err(format!(
                "inner hole loop {hi} must lie inside the outer loop"
            ));
        }
    }
    Ok((outer_poly, hole_polys))
}

fn segments_properly_intersect_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| -> f64 {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    const EPS: f64 = 1e-9;
    ((o1 > EPS && o2 < -EPS) || (o1 < -EPS && o2 > EPS))
        && ((o3 > EPS && o4 < -EPS) || (o3 < -EPS && o4 > EPS))
}

fn profile_frame_axes(frame: &ProfileFrame3D) -> Result<([f64; 3], [f64; 3], [f64; 3]), String> {
    if frame.origin_mm.iter().any(|v| !v.is_finite())
        || frame.normal.iter().any(|v| !v.is_finite())
        || frame.x_dir.iter().any(|v| !v.is_finite())
    {
        return Err("profile frame contains non-finite values".to_string());
    }
    let nz = norm(frame.normal);
    if nz <= 1e-12 {
        return Err("profile frame normal must be non-zero".to_string());
    }
    let z = scale3(frame.normal, 1.0 / nz);
    let x_proj = sub(frame.x_dir, scale3(z, dot3(frame.x_dir, z)));
    let nx = norm(x_proj);
    if nx <= 1e-12 {
        return Err("profile frame x_dir must not be parallel to normal".to_string());
    }
    let x = scale3(x_proj, 1.0 / nx);
    let y = cross_norm(z, x);
    Ok((x, y, z))
}

fn sweep_stations_for_polyline(
    frame: &ProfileFrame3D,
    points: &[[f64; 3]],
    closed: bool,
    keep_normal: bool,
) -> Result<(Vec<CoordFrame3D>, Vec<[f64; 3]>, bool), String> {
    if points.iter().any(|p| p.iter().any(|v| !v.is_finite())) {
        return Err("sweep path contains non-finite coordinates".to_string());
    }
    let mut pts = points.to_vec();
    if closed && pts.len() > 2 && norm(sub(pts[pts.len() - 1], pts[0])) < 1e-6 {
        pts.pop();
    }
    let min_pts = if closed { 3 } else { 2 };
    if pts.len() < min_pts {
        return Err("sweep path has too few distinct points".to_string());
    }
    for i in 1..pts.len() {
        if norm(sub(pts[i], pts[i - 1])) < 1e-9 {
            return Err("sweep path contains duplicate consecutive points".to_string());
        }
    }
    if !closed && pts.len() > 2 && norm(sub(pts[pts.len() - 1], pts[0])) < 1e-9 {
        return Err("open sweep path cannot close back onto its start point".to_string());
    }
    let (x0, y0, n0) = profile_frame_axes(frame)?;
    let n = pts.len();
    let mut frames = Vec::with_capacity(n);
    if keep_normal {
        for &p in &pts {
            frames.push(CoordFrame3D {
                origin: p,
                x_axis: x0,
                y_axis: y0,
                z_axis: n0,
            });
        }
    } else if !closed {
        let t0 = normalize_or(sub(pts[1], pts[0]), n0);
        let mut cur_n = x0;
        let mut cur_b = y0;
        let mut prev_t = t0;
        for i in 0..n {
            let tangent = if i == 0 {
                t0
            } else if i == n - 1 {
                normalize_or(sub(pts[n - 1], pts[n - 2]), prev_t)
            } else {
                let t_in = normalize_or(sub(pts[i], pts[i - 1]), prev_t);
                let t_out = normalize_or(sub(pts[i + 1], pts[i]), t_in);
                let (rn, rb) = parallel_transport_frame(prev_t, t_in, cur_n, cur_b);
                cur_n = rn;
                cur_b = rb;
                prev_t = t_in;
                normalize_or(
                    [t_in[0] + t_out[0], t_in[1] + t_out[1], t_in[2] + t_out[2]],
                    t_in,
                )
            };
            if i == n - 1 && i > 0 {
                let (rn, rb) = parallel_transport_frame(prev_t, tangent, cur_n, cur_b);
                cur_n = rn;
                cur_b = rb;
            }
            let n_proj = normalize_or(
                sub(cur_n, scale3(tangent, dot3(cur_n, tangent))),
                cur_n,
            );
            let b_proj = cross_norm(tangent, n_proj);
            frames.push(CoordFrame3D {
                origin: pts[i],
                x_axis: n_proj,
                y_axis: b_proj,
                z_axis: tangent,
            });
        }
    } else {
        let t0 = normalize_or(sub(pts[1], pts[0]), n0);
        let mut cur_n = x0;
        let mut cur_b = y0;
        let mut prev_t = t0;
        for i in 0..n {
            let p_prev = pts[(i + n - 1) % n];
            let p_curr = pts[i];
            let p_next = pts[(i + 1) % n];
            let t_in = normalize_or(sub(p_curr, p_prev), prev_t);
            let t_out = normalize_or(sub(p_next, p_curr), t_in);
            if i > 0 {
                let (rn, rb) = parallel_transport_frame(prev_t, t_in, cur_n, cur_b);
                cur_n = rn;
                cur_b = rb;
                prev_t = t_in;
            }
            let bis = normalize_or(
                [t_in[0] + t_out[0], t_in[1] + t_out[1], t_in[2] + t_out[2]],
                t_in,
            );
            let n_proj = normalize_or(sub(cur_n, scale3(bis, dot3(cur_n, bis))), cur_n);
            let b_proj = cross_norm(bis, n_proj);
            frames.push(CoordFrame3D {
                origin: p_curr,
                x_axis: n_proj,
                y_axis: b_proj,
                z_axis: bis,
            });
        }
        let (rn, _) = parallel_transport_frame(prev_t, t0, cur_n, cur_b);
        let bis0 = frames[0].z_axis;
        let n_end = normalize_or(sub(rn, scale3(bis0, dot3(rn, bis0))), rn);
        let b_end = cross_norm(bis0, n_end);
        frames.push(CoordFrame3D {
            origin: pts[0],
            x_axis: n_end,
            y_axis: b_end,
            z_axis: bis0,
        });
        align_closed_rmf_twist(&mut frames);
        frames.pop();
    }
    Ok((frames, pts, closed))
}

fn build_multi_loop_ring_solid(
    name: &str,
    outer_rings: &[Vec<[f64; 3]>],
    hole_rings_list: &[Vec<Vec<[f64; 3]>>],
    closed_loop: bool,
    span: Span,
) -> Result<SolidShape, String> {
    let k = outer_rings.len();
    if k < 2 {
        return Err("multi-loop sweep/loft requires at least 2 stations".to_string());
    }
    let m_out = outer_rings[0].len();
    let mut faces = Vec::new();
    let mut edges = Vec::new();
    let mut all_tris: Vec<[[f64; 3]; 3]> = Vec::new();
    let mut bbox = BBox3::empty();

    if !closed_loop {
        let first_outer = &outer_rings[0];
        let last_outer = &outer_rings[k - 1];
        let n_start = scale3(ring_polygon_normal(first_outer), -1.0);
        let n_end = ring_polygon_normal(last_outer);

        let start_holes: Vec<Vec<[f64; 3]>> =
            hole_rings_list.iter().map(|hr| hr[0].clone()).collect();
        let end_holes: Vec<Vec<[f64; 3]>> =
            hole_rings_list.iter().map(|hr| hr[k - 1].clone()).collect();

        let cap0 = make_annular_cap_face(
            &format!("{name}_cap_start"),
            first_outer,
            &start_holes,
            n_start,
            span,
        );
        let cap1 = make_annular_cap_face(
            &format!("{name}_cap_end"),
            last_outer,
            &end_holes,
            n_end,
            span,
        );
        collect_face_tris(&cap0, &mut all_tris, &mut bbox);
        collect_face_tris(&cap1, &mut all_tris, &mut bbox);
        faces.push(cap0);
        faces.push(cap1);
    }

    let seg_count = if closed_loop { k } else { k - 1 };
    for seg in 0..seg_count {
        let r0 = &outer_rings[seg];
        let r1 = &outer_rings[(seg + 1) % k];
        for i in 0..m_out {
            let j = (i + 1) % m_out;
            let nrm = cross_norm(sub(r0[j], r0[i]), sub(r1[i], r0[i]));
            let f = make_quad_face(
                &format!("{name}_outer_side_{seg}_{i}"),
                [r0[i], r0[j], r1[j], r1[i]],
                nrm,
                span,
            );
            collect_face_tris(&f, &mut all_tris, &mut bbox);
            faces.push(f);
        }
    }

    for (hi, hole_rings) in hole_rings_list.iter().enumerate() {
        let m_h = hole_rings[0].len();
        for seg in 0..seg_count {
            let r0 = &hole_rings[seg];
            let r1 = &hole_rings[(seg + 1) % k];
            for i in 0..m_h {
                let j = (i + 1) % m_h;
                // Inward normals pointing into the hole cavity
                let nrm = cross_norm(sub(r0[i], r0[j]), sub(r1[j], r0[j]));
                let f = make_quad_face(
                    &format!("{name}_hole{hi}_side_{seg}_{i}"),
                    [r0[j], r0[i], r1[i], r1[j]],
                    nrm,
                    span,
                );
                collect_face_tris(&f, &mut all_tris, &mut bbox);
                faces.push(f);
            }
        }
    }

    for (ri, ring) in outer_rings.iter().enumerate() {
        let mut poly = Vec::with_capacity((m_out + 1) * 3);
        for p in ring {
            poly.extend_from_slice(p);
        }
        poly.extend_from_slice(&ring[0]);
        edges.push(BRepEdge {
            edge_id: format!("{name}_outer_ring_{ri}"),
            curve_type: CurveType::Polyline,
            polyline: poly,
            provenance_tags: Vec::new(),
            component_id: None,
            ast_span: span,
        });
    }
    for (hi, hole_rings) in hole_rings_list.iter().enumerate() {
        for (ri, ring) in hole_rings.iter().enumerate() {
            let mut poly = Vec::with_capacity((ring.len() + 1) * 3);
            for p in ring {
                poly.extend_from_slice(p);
            }
            poly.extend_from_slice(&ring[0]);
            edges.push(BRepEdge {
                edge_id: format!("{name}_hole{hi}_ring_{ri}"),
                curve_type: CurveType::Polyline,
                polyline: poly,
                provenance_tags: Vec::new(),
                component_id: None,
                ast_span: span,
            });
        }
    }

    Ok(SolidShape {
        payload: KernelPayload::Analytic,
        part_name: name.to_string(),
        csg: CsgNode::Mesh {
            bbox,
            triangles: all_tris,
            closed: true,
        },
        faces,
        edges,
        pmi: Vec::new(),
        exact_brep: false,
        components: Vec::new(),
        mates: Vec::new(),
    })
}

fn make_annular_cap_face(
    id: &str,
    outer_ring_3d: &[[f64; 3]],
    hole_rings_3d: &[Vec<[f64; 3]>],
    normal: [f64; 3],
    span: Span,
) -> BRepFace {
    let center = avg_pts(outer_ring_3d);
    let (u_ax, v_ax) = ortho_basis(normal);
    let mut outer_3d = outer_ring_3d.to_vec();
    let outer_2d: Vec<[f64; 2]> = outer_3d
        .iter()
        .map(|p| project_to_2d(*p, center, u_ax, v_ax))
        .collect();
    if signed_area_2d(&outer_2d) < 0.0 {
        outer_3d.reverse();
    }
    let mut inner_loops = Vec::with_capacity(hole_rings_3d.len());
    for hole in hole_rings_3d {
        let mut h3 = hole.clone();
        let h2: Vec<[f64; 2]> = h3
            .iter()
            .map(|p| project_to_2d(*p, center, u_ax, v_ax))
            .collect();
        if signed_area_2d(&h2) > 0.0 {
            h3.reverse();
        }
        inner_loops.push(h3);
    }
    let mut face = BRepFace {
        face_id: id.to_string(),
        surface_type: SurfaceType::Plane,
        normal_hint: normal,
        center_hint: center,
        radius_hint: None,
        area_mm2: 0.0,
        vertices: Vec::new(),
        normals: Vec::new(),
        indices: Vec::new(),
        outer_loop: outer_3d,
        top_loop: None,
        inner_loops,
        provenance_tags: Vec::new(),
        exact_interface: true,
        component_id: None,
        ast_span: span,
    };
    retriangulate_face_in_place(&mut face);
    face
}

pub fn sweep_profile_loops_analytic(
    frame: ProfileFrame3D,
    loops: &[ProfileLoop2D],
    path_xyz: &[[f64; 3]],
    span: Span,
) -> Result<SolidShape, String> {
    let (outer_poly, hole_polys) = validate_single_outer_loops(loops)?;
    let (frames, pts, closed) = sweep_stations_for_polyline(&frame, path_xyz, false, false)?;
    let outer_rings: Vec<Vec<[f64; 3]>> = frames
        .iter()
        .map(|f| ring_from_coord_frame(&outer_poly, f))
        .collect();
    let hole_rings_list: Vec<Vec<Vec<[f64; 3]>>> = hole_polys
        .iter()
        .map(|hp| {
            frames
                .iter()
                .map(|f| ring_from_coord_frame(hp, f))
                .collect()
        })
        .collect();
    let mut solid =
        build_multi_loop_ring_solid("sweep", &outer_rings, &hole_rings_list, closed, span)?;
    let mut path_poly = Vec::with_capacity(pts.len() * 3);
    for p in &pts {
        path_poly.extend_from_slice(p);
    }
    solid.edges.push(BRepEdge {
        edge_id: "sweep_spine".to_string(),
        curve_type: CurveType::Polyline,
        polyline: path_poly,
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });
    Ok(solid)
}

pub fn sweep_curve_profile_loops_analytic(
    frame: ProfileFrame3D,
    loops: &[ProfileLoop2D],
    spine: &SweepSpine3D,
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, String> {
    let (outer_poly, hole_polys) = validate_single_outer_loops(loops)?;
    let (frames, spine_poly, curve_kind, closed) = match spine {
        SweepSpine3D::Polyline { points, closed } => {
            let (frames, pts, is_closed) =
                sweep_stations_for_polyline(&frame, points, *closed, keep_normal)?;
            let mut poly = Vec::with_capacity((pts.len() + usize::from(is_closed)) * 3);
            for p in &pts {
                poly.extend_from_slice(p);
            }
            if is_closed {
                poly.extend_from_slice(&pts[0]);
            }
            (frames, poly, CurveType::Polyline, is_closed)
        }
        SweepSpine3D::BSplineInterpolate {
            points,
            closed,
            start_tangent,
            end_tangent,
            samples_per_span,
        } => {
            let (_, y0, _) = profile_frame_axes(&frame)?;
            let bspline = BSpline3D::interpolate(points, *closed, *start_tangent, *end_tangent)
                .map_err(|err| format!("sweep B-spline interpolation failed: {err}"))?;
            let mut frames = bspline
                .sample_rmf_frames(*samples_per_span, Some(y0), keep_normal)
                .map_err(|err| format!("sweep frame generation failed: {err}"))?;
            let mut poly = Vec::with_capacity(frames.len() * 3);
            for f in &frames {
                poly.extend_from_slice(&f.origin);
            }
            if *closed {
                if !keep_normal && frames.len() > 2 {
                    align_closed_rmf_twist(&mut frames);
                }
                if frames.len() > 2
                    && norm(sub(
                        frames.last().expect("non-empty frames").origin,
                        frames[0].origin,
                    )) < 1e-6
                {
                    frames.pop();
                }
            }
            (frames, poly, CurveType::Bspline, *closed)
        }
    };
    let outer_rings: Vec<Vec<[f64; 3]>> = frames
        .iter()
        .map(|f| ring_from_coord_frame(&outer_poly, f))
        .collect();
    let hole_rings_list: Vec<Vec<Vec<[f64; 3]>>> = hole_polys
        .iter()
        .map(|hp| {
            frames
                .iter()
                .map(|f| ring_from_coord_frame(hp, f))
                .collect()
        })
        .collect();
    let mut solid =
        build_multi_loop_ring_solid("sweep", &outer_rings, &hole_rings_list, closed, span)?;
    solid.edges.push(BRepEdge {
        edge_id: "sweep_spine".to_string(),
        curve_type: curve_kind,
        polyline: spine_poly,
        provenance_tags: Vec::new(),
        component_id: None,
        ast_span: span,
    });
    Ok(solid)
}

pub fn loft_profiles_loops_analytic(
    frames: &[ProfileFrame3D],
    section_loops: &[Vec<ProfileLoop2D>],
    span: Span,
) -> Result<SolidShape, String> {
    if frames.len() < 2 || frames.len() != section_loops.len() {
        return Err("loft requires at least 2 frames and one loop list per frame".to_string());
    }
    let mut parsed_sections = Vec::with_capacity(frames.len());
    for (idx, (frame, loops)) in frames.iter().zip(section_loops.iter()).enumerate() {
        let axes = profile_frame_axes(frame)
            .map_err(|e| format!("loft section {idx} invalid frame: {e}"))?;
        let (outer, holes) = validate_single_outer_loops(loops)
            .map_err(|e| format!("loft section {idx}: {e}"))?;
        parsed_sections.push((frame.origin_mm, axes, outer, holes));
    }
    let hole_count = parsed_sections[0].3.len();
    for (idx, sec) in parsed_sections.iter().enumerate().skip(1) {
        if sec.3.len() != hole_count {
            return Err(format!(
                "loft section {idx} has {} inner hole loops, expected {hole_count} to match section 0",
                sec.3.len()
            ));
        }
    }

    const RESAMPLE_N: usize = 32;
    let mut outer_rings: Vec<Vec<[f64; 3]>> = Vec::with_capacity(frames.len());
    let mut hole_rings_list: Vec<Vec<Vec<[f64; 3]>>> = vec![Vec::with_capacity(frames.len()); hole_count];
    for (origin, (x_ax, y_ax, _), outer_2d, holes_2d) in &parsed_sections {
        let resampled_outer = resample_polygon_2d(outer_2d, RESAMPLE_N);
        outer_rings.push(ring_from_axes(&resampled_outer, *origin, *x_ax, *y_ax));
        for (hi, h2) in holes_2d.iter().enumerate() {
            let resampled_hole = resample_polygon_2d(h2, RESAMPLE_N);
            hole_rings_list[hi].push(ring_from_axes(&resampled_hole, *origin, *x_ax, *y_ax));
        }
    }

    // Ensure rings progress along the first section's ring normal
    let n0_raw = ring_polygon_normal_raw(&outer_rings[0]);
    let n0_len = norm(n0_raw);
    if n0_len <= 1e-12 {
        return Err("loft section 0 outer loop has degenerate area".to_string());
    }
    let n0 = scale3(n0_raw, 1.0 / n0_len);
    let c0 = avg_pts(&outer_rings[0]);
    let c1 = avg_pts(&outer_rings[outer_rings.len() - 1]);
    if dot3(sub(c1, c0), n0) < 0.0 {
        outer_rings.reverse();
        for hr in &mut hole_rings_list {
            hr.reverse();
        }
    }

    build_multi_loop_ring_solid("loft", &outer_rings, &hole_rings_list, false, span)
}
