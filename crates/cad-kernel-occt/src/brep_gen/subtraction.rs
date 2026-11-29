use super::face_loops::{circle_strictly_inside_face, make_circle_ring, retriangulate_face_in_place};
use super::primitives::{make_cyl_wall_face, make_disk_face};
use super::{
    BRepEdge, BRepFace, CsgNode, CurveType, KernelPayload, Mat4, SketchPlane, SolidShape, Span,
    SurfaceType, cross_norm, extrude_polygon_shape, make_quad_face, norm, ortho_basis, planar_cut,
    point_in_polygon_2d, project_to_2d, signed_area_2d, sub, transform_solid, triangulate_polygon_2d,
};

/// R02: Real Boolean subtraction with tool interval clipping against base.csg,
/// protruding cap removal, and perforated planar face re-triangulation with inner hole loops!
pub fn subtract_solids(mut base: SolidShape, tools: Vec<SolidShape>) -> SolidShape {
    if std::iter::once(&base)
        .chain(&tools)
        .any(|shape| !matches!(shape.payload, KernelPayload::Analytic))
    {
        let name = base.part_name.clone();
        return crate::try_boolean_subtract(base, tools)
            .unwrap_or_else(|_| SolidShape::empty(name));
    }
    let mut tool_csgs = Vec::new();
    let mut pmi = base.pmi.clone();
    let mut atomic_tools: Vec<AtomicTool> = Vec::new();

    for tool in tools {
        base.exact_brep &= tool.exact_brep;
        tool_csgs.push(tool.csg.clone());
        pmi.extend(tool.pmi.clone());
        collect_atomic_tools(&tool, &mut atomic_tools);
    }

    let mut cavity_faces: Vec<BRepFace> = Vec::new();
    let mut cavity_edges: Vec<BRepEdge> = Vec::new();
    let mut original_csg = None;
    let mut unsupported_edge_cut = false;

    let mut merged_tools: Vec<AtomicTool> = Vec::with_capacity(atomic_tools.len());
    let mut used = vec![false; atomic_tools.len()];
    for i in 0..atomic_tools.len() {
        if used[i] {
            continue;
        }
        let mut merged = None;
        for j in (i + 1)..atomic_tools.len() {
            if used[j] {
                continue;
            }
            if let Some(cb) = stepped_bore_tools(&atomic_tools[i], &atomic_tools[j]) {
                used[j] = true;
                merged = Some(cb);
                break;
            }
        }
        if let Some(cb) = merged {
            merged_tools.push(cb);
        } else {
            merged_tools.push(std::mem::replace(
                &mut atomic_tools[i],
                AtomicTool::Generic(SolidShape::empty("")),
            ));
        }
    }

    for (t_idx, tool) in merged_tools.into_iter().enumerate() {
        match tool {
            AtomicTool::Cylinder {
                origin,
                axis,
                radius,
                height,
                tags,
                span,
                exact_brep,
            } => {
                // Clip centerline interval [0, height] against base.csg
                let intervals = clip_axis_intervals(&base.csg, origin, axis, height);
                if intervals.is_empty() {
                    if cylinder_intersects_csg(&base.csg, origin, axis, radius, height) {
                        unsupported_edge_cut = true;
                        break;
                    }
                    continue;
                }
                let (u_dir, v_dir) = ortho_basis(axis);
                let mut had_interval = false;
                for (iv_idx, (t0, t1)) in intervals.into_iter().enumerate() {
                    if t1 - t0 < 1e-4 {
                        continue;
                    }
                    had_interval = true;
                    let p0 = [
                        origin[0] + axis[0] * t0,
                        origin[1] + axis[1] * t0,
                        origin[2] + axis[2] * t0,
                    ];
                    let p1 = [
                        origin[0] + axis[0] * t1,
                        origin[1] + axis[1] * t1,
                        origin[2] + axis[2] * t1,
                    ];
                    let ring0 = make_circle_ring(p0, u_dir, v_dir, radius, 32);
                    let ring1 = make_circle_ring(p1, u_dir, v_dir, radius, 32);

                    let punched0 = try_punch_loop_on_base(&mut base.faces, p0, axis, &ring0, false);
                    let punched1 = try_punch_loop_on_base(&mut base.faces, p1, axis, &ring1, true);
                    let boundary_crossed = (!punched0
                        && (t0 > 1e-4 || !circle_rim_inside_csg(&base.csg, p0, u_dir, v_dir, radius)))
                        || (!punched1
                            && (t1 < height - 1e-4
                                || !circle_rim_inside_csg(&base.csg, p1, u_dir, v_dir, radius)))
                        || cylinder_boundary_escapes_csg(&base.csg, origin, axis, radius, t0, t1);
                    if boundary_crossed {
                        unsupported_edge_cut = true;
                        break;
                    }

                    let mut wall = make_cyl_wall_face(
                        &format!("cut{t_idx}_{iv_idx}_cyl_wall"),
                        p0,
                        p1,
                        u_dir,
                        radius,
                        t1 - t0,
                        &ring0,
                        &ring1,
                        true,
                        exact_brep,
                        span,
                    );
                    wall.provenance_tags = tags.clone();
                    cavity_faces.push(wall);

                    // Emit inner blind cap only when the cap sits strictly inside base.csg.
                    if !punched0 {
                        let mut cap0 = make_disk_face(
                            &format!("cut{t_idx}_{iv_idx}_cap0"),
                            p0,
                            axis,
                            &ring0,
                            false,
                            radius,
                            exact_brep,
                            span,
                        );
                        cap0.provenance_tags = tags.clone();
                        cavity_faces.push(cap0);
                    }

                    if !punched1 {
                        let mut cap1 = make_disk_face(
                            &format!("cut{t_idx}_{iv_idx}_cap1"),
                            p1,
                            [-axis[0], -axis[1], -axis[2]],
                            &ring1,
                            true,
                            radius,
                            exact_brep,
                            span,
                        );
                        cap1.provenance_tags = tags.clone();
                        cavity_faces.push(cap1);
                    }

                    let mut poly0 = Vec::with_capacity(33 * 3);
                    let mut poly1 = Vec::with_capacity(33 * 3);
                    for k in 0..=32 {
                        poly0.extend_from_slice(&ring0[k % 32]);
                        poly1.extend_from_slice(&ring1[k % 32]);
                    }
                    cavity_edges.push(BRepEdge {
                        edge_id: format!("cut{t_idx}_{iv_idx}_rim0"),
                        curve_type: CurveType::Circle,
                        polyline: poly0,
                        provenance_tags: tags.clone(),
                        component_id: None,
                        ast_span: span,
                    });
                    cavity_edges.push(BRepEdge {
                        edge_id: format!("cut{t_idx}_{iv_idx}_rim1"),
                        curve_type: CurveType::Circle,
                        polyline: poly1,
                        provenance_tags: tags.clone(),
                        component_id: None,
                        ast_span: span,
                    });
                }
                if !unsupported_edge_cut
                    && !had_interval
                    && cylinder_intersects_csg(&base.csg, origin, axis, radius, height)
                {
                    unsupported_edge_cut = true;
                }
                if unsupported_edge_cut {
                    break;
                }
            }
            AtomicTool::Counterbore {
                origin: clip_origin,
                axis,
                height: total_h,
                t_shelf,
                r_through,
                r_cbore,
                tags,
                span,
                upper,
            } => {
                let origin = clip_origin;
                let (upper_tags, upper_span) = upper.as_ref().map_or((&tags, span), |(tags, span)| (tags, *span));
                let intervals = clip_axis_intervals(&base.csg, clip_origin, axis, total_h);
                if intervals.is_empty() {
                    let lower_h = t_shelf.clamp(0.0, total_h);
                    let upper_h = (total_h - lower_h).max(0.0);
                    let lower_hit = lower_h > 1e-6
                        && cylinder_intersects_csg(&base.csg, clip_origin, axis, r_through, lower_h);
                    let upper_hit = upper_h > 1e-6
                        && cylinder_intersects_csg(
                            &base.csg,
                            [
                                clip_origin[0] + axis[0] * lower_h,
                                clip_origin[1] + axis[1] * lower_h,
                                clip_origin[2] + axis[2] * lower_h,
                            ],
                            axis,
                            r_cbore,
                            upper_h,
                        );
                    if lower_hit || upper_hit {
                        unsupported_edge_cut = true;
                        break;
                    }
                    continue;
                }
                let (u_dir, v_dir) = ortho_basis(axis);
                let mut had_interval = false;
                for (iv_idx, (t0, t1)) in intervals.into_iter().enumerate() {
                    if t1 - t0 < 1e-4 {
                        continue;
                    }
                    had_interval = true;
                    let pt_at = |t: f64| -> [f64; 3] {
                        [
                            origin[0] + axis[0] * t,
                            origin[1] + axis[1] * t,
                            origin[2] + axis[2] * t,
                        ]
                    };
                    if t_shelf > t0 + 1e-3 && t_shelf < t1 - 1e-3 {
                        // Two-stage stepped counterbore: lower [t0, t_shelf] (r_through) + shelf + upper [t_shelf, t1] (r_cbore)
                        let p0 = pt_at(t0);
                        let ps = pt_at(t_shelf);
                        let p1 = pt_at(t1);

                        let r_low0 = make_circle_ring(p0, u_dir, v_dir, r_through, 32);
                        let r_low1 = make_circle_ring(ps, u_dir, v_dir, r_through, 32);
                        let r_hi0 = make_circle_ring(ps, u_dir, v_dir, r_cbore, 32);
                        let r_hi1 = make_circle_ring(p1, u_dir, v_dir, r_cbore, 32);

                        let punched0 =
                            try_punch_loop_on_base(&mut base.faces, p0, axis, &r_low0, false);
                        let punched1 =
                            try_punch_loop_on_base(&mut base.faces, p1, axis, &r_hi1, true);
                        let boundary_crossed = (!punched0
                            && (t0 > 1e-4
                                || !circle_rim_inside_csg(&base.csg, p0, u_dir, v_dir, r_through)))
                            || (!punched1
                                && (t1 < total_h - 1e-4
                                    || !circle_rim_inside_csg(
                                        &base.csg, p1, u_dir, v_dir, r_cbore,
                                    )))
                            || cylinder_boundary_escapes_csg(
                                &base.csg, origin, axis, r_through, t0, t_shelf,
                            )
                            || cylinder_boundary_escapes_csg(
                                &base.csg, origin, axis, r_cbore, t_shelf, t1,
                            );
                        if boundary_crossed {
                            unsupported_edge_cut = true;
                            break;
                        }

                        let mut w_low = make_cyl_wall_face(
                            &format!("cut{t_idx}_{iv_idx}_cb_low"),
                            p0,
                            ps,
                            u_dir,
                            r_through,
                            t_shelf - t0,
                            &r_low0,
                            &r_low1,
                            true,
                            true,
                            span,
                        );
                        w_low.provenance_tags = tags.clone();
                        cavity_faces.push(w_low);

                        // Annular shelf at t_shelf (normal +axis, outer = r_cbore, inner = r_through)
                        let mut shelf_inner = r_low1.clone();
                        shelf_inner.reverse();
                        let mut shelf = BRepFace {
                            face_id: format!("cut{t_idx}_{iv_idx}_cb_shelf"),
                            surface_type: SurfaceType::Plane,
                            normal_hint: axis,
                            center_hint: ps,
                            radius_hint: Some(r_cbore),
                            area_mm2: std::f64::consts::PI * (r_cbore * r_cbore - r_through * r_through),
                            vertices: Vec::new(),
                            normals: Vec::new(),
                            indices: Vec::new(),
                            outer_loop: r_hi0.clone(),
                            top_loop: None,
                            inner_loops: vec![shelf_inner],
                            provenance_tags: upper_tags.clone(),
                            exact_interface: true,
                            component_id: None,
                            ast_span: upper_span,
                        };
                        retriangulate_face_in_place(&mut shelf);
                        cavity_faces.push(shelf);

                        let mut w_hi = make_cyl_wall_face(
                            &format!("cut{t_idx}_{iv_idx}_cb_hi"),
                            ps,
                            p1,
                            u_dir,
                            r_cbore,
                            t1 - t_shelf,
                            &r_hi0,
                            &r_hi1,
                            true,
                            true,
                            upper_span,
                        );
                        w_hi.provenance_tags = upper_tags.clone();
                        cavity_faces.push(w_hi);

                        if !punched0 {
                            let mut cap0 = make_disk_face(
                                &format!("cut{t_idx}_{iv_idx}_cb_cap0"),
                                p0,
                                axis,
                                &r_low0,
                                false,
                                r_through,
                                true,
                                span,
                            );
                            cap0.provenance_tags = tags.clone();
                            cavity_faces.push(cap0);
                        }
                        if !punched1 {
                            let mut cap1 = make_disk_face(
                                &format!("cut{t_idx}_{iv_idx}_cb_cap1"),
                                p1,
                                [-axis[0], -axis[1], -axis[2]],
                                &r_hi1,
                                true,
                                r_cbore,
                                true,
                                upper_span,
                            );
                            cap1.provenance_tags = upper_tags.clone();
                            cavity_faces.push(cap1);
                        }
                    } else {
                        let (r_use, tags, span) = if t0 >= t_shelf - 1e-3 {
                            (r_cbore, upper_tags, upper_span)
                        } else {
                            (r_through, &tags, span)
                        };
                        let p0 = pt_at(t0);
                        let p1 = pt_at(t1);
                        let ring0 = make_circle_ring(p0, u_dir, v_dir, r_use, 32);
                        let ring1 = make_circle_ring(p1, u_dir, v_dir, r_use, 32);
                        let punched0 =
                            try_punch_loop_on_base(&mut base.faces, p0, axis, &ring0, false);
                        let punched1 =
                            try_punch_loop_on_base(&mut base.faces, p1, axis, &ring1, true);
                        let boundary_crossed = (!punched0
                            && (t0 > 1e-4
                                || !circle_rim_inside_csg(&base.csg, p0, u_dir, v_dir, r_use)))
                            || (!punched1
                                && (t1 < total_h - 1e-4
                                    || !circle_rim_inside_csg(
                                        &base.csg, p1, u_dir, v_dir, r_use,
                                    )))
                            || cylinder_boundary_escapes_csg(&base.csg, origin, axis, r_use, t0, t1);
                        if boundary_crossed {
                            unsupported_edge_cut = true;
                            break;
                        }
                        let mut wall = make_cyl_wall_face(
                            &format!("cut{t_idx}_{iv_idx}_cb_single"),
                            p0,
                            p1,
                            u_dir,
                            r_use,
                            t1 - t0,
                            &ring0,
                            &ring1,
                            true,
                            true,
                            span,
                        );
                        wall.provenance_tags = tags.clone();
                        cavity_faces.push(wall);
                        if !punched0 {
                            let mut cap0 = make_disk_face(
                                &format!("cut{t_idx}_{iv_idx}_cb_s_cap0"),
                                p0,
                                axis,
                                &ring0,
                                false,
                                r_use,
                                true,
                                span,
                            );
                            cap0.provenance_tags = tags.clone();
                            cavity_faces.push(cap0);
                        }
                        if !punched1 {
                            let mut cap1 = make_disk_face(
                                &format!("cut{t_idx}_{iv_idx}_cb_s_cap1"),
                                p1,
                                [-axis[0], -axis[1], -axis[2]],
                                &ring1,
                                true,
                                r_use,
                                true,
                                span,
                            );
                            cap1.provenance_tags = tags.clone();
                            cavity_faces.push(cap1);
                        }
                    }
                }
                if !unsupported_edge_cut && !had_interval {
                    let lower_h = t_shelf.clamp(0.0, total_h);
                    let upper_h = (total_h - lower_h).max(0.0);
                    let lower_hit = lower_h > 1e-6
                        && cylinder_intersects_csg(&base.csg, clip_origin, axis, r_through, lower_h);
                    let upper_hit = upper_h > 1e-6
                        && cylinder_intersects_csg(
                            &base.csg,
                            [
                                clip_origin[0] + axis[0] * lower_h,
                                clip_origin[1] + axis[1] * lower_h,
                                clip_origin[2] + axis[2] * lower_h,
                            ],
                            axis,
                            r_cbore,
                            upper_h,
                        );
                    if lower_hit || upper_hit {
                        unsupported_edge_cut = true;
                    }
                }
                if unsupported_edge_cut {
                    break;
                }
            }
            AtomicTool::Prism {
                u_dir,
                v_dir,
                axis,
                polygon_2d,
                offset_min,
                offset_max,
                allow_planar_cut,
                csg,
                tags,
                span,
            } => {
                if allow_planar_cut
                    && cavity_faces.is_empty()
                    && base.components.is_empty()
                    && matches!(original_csg.as_ref().unwrap_or(&base.csg), CsgNode::Union(_))
                    && try_planar_cut_prism(
                        &mut base,
                        &mut original_csg,
                        t_idx,
                        u_dir,
                        v_dir,
                        axis,
                        &polygon_2d,
                        offset_min,
                        offset_max,
                        &csg,
                        &tags,
                        span,
                    )
                {
                    continue;
                }

                let frame_pt = |u: f64, v: f64, w: f64| -> [f64; 3] {
                    [
                        u_dir[0] * u + v_dir[0] * v + axis[0] * w,
                        u_dir[1] * u + v_dir[1] * v + axis[1] * w,
                        u_dir[2] * u + v_dir[2] * v + axis[2] * w,
                    ]
                };
                // Compute interior centroid of polygon_2d to clip extrusion height against base.csg
                let (cu, cv) = polygon_centroid_2d(&polygon_2d);
                let origin = frame_pt(cu, cv, offset_min);
                let height = (offset_max - offset_min).max(0.0);
                let intervals = clip_axis_intervals(&base.csg, origin, axis, height);
                if intervals.is_empty() {
                    if prism_intersects_csg(
                        &base.csg,
                        u_dir,
                        v_dir,
                        axis,
                        &polygon_2d,
                        offset_min,
                        offset_max,
                        &csg,
                    ) {
                        if allow_planar_cut
                            && cavity_faces.is_empty()
                            && base.components.is_empty()
                            && try_planar_cut_prism(
                                &mut base,
                                &mut original_csg,
                                t_idx,
                                u_dir,
                                v_dir,
                                axis,
                                &polygon_2d,
                                offset_min,
                                offset_max,
                                &csg,
                                &tags,
                                span,
                            )
                        {
                            continue;
                        }
                        unsupported_edge_cut = true;
                        break;
                    }
                    continue;
                }
                let mut had_interval = false;
                let mut trimmed_by_planar_cut = false;
                for (iv_idx, (t0, t1)) in intervals.into_iter().enumerate() {
                    if t1 - t0 < 1e-4 {
                        continue;
                    }
                    had_interval = true;
                    let z0 = offset_min + t0;
                    let z1 = offset_min + t1;
                    let mut poly = polygon_2d.clone();
                    if signed_area_2d(&poly) < 0.0 {
                        poly.reverse();
                    }
                    let ring0_3d: Vec<[f64; 3]> =
                        poly.iter().map(|&[u, v]| frame_pt(u, v, z0)).collect();
                    let ring1_3d: Vec<[f64; 3]> =
                        poly.iter().map(|&[u, v]| frame_pt(u, v, z1)).collect();

                    let can0 = can_punch_poly_on_base(&base.faces, axis, &ring0_3d, false);
                    let can1 = can_punch_poly_on_base(&base.faces, axis, &ring1_3d, true);
                    const BOUNDARY_CLEARANCE: f64 = 1e-5;
                    let is_strictly_inside = |p: [f64; 3]| -> bool {
                        [
                            [BOUNDARY_CLEARANCE, 0.0, 0.0],
                            [-BOUNDARY_CLEARANCE, 0.0, 0.0],
                            [0.0, BOUNDARY_CLEARANCE, 0.0],
                            [0.0, -BOUNDARY_CLEARANCE, 0.0],
                            [0.0, 0.0, BOUNDARY_CLEARANCE],
                            [0.0, 0.0, -BOUNDARY_CLEARANCE],
                        ]
                        .iter()
                        .all(|&[dx, dy, dz]| {
                            base.csg.contains([p[0] + dx, p[1] + dy, p[2] + dz])
                        })
                    };
                    let ring_strictly_inside = |ring: &[[f64; 3]]| -> bool {
                        ring.iter().enumerate().all(|(i, &a)| {
                            let b = ring[(i + 1) % ring.len()];
                            let mid = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), 0.5 * (a[2] + b[2])];
                            is_strictly_inside(a) && is_strictly_inside(mid)
                        })
                    };
                    let interior0 = !can0 && t0 <= 1e-4 && ring_strictly_inside(&ring0_3d);
                    let interior1 = !can1 && t1 >= height - 1e-4 && ring_strictly_inside(&ring1_3d);

                    if (can0 || interior0)
                        && (can1 || interior1)
                        && !prism_boundary_escapes_csg(&base.csg, u_dir, v_dir, axis, &poly, z0, z1)
                    {
                        let punched0 = if can0 {
                            try_punch_poly_on_base(&mut base.faces, axis, &ring0_3d, false)
                        } else {
                            false
                        };
                        let punched1 = if can1 {
                            try_punch_poly_on_base(&mut base.faces, axis, &ring1_3d, true)
                        } else {
                            false
                        };
                        if (can0 && !punched0) || (can1 && !punched1) {
                            if iv_idx == 0
                                && allow_planar_cut
                                && cavity_faces.is_empty()
                                && base.components.is_empty()
                                && try_planar_cut_prism(
                                    &mut base,
                                    &mut original_csg,
                                    t_idx,
                                    u_dir,
                                    v_dir,
                                    axis,
                                    &polygon_2d,
                                    offset_min,
                                    offset_max,
                                    &csg,
                                    &tags,
                                    span,
                                )
                            {
                                trimmed_by_planar_cut = true;
                                break;
                            }
                            unsupported_edge_cut = true;
                            break;
                        }
                        // Build clipped inverted cavity walls
                        let n = poly.len();
                        for i in 0..n {
                            let j = (i + 1) % n;
                            let pb0 = ring0_3d[i];
                            let pb1 = ring0_3d[j];
                            let pt0 = ring1_3d[i];
                            let pt1 = ring1_3d[j];
                            // Inverted winding so normal points inward into pocket/slot
                            let nrm = cross_norm(sub(pb0, pb1), sub(pt0, pb0));
                            let mut wf = make_quad_face(
                                &format!("cut{t_idx}_{iv_idx}_side_{i}"),
                                [pb1, pb0, pt0, pt1],
                                nrm,
                                span,
                            );
                            wf.provenance_tags = tags.clone();
                            cavity_faces.push(wf);
                        }
                        if !punched0 {
                            let mut floor = extrude_polygon_cap(
                                &format!("cut{t_idx}_{iv_idx}_floor"),
                                u_dir,
                                v_dir,
                                axis,
                                &poly,
                                z0,
                                axis,
                                false,
                                span,
                            );
                            floor.provenance_tags = tags.clone();
                            cavity_faces.push(floor);
                        }
                        if !punched1 {
                            let mut ceil = extrude_polygon_cap(
                                &format!("cut{t_idx}_{iv_idx}_ceil"),
                                u_dir,
                                v_dir,
                                axis,
                                &poly,
                                z1,
                                [-axis[0], -axis[1], -axis[2]],
                                true,
                                span,
                            );
                            ceil.provenance_tags = tags.clone();
                            cavity_faces.push(ceil);
                        }
                    } else if iv_idx == 0
                        && allow_planar_cut
                        && cavity_faces.is_empty()
                        && base.components.is_empty()
                        && try_planar_cut_prism(
                            &mut base,
                            &mut original_csg,
                            t_idx,
                            u_dir,
                            v_dir,
                            axis,
                            &polygon_2d,
                            offset_min,
                            offset_max,
                            &csg,
                            &tags,
                            span,
                        )
                    {
                        trimmed_by_planar_cut = true;
                        break;
                    } else {
                        // Tool crosses an open/side boundary without planar trimming; fail closed.
                        unsupported_edge_cut = true;
                        break;
                    }
                }
                if trimmed_by_planar_cut {
                    continue;
                }
                if !unsupported_edge_cut
                    && !had_interval
                    && prism_intersects_csg(
                        &base.csg,
                        u_dir,
                        v_dir,
                        axis,
                        &polygon_2d,
                        offset_min,
                        offset_max,
                        &csg,
                    )
                {
                    if allow_planar_cut
                        && cavity_faces.is_empty()
                        && base.components.is_empty()
                        && try_planar_cut_prism(
                            &mut base,
                            &mut original_csg,
                            t_idx,
                            u_dir,
                            v_dir,
                            axis,
                            &polygon_2d,
                            offset_min,
                            offset_max,
                            &csg,
                            &tags,
                            span,
                        )
                    {
                        continue;
                    }
                    unsupported_edge_cut = true;
                }
                if unsupported_edge_cut {
                    break;
                }
            }
            AtomicTool::Generic(mut solid) => {
                let base_bb = base.csg.bbox();
                let solid_bb = solid.csg.bbox();
                let Some((ov_min, ov_max)) = bbox_overlap(&base_bb, &solid_bb, 1e-6) else {
                    continue;
                };
                // Fail closed if the generic cutter intersects or crosses base's boundary instead of
                // skipping it or emitting an unclipped closed inverted shell inside intact base walls.
                let mut any_inside = false;
                let mut any_outside = false;
                for f in &solid.faces {
                    for chunk in f.vertices.chunks_exact(3) {
                        let p = [chunk[0], chunk[1], chunk[2]];
                        if base.csg.contains(p) {
                            any_inside = true;
                        } else {
                            any_outside = true;
                        }
                        if any_inside && any_outside {
                            break;
                        }
                    }
                    if !any_inside || !any_outside {
                        for i in 0..f.outer_loop.len() {
                            let a = f.outer_loop[i];
                            let b = f.outer_loop[(i + 1) % f.outer_loop.len()];
                            let mid = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), 0.5 * (a[2] + b[2])];
                            if base.csg.contains(mid) {
                                any_inside = true;
                            } else {
                                any_outside = true;
                            }
                            if any_inside && any_outside {
                                break;
                            }
                        }
                    }
                    if any_inside && any_outside {
                        break;
                    }
                }
                if any_inside && any_outside {
                    unsupported_edge_cut = true;
                    break;
                }
                if !any_inside {
                    if generic_tool_intersects_base(&base, &solid, ov_min, ov_max) {
                        unsupported_edge_cut = true;
                        break;
                    }
                    continue;
                }
                if generic_tool_escapes_base(&base, &solid, ov_min, ov_max) {
                    unsupported_edge_cut = true;
                    break;
                }
                // Strictly interior void cavity
                for (fi, mut f) in solid.faces.drain(..).enumerate() {
                    f.face_id = format!("cut{t_idx}_g{fi}_{}", f.face_id);
                    f.normal_hint = [-f.normal_hint[0], -f.normal_hint[1], -f.normal_hint[2]];
                    for n in f.normals.chunks_exact_mut(3) {
                        n[0] = -n[0];
                        n[1] = -n[1];
                        n[2] = -n[2];
                    }
                    for tri in f.indices.chunks_exact_mut(3) {
                        tri.swap(1, 2);
                    }
                    f.outer_loop.reverse();
                    cavity_faces.push(f);
                }
                cavity_edges.extend(solid.edges);
            }
        }
    }

    if unsupported_edge_cut {
        return SolidShape {
            payload: KernelPayload::Analytic,
            part_name: base.part_name,
            csg: CsgNode::Subtract {
                base: Box::new(original_csg.unwrap_or(base.csg)),
                tools: tool_csgs,
            },
            faces: Vec::new(),
            edges: Vec::new(),
            pmi,
            exact_brep: false,
            components: base.components,
            mates: base.mates,
        };
    }

    // Re-triangulate every planar base face that gained inner hole loops
    for f in &mut base.faces {
        if f.surface_type == SurfaceType::Plane && !f.inner_loops.is_empty() {
            retriangulate_face_in_place(f);
        }
    }

    base.faces.extend(cavity_faces);
    base.edges.extend(cavity_edges);

    SolidShape {
        payload: KernelPayload::Analytic,
        part_name: base.part_name,
        csg: CsgNode::Subtract {
            base: Box::new(original_csg.unwrap_or(base.csg)),
            tools: tool_csgs,
        },
        faces: base.faces,
        edges: base.edges,
        pmi,
        exact_brep: true,
        components: base.components,
        mates: base.mates,
    }
}

