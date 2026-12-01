//! Engineering solids backed by the standard-library dimensions and kernel profiles.

use std::collections::BTreeMap;
use std::f64::consts::TAU;

use cad_ir::{DimInput, FeatureSpec, HoleDepthSpec, IntInput, IrType, NodeErrorDetail};
use cad_kernel_occt::{
    BBox3, BRepFace, CsgNode, GeometryKernel, KernelOperationError, KernelPayload, ProfileFrame3D,
    ProfileLoop2D, ProfileSegment2D, SketchPlane, SolidShape, SurfaceType, SweepSpine3D,
};
use cad_math::{BSpline2D, CoordFrame3D, dot3, scale3};
use cad_stdlib::{
    HelicalSpringInput, InvoluteFlankSamples, SpringEndStyle, SpurGearInput,
    compute_helical_spring, compute_spur_gear, lookup_din6885_keyway, sample_single_tooth_profile,
};
use cad_syntax::Span;

use super::graph_mech_features::{
    PlaneFrame, accept, bbox_span, datum_origin_normal, eval_std_fastener_hole, intersect_solids,
    plane_frame, resolve_dim, resolve_int, solid_of,
};
use super::{Evaluated, FeatureError, NodeInputs, positive};

type Result<T> = std::result::Result<T, FeatureError>;

const MODEL_TOLERANCE_MM: f64 = cad_math::tolerance::KERNEL_BREP_TOLERANCE_MM;
const MAX_GEAR_TEETH: u32 = 512;
const MAX_GEAR_SECTIONS: usize = 129;
const MAX_SPRING_TURNS: f64 = 128.0;