enum AtomicTool {
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        radius: f64,
        height: f64,
        tags: Vec<String>,
        span: Span,
        exact_brep: bool,
    },
    Counterbore {
        origin: [f64; 3],
        axis: [f64; 3],
        height: f64,
        t_shelf: f64,
        r_through: f64,
        r_cbore: f64,
        tags: Vec<String>,
        span: Span,
        upper: Option<(Vec<String>, Span)>,
    },
    Prism {
        u_dir: [f64; 3],
        v_dir: [f64; 3],
        axis: [f64; 3],
        polygon_2d: Vec<[f64; 2]>,
        offset_min: f64,
        offset_max: f64,
        allow_planar_cut: bool,
        csg: CsgNode,
        tags: Vec<String>,
        span: Span,
    },
    Generic(SolidShape),
}

// Two overlapping coaxial cylinders with distinct radii that widen toward one end form a stepped bore.
fn stepped_bore_tools(first: &AtomicTool, second: &AtomicTool) -> Option<AtomicTool> {
    let (
        AtomicTool::Cylinder {
            origin: o1,
            axis: a1,
            radius: r1,
            height: h1,
            tags: t1,
            span: s1,
            ..
        },
        AtomicTool::Cylinder {
            origin: o2,
            axis: a2,
            radius: r2,
            height: h2,
            tags: t2,
            span: s2,
            ..
        },
    ) = (first, second)
    else {
        return None;
    };
    if (*r1 - *r2).abs() <= 1e-8 {
        return None;
    }
    let (
        narrow_o,
        narrow_a,
        r_through,
        narrow_h,
        narrow_tags,
        narrow_span,
        wide_o,
        wide_a,
        r_cbore,
        wide_h,
        wide_tags,
        wide_span,
    ) = if *r1 < *r2 {
        (*o1, *a1, *r1, *h1, t1, *s1, *o2, *a2, *r2, *h2, t2, *s2)
    } else {
        (*o2, *a2, *r2, *h2, t2, *s2, *o1, *a1, *r1, *h1, t1, *s1)
    };
    let u = narrow_a;
    let dot_a = u[0] * wide_a[0] + u[1] * wide_a[1] + u[2] * wide_a[2];
    if dot_a.abs() < 1.0 - 1e-6 {
        return None;
    }
    let diff = [
        wide_o[0] - narrow_o[0],
        wide_o[1] - narrow_o[1],
        wide_o[2] - narrow_o[2],
    ];
    let proj = diff[0] * u[0] + diff[1] * u[1] + diff[2] * u[2];
    let perp = [
        diff[0] - proj * u[0],
        diff[1] - proj * u[1],
        diff[2] - proj * u[2],
    ];
    if norm(perp) > 1e-6 {
        return None;
    }
    let (b0, b1) = if dot_a > 0.0 {
        (proj, proj + wide_h)
    } else {
        (proj - wide_h, proj)
    };
    if b0 > 1e-6 && b0 < narrow_h - 1e-6 && b1 >= narrow_h - 1e-6 {
        return Some(AtomicTool::Counterbore {
            origin: narrow_o,
            axis: u,
            height: b1,
            t_shelf: b0,
            r_through,
            r_cbore,
            tags: narrow_tags.clone(),
            span: narrow_span,
            upper: Some((wide_tags.clone(), wide_span)),
        });
    }
    if b0 <= 1e-6 && b1 > 1e-6 && b1 < narrow_h - 1e-6 {
        return Some(AtomicTool::Counterbore {
            origin: [
                narrow_o[0] + u[0] * narrow_h,
                narrow_o[1] + u[1] * narrow_h,
                narrow_o[2] + u[2] * narrow_h,
            ],
            axis: [-u[0], -u[1], -u[2]],
            height: narrow_h - b0,
            t_shelf: narrow_h - b1,
            r_through,
            r_cbore,
            tags: narrow_tags.clone(),
            span: narrow_span,
            upper: Some((wide_tags.clone(), wide_span)),
        });
    }
    None
}

fn collect_atomic_tools(shape: &SolidShape, out: &mut Vec<AtomicTool>) {
    let tags: Vec<String> = shape
        .faces
        .iter()
        .flat_map(|f| f.provenance_tags.iter().cloned())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let span = shape
        .faces
        .first()
        .map(|f| f.ast_span)
        .unwrap_or_default();
    collect_csg_atomic(&shape.csg, &Mat4::identity(), &tags, span, shape, false, out);
}

fn collect_csg_atomic(
    node: &CsgNode,
    mat: &Mat4,
    tags: &[String],
    span: Span,
    fallback_shape: &SolidShape,
    in_union: bool,
    out: &mut Vec<AtomicTool>,
) {
    match node {
        CsgNode::Empty => {}
        CsgNode::Counterbore {
            origin,
            r_through,
            r_cbore,
            depth_through,
            depth_cbore,
        } => {
            if is_z_preserving_isometry(mat) {
                let [x, y, z] = mat.transform_point(*origin);
                out.push(AtomicTool::Counterbore {
                    origin: [x, y, z - depth_through],
                    axis: [0.0, 0.0, 1.0],
                    height: (depth_through + 1.0).max(1e-4),
                    t_shelf: depth_through - depth_cbore,
                    r_through: *r_through,
                    r_cbore: *r_cbore,
                    tags: tags.to_vec(),
                    span,
                    upper: None,
                });
            } else if !in_union {
                out.push(AtomicTool::Generic(fallback_shape.clone()));
            } else {
                let raw = super::make_counterbore_shape(
                    2.0 * *r_through,
                    2.0 * *r_cbore,
                    *depth_cbore,
                    *depth_through,
                    *origin,
                    span,
                );
                let mut part = transform_solid(&raw, *mat);
                for f in &mut part.faces {
                    f.provenance_tags = tags.to_vec();
                }
                out.push(AtomicTool::Generic(part));
            }
        }
        CsgNode::Cylinder {
            origin,
            axis,
            radius,
            height,
        } => {
            if is_isometry(mat) {
                out.push(AtomicTool::Cylinder {
                    origin: mat.transform_point(*origin),
                    axis: mat.transform_dir(*axis),
                    radius: *radius,
                    height: *height,
                    tags: tags.to_vec(),
                    span,
                    exact_brep: fallback_shape.exact_brep,
                });
            } else if !in_union {
                out.push(AtomicTool::Generic(fallback_shape.clone()));
            } else {
                let raw = super::make_cylinder_shape(
                    2.0 * *radius,
                    *height,
                    *origin,
                    *axis,
                    fallback_shape.exact_brep,
                    span,
                );
                let mut part = transform_solid(&raw, *mat);
                for f in &mut part.faces {
                    f.provenance_tags = tags.to_vec();
                }
                out.push(AtomicTool::Generic(part));
            }
        }
        CsgNode::Box { min, max } => {
            // Check if mat is pure translation (no rotation)
            if is_pure_translation(mat) {
                let t = [mat.m[0][3], mat.m[1][3], mat.m[2][3]];
                let poly = vec![
                    [min[0] + t[0], min[1] + t[1]],
                    [max[0] + t[0], min[1] + t[1]],
                    [max[0] + t[0], max[1] + t[1]],
                    [min[0] + t[0], max[1] + t[1]],
                ];
                let csg = CsgNode::Box {
                    min: [min[0] + t[0], min[1] + t[1], min[2] + t[2]],
                    max: [max[0] + t[0], max[1] + t[1], max[2] + t[2]],
                };
                out.push(AtomicTool::Prism {
                    u_dir: [1.0, 0.0, 0.0],
                    v_dir: [0.0, 1.0, 0.0],
                    axis: [0.0, 0.0, 1.0],
                    polygon_2d: poly,
                    offset_min: min[2] + t[2],
                    offset_max: max[2] + t[2],
                    allow_planar_cut: true,
                    csg,
                    tags: tags.to_vec(),
                    span,
                });
            } else if !in_union {
                out.push(AtomicTool::Generic(fallback_shape.clone()));
            } else {
                let raw = super::make_box_shape(
                    [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
                    *min,
                    span,
                );
                out.push(AtomicTool::Generic(transform_solid(&raw, *mat)));
            }
        }
        CsgNode::Prism {
            plane,
            polygon_2d,
            offset_min,
            offset_max,
        } => {
            if let Some(tool) =
                prism_from_transform(*plane, polygon_2d, *offset_min, *offset_max, mat, tags, span)
            {
                out.push(tool);
            } else if !in_union {
                out.push(AtomicTool::Generic(fallback_shape.clone()));
            } else {
                let raw = extrude_polygon_shape(*plane, polygon_2d, *offset_min, *offset_max, span);
                out.push(AtomicTool::Generic(transform_solid(&raw, *mat)));
            }
        }
        CsgNode::Revolve {
            plane,
            polygon_2d,
            axis,
            angle_deg,
        } => {
            if !in_union {
                out.push(AtomicTool::Generic(fallback_shape.clone()));
            } else {
                let raw = super::revolve_polygon_shape(*plane, polygon_2d, *axis, *angle_deg, span);
                out.push(AtomicTool::Generic(transform_solid(&raw, *mat)));
            }
        }
        CsgNode::Transform { child, fwd, .. } => {
            let combined = mat.mul_mat(*fwd);
            collect_csg_atomic(child, &combined, tags, span, fallback_shape, in_union, out);
        }
        CsgNode::Union(items) => {
            for it in items {
                collect_csg_atomic(it, mat, tags, span, fallback_shape, true, out);
            }
        }
        CsgNode::Reflect { child, plane } => {
            let combined = mat.mul_mat(Mat4::reflect(*plane));
            collect_csg_atomic(child, &combined, tags, span, fallback_shape, in_union, out);
        }
        _ => {
            if !in_union {
                out.push(AtomicTool::Generic(fallback_shape.clone()));
            } else {
                let part_csg = if is_identity_mat(mat) {
                    node.clone()
                } else {
                    node.clone().transformed(*mat)
                };
                let part = match node {
                    CsgNode::Mesh { triangles, .. } => {
                        mesh_triangles_to_solid(&fallback_shape.part_name, part_csg, triangles, *mat, tags, span)
                    }
                    CsgNode::ChamferedBox { min, max, chamfer_d } => {
                        let raw_box = super::make_box_shape(
                            [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
                            *min,
                            span,
                        );
                        if let Ok(chamfered) = super::chamfer_shape(&raw_box, *chamfer_d, span) {
                            transform_solid(&chamfered, *mat)
                        } else {
                            SolidShape {
                                payload: KernelPayload::Analytic,
                                part_name: fallback_shape.part_name.clone(),
                                csg: part_csg,
                                faces: Vec::new(),
                                edges: Vec::new(),
                                pmi: Vec::new(),
                                exact_brep: false,
                                components: Vec::new(),
                                mates: Vec::new(),
                            }
                        }
                    }
                    _ => SolidShape {
                        payload: KernelPayload::Analytic,
                        part_name: fallback_shape.part_name.clone(),
                        csg: part_csg,
                        faces: Vec::new(),
                        edges: Vec::new(),
                        pmi: Vec::new(),
                        exact_brep: false,
                        components: Vec::new(),
                        mates: Vec::new(),
                    },
                };
                out.push(AtomicTool::Generic(part));
            }
        }
    }
}

fn is_identity_mat(m: &Mat4) -> bool {
    is_pure_translation(m)
        && m.m[0][3].abs() < 1e-12
        && m.m[1][3].abs() < 1e-12
        && m.m[2][3].abs() < 1e-12
}

fn mesh_triangles_to_solid(
    part_name: &str,
    csg: CsgNode,
    triangles: &[[[f64; 3]; 3]],
    mat: Mat4,
    tags: &[String],
    span: Span,
) -> SolidShape {
    let reflected = mat.linear_determinant() < 0.0;
    let mut faces = Vec::with_capacity(triangles.len());
    for (ti, &[v0, v1, v2]) in triangles.iter().enumerate() {
        let p0 = mat.transform_point(v0);
        let mut p1 = mat.transform_point(v1);
        let mut p2 = mat.transform_point(v2);
        if reflected {
            std::mem::swap(&mut p1, &mut p2);
        }
        let cross_vec = super::cross(sub(p1, p0), sub(p2, p0));
        let area2 = norm(cross_vec);
        let normal = if area2 > 1e-12 {
            [cross_vec[0] / area2, cross_vec[1] / area2, cross_vec[2] / area2]
        } else {
            [0.0, 0.0, 1.0]
        };
        let center = [
            (p0[0] + p1[0] + p2[0]) / 3.0,
            (p0[1] + p1[1] + p2[1]) / 3.0,
            (p0[2] + p1[2] + p2[2]) / 3.0,
        ];
        faces.push(BRepFace {
            face_id: format!("mesh_tri_{ti}"),
            surface_type: SurfaceType::Plane,
            normal_hint: normal,
            center_hint: center,
            radius_hint: None,
            area_mm2: 0.5 * area2,
            vertices: vec![p0[0], p0[1], p0[2], p1[0], p1[1], p1[2], p2[0], p2[1], p2[2]],
            normals: vec![
                normal[0], normal[1], normal[2],
                normal[0], normal[1], normal[2],
                normal[0], normal[1], normal[2],
            ],
            indices: vec![0, 1, 2],
            outer_loop: vec![p0, p1, p2],
            top_loop: None,
            inner_loops: Vec::new(),
            provenance_tags: tags.to_vec(),
            exact_interface: false,
            component_id: None,
            ast_span: span,
        });
    }
    SolidShape {
        payload: KernelPayload::Analytic,
        part_name: part_name.to_string(),
        csg,
        faces,
        edges: Vec::new(),
        pmi: Vec::new(),
        exact_brep: false,
        components: Vec::new(),
        mates: Vec::new(),
    }
}

fn is_pure_translation(m: &Mat4) -> bool {
    (m.m[0][0] - 1.0).abs() < 1e-6
        && (m.m[1][1] - 1.0).abs() < 1e-6
        && (m.m[2][2] - 1.0).abs() < 1e-6
        && m.m[0][1].abs() < 1e-6
        && m.m[0][2].abs() < 1e-6
        && m.m[1][0].abs() < 1e-6
        && m.m[1][2].abs() < 1e-6
        && m.m[2][0].abs() < 1e-6
        && m.m[2][1].abs() < 1e-6
}

fn is_z_preserving_isometry(m: &Mat4) -> bool {
    if !is_isometry(m) {
        return false;
    }
    let z_dir = m.transform_dir([0.0, 0.0, 1.0]);
    z_dir[0].abs() < 1e-6 && z_dir[1].abs() < 1e-6 && (z_dir[2] - 1.0).abs() < 1e-6
}

fn is_axis_aligned_orthogonal(m: &Mat4) -> bool {
    if !is_isometry(m) {
        return false;
    }
    for row in 0..3 {
        let mut ones = 0usize;
        for col in 0..3 {
            let v = m.m[row][col].abs();
            if (v - 1.0).abs() < 1e-6 {
                ones += 1;
            } else if v >= 1e-6 {
                return false;
            }
        }
        if ones != 1 {
            return false;
        }
    }
    true
}

fn prism_from_transform(
    plane: SketchPlane,
    polygon_2d: &[[f64; 2]],
    offset_min: f64,
    offset_max: f64,
    mat: &Mat4,
    tags: &[String],
    span: Span,
) -> Option<AtomicTool> {
    if polygon_2d.len() < 3 || !is_isometry(mat) {
        return None;
    }
    let ax = mat.transform_dir(plane.normal());
    let (u_dir, v_dir) = ortho_basis(ax);
    let sample0 = mat.transform_point(plane.to_3d(polygon_2d[0][0], polygon_2d[0][1], offset_min));
    let sample1 = mat.transform_point(plane.to_3d(polygon_2d[0][0], polygon_2d[0][1], offset_max));
    let w0 = sample0[0] * ax[0] + sample0[1] * ax[1] + sample0[2] * ax[2];
    let w1 = sample1[0] * ax[0] + sample1[1] * ax[1] + sample1[2] * ax[2];
    let (new_min, new_max) = if w0 <= w1 { (w0, w1) } else { (w1, w0) };
    let mut new_poly: Vec<[f64; 2]> = polygon_2d
        .iter()
        .map(|&[u, v]| {
            let p3 = mat.transform_point(plane.to_3d(u, v, offset_min));
            [
                p3[0] * u_dir[0] + p3[1] * u_dir[1] + p3[2] * u_dir[2],
                p3[0] * v_dir[0] + p3[1] * v_dir[1] + p3[2] * v_dir[2],
            ]
        })
        .collect();
    if signed_area_2d(&new_poly) < 0.0 {
        new_poly.reverse();
    }
    let raw_csg = CsgNode::Prism {
        plane,
        polygon_2d: polygon_2d.to_vec(),
        offset_min,
        offset_max,
    };
    let csg = if is_identity_mat(mat) {
        raw_csg
    } else {
        raw_csg.transformed(*mat)
    };
    Some(AtomicTool::Prism {
        u_dir,
        v_dir,
        axis: ax,
        polygon_2d: new_poly,
        offset_min: new_min,
        offset_max: new_max,
        allow_planar_cut: is_axis_aligned_orthogonal(mat),
        csg,
        tags: tags.to_vec(),
        span,
    })
}

#[allow(clippy::too_many_arguments)]
fn try_planar_cut_prism(
    base: &mut SolidShape,
    original_csg: &mut Option<CsgNode>,
    t_idx: usize,
    u_dir: [f64; 3],
    v_dir: [f64; 3],
    axis: [f64; 3],
    polygon_2d: &[[f64; 2]],
    offset_min: f64,
    offset_max: f64,
    cutter_csg: &CsgNode,
    tags: &[String],
    span: Span,
) -> bool {
    let mut poly = polygon_2d.to_vec();
    if signed_area_2d(&poly) < 0.0 {
        poly.reverse();
    }
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut cutter_faces = Vec::with_capacity(n + 2);
    let mut bot_cap = extrude_polygon_cap(
        &format!("cut{t_idx}_extrude_cap_bot"),
        u_dir,
        v_dir,
        axis,
        &poly,
        offset_min,
        [-axis[0], -axis[1], -axis[2]],
        true,
        span,
    );
    bot_cap.provenance_tags = tags.to_vec();
    cutter_faces.push(bot_cap);
    let mut top_cap = extrude_polygon_cap(
        &format!("cut{t_idx}_extrude_cap_top"),
        u_dir,
        v_dir,
        axis,
        &poly,
        offset_max,
        axis,
        false,
        span,
    );
    top_cap.provenance_tags = tags.to_vec();
    cutter_faces.push(top_cap);
    let pt = |u: f64, v: f64, w: f64| -> [f64; 3] {
        [
            u_dir[0] * u + v_dir[0] * v + axis[0] * w,
            u_dir[1] * u + v_dir[1] * v + axis[1] * w,
            u_dir[2] * u + v_dir[2] * v + axis[2] * w,
        ]
    };
    for i in 0..n {
        let j = (i + 1) % n;
        let pb0 = pt(poly[i][0], poly[i][1], offset_min);
        let pb1 = pt(poly[j][0], poly[j][1], offset_min);
        let pt0 = pt(poly[i][0], poly[i][1], offset_max);
        let pt1 = pt(poly[j][0], poly[j][1], offset_max);
        let side_nrm = cross_norm(sub(pb1, pb0), sub(pt0, pb0));
        let mut wf = make_quad_face(
            &format!("cut{t_idx}_extrude_side_{i}"),
            [pb0, pb1, pt1, pt0],
            side_nrm,
            span,
        );
        wf.provenance_tags = tags.to_vec();
        cutter_faces.push(wf);
    }

    let clipped = CsgNode::Subtract {
        base: Box::new(base.csg.clone()),
        tools: vec![cutter_csg.clone()],
    };
    if let Some((faces, edges)) =
        planar_cut::cut_preserving_disjoint(&base.faces, &base.edges, &cutter_faces, &clipped)
    {
        base.faces = faces;
        base.edges = edges;
        // Later drills must clip against the slotted stock. Keep the
        // input CSG for the final subtraction, which already includes this tool.
        let previous = std::mem::replace(&mut base.csg, clipped);
        original_csg.get_or_insert(previous);
        true
    } else {
        false
    }
}

fn is_isometry(m: &Mat4) -> bool {
    let det = m.linear_determinant();
    if (det.abs() - 1.0).abs() > 1e-5 {
        return false;
    }
    for i in 0..3 {
        for j in 0..3 {
            let dot: f64 = (0..3).map(|k| m.m[k][i] * m.m[k][j]).sum();
            let expected = if i == j { 1.0 } else { 0.0 };
            if (dot - expected).abs() > 1e-5 {
                return false;
            }
        }
    }
    true
}

fn clip_axis_intervals(
    base: &CsgNode,
    origin: [f64; 3],
    axis: [f64; 3],
    height: f64,
) -> Vec<(f64, f64)> {
    let steps = 256usize;
    let dt = height / steps as f64;
    let mut intervals = Vec::new();
    let mut in_start: Option<f64> = None;

    for i in 0..steps {
        let t_mid = (i as f64 + 0.5) * dt;
        let p = [
            origin[0] + axis[0] * t_mid,
            origin[1] + axis[1] * t_mid,
            origin[2] + axis[2] * t_mid,
        ];
        let inside = base.contains(p);
        match (in_start, inside) {
            (None, true) => {
                // When the first sub-interval is already inside at `t = 0`, snap directly
                // to the segment start instead of bisecting `[0.0, t_mid]` to ~1e-8 mm.
                if i == 0 && base.contains(origin) {
                    in_start = Some(0.0);
                    continue;
                }
                // The preceding midpoint was outside; the start of this cell may
                // already be inside, so it is not a valid bisection bound.
                let mut lo = ((i as f64 - 0.5) * dt).max(0.0);
                let mut hi = t_mid;
                for _ in 0..20 {
                    let mid = 0.5 * (lo + hi);
                    let mp = [
                        origin[0] + axis[0] * mid,
                        origin[1] + axis[1] * mid,
                        origin[2] + axis[2] * mid,
                    ];
                    if base.contains(mp) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                in_start = Some(hi);
            }
            (Some(s), false) => {
                let mut lo = ((i - 1) as f64 + 0.5) * dt;
                let mut hi = t_mid;
                for _ in 0..20 {
                    let mid = 0.5 * (lo + hi);
                    let mp = [
                        origin[0] + axis[0] * mid,
                        origin[1] + axis[1] * mid,
                        origin[2] + axis[2] * mid,
                    ];
                    if base.contains(mp) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                intervals.push((s, lo));
                in_start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = in_start {
        // Check right at t = height
        let mut lo = (steps as f64 - 0.5) * dt;
        let mut hi = height;
        let p_end = [
            origin[0] + axis[0] * height,
            origin[1] + axis[1] * height,
            origin[2] + axis[2] * height,
        ];
        if base.contains(p_end) {
            intervals.push((s, height));
        } else {
            for _ in 0..20 {
                let mid = 0.5 * (lo + hi);
                let mp = [
                    origin[0] + axis[0] * mid,
                    origin[1] + axis[1] * mid,
                    origin[2] + axis[2] * mid,
                ];
                if base.contains(mp) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            intervals.push((s, lo));
        }
    }
    intervals
}

fn try_punch_loop_on_base(
    faces: &mut [BRepFace],
    center: [f64; 3],
    axis: [f64; 3],
    ring: &[[f64; 3]],
    axis_aligned_positive: bool,
) -> bool {
    let radius = norm(sub(ring[0], center));
    for f in faces.iter_mut() {
        if f.surface_type != SurfaceType::Plane || f.outer_loop.len() < 3 {
            continue;
        }
        let dot_na = f.normal_hint[0] * axis[0]
            + f.normal_hint[1] * axis[1]
            + f.normal_hint[2] * axis[2];
        let expected_sign = if axis_aligned_positive { 1.0 } else { -1.0 };
        if dot_na * expected_sign < 0.99 {
            continue;
        }
        let plane_dist = ((center[0] - f.center_hint[0]) * f.normal_hint[0]
            + (center[1] - f.center_hint[1]) * f.normal_hint[1]
            + (center[2] - f.center_hint[2]) * f.normal_hint[2])
            .abs();
        if plane_dist > 1e-3 {
            continue;
        }
        if circle_strictly_inside_face(f, center, axis, radius) {
            // Orient inner loop opposite to outer_loop in face plane!
            // Note: ring goes CCW around +axis.
            // If axis_aligned_positive (face normal == +axis), inner hole loop must go CW -> reverse(ring)!
            // If !axis_aligned_positive (face normal == -axis), face's local +n is -axis,
            // so ring (CCW around +axis) is CW around -axis -> keep ring as-is!
            let mut hole_loop = ring.to_vec();
            if axis_aligned_positive {
                hole_loop.reverse();
            }
            f.inner_loops.push(hole_loop);
            return true;
        }
    }
    false
}

fn can_punch_poly_on_base(
    faces: &[BRepFace],
    axis: [f64; 3],
    ring_3d: &[[f64; 3]],
    axis_aligned_positive: bool,
) -> bool {
    let probe = ring_3d[0];
    for f in faces {
        if f.surface_type != SurfaceType::Plane || f.outer_loop.len() < 3 {
            continue;
        }
        let dot_na = f.normal_hint[0] * axis[0]
            + f.normal_hint[1] * axis[1]
            + f.normal_hint[2] * axis[2];
        let expected_sign = if axis_aligned_positive { 1.0 } else { -1.0 };
        if dot_na * expected_sign < 0.99 {
            continue;
        }
        let plane_dist = ((probe[0] - f.center_hint[0]) * f.normal_hint[0]
            + (probe[1] - f.center_hint[1]) * f.normal_hint[1]
            + (probe[2] - f.center_hint[2]) * f.normal_hint[2])
            .abs();
        if plane_dist > 1e-3 {
            continue;
        }
        let (u_ax, v_ax) = ortho_basis(f.normal_hint);
        let origin = f.center_hint;
        let outer_2d: Vec<[f64; 2]> = f
            .outer_loop
            .iter()
            .map(|p| project_to_2d(*p, origin, u_ax, v_ax))
            .collect();
        if ring_3d.iter().all(|p| {
            let p2 = project_to_2d(*p, origin, u_ax, v_ax);
            point_in_polygon_2d(p2[0], p2[1], &outer_2d)
        }) {
            return true;
        }
    }
    false
}

fn try_punch_poly_on_base(
    faces: &mut [BRepFace],
    axis: [f64; 3],
    ring_3d: &[[f64; 3]],
    axis_aligned_positive: bool,
) -> bool {
    let probe = ring_3d[0];
    for f in faces.iter_mut() {
        if f.surface_type != SurfaceType::Plane || f.outer_loop.len() < 3 {
            continue;
        }
        let dot_na = f.normal_hint[0] * axis[0]
            + f.normal_hint[1] * axis[1]
            + f.normal_hint[2] * axis[2];
        let expected_sign = if axis_aligned_positive { 1.0 } else { -1.0 };
        if dot_na * expected_sign < 0.99 {
            continue;
        }
        let plane_dist = ((probe[0] - f.center_hint[0]) * f.normal_hint[0]
            + (probe[1] - f.center_hint[1]) * f.normal_hint[1]
            + (probe[2] - f.center_hint[2]) * f.normal_hint[2])
            .abs();
        if plane_dist > 1e-3 {
            continue;
        }
        // Check all vertices of ring_3d lie strictly inside f.outer_loop
        let (u_ax, v_ax) = ortho_basis(f.normal_hint);
        let origin = f.center_hint;
        let outer_2d: Vec<[f64; 2]> = f
            .outer_loop
            .iter()
            .map(|p| project_to_2d(*p, origin, u_ax, v_ax))
            .collect();
        if ring_3d.iter().all(|p| {
            let p2 = project_to_2d(*p, origin, u_ax, v_ax);
            point_in_polygon_2d(p2[0], p2[1], &outer_2d)
        }) {
            let mut hole_loop = ring_3d.to_vec();
            if axis_aligned_positive {
                hole_loop.reverse();
            }
            f.inner_loops.push(hole_loop);
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn extrude_polygon_cap(
    id: &str,
    u_dir: [f64; 3],
    v_dir: [f64; 3],
    axis: [f64; 3],
    poly_2d: &[[f64; 2]],
    offset: f64,
    normal: [f64; 3],
    reverse: bool,
    span: Span,
) -> BRepFace {
    let tris = triangulate_polygon_2d(poly_2d);
    let mut verts = Vec::with_capacity(poly_2d.len() * 3);
    let mut norms = Vec::with_capacity(poly_2d.len() * 3);
    let mut loop3d = Vec::with_capacity(poly_2d.len());
    let mut center = [0.0; 3];
    for &[u, v] in poly_2d {
        let p = [
            u_dir[0] * u + v_dir[0] * v + axis[0] * offset,
            u_dir[1] * u + v_dir[1] * v + axis[1] * offset,
            u_dir[2] * u + v_dir[2] * v + axis[2] * offset,
        ];
        verts.extend_from_slice(&p);
        norms.extend_from_slice(&normal);
        loop3d.push(p);
        center[0] += p[0] / poly_2d.len() as f64;
        center[1] += p[1] / poly_2d.len() as f64;
        center[2] += p[2] / poly_2d.len() as f64;
    }
    let mut indices = Vec::with_capacity(tris.len() * 3);
    for [a, b, c] in tris {
        if reverse {
            indices.extend_from_slice(&[a as u32, c as u32, b as u32]);
        } else {
            indices.extend_from_slice(&[a as u32, b as u32, c as u32]);
        }
    }
    if reverse {
        loop3d.reverse();
    }
    BRepFace {
        face_id: id.to_string(),
        surface_type: SurfaceType::Plane,
        normal_hint: normal,
        center_hint: center,
        radius_hint: None,
        area_mm2: signed_area_2d(poly_2d).abs(),
        vertices: verts,
        normals: norms,
        indices,
        outer_loop: loop3d,
        top_loop: None,
        inner_loops: Vec::new(),
        provenance_tags: Vec::new(),
        exact_interface: true,
        component_id: None,
        ast_span: span,
    }
}

fn polygon_centroid_2d(poly: &[[f64; 2]]) -> (f64, f64) {
    if poly.is_empty() {
        return (0.0, 0.0);
    }
    let sx: f64 = poly.iter().map(|p| p[0]).sum();
    let sy: f64 = poly.iter().map(|p| p[1]).sum();
    (sx / poly.len() as f64, sy / poly.len() as f64)
}

/// Detect whether a cylinder whose centerline lies outside `base` still overlaps `base`
/// with positive volume (an edge-grazing cut unsupported by the analytic fallback).
fn cylinder_intersects_csg(
    base: &CsgNode,
    origin: [f64; 3],
    axis: [f64; 3],
    radius: f64,
    height: f64,
) -> bool {
    if radius <= 1e-6 || height <= 1e-6 {
        return false;
    }
    let base_bb = base.bbox();
    let cyl_bb = CsgNode::Cylinder {
        origin,
        axis,
        radius,
        height,
    }
    .bbox();
    const OVERLAP_EPS: f64 = 1e-5;
    for k in 0..3 {
        if base_bb.min[k].max(cyl_bb.min[k]) + OVERLAP_EPS >= base_bb.max[k].min(cyl_bb.max[k]) {
            return false;
        }
    }

    // Project base_bb's 8 corners onto the cylinder axis to restrict sampling to the
    // overlapping axial span [t_lo, t_hi] (prevents long cutters from stepping over thin plates).
    let mut proj_min = f64::INFINITY;
    let mut proj_max = f64::NEG_INFINITY;
    for &x in &[base_bb.min[0], base_bb.max[0]] {
        for &y in &[base_bb.min[1], base_bb.max[1]] {
            for &z in &[base_bb.min[2], base_bb.max[2]] {
                let t = (x - origin[0]) * axis[0]
                    + (y - origin[1]) * axis[1]
                    + (z - origin[2]) * axis[2];
                proj_min = proj_min.min(t);
                proj_max = proj_max.max(t);
            }
        }
    }
    let t_lo = proj_min.max(0.0);
    let t_hi = proj_max.min(height);
    if t_hi <= t_lo + OVERLAP_EPS {
        return false;
    }

    let (u_dir, v_dir) = ortho_basis(axis);
    let axial_steps = 16usize;
    let radial_angles = 16usize;
    let radial_fracs = [0.5, 0.98];

    for i in 0..axial_steps {
        let t = t_lo + ((i as f64) + 0.5) * ((t_hi - t_lo) / axial_steps as f64);
        let c = [
            origin[0] + axis[0] * t,
            origin[1] + axis[1] * t,
            origin[2] + axis[2] * t,
        ];

        let closest = [
            c[0].clamp(base_bb.min[0], base_bb.max[0]),
            c[1].clamp(base_bb.min[1], base_bb.max[1]),
            c[2].clamp(base_bb.min[2], base_bb.max[2]),
        ];
        let diff = sub(closest, c);
        let du = diff[0] * u_dir[0] + diff[1] * u_dir[1] + diff[2] * u_dir[2];
        let dv = diff[0] * v_dir[0] + diff[1] * v_dir[1] + diff[2] * v_dir[2];
        let d_rad = du.hypot(dv);
        if d_rad > 1e-9 && d_rad < radius - OVERLAP_EPS {
            let dir_u = du / d_rad;
            let dir_v = dv / d_rad;
            for r_try in [
                d_rad + 0.5 * (radius - d_rad),
                (radius - cad_math::tolerance::LINEAR_TOLERANCE_MM).max(0.5 * radius),
            ] {
                let p = [
                    c[0] + (dir_u * u_dir[0] + dir_v * v_dir[0]) * r_try,
                    c[1] + (dir_u * u_dir[1] + dir_v * v_dir[1]) * r_try,
                    c[2] + (dir_u * u_dir[2] + dir_v * v_dir[2]) * r_try,
                ];
                if base.contains(p) {
                    return true;
                }
            }
        }

        for &frac in &radial_fracs {
            let r_try = radius * frac;
            for a_idx in 0..radial_angles {
                let ang = std::f64::consts::TAU * (a_idx as f64) / (radial_angles as f64);
                let ca = ang.cos();
                let sa = ang.sin();
                let p = [
                    c[0] + (ca * u_dir[0] + sa * v_dir[0]) * r_try,
                    c[1] + (ca * u_dir[1] + sa * v_dir[1]) * r_try,
                    c[2] + (ca * u_dir[2] + sa * v_dir[2]) * r_try,
                ];
                if base.contains(p) {
                    return true;
                }
            }
        }
    }
    false
}

fn circle_rim_inside_csg(
    base: &CsgNode,
    center: [f64; 3],
    u_dir: [f64; 3],
    v_dir: [f64; 3],
    radius: f64,
) -> bool {
    if !base.contains(center) {
        return false;
    }
    let r_sample = (radius - cad_math::tolerance::LINEAR_TOLERANCE_MM).max(0.5 * radius);
    const ANGLES: usize = 24;
    for a_idx in 0..ANGLES {
        let ang = std::f64::consts::TAU * (a_idx as f64) / (ANGLES as f64);
        let (sa, ca) = ang.sin_cos();
        let p = [
            center[0] + (ca * u_dir[0] + sa * v_dir[0]) * r_sample,
            center[1] + (ca * u_dir[1] + sa * v_dir[1]) * r_sample,
            center[2] + (ca * u_dir[2] + sa * v_dir[2]) * r_sample,
        ];
        if !base.contains(p) {
            return false;
        }
    }
    for dir in [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
    ] {
        let cu = dir[0] * u_dir[0] + dir[1] * u_dir[1] + dir[2] * u_dir[2];
        let cv = dir[0] * v_dir[0] + dir[1] * v_dir[1] + dir[2] * v_dir[2];
        let cl = cu.hypot(cv);
        if cl > 1e-9 {
            let du = cu / cl;
            let dv = cv / cl;
            let p = [
                center[0] + (du * u_dir[0] + dv * v_dir[0]) * r_sample,
                center[1] + (du * u_dir[1] + dv * v_dir[1]) * r_sample,
                center[2] + (du * u_dir[2] + dv * v_dir[2]) * r_sample,
            ];
            if !base.contains(p) {
                return false;
            }
        }
    }
    true
}

fn cylinder_boundary_escapes_csg(
    base: &CsgNode,
    origin: [f64; 3],
    axis: [f64; 3],
    radius: f64,
    t0: f64,
    t1: f64,
) -> bool {
    let span_t = t1 - t0;
    if span_t <= 1e-4 || radius <= 1e-6 {
        return false;
    }
    let (u_dir, v_dir) = ortho_basis(axis);
    let eps = (span_t * 1e-3).min(1e-3);
    let t_lo = t0 + eps;
    let t_hi = t1 - eps;
    const AXIAL_STEPS: usize = 16;
    for i in 0..AXIAL_STEPS {
        let frac = (i as f64) / ((AXIAL_STEPS - 1) as f64);
        let t = t_lo + frac * (t_hi - t_lo);
        let c = [
            origin[0] + axis[0] * t,
            origin[1] + axis[1] * t,
            origin[2] + axis[2] * t,
        ];
        if !circle_rim_inside_csg(base, c, u_dir, v_dir, radius) {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn prism_boundary_escapes_csg(
    base: &CsgNode,
    u_dir: [f64; 3],
    v_dir: [f64; 3],
    axis: [f64; 3],
    poly: &[[f64; 2]],
    z0: f64,
    z1: f64,
) -> bool {
    let span_z = z1 - z0;
    if span_z <= 1e-4 || poly.len() < 3 {
        return false;
    }
    let (cu, cv) = polygon_centroid_2d(poly);
    let eps = (span_z * 1e-3).min(1e-3);
    let z_lo = z0 + eps;
    let z_hi = z1 - eps;
    const Z_STEPS: usize = 8;
    for zi in 0..Z_STEPS {
        let z = z_lo + (zi as f64 / (Z_STEPS - 1) as f64) * (z_hi - z_lo);
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            for p2 in [a, [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])]] {
                let dx = cu - p2[0];
                let dy = cv - p2[1];
                let d = dx.hypot(dy);
                let inset = if d > 1e-6 {
                    let s = cad_math::tolerance::LINEAR_TOLERANCE_MM.min(0.1 * d) / d;
                    [p2[0] + dx * s, p2[1] + dy * s]
                } else {
                    p2
                };
                let p = [
                    u_dir[0] * inset[0] + v_dir[0] * inset[1] + axis[0] * z,
                    u_dir[1] * inset[0] + v_dir[1] * inset[1] + axis[1] * z,
                    u_dir[2] * inset[0] + v_dir[2] * inset[1] + axis[2] * z,
                ];
                if !base.contains(p) {
                    return true;
                }
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn prism_intersects_csg(
    base: &CsgNode,
    u_dir: [f64; 3],
    v_dir: [f64; 3],
    axis: [f64; 3],
    poly: &[[f64; 2]],
    offset_min: f64,
    offset_max: f64,
    prism_csg: &CsgNode,
) -> bool {
    if poly.len() < 3 || offset_max <= offset_min + 1e-6 {
        return false;
    }
    let base_bb = base.bbox();
    let prism_bb = prism_csg.bbox();
    const OVERLAP_EPS: f64 = 1e-5;
    for k in 0..3 {
        if base_bb.min[k].max(prism_bb.min[k]) + OVERLAP_EPS >= base_bb.max[k].min(prism_bb.max[k])
        {
            return false;
        }
    }
    let (mut proj_min, mut proj_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for &x in &[base_bb.min[0], base_bb.max[0]] {
        for &y in &[base_bb.min[1], base_bb.max[1]] {
            for &z in &[base_bb.min[2], base_bb.max[2]] {
                let t = x * axis[0] + y * axis[1] + z * axis[2];
                proj_min = proj_min.min(t);
                proj_max = proj_max.max(t);
            }
        }
    }
    let z_lo = proj_min.max(offset_min);
    let z_hi = proj_max.min(offset_max);
    if z_hi <= z_lo + OVERLAP_EPS {
        return false;
    }
    let (cu, cv) = polygon_centroid_2d(poly);
    const Z_STEPS: usize = 8;
    for zi in 0..Z_STEPS {
        let z = z_lo + ((zi as f64) + 0.5) * ((z_hi - z_lo) / Z_STEPS as f64);
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            for p2 in [
                a,
                [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])],
                [0.5 * (a[0] + cu), 0.5 * (a[1] + cv)],
            ] {
                let dx = cu - p2[0];
                let dy = cv - p2[1];
                let d = dx.hypot(dy);
                let sample = if d > 1e-6 {
                    let s = cad_math::tolerance::LINEAR_TOLERANCE_MM.min(0.1 * d) / d;
                    [p2[0] + dx * s, p2[1] + dy * s]
                } else {
                    p2
                };
                let p = [
                    u_dir[0] * sample[0] + v_dir[0] * sample[1] + axis[0] * z,
                    u_dir[1] * sample[0] + v_dir[1] * sample[1] + axis[1] * z,
                    u_dir[2] * sample[0] + v_dir[2] * sample[1] + axis[2] * z,
                ];
                if base.contains(p) {
                    return true;
                }
            }
        }
    }
    false
}

fn bbox_overlap(
    a: &crate::types::BBox3,
    b: &crate::types::BBox3,
    eps: f64,
) -> Option<([f64; 3], [f64; 3])> {
    if !a.is_valid() || !b.is_valid() {
        return None;
    }
    let ov_min = [
        a.min[0].max(b.min[0]),
        a.min[1].max(b.min[1]),
        a.min[2].max(b.min[2]),
    ];
    let ov_max = [
        a.max[0].min(b.max[0]),
        a.max[1].min(b.max[1]),
        a.max[2].min(b.max[2]),
    ];
    if (0..3).all(|k| ov_min[k] + eps < ov_max[k]) {
        Some((ov_min, ov_max))
    } else {
        None
    }
}

fn clip_segment_to_bbox(
    a: [f64; 3],
    b: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
) -> Option<(f64, f64)> {
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for k in 0..3 {
        let d = b[k] - a[k];
        if d.abs() <= 1e-12 {
            if a[k] < min[k] - 1e-9 || a[k] > max[k] + 1e-9 {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let mut t_near = (min[k] - a[k]) * inv;
            let mut t_far = (max[k] - a[k]) * inv;
            if t_near > t_far {
                std::mem::swap(&mut t_near, &mut t_far);
            }
            t0 = t0.max(t_near);
            t1 = t1.min(t_far);
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((t0, t1))
}

fn generic_tool_intersects_base(
    base: &SolidShape,
    solid: &SolidShape,
    ov_min: [f64; 3],
    ov_max: [f64; 3],
) -> bool {
    // 1. Check base face vertices, edge midpoints, and centers nudged slightly inward against solid.csg.
    let point_in_ov = |p: [f64; 3]| -> bool {
        (0..3).all(|k| p[k] >= ov_min[k] - 1e-6 && p[k] <= ov_max[k] + 1e-6)
    };
    let nudge_inward = |p: [f64; 3], n: [f64; 3]| -> [f64; 3] {
        [p[0] - n[0] * 1e-5, p[1] - n[1] * 1e-5, p[2] - n[2] * 1e-5]
    };
    for f in &base.faces {
        if point_in_ov(f.center_hint) {
            let q = nudge_inward(f.center_hint, f.normal_hint);
            if base.csg.contains(q) && solid.csg.contains(q) {
                return true;
            }
        }
        for &p in f.vertices.as_chunks::<3>().0 {
            if point_in_ov(p) {
                let q = nudge_inward(p, f.normal_hint);
                if base.csg.contains(q) && solid.csg.contains(q) {
                    return true;
                }
            }
        }
        for i in 0..f.outer_loop.len() {
            let a = f.outer_loop[i];
            let b = f.outer_loop[(i + 1) % f.outer_loop.len()];
            if let Some((t0, t1)) = clip_segment_to_bbox(a, b, ov_min, ov_max) {
                for frac in [0.25, 0.5, 0.75] {
                    let t = t0 + frac * (t1 - t0);
                    let p = [
                        a[0] + t * (b[0] - a[0]),
                        a[1] + t * (b[1] - a[1]),
                        a[2] + t * (b[2] - a[2]),
                    ];
                    let q = nudge_inward(p, f.normal_hint);
                    if base.csg.contains(q) && solid.csg.contains(q) {
                        return true;
                    }
                }
            }
        }
    }

    // 2. Check solid edge/face segments clipped to the overlapping bbox.
    for f in &solid.faces {
        if point_in_ov(f.center_hint) {
            let q = nudge_inward(f.center_hint, f.normal_hint);
            if base.csg.contains(q) && solid.csg.contains(q) {
                return true;
            }
        }
        for i in 0..f.outer_loop.len() {
            let a = f.outer_loop[i];
            let b = f.outer_loop[(i + 1) % f.outer_loop.len()];
            if let Some((t0, t1)) = clip_segment_to_bbox(a, b, ov_min, ov_max) {
                for frac in [0.25, 0.5, 0.75] {
                    let t = t0 + frac * (t1 - t0);
                    let p = [
                        a[0] + t * (b[0] - a[0]),
                        a[1] + t * (b[1] - a[1]),
                        a[2] + t * (b[2] - a[2]),
                    ];
                    let q = nudge_inward(p, f.normal_hint);
                    if base.csg.contains(q) && solid.csg.contains(q) {
                        return true;
                    }
                }
            }
        }
    }
    for e in &solid.edges {
        for seg in e.polyline.as_chunks::<3>().0.windows(2) {
            let [a, b] = [seg[0], seg[1]];
            if let Some((t0, t1)) = clip_segment_to_bbox(a, b, ov_min, ov_max) {
                for frac in [0.25, 0.5, 0.75] {
                    let t = t0 + frac * (t1 - t0);
                    let p = [
                        a[0] + t * (b[0] - a[0]),
                        a[1] + t * (b[1] - a[1]),
                        a[2] + t * (b[2] - a[2]),
                    ];
                    if base.csg.contains(p) && solid.csg.contains(p) {
                        return true;
                    }
                }
            }
        }
    }

    // 3. Exact triangle-vs-triangle intersection check (catches thin diagonal/grazing cutters
    //    that slip between edge samples and the 10x10x10 voxel grid).
    if triangle_meshes_overlap_interior(&base.csg, &base.faces, &solid.csg, &solid.faces, ov_min, ov_max) {
        return true;
    }

    // 4. Sample a 10x10x10 interior grid over the overlapping bbox (base.csg ∩ solid.csg).
    const GRID: usize = 10;
    for ix in 0..GRID {
        let fx = (ix as f64 + 0.5) / GRID as f64;
        let x = ov_min[0] + fx * (ov_max[0] - ov_min[0]);
        for iy in 0..GRID {
            let fy = (iy as f64 + 0.5) / GRID as f64;
            let y = ov_min[1] + fy * (ov_max[1] - ov_min[1]);
            for iz in 0..GRID {
                let fz = (iz as f64 + 0.5) / GRID as f64;
                let z = ov_min[2] + fz * (ov_max[2] - ov_min[2]);
                let p = [x, y, z];
                if base.csg.contains(p) && solid.csg.contains(p) {
                    return true;
                }
            }
        }
    }
    false
}

fn generic_tool_escapes_base(
    base: &SolidShape,
    solid: &SolidShape,
    ov_min: [f64; 3],
    ov_max: [f64; 3],
) -> bool {
    // 1. Verify strict interior clearance: boundary-inclusive `base.csg.contains(p)` passes
    //    for flush/coplanar blind cutters (e.g. cone or rotated box flush on z=0), so check
    //    6 axis-nudged points around every face vertex, edge midpoint, and center_hint.
    const BOUNDARY_CLEARANCE: f64 = 1e-5;
    let is_strictly_inside = |p: [f64; 3]| -> bool {
        [
            [BOUNDARY_CLEARANCE, 0.0, 0.0],
            [-BOUNDARY_CLEARANCE, 0.0, 0.0],
            [0.0, BOUNDARY_CLEARANCE, 0.0],
            [0.0, -BOUNDARY_CLEARANCE, 0.0],
            [0.0, 0.0, BOUNDARY_CLEARANCE],
            [0.0, 0.0, -BOUNDARY_CLEARANCE],
        ]
        .iter()
        .all(|&[dx, dy, dz]| base.csg.contains([p[0] + dx, p[1] + dy, p[2] + dz]))
    };

    for f in &solid.faces {
        if !is_strictly_inside(f.center_hint) {
            return true;
        }
        for &p in f.vertices.as_chunks::<3>().0 {
            if !is_strictly_inside(p) {
                return true;
            }
        }
        for i in 0..f.outer_loop.len() {
            let a = f.outer_loop[i];
            let b = f.outer_loop[(i + 1) % f.outer_loop.len()];
            if !is_strictly_inside(a) {
                return true;
            }
            let mid = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), 0.5 * (a[2] + b[2])];
            if !is_strictly_inside(mid) {
                return true;
            }
        }
    }

    // 2. Sample interior grid over overlapping bbox to catch non-convex base escapes.
    const GRID: usize = 10;
    for ix in 0..GRID {
        let fx = (ix as f64 + 0.5) / GRID as f64;
        let x = ov_min[0] + fx * (ov_max[0] - ov_min[0]);
        for iy in 0..GRID {
            let fy = (iy as f64 + 0.5) / GRID as f64;
            let y = ov_min[1] + fy * (ov_max[1] - ov_min[1]);
            for iz in 0..GRID {
                let fz = (iz as f64 + 0.5) / GRID as f64;
                let z = ov_min[2] + fz * (ov_max[2] - ov_min[2]);
                let p = [x, y, z];
                if solid.csg.contains(p) && !base.csg.contains(p) {
                    return true;
                }
            }
        }
    }
    false
}

type FaceTriangleEntry = ([[f64; 3]; 3], [f64; 3], [f64; 3]);

fn collect_face_triangles_in_bbox(
    faces: &[BRepFace],
    ov_min: [f64; 3],
    ov_max: [f64; 3],
) -> Vec<FaceTriangleEntry> {
    let mut out = Vec::new();
    for f in faces {
        let verts = f.vertices.as_chunks::<3>().0;
        for &tri in f.indices.as_chunks::<3>().0 {
            let (Some(&a), Some(&b), Some(&c)) = (
                verts.get(tri[0] as usize),
                verts.get(tri[1] as usize),
                verts.get(tri[2] as usize),
            ) else {
                continue;
            };
            let bb_min = [
                a[0].min(b[0]).min(c[0]),
                a[1].min(b[1]).min(c[1]),
                a[2].min(b[2]).min(c[2]),
            ];
            let bb_max = [
                a[0].max(b[0]).max(c[0]),
                a[1].max(b[1]).max(c[1]),
                a[2].max(b[2]).max(c[2]),
            ];
            if (0..3).any(|k| bb_max[k] + 1e-6 < ov_min[k] || bb_min[k] - 1e-6 > ov_max[k]) {
                continue;
            }
            out.push(([a, b, c], bb_min, bb_max));
        }
    }
    out
}

fn triangle_meshes_overlap_interior(
    base_csg: &CsgNode,
    base_faces: &[BRepFace],
    solid_csg: &CsgNode,
    solid_faces: &[BRepFace],
    ov_min: [f64; 3],
    ov_max: [f64; 3],
) -> bool {
    let base_tris = collect_face_triangles_in_bbox(base_faces, ov_min, ov_max);
    if base_tris.is_empty() {
        return false;
    }
    let solid_tris = collect_face_triangles_in_bbox(solid_faces, ov_min, ov_max);
    if solid_tris.is_empty() {
        return false;
    }
    for &(tri_a, a_min, a_max) in &base_tris {
        for &(tri_b, b_min, b_max) in &solid_tris {
            if (0..3).any(|k| a_max[k] + 1e-7 < b_min[k] || b_max[k] + 1e-7 < a_min[k]) {
                continue;
            }
            if triangle_pair_has_interior_overlap(base_csg, solid_csg, tri_a, tri_b) {
                return true;
            }
        }
    }
    false
}

fn triangle_pair_has_interior_overlap(
    base_csg: &CsgNode,
    solid_csg: &CsgNode,
    a: [[f64; 3]; 3],
    b: [[f64; 3]; 3],
) -> bool {
    let dot = |u: [f64; 3], v: [f64; 3]| -> f64 { u[0] * v[0] + u[1] * v[1] + u[2] * v[2] };
    let lerp3 = |p: [f64; 3], q: [f64; 3], t: f64| -> [f64; 3] {
        [
            p[0] + t * (q[0] - p[0]),
            p[1] + t * (q[1] - p[1]),
            p[2] + t * (q[2] - p[2]),
        ]
    };

    let n_a_raw = super::cross(sub(a[1], a[0]), sub(a[2], a[0]));
    let len_a = norm(n_a_raw);
    if len_a < 1e-12 {
        return false;
    }
    let n_a = [n_a_raw[0] / len_a, n_a_raw[1] / len_a, n_a_raw[2] / len_a];

    let eps = 1e-9;
    let db = [
        dot(n_a, sub(b[0], a[0])),
        dot(n_a, sub(b[1], a[0])),
        dot(n_a, sub(b[2], a[0])),
    ];
    if db.iter().all(|&d| d > eps) || db.iter().all(|&d| d < -eps) {
        return false;
    }

    let n_b_raw = super::cross(sub(b[1], b[0]), sub(b[2], b[0]));
    let len_b = norm(n_b_raw);
    if len_b < 1e-12 {
        return false;
    }
    let n_b = [n_b_raw[0] / len_b, n_b_raw[1] / len_b, n_b_raw[2] / len_b];

    let da = [
        dot(n_b, sub(a[0], b[0])),
        dot(n_b, sub(a[1], b[0])),
        dot(n_b, sub(a[2], b[0])),
    ];
    if da.iter().all(|&d| d > eps) || da.iter().all(|&d| d < -eps) {
        return false;
    }

    let d_line = super::cross(n_a, n_b);
    let d_len = norm(d_line);
    if d_len > 1e-9 {
        let u = [d_line[0] / d_len, d_line[1] / d_len, d_line[2] / d_len];
        let mut pts_a = Vec::with_capacity(4);
        let mut pts_b = Vec::with_capacity(4);
        for i in 0..3 {
            if da[i].abs() <= eps {
                pts_a.push(a[i]);
            }
            let j = (i + 1) % 3;
            if (da[i] > eps && da[j] < -eps) || (da[i] < -eps && da[j] > eps) {
                let t = da[i] / (da[i] - da[j]);
                pts_a.push(lerp3(a[i], a[j], t));
            }
            if db[i].abs() <= eps {
                pts_b.push(b[i]);
            }
            if (db[i] > eps && db[j] < -eps) || (db[i] < -eps && db[j] > eps) {
                let t = db[i] / (db[i] - db[j]);
                pts_b.push(lerp3(b[i], b[j], t));
            }
        }
        if pts_a.is_empty() || pts_b.is_empty() {
            return false;
        }
        let origin_l = pts_a[0];
        let mut ta_lo = f64::INFINITY;
        let mut ta_hi = f64::NEG_INFINITY;
        for &p in &pts_a {
            let t = dot(sub(p, origin_l), u);
            ta_lo = ta_lo.min(t);
            ta_hi = ta_hi.max(t);
        }
        let mut tb_lo = f64::INFINITY;
        let mut tb_hi = f64::NEG_INFINITY;
        for &p in &pts_b {
            let t = dot(sub(p, origin_l), u);
            tb_lo = tb_lo.min(t);
            tb_hi = tb_hi.max(t);
        }
        let t_lo = ta_lo.max(tb_lo);
        let t_hi = ta_hi.min(tb_hi);
        if t_hi + 1e-9 < t_lo {
            return false;
        }
        let p_lo = [
            origin_l[0] + t_lo * u[0],
            origin_l[1] + t_lo * u[1],
            origin_l[2] + t_lo * u[2],
        ];
        let p_hi = [
            origin_l[0] + t_hi * u[0],
            origin_l[1] + t_hi * u[1],
            origin_l[2] + t_hi * u[2],
        ];

        let mut probe_dirs = Vec::with_capacity(4);
        for raw in [
            [n_a[0] + n_b[0], n_a[1] + n_b[1], n_a[2] + n_b[2]],
            [n_a[0] - n_b[0], n_a[1] - n_b[1], n_a[2] - n_b[2]],
        ] {
            let l = norm(raw);
            if l > 1e-6 {
                let du = [raw[0] / l, raw[1] / l, raw[2] / l];
                probe_dirs.push(du);
                probe_dirs.push([-du[0], -du[1], -du[2]]);
            }
        }
        if probe_dirs.len() < 4 {
            probe_dirs.push(n_a);
            probe_dirs.push([-n_a[0], -n_a[1], -n_a[2]]);
        }

        let fracs: &[f64] = if (t_hi - t_lo).abs() <= 1e-9 {
            &[0.5]
        } else {
            &[0.25, 0.5, 0.75]
        };
        for &frac in fracs {
            let p = lerp3(p_lo, p_hi, frac);
            for &du in &probe_dirs {
                for probe_eps in [1e-6, 1e-5, 1e-4] {
                    let q = [
                        p[0] + probe_eps * du[0],
                        p[1] + probe_eps * du[1],
                        p[2] + probe_eps * du[2],
                    ];
                    if base_csg.contains(q) && solid_csg.contains(q) {
                        return true;
                    }
                }
            }
        }
        return false;
    }

    // Coplanar triangles: check 2D overlap vertices/midpoints/crossings nudged off the shared plane.
    let (u_ax, v_ax) = ortho_basis(n_a);
    let a2: [[f64; 2]; 3] = a.map(|p| project_to_2d(p, a[0], u_ax, v_ax));
    let b2: [[f64; 2]; 3] = b.map(|p| project_to_2d(p, a[0], u_ax, v_ax));
    let mut cands_2d: Vec<[f64; 2]> = Vec::new();
    for p in a2 {
        if super::point_in_tri_2d(p, b2[0], b2[1], b2[2]) {
            cands_2d.push(p);
        }
    }
    for p in b2 {
        if super::point_in_tri_2d(p, a2[0], a2[1], a2[2]) {
            cands_2d.push(p);
        }
    }
    for i in 0..3 {
        let p1 = a2[i];
        let p2 = a2[(i + 1) % 3];
        for j in 0..3 {
            let q1 = b2[j];
            let q2 = b2[(j + 1) % 3];
            let dx1 = p2[0] - p1[0];
            let dy1 = p2[1] - p1[1];
            let dx2 = q2[0] - q1[0];
            let dy2 = q2[1] - q1[1];
            let denom = dx1 * dy2 - dy1 * dx2;
            if denom.abs() > 1e-12 {
                let s = ((q1[0] - p1[0]) * dy2 - (q1[1] - p1[1]) * dx2) / denom;
                let t = ((q1[0] - p1[0]) * dy1 - (q1[1] - p1[1]) * dx1) / denom;
                if (-1e-9..=1.0 + 1e-9).contains(&s) && (-1e-9..=1.0 + 1e-9).contains(&t) {
                    cands_2d.push([p1[0] + s * dx1, p1[1] + s * dy1]);
                }
            }
        }
    }
    for [cu, cv] in cands_2d {
        let p = [
            a[0][0] + cu * u_ax[0] + cv * v_ax[0],
            a[0][1] + cu * u_ax[1] + cv * v_ax[1],
            a[0][2] + cu * u_ax[2] + cv * v_ax[2],
        ];
        for sign in [1.0, -1.0] {
            for probe_eps in [1e-6, 1e-5, 1e-4] {
                let q = [
                    p[0] + sign * probe_eps * n_a[0],
                    p[1] + sign * probe_eps * n_a[1],
                    p[2] + sign * probe_eps * n_a[2],
                ];
                if base_csg.contains(q) && solid_csg.contains(q) {
                    return true;
                }
            }
        }
    }
    false
}