pub(super) fn eval_stdlib_call(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated> {
    let spec = inputs
        .node
        .try_feature_spec()
        .map_err(|error| error.to_string())?;
    let span = inputs.node_span();
    match spec {
        FeatureSpec::StdFastenerHole { .. } => eval_std_fastener_hole(inputs, kernel, spec),
        FeatureSpec::SpurGear {
            module,
            teeth,
            face_width,
            pressure_angle,
            profile_shift_x,
            backlash,
            bore_diameter,
            keyway,
            hub_diameter,
            hub_length,
            origin_mm,
            axis,
        } => eval_gear(
            inputs,
            kernel,
            GearFeature {
                module,
                teeth,
                face_width,
                pressure_angle,
                profile_shift_x,
                backlash,
                bore_diameter,
                keyway,
                hub_diameter,
                hub_length,
                origin_mm,
                axis,
                helix_angle: None,
            },
        ),
        FeatureSpec::HelicalGear {
            module,
            teeth,
            face_width,
            pressure_angle,
            profile_shift_x,
            backlash,
            bore_diameter,
            keyway,
            origin_mm,
            axis,
            helix_angle,
        } => eval_gear(
            inputs,
            kernel,
            GearFeature {
                module,
                teeth,
                face_width,
                pressure_angle,
                profile_shift_x,
                backlash,
                bore_diameter,
                keyway,
                origin_mm,
                axis,
                helix_angle: Some(helix_angle),
                hub_diameter: None,
                hub_length: None,
            },
        ),
        FeatureSpec::KeywayBore {
            solid,
            origin_mm,
            axis,
            key_direction,
            shaft_diameter,
            depth,
            standard_din6885,
            custom_width,
            custom_depth,
        } => {
            let shape = solid_of(inputs, &solid)?;
            let frame = CoordFrame3D::from_origin_z_x(origin_mm, axis, Some(key_direction))
                .map_err(|error| format!("invalid keyway frame: {error}"))?;
            let diameter = dimension(inputs, &shaft_diameter, "shaft diameter")?;
            let bore = if standard_din6885 {
                BoreProfile::din(diameter)?
            } else {
                let width = custom_width
                    .as_ref()
                    .ok_or("custom keyway requires custom_width")?;
                let depth = custom_depth
                    .as_ref()
                    .ok_or("custom keyway requires custom_depth")?;
                BoreProfile::keyed(
                    diameter,
                    dimension(inputs, width, "keyway width")?,
                    dimension(inputs, depth, "keyway depth")?,
                )?
            };
            let depth = match depth {
                HoleDepthSpec::ThroughAll => None,
                HoleDepthSpec::Blind { depth } => {
                    Some(dimension(inputs, &depth, "keyway bore depth")?)
                }
            };
            accept(kernel, cut_bore(kernel, shape, frame, bore, depth, span)?)
        }
        FeatureSpec::HelicalSpring {
            wire_diameter,
            mean_diameter,
            active_coils,
            free_length,
            end_style,
            left_handed,
            origin_mm,
            axis,
        } => {
            let spring = HelicalSpringInput {
                wire_diameter_mm: dimension(inputs, &wire_diameter, "wire diameter")?,
                mean_diameter_mm: dimension(inputs, &mean_diameter, "mean coil diameter")?,
                active_coils,
                free_length_mm: dimension(inputs, &free_length, "spring free length")?,
                end_style: match end_style.as_str() {
                    "open" => SpringEndStyle::Open,
                    "closed" => SpringEndStyle::Closed,
                    "closed_ground" => SpringEndStyle::ClosedGround,
                    _ => return Err("invalid spring end style".into()),
                },
            };
            let frame = CoordFrame3D::from_origin_normal(origin_mm, axis)
                .map_err(|error| error.to_string())?;
            eval_spring(kernel, spring, frame, left_handed, span)
        }
        FeatureSpec::PrimitiveSphere { radius, origin_mm } => accept(
            kernel,
            kernel.try_make_sphere(
                origin_mm,
                dimension(inputs, &radius, "sphere radius")?,
                span,
            )?,
        ),
        FeatureSpec::PrimitiveTorus {
            major_radius,
            minor_radius,
            origin_mm,
            axis,
        } => {
            let major = dimension(inputs, &major_radius, "torus major radius")?;
            let minor = dimension(inputs, &minor_radius, "torus minor radius")?;
            if major <= minor {
                return Err("torus major radius must exceed minor radius".into());
            }
            let frame = CoordFrame3D::from_origin_normal(origin_mm, axis)
                .map_err(|error| error.to_string())?;
            accept(
                kernel,
                kernel.try_make_torus(origin_mm, frame.z_axis, major, minor, span)?,
            )
        }
        FeatureSpec::SplitBody {
            solid,
            plane,
            tool_solid,
            keep_positive,
        } => {
            let shape = solid_of(inputs, &solid)?;
            let split = match (plane, tool_solid) {
                (Some(plane), None) => {
                    let (origin, normal) = match plane_frame(inputs, &solid, &shape, &plane)? {
                        PlaneFrame::Datum { plane, offset } => datum_origin_normal(plane, offset),
                        PlaneFrame::General { origin, normal } => (origin, normal),
                    };
                    let normal = if keep_positive {
                        normal
                    } else {
                        scale3(normal, -1.0)
                    };
                    clip_to_plane(kernel, shape, origin, normal, span)?
                }
                (None, Some(tool)) => {
                    let mut tool = solid_of(inputs, &tool)?;
                    // A solid tool defines its inside as the positive side. It
                    // supplies geometry, but not PMI or semantic tags to the result.
                    tool.pmi.clear();
                    for face in &mut tool.faces {
                        face.provenance_tags.retain(|tag| tag.starts_with("cad:"));
                    }
                    let pmi = shape.pmi.clone();
                    let mut retained = if keep_positive {
                        if matches!(shape.csg, CsgNode::Box { .. })
                            && matches!(tool.csg, CsgNode::Box { .. })
                        {
                            intersect_box_solid(kernel, shape, tool)?
                        } else {
                            kernel.try_boolean_intersect_detailed(shape, tool)?
                        }
                    } else {
                        let mut outside = kernel.try_boolean_cut_many(shape, vec![tool])?;
                        if matches!(outside.payload, KernelPayload::Analytic)
                            && matches!(outside.csg, CsgNode::Subtract { .. })
                        {
                            super::check_watertight(kernel, &outside)?;
                            rebuild_preview_bounds(&mut outside);
                        }
                        outside
                    };
                    retained.pmi = pmi;
                    retained
                }
                _ => return Err("split body requires exactly one plane or tool solid".into()),
            };
            accept(kernel, split)
        }
        _ => Err("unsupported typed StdLibCall".into()),
    }
}

fn intersect_box_solid(
    kernel: &dyn GeometryKernel,
    target: SolidShape,
    tool: SolidShape,
) -> Result<SolidShape> {
    let target_faces = target.faces.clone();
    let mut result = intersect_solids(kernel, target, tool)?;
    for face in &mut result.faces {
        if let Some(parent) = target_faces.iter().find(|parent| {
            dot3(face.normal_hint, parent.normal_hint) > 1.0 - 1e-8
                && dot3(
                    cad_math::sub3(face.center_hint, parent.center_hint),
                    parent.normal_hint,
                )
                .abs()
                    <= MODEL_TOLERANCE_MM
        }) {
            face.provenance_tags.clone_from(&parent.provenance_tags);
        }
    }
    Ok(result)
}

fn dimension(inputs: &NodeInputs<'_>, dim: &DimInput, label: &str) -> Result<f64> {
    Ok(positive(resolve_dim(inputs, dim, IrType::Length)?, label)?)
}

struct GearFeature {
    module: DimInput,
    teeth: IntInput,
    face_width: DimInput,
    pressure_angle: Option<DimInput>,
    profile_shift_x: Option<f64>,
    backlash: Option<DimInput>,
    bore_diameter: Option<DimInput>,
    keyway: bool,
    hub_diameter: Option<DimInput>,
    hub_length: Option<DimInput>,
    origin_mm: [f64; 3],
    axis: [f64; 3],
    helix_angle: Option<DimInput>,
}

fn eval_gear(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
    gear: GearFeature,
) -> Result<Evaluated> {
    let optional_dim = |dim: &Option<DimInput>, ty| {
        dim.as_ref()
            .map(|dim| resolve_dim(inputs, dim, ty))
            .transpose()
    };
    let teeth = u32::try_from(resolve_int(inputs, &gear.teeth)?)
        .map_err(|_| "gear tooth count must be positive and fit in u32")?;
    if teeth > MAX_GEAR_TEETH {
        return Err(
            format!("gear tooth count exceeds the evaluator limit of {MAX_GEAR_TEETH}").into(),
        );
    }
    let defaults = SpurGearInput::default();
    let spec = compute_spur_gear(&SpurGearInput {
        module_mm: dimension(inputs, &gear.module, "gear module")?,
        teeth,
        pressure_angle_deg: optional_dim(&gear.pressure_angle, IrType::Angle)?
            .unwrap_or(defaults.pressure_angle_deg),
        profile_shift_x: gear.profile_shift_x.unwrap_or_default(),
        backlash_mm: optional_dim(&gear.backlash, IrType::Length)?.unwrap_or_default(),
        helix_angle_deg: optional_dim(&gear.helix_angle, IrType::Angle)?.unwrap_or_default(),
        ..defaults
    })
    .map_err(|error| error.to_string())?;
    let width = dimension(inputs, &gear.face_width, "gear face width")?;
    let root_radius = spec.root_diameter_mm / 2.0;
    let tip_radius = spec.tip_diameter_mm / 2.0;
    let frame = CoordFrame3D::from_origin_normal(gear.origin_mm, gear.axis)
        .map_err(|error| error.to_string())?;
    let hub = match (gear.hub_diameter, gear.hub_length) {
        (Some(dia), Some(length)) => {
            let dia = dimension(inputs, &dia, "hub diameter")?;
            if dia >= spec.root_diameter_mm {
                return Err("hub diameter must be smaller than the gear root diameter".into());
            }
            Some((dia, dimension(inputs, &length, "hub length")?))
        }
        (None, None) => None,
        _ => return Err("gear hub requires both a diameter and a length".into()),
    };
    let bore = match gear.bore_diameter {
        Some(dia) => {
            let dia = dimension(inputs, &dia, "gear bore diameter")?;
            let bore = if gear.keyway {
                BoreProfile::din(dia)?
            } else {
                BoreProfile::round(dia)
            };
            let limit = hub.map_or(root_radius, |(diameter, _)| diameter / 2.0);
            if bore.max_radius() >= limit {
                return Err(
                    "gear bore or keyway reaches the outside of the hub or gear root".into(),
                );
            }
            Some(bore)
        }
        None if gear.keyway => return Err("a gear keyway requires a bore diameter".into()),
        None => None,
    };

    let span = inputs.node_span();
    let profile = gear_profile(&spec)?;
    let twist = spec.helix_lead_mm.map_or(0.0, |lead| {
        TAU * (width / lead) * spec.helix_angle_deg.signum()
    });
    let mut body = if twist.abs() <= 1e-10 {
        kernel.try_extrude_profile(SketchPlane::Xy, 0.0, &[profile], width, false, span)?
    } else {
        let steps = (twist.abs() / (TAU / 48.0)).ceil().max(3.0) as usize;
        if steps >= MAX_GEAR_SECTIONS {
            return Err("helical gear twist exceeds the supported loft span".into());
        }
        let frames: Vec<_> = (0..=steps)
            .map(|index| {
                let t = index as f64 / steps as f64;
                let (sin, cos) = (twist * t).sin_cos();
                ProfileFrame3D {
                    origin_mm: [0.0, 0.0, width * t],
                    normal: [0.0, 0.0, 1.0],
                    x_dir: [cos, sin, 0.0],
                }
            })
            .collect();
        let sections: Vec<_> = frames.iter().map(|_| vec![profile.clone()]).collect();
        kernel.try_loft_profiles_loops(&frames, &sections, false, span)?
    };
    if let Some((diameter, length)) = hub {
        let overlap = if matches!(body.payload, KernelPayload::Analytic) {
            // The analytic union stitches the cap and wall using their shared ring.
            0.0
        } else {
            (10.0 * MODEL_TOLERANCE_MM).min(width / 2.0)
        };
        let hub = kernel.try_make_cylinder(
            diameter,
            length + overlap,
            [0.0, 0.0, width - overlap],
            [0.0, 0.0, 1.0],
            span,
        )?;
        body = kernel.try_boolean_union_detailed(vec![body, hub], &inputs.node.name)?;
    }
    if let Some(bore) = bore {
        body = cut_bore(kernel, body, CoordFrame3D::world(), bore, None, span)?;
    }
    tag_gear_faces(&mut body, teeth, width, twist, root_radius, tip_radius);
    body.part_name.clone_from(&inputs.node.name);
    let body = place_solid(kernel, body, frame)?;
    accept_with_warning(
        kernel,
        body,
        "W_GEAR_UNDERCUT",
        "gear",
        spec.undercut_warning,
    )
}

fn gear_profile(spec: &cad_stdlib::SpurGearSpec) -> Result<ProfileLoop2D> {
    let tooth = sample_single_tooth_profile(spec, 12).map_err(|error| error.to_string())?;
    let right_start = tooth
        .right_root_line_start
        .unwrap_or(tooth.right_flank.points[0]);
    let left_end = tooth
        .left_root_line_end
        .unwrap_or(*tooth.left_flank.points.last().unwrap());
    let right = flank_segment(&tooth.right_flank, tooth.right_root_line_start, true)?;
    let left = flank_segment(&tooth.left_flank, tooth.left_root_line_end, false)?;
    let pitch = TAU / f64::from(spec.teeth);
    let tip_start = *tooth.right_flank.points.last().unwrap();
    let tip_end = tooth.left_flank.points[0];
    let mut segments = Vec::with_capacity(4 * spec.teeth as usize);
    for tooth_index in 0..spec.teeth {
        let angle = pitch * f64::from(tooth_index);
        let rotate = |point| rotate_2d(point, angle);
        segments.push(rotate_spline(right.clone(), angle));
        segments.push(ProfileSegment2D::Arc {
            start: rotate(tip_start),
            mid: rotate(tooth.tip_arc_mid),
            end: rotate(tip_end),
        });
        segments.push(rotate_spline(left.clone(), angle));
        segments.push(ProfileSegment2D::Arc {
            start: rotate(left_end),
            mid: rotate(tooth.next_root_start),
            end: rotate_2d(
                right_start,
                pitch * f64::from((tooth_index + 1) % spec.teeth),
            ),
        });
    }
    Ok(ProfileLoop2D {
        segments,
        polygon_2d: Vec::new(),
        is_outer: true,
    })
}

fn flank_segment(
    flank: &InvoluteFlankSamples,
    root: Option<[f64; 2]>,
    at_start: bool,
) -> Result<ProfileSegment2D> {
    let spline = BSpline2D::interpolate_with_tangents(
        &flank.points,
        false,
        Some(flank.start_tangent),
        Some(flank.end_tangent),
    )
    .map_err(|error| error.to_string())?;
    let mut segment = ProfileSegment2D::from_cad_math_bspline(&spline);
    // Below the base circle, extend the flank radially in the same B-spline edge.
    // Collinear Bézier poles represent the line exactly and preserve its tangent.
    if let Some(root) = root
        && let ProfileSegment2D::BSpline2D {
            degree,
            poles,
            knots,
            multiplicities,
            ..
        } = &mut segment
    {
        let splice = if at_start { 0 } else { poles.len() - 1 };
        let knot = if at_start { 0 } else { knots.len() - 1 };
        let endpoint = poles[splice];
        let count = *degree as usize;
        let line = (0..count).map(|index| {
            let t = if at_start { index } else { count - index - 1 } as f64 / count as f64;
            std::array::from_fn(|i| (endpoint[i] - root[i]).mul_add(t, root[i]))
        });
        multiplicities[knot] = *degree as i32;
        if at_start {
            poles.splice(..0, line);
            knots.insert(0, knots[0] - 1.0);
            multiplicities.insert(0, *degree as i32 + 1);
        } else {
            poles.extend(line);
            knots.push(knots[knot] + 1.0);
            multiplicities.push(*degree as i32 + 1);
        }
    }
    Ok(segment)
}

fn rotate_spline(mut spline: ProfileSegment2D, angle: f64) -> ProfileSegment2D {
    if let ProfileSegment2D::BSpline2D { poles, .. } = &mut spline {
        for pole in poles {
            *pole = rotate_2d(*pole, angle);
        }
    }
    spline
}

fn rotate_2d([x, y]: [f64; 2], angle: f64) -> [f64; 2] {
    let (sin, cos) = angle.sin_cos();
    [x * cos - y * sin, x * sin + y * cos]
}

fn tag_gear_faces(body: &mut SolidShape, teeth: u32, width: f64, twist: f64, root: f64, tip: f64) {
    let pitch = TAU / f64::from(teeth);
    let tolerance = MODEL_TOLERANCE_MM.max((tip - root) * 1e-4);
    for face in &mut body.faces {
        let z = face.center_hint[2];
        if face.surface_type == SurfaceType::Plane && face.normal_hint[2].abs() > 1.0 - 1e-8 {
            let tag = if z.abs() <= tolerance && face.normal_hint[2] < 0.0 {
                Some("gear_bottom")
            } else if (z - width).abs() <= tolerance && face.normal_hint[2] > 0.0 {
                Some("gear_top")
            } else if z > width + tolerance && face.normal_hint[2] > 0.0 {
                Some("hub_top")
            } else {
                None
            };
            if let Some(tag) = tag {
                face.provenance_tags.push(tag.to_owned());
            }
            continue;
        }
        // Untwist each boundary vertex before finding the tooth. End-section vertices
        // avoid the small radial interpolation error of a smooth helical loft.
        let points = face.vertices.as_chunks::<3>().0;
        let on_end = |z: f64| z.abs() <= tolerance || (z - width).abs() <= tolerance;
        let has_end = points.iter().any(|&[_, _, z]| on_end(z));
        if let Some([x, y, z]) = points.iter().copied().find(|&[x, y, z]| {
            let r = x.hypot(y);
            (!has_end || on_end(z)) && r > root + tolerance && r < tip - tolerance
        }) {
            let angle = y.atan2(x) - twist * (z / width);
            let tooth = (angle / pitch).round();
            let index = (tooth as i64).rem_euclid(i64::from(teeth));
            let side = if angle < tooth * pitch {
                "right"
            } else {
                "left"
            };
            face.provenance_tags.push(format!("tooth_flank[{index}]"));
            face.provenance_tags
                .push(format!("tooth_flank[{index}].{side}"));
        }
    }
}

#[derive(Clone, Copy)]
struct BoreProfile {
    radius: f64,
    slot: Option<(f64, f64)>, // half-width, outer X of the keyway seat
}

impl BoreProfile {
    fn round(diameter: f64) -> Self {
        Self {
            radius: diameter / 2.0,
            slot: None,
        }
    }

    fn din(diameter: f64) -> Result<Self> {
        let spec = lookup_din6885_keyway(diameter).map_err(|error| error.to_string())?;
        Self::keyed(diameter, spec.key_width_mm, spec.hub_depth_mm)
    }

    fn keyed(diameter: f64, width: f64, depth: f64) -> Result<Self> {
        if width >= diameter {
            return Err("keyway width must be smaller than the bore diameter".into());
        }
        let mut bore = Self::round(diameter);
        bore.slot = Some((width / 2.0, bore.radius + depth));
        Ok(bore)
    }

    fn max_radius(self) -> f64 {
        self.slot
            .map_or(self.radius, |(half_width, seat)| half_width.hypot(seat))
    }

    fn loop_2d(self) -> ProfileLoop2D {
        let mut segments = Vec::new();
        if let Some((half_width, seat)) = self.slot {
            let start_angle = (half_width / self.radius).asin();
            let delta = (TAU - 2.0 * start_angle) / 3.0;
            let start = [self.radius * start_angle.cos(), half_width];
            let end = [start[0], -half_width];
            let mut from = start;
            for index in 0..3 {
                let angle = start_angle + index as f64 * delta;
                let to = if index == 2 {
                    end
                } else {
                    rotate_2d([self.radius, 0.0], angle + delta)
                };
                segments.push(ProfileSegment2D::Arc {
                    start: from,
                    mid: rotate_2d([self.radius, 0.0], angle + delta / 2.0),
                    end: to,
                });
                from = to;
            }
            let corners = [end, [seat, -half_width], [seat, half_width], start];
            segments.extend(corners.windows(2).map(|pair| ProfileSegment2D::Line {
                start: pair[0],
                end: pair[1],
            }));
        } else {
            segments.push(ProfileSegment2D::Circle {
                center: [0.0; 2],
                radius: self.radius,
                ccw: true,
            });
        }
        ProfileLoop2D {
            segments,
            polygon_2d: Vec::new(),
            is_outer: true,
        }
    }
}

fn cut_bore(
    kernel: &dyn GeometryKernel,
    shape: SolidShape,
    frame: CoordFrame3D,
    bore: BoreProfile,
    depth: Option<f64>,
    span: Span,
) -> Result<SolidShape> {
    let (min, max) = bbox_span(&shape, frame.origin, frame.z_axis);
    let margin = (10.0 * MODEL_TOLERANCE_MM).max((max - min) * 1e-6);
    let (start, end) = depth.map_or((min - margin, max + margin), |d| (-margin, d));
    let tool = if bore.slot.is_none() {
        kernel.try_make_cylinder(
            2.0 * bore.radius,
            end - start,
            frame.local_to_world_point([0.0, 0.0, start]),
            frame.z_axis,
            span,
        )?
    } else {
        let local = kernel.try_extrude_profile(
            SketchPlane::Xy,
            start,
            &[bore.loop_2d()],
            end - start,
            false,
            span,
        )?;
        place_solid(kernel, local, frame)?
    };
    let before = kernel.check_solid(&shape).volume_mm3;
    let mut result = kernel.try_boolean_cut_many(shape, vec![tool])?;
    let after = kernel.check_solid(&result).volume_mm3;
    if before - after <= f64::EPSILON * before.abs().max(1.0) {
        return Err("keyway or bore did not remove material".into());
    }
    tag_bore_faces(&mut result, frame, bore, start, end);
    Ok(result)
}

fn tag_bore_faces(
    shape: &mut SolidShape,
    frame: CoordFrame3D,
    bore: BoreProfile,
    start: f64,
    end: f64,
) {
    let tol = MODEL_TOLERANCE_MM.max(bore.radius * 1e-6);
    for face in &mut shape.faces {
        if face.surface_type == SurfaceType::Plane
            && dot3(face.normal_hint, frame.z_axis).abs() > 1.0 - 1e-8
        {
            continue;
        }
        let points = face.vertices.as_chunks::<3>().0;
        if points.len() < 3 {
            continue;
        }
        let points = || {
            points
                .iter()
                .map(|&point| frame.world_to_local_point(point))
        };
        if !points().all(|[_, _, z]| z >= start - tol && z <= end + tol) {
            continue;
        }
        if let Some((half_width, seat)) = bore.slot
            && face.surface_type == SurfaceType::Plane
            && points().all(|[x, y, _]| (x - seat).abs() <= tol && y.abs() <= half_width + tol)
        {
            face.provenance_tags.push("keyway_seat".to_owned());
        } else if points().all(|[x, y, _]| (x.hypot(y) - bore.radius).abs() <= tol) {
            face.provenance_tags.push("bore_wall".to_owned());
        }
    }
}

fn eval_spring(
    kernel: &dyn GeometryKernel,
    input: HelicalSpringInput,
    frame: CoordFrame3D,
    left_handed: bool,
    span: Span,
) -> Result<Evaluated> {
    let spec = compute_helical_spring(&input).map_err(|error| error.to_string())?;
    if spec.total_coils > MAX_SPRING_TURNS {
        return Err(
            format!("spring exceeds the evaluator limit of {MAX_SPRING_TURNS} turns").into(),
        );
    }
    let radius = input.mean_diameter_mm / 2.0;
    let wire_radius = input.wire_diameter_mm / 2.0;
    let circumference = TAU * radius;
    let hand = if left_handed { -1.0 } else { 1.0 };
    let ground = input.end_style == SpringEndStyle::ClosedGround;
    let closed = input.end_style != SpringEndStyle::Open;
    // Adjacent turns are closer in the direction normal to the wire than in Z.
    let end_pitch = input.wire_diameter_mm
        / (1.0 - (input.wire_diameter_mm / circumference).powi(2)).sqrt()
        + 10.0 * MODEL_TOLERANCE_MM;
    let exact_ends = closed && kernel.supports_authoritative_delivery();
    // Leave additional clearance for the fused transition between exact helices.
    let end_pitch = if exact_ends {
        end_pitch + 0.01 * input.wire_diameter_mm
    } else {
        end_pitch
    };
    let mut pitch = spec.pitch_mm;
    let mut end_margin = 0.0;
    for _ in 0..3 {
        let cap_pitch = if closed { end_pitch } else { pitch };
        end_margin = if ground {
            0.0
        } else {
            wire_radius * circumference / circumference.hypot(cap_pitch)
        };
        let rise = input.free_length_mm - 2.0 * end_margin;
        pitch = if closed {
            (rise - 2.0 * end_pitch) / input.active_coils
        } else {
            rise / input.active_coils
        };
    }
    if pitch < end_pitch {
        return Err("spring free length leaves insufficient clearance between turns".into());
    }
    let tangent = |turn: f64, pitch: f64| {
        let (sin, cos) = (hand * TAU * turn).sin_cos();
        [
            -hand * circumference * sin,
            hand * circumference * cos,
            pitch,
        ]
    };
    let circle = BoreProfile::round(input.wire_diameter_mm).loop_2d();
    let uniform_helix = |from: f64, to: f64, z: f64, local_pitch: f64| {
        let [x, y] = rotate_2d([1.0, 0.0], hand * TAU * from);
        let frame = ProfileFrame3D {
            origin_mm: [radius * x, radius * y, z],
            normal: tangent(from, local_pitch),
            x_dir: [x, y, 0.0],
        };
        let spine = SweepSpine3D::Helix {
            radius_mm: radius,
            pitch_mm: local_pitch,
            turns: to - from,
            origin_mm: [0.0, 0.0, z],
            axis: [0.0, 0.0, 1.0],
            x_dir: [x, y, 0.0],
            left_handed,
            samples_per_turn: 48,
        };
        kernel.try_sweep_curve_profile_loops(
            frame,
            std::slice::from_ref(&circle),
            &spine,
            false,
            span,
        )
    };
    let mut body = if exact_ends {
        // Use three native helix sweeps with a short transition overlap. The
        // variable-pitch single pipe is not robust for closely spaced turns in OCCT.
        let overlap = (1.5 * wire_radius / circumference).min(input.active_coils / 4.0);
        let last_active = 1.0 + input.active_coils;
        let pieces = vec![
            uniform_helix(0.0, 1.0 + overlap, end_margin, end_pitch)?,
            uniform_helix(
                1.0 - overlap,
                last_active + overlap,
                end_margin + end_pitch - overlap * pitch,
                pitch,
            )?,
            uniform_helix(
                last_active - overlap,
                spec.total_coils,
                end_margin + end_pitch + input.active_coils * pitch - overlap * end_pitch,
                end_pitch,
            )?,
        ];
        kernel.try_boolean_union_detailed(pieces, "spring")?
    } else if closed {
        // Blend smoothly between the inactive and active pitches while conserving
        // axial advance. The transition straddles each nominal end of the active coil.
        let blend = 0.125_f64.min(input.active_coils / 4.0);
        let ramp = |turn: f64, center: f64| {
            let x = (turn - center + blend) / (2.0 * blend);
            if x <= 0.0 {
                0.0
            } else if x >= 1.0 {
                turn - center
            } else {
                2.0 * blend * x.powi(3) * (1.0 - x / 2.0)
            }
        };
        let steps = (spec.total_coils * 24.0).ceil() as usize;
        let points = (0..=steps)
            .map(|index| {
                let turn = spec.total_coils * (index as f64 / steps as f64);
                let [x, y] = rotate_2d([radius, 0.0], hand * TAU * turn);
                let active = ramp(turn, 1.0) - ramp(turn, 1.0 + input.active_coils);
                [
                    x,
                    y,
                    end_margin + end_pitch * turn + (pitch - end_pitch) * active,
                ]
            })
            .collect();
        let frame = ProfileFrame3D {
            origin_mm: [radius, 0.0, end_margin],
            normal: tangent(0.0, end_pitch),
            x_dir: [1.0, 0.0, 0.0],
        };
        let spine = SweepSpine3D::BSplineInterpolate {
            points,
            closed: false,
            start_tangent: Some(frame.normal),
            end_tangent: Some(tangent(spec.total_coils, end_pitch)),
            samples_per_span: 2,
        };
        kernel.try_sweep_curve_profile_loops(frame, &[circle], &spine, false, span)?
    } else {
        uniform_helix(0.0, spec.total_coils, end_margin, pitch)?
    };
    if ground {
        for (origin, normal) in [
            ([0.0; 3], [0.0, 0.0, 1.0]),
            ([0.0, 0.0, input.free_length_mm], [0.0, 0.0, -1.0]),
        ] {
            if exact_ends {
                let frame = CoordFrame3D::from_origin_normal(origin, normal)
                    .map_err(|error| error.to_string())?;
                let cutter = bounded_plane_cutter(kernel, &body, frame, span)?;
                body = kernel.try_boolean_cut_many(body, vec![cutter])?;
            } else {
                body = clip_to_plane(kernel, body, origin, normal, span)?;
            }
        }
    }
    accept_with_warning(
        kernel,
        place_solid(kernel, body, frame)?,
        "W_SPRING_INDEX",
        "spring",
        spec.spring_index_warning,
    )
}

fn clip_to_plane(
    kernel: &dyn GeometryKernel,
    shape: SolidShape,
    origin: [f64; 3],
    normal: [f64; 3],
    span: Span,
) -> Result<SolidShape> {
    let (min, max) = bbox_span(&shape, origin, normal);
    if max <= MODEL_TOLERANCE_MM {
        return Err("split plane leaves no material on the selected side".into());
    }
    if min >= -MODEL_TOLERANCE_MM {
        return Ok(shape);
    }
    match kernel.try_make_half_space(origin, normal, span) {
        Ok(half) => {
            let pmi = shape.pmi.clone();
            let mut clipped = kernel.try_boolean_intersect_detailed(shape, half)?;
            clipped.pmi = pmi;
            Ok(clipped)
        }
        Err(KernelOperationError::Unsupported(_))
            if matches!(shape.payload, KernelPayload::Analytic) =>
        {
            let frame = CoordFrame3D::from_origin_normal(origin, normal)
                .map_err(|error| error.to_string())?;
            if !shape.exact_brep
                || shape
                    .faces
                    .iter()
                    .any(|f| f.surface_type != SurfaceType::Plane)
            {
                return clip_sampled_solid(kernel, shape, frame, span);
            }
            // Use the existing planar subtractor. The other five faces of this
            // bounded cutter are strictly outside the stock's projected bounds.
            let tool = bounded_plane_cutter(kernel, &shape, frame, span)?;
            let mut result = kernel.try_boolean_cut_many(shape, vec![tool])?;
            super::check_watertight(kernel, &result)?;
            // A subtraction's CSG bounds still include the discarded half.
            rebuild_preview_bounds(&mut result);
            Ok(result)
        }
        Err(error) => Err(error.into()),
    }
}

fn bounded_plane_cutter(
    kernel: &dyn GeometryKernel,
    shape: &SolidShape,
    frame: CoordFrame3D,
    span: Span,
) -> Result<SolidShape> {
    let (x_min, x_max) = bbox_span(shape, frame.origin, frame.x_axis);
    let (y_min, y_max) = bbox_span(shape, frame.origin, frame.y_axis);
    let (min, max) = bbox_span(shape, frame.origin, frame.z_axis);
    let margin = (x_max - x_min).max(y_max - y_min).max(max - min).max(1.0) * 0.01;
    let rectangle = [
        [x_min - margin, y_min - margin],
        [x_max + margin, y_min - margin],
        [x_max + margin, y_max + margin],
        [x_min - margin, y_max + margin],
    ];
    let tool = kernel.try_extrude(SketchPlane::Xy, &rectangle, -min + margin, false, span)?;
    let frame = CoordFrame3D {
        origin: frame.local_to_world_point([0.0, 0.0, min - margin]),
        ..frame
    };
    place_solid(kernel, tool, frame)
}

fn rebuild_preview_bounds(shape: &mut SolidShape) {
    let triangles: Vec<_> = shape
        .faces
        .iter()
        .flat_map(BRepFace::mesh_triangles)
        .collect();
    let mut bbox = BBox3::empty();
    for &point in triangles.iter().flatten() {
        bbox.expand_point(point);
    }
    shape.csg = CsgNode::Mesh {
        bbox,
        triangles,
        closed: true,
    };
    shape.exact_brep = false;
}

/// Clip a curved preview using its sampled triangles. The regular planar
/// kernel produces the cap, including any inner loops. Reject an ambiguous
/// contour rather than passing an open boundary downstream.
fn clip_sampled_solid(
    kernel: &dyn GeometryKernel,
    mut shape: SolidShape,
    frame: CoordFrame3D,
    span: Span,
) -> Result<SolidShape> {
    use cad_math::{add3, cross3, norm3, sub3};

    type Key = [i64; 2];
    let distance = |point| dot3(sub3(point, frame.origin), frame.z_axis);
    let on_plane = |d: f64| d.abs() <= MODEL_TOLERANCE_MM;
    let key = |point| {
        let [x, y, _] = frame.world_to_local_point(point);
        [x, y].map(|v| (v / MODEL_TOLERANCE_MM).round() as i64)
    };
    let mut edges = BTreeMap::<(Key, Key), [f64; 3]>::new();
    let mut faces = Vec::with_capacity(shape.faces.len());
    for face in shape.faces.drain(..) {
        let mut fragments = Vec::new();
        let mut trimmed = false;
        for triangle in face.mesh_triangles() {
            let distances = triangle.map(distance);
            trimmed |= distances.iter().any(|&d| d < -MODEL_TOLERANCE_MM);
            if distances.iter().all(|&d| d < -MODEL_TOLERANCE_MM) {
                continue;
            }
            let mut polygon = Vec::with_capacity(4);
            for i in 0..3 {
                let j = (i + 1) % 3;
                let (a, b) = (triangle[i], triangle[j]);
                let (da, db) = (distances[i], distances[j]);
                if da >= -MODEL_TOLERANCE_MM {
                    polygon.push(if on_plane(da) {
                        sub3(a, scale3(frame.z_axis, da))
                    } else {
                        a
                    });
                }
                if !on_plane(da) && !on_plane(db) && da.is_sign_positive() != db.is_sign_positive()
                {
                    // Always interpolate in the same direction on shared edges.
                    let (low, high, lo, hi) = if da < db {
                        (a, b, da, db)
                    } else {
                        (b, a, db, da)
                    };
                    polygon.push(add3(low, scale3(sub3(high, low), -lo / (hi - lo))));
                }
            }
            if polygon.len() < 3 {
                continue;
            }
            for (&a, &b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
                if on_plane(distance(a)) && on_plane(distance(b)) {
                    let (from, to) = (key(a), key(b));
                    if from != to && edges.remove(&(to, from)).is_none() {
                        edges.insert((from, to), a);
                    }
                }
            }
            fragments.push(polygon);
        }
        if !trimmed {
            faces.push(face);
            continue;
        }
        for (index, polygon) in fragments.into_iter().enumerate() {
            let area_normal = cross3(sub3(polygon[1], polygon[0]), sub3(polygon[2], polygon[0]));
            let area = norm3(area_normal);
            if area <= f64::EPSILON {
                continue;
            }
            let normal_hint = scale3(area_normal, 1.0 / area);
            let mut indices = vec![0, 1, 2];
            let mut area_mm2 = area / 2.0;
            if polygon.len() == 4 {
                indices.extend([0, 2, 3]);
                area_mm2 += norm3(cross3(
                    sub3(polygon[2], polygon[0]),
                    sub3(polygon[3], polygon[0]),
                )) / 2.0;
            }
            faces.push(BRepFace {
                face_id: format!("{}:clip:{index}", face.face_id),
                surface_type: if face.surface_type == SurfaceType::Plane {
                    SurfaceType::Plane
                } else {
                    SurfaceType::Mesh
                },
                normal_hint,
                center_hint: scale3(
                    polygon.iter().copied().fold([0.0; 3], add3),
                    1.0 / polygon.len() as f64,
                ),
                area_mm2,
                vertices: polygon.iter().flatten().copied().collect(),
                normals: normal_hint.repeat(polygon.len()),
                indices,
                outer_loop: polygon,
                provenance_tags: face.provenance_tags.clone(),
                ast_span: face.ast_span,
                ..Default::default()
            });
        }
    }
    let mut next = BTreeMap::<Key, (Key, [f64; 3])>::new();
    for ((from, to), point) in edges {
        if next.insert(from, (to, point)).is_some() {
            return Err("analytic split has a branching section contour".into());
        }
    }
    let mut profiles = Vec::new();
    while let Some((&start, _)) = next.first_key_value() {
        let mut polygon_2d = Vec::new();
        let mut current = start;
        loop {
            let (to, point) = next
                .remove(&current)
                .ok_or("analytic split has an open section contour")?;
            let [x, y, _] = frame.world_to_local_point(point);
            polygon_2d.push([x, y]);
            if to == start {
                break;
            }
            current = to;
        }
        let orientation = polygon_2d
            .iter()
            .zip(polygon_2d.iter().cycle().skip(1))
            .map(|([x, y], [u, v])| x * v - y * u)
            .sum::<f64>();
        profiles.push(ProfileLoop2D {
            segments: Vec::new(),
            polygon_2d,
            is_outer: orientation > 0.0,
        });
    }
    shape.edges.retain(|edge| {
        edge.polyline
            .as_chunks::<3>()
            .0
            .iter()
            .all(|&p| distance(p) >= -MODEL_TOLERANCE_MM)
    });
    if !profiles.is_empty() {
        let cap = kernel.try_extrude_profile(SketchPlane::Xy, 0.0, &profiles, 1.0, false, span)?;
        let cap = place_solid(kernel, cap, frame)?;
        faces.extend(
            cap.faces
                .into_iter()
                .filter(|face| dot3(face.normal_hint, frame.z_axis) < -1.0 + 1e-9),
        );
        shape.edges.extend(cap.edges.into_iter().filter(|edge| {
            !edge.polyline.is_empty()
                && edge
                    .polyline
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .all(|&p| on_plane(distance(p)))
        }));
    }
    shape.faces = faces;
    rebuild_preview_bounds(&mut shape);
    super::check_watertight(kernel, &shape)?;
    Ok(shape)
}

fn place_solid(
    kernel: &dyn GeometryKernel,
    solid: SolidShape,
    frame: CoordFrame3D,
) -> Result<SolidShape> {
    if frame == CoordFrame3D::world() {
        return Ok(solid);
    }
    kernel
        .transform(&solid, frame.to_world_matrix().into())
        .map_err(|error| error.to_string().into())
}

fn accept_with_warning(
    kernel: &dyn GeometryKernel,
    shape: SolidShape,
    code: &str,
    operation: &str,
    warning: Option<String>,
) -> Result<Evaluated> {
    let evaluated = accept(kernel, shape)?;
    match (evaluated, warning) {
        (Evaluated::Solid(solid, topo), Some(message)) => Ok(Evaluated::SolidWithWarnings(
            solid,
            topo,
            vec![NodeErrorDetail {
                code: code.to_owned(),
                operation: Some(operation.to_owned()),
                native_status: None,
                message,
            }],
        )),
        (evaluated, _) => Ok(evaluated),
    }
}
