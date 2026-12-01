//! Evaluation of datum geometry, 3D curves, and rigid solid placement.

use cad_ir::{
    Curve3DDef, DatumFrameDef, DatumPlane, DatumPlaneDef, FeatureSpec, IrType, NodeId,
    Point3Input, SketchDimValue, TransformSpec,
};
use cad_kernel_occt::{GeometryKernel, SweepSpine3D, freeform::Helix3D};
use cad_math::{
    BSpline3D, CoordFrame3D, Mat4, add3, cross3, dist3, dot3, finite3, normalize3, scale3, sub3,
    tolerance::LINEAR_TOLERANCE_MM,
};

use crate::sketch_sample::sample_parametric_curve;

use super::{
    CachedOutput, Evaluated, FeatureError, NodeInputs,
    graph_mech_features::{accept, solid_of},
    graph_sketch_form::{feature_spec, resolve_dim, resolve_sketch_dim},
};

/// Evaluated 3D curve cached in world coordinates (mm).
#[derive(Debug, Clone)]
pub struct EvaluatedCurve3D {
    closed: bool,
    arc_length_mm: f64,
    sampled_points: Vec<[f64; 3]>,
    start_tangent: [f64; 3],
    end_tangent: [f64; 3],
    bspline: Option<BSpline3D>,
    helix: Option<Helix3D>,
    spine: SweepSpine3D,
}

impl EvaluatedCurve3D {
    pub fn start_point(&self) -> [f64; 3] {
        self.sampled_points.first().copied().unwrap_or([0.0; 3])
    }

    pub fn end_point(&self) -> [f64; 3] {
        self.sampled_points.last().copied().unwrap_or([0.0; 3])
    }

    pub fn start_tangent(&self) -> [f64; 3] {
        self.start_tangent
    }

    pub fn end_tangent(&self) -> [f64; 3] {
        self.end_tangent
    }

    pub fn arc_length_mm(&self) -> f64 {
        self.arc_length_mm
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn sampled_points(&self) -> &[[f64; 3]] {
        &self.sampled_points
    }

    pub fn point_at(&self, t: f64) -> [f64; 3] {
        if let Some(bspline) = &self.bspline {
            return bspline.eval(t);
        }
        if !t.is_finite() {
            return [f64::NAN; 3];
        }
        if let Some(helix) = &self.helix {
            return helix.point_at(t);
        }
        self.polyline_eval_at(t)
            .map(|(pt, _)| pt)
            .unwrap_or([f64::NAN; 3])
    }

    pub fn tangent_at(&self, t: f64) -> Result<[f64; 3], String> {
        if !t.is_finite() {
            return Err("curve parameter must be finite".to_owned());
        }
        if let Some(bspline) = &self.bspline {
            return bspline.tangent(t).map_err(|err| err.to_string());
        }
        if let Some(helix) = &self.helix {
            return Ok(helix.tangent_at(t));
        }
        self.polyline_eval_at(t).map(|(_, tan)| tan)
    }

    pub fn frame_at(&self, t: f64, up_hint: Option<[f64; 3]>) -> Result<CoordFrame3D, String> {
        if !t.is_finite() {
            return Err("curve parameter must be finite".to_owned());
        }
        if let Some(bspline) = &self.bspline {
            return bspline.frame_at(t, up_hint).map_err(|err| err.to_string());
        }
        if let Some(helix) = &self.helix {
            let t = self.normalize_param(t);
            let mut frame =
                CoordFrame3D::from_origin_z_x(self.start_point(), self.start_tangent(), up_hint)
                    .map_err(|err| err.to_string())?;
            let steps = (t * (self.sampled_points.len() - 1) as f64).ceil() as usize;
            for i in 1..=steps {
                let u = t * i as f64 / steps as f64;
                frame = advance_rmf_frame(frame, helix.point_at(u), helix.tangent_at(u))?;
            }
            return Ok(frame);
        }
        let (origin, tan) = self.polyline_eval_at(t)?;
        CoordFrame3D::from_origin_z_x(origin, tan, up_hint).map_err(|err| err.to_string())
    }

    pub fn to_sweep_spine(&self) -> SweepSpine3D {
        self.spine.clone()
    }

    pub fn bspline(&self) -> Option<&BSpline3D> {
        self.bspline.as_ref()
    }

    pub fn spine(&self) -> &SweepSpine3D {
        &self.spine
    }

    pub fn sample_rmf_stations(
        &self,
        num_stations: usize,
        keep_normal: bool,
    ) -> Result<Vec<(f64, CoordFrame3D)>, String> {
        if let Some(bspline) = &self.bspline {
            return sample_rmf_stations_bspline(bspline, num_stations, keep_normal);
        }
        if let Some(helix) = &self.helix {
            return sample_rmf_stations_parametric(
                |u| Ok((helix.point_at(u), helix.tangent_at(u))),
                num_stations,
                keep_normal,
            );
        }
        sample_rmf_stations_polyline(&self.sampled_points, num_stations, keep_normal)
    }

    fn normalize_param(&self, t: f64) -> f64 {
        if self.closed {
            if (0.0..=1.0).contains(&t) {
                t
            } else {
                let wrapped = t.rem_euclid(1.0);
                if wrapped == 1.0 { 0.0 } else { wrapped }
            }
        } else {
            t.clamp(0.0, 1.0)
        }
    }

    fn polyline_eval_at(&self, t: f64) -> Result<([f64; 3], [f64; 3]), String> {
        if self.sampled_points.len() < 2 {
            return Err("polyline curve has fewer than 2 points".to_owned());
        }
        let u = self.normalize_param(t);
        let total = self.arc_length_mm;
        if !total.is_finite() || total <= 0.0 {
            return Err("polyline curve has zero arc length".to_owned());
        }
        let target_s = u * total;
        let mut accum = 0.0_f64;
        let last_idx = self.sampled_points.len() - 2;
        for (idx, seg) in self.sampled_points.windows(2).enumerate() {
            let a = seg[0];
            let b = seg[1];
            let seg_len = dist3(a, b);
            if idx == last_idx || accum + seg_len >= target_s {
                let alpha = if seg_len > 0.0 {
                    ((target_s - accum) / seg_len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let delta = sub3(b, a);
                let point = add3(a, scale3(delta, alpha));
                let tangent = normalize3(delta).map_err(|err| err.to_string())?;
                return Ok((point, tangent));
            }
            accum += seg_len;
        }
        unreachable!("loop returns at idx == last_idx")
    }
}

pub(super) fn advance_rmf_frame(
    prev_frame: CoordFrame3D,
    next_pos: [f64; 3],
    next_tan: [f64; 3],
) -> Result<CoordFrame3D, String> {
    const ZERO_EPS_SQ: f64 = 1.0e-28;
    let prev_pos = prev_frame.origin;
    let prev_tan = prev_frame.z_axis;
    let v1 = sub3(next_pos, prev_pos);
    let c1 = dot3(v1, v1);

    let (r_l, t_l) = if c1 > ZERO_EPS_SQ {
        let r_reflect = sub3(
            prev_frame.x_axis,
            scale3(v1, 2.0 * dot3(v1, prev_frame.x_axis) / c1),
        );
        let t_reflect = sub3(prev_tan, scale3(v1, 2.0 * dot3(v1, prev_tan) / c1));
        (r_reflect, t_reflect)
    } else {
        (prev_frame.x_axis, prev_tan)
    };

    let v2 = sub3(next_tan, t_l);
    let c2 = dot3(v2, v2);
    let r_next = if c2 > ZERO_EPS_SQ {
        sub3(r_l, scale3(v2, 2.0 * dot3(v2, r_l) / c2))
    } else {
        r_l
    };

    let z_axis = normalize3(next_tan).map_err(|err| err.to_string())?;
    let r_proj = sub3(r_next, scale3(z_axis, dot3(r_next, z_axis)));
    if let Ok(x_raw) = normalize3(r_proj) {
        let y_axis = normalize3(cross3(z_axis, x_raw)).map_err(|err| err.to_string())?;
        let x_axis = cross3(y_axis, z_axis);
        Ok(CoordFrame3D {
            origin: next_pos,
            x_axis,
            y_axis,
            z_axis,
        })
    } else {
        CoordFrame3D::from_origin_z_x(next_pos, z_axis, None).map_err(|err| err.to_string())
    }
}

pub(super) fn sample_rmf_stations_bspline(
    bspline: &BSpline3D,
    num_stations: usize,
    keep_normal: bool,
) -> Result<Vec<(f64, CoordFrame3D)>, String> {
    if num_stations < 2 {
        return Err("sample_rmf_stations requires at least 2 stations".to_owned());
    }
    let tan0 = bspline.tangent(0.0).map_err(|err| err.to_string())?;
    let frame0 = CoordFrame3D::from_origin_z_x(bspline.eval(0.0), tan0, None)
        .map_err(|err| err.to_string())?;
    let mut stations = Vec::with_capacity(num_stations);
    stations.push((0.0, frame0));
    let mut cur = frame0;
    for i in 1..num_stations {
        let u = i as f64 / (num_stations - 1) as f64;
        let pos = bspline.eval(u);
        let frame = if keep_normal {
            CoordFrame3D {
                origin: pos,
                ..frame0
            }
        } else {
            let tan = bspline.tangent(u).map_err(|err| err.to_string())?;
            cur = advance_rmf_frame(cur, pos, tan)?;
            cur
        };
        stations.push((u, frame));
    }
    Ok(stations)
}

pub(super) fn sample_rmf_stations_polyline(
    points: &[[f64; 3]],
    num_stations: usize,
    keep_normal: bool,
) -> Result<Vec<(f64, CoordFrame3D)>, String> {
    if points.len() < 2 {
        return Err("polyline curve has fewer than 2 points".to_owned());
    }
    let mut cum = Vec::with_capacity(points.len());
    cum.push(0.0_f64);
    let mut total = 0.0_f64;
    for w in points.windows(2) {
        total += dist3(w[0], w[1]);
        cum.push(total);
    }
    if !total.is_finite() || total <= 0.0 {
        return Err("polyline curve has zero arc length".to_owned());
    }
    let eval_at = |u: f64| -> Result<([f64; 3], [f64; 3]), String> {
        let target_s = u.clamp(0.0, 1.0) * total;
        let last_idx = points.len() - 2;
        for idx in 0..=last_idx {
            if idx == last_idx || cum[idx + 1] >= target_s {
                let seg_len = cum[idx + 1] - cum[idx];
                let alpha = if seg_len > 0.0 {
                    ((target_s - cum[idx]) / seg_len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let delta = sub3(points[idx + 1], points[idx]);
                let pt = add3(points[idx], scale3(delta, alpha));
                let tan = normalize3(delta).map_err(|err| err.to_string())?;
                return Ok((pt, tan));
            }
        }
        unreachable!("loop returns at idx == last_idx")
    };

    sample_rmf_stations_parametric(eval_at, num_stations, keep_normal)
}

fn sample_rmf_stations_parametric(
    eval_at: impl Fn(f64) -> Result<([f64; 3], [f64; 3]), String>,
    num_stations: usize,
    keep_normal: bool,
) -> Result<Vec<(f64, CoordFrame3D)>, String> {
    if num_stations < 2 {
        return Err("sample_rmf_stations requires at least 2 stations".to_owned());
    }
    let (pos0, tan0) = eval_at(0.0)?;
    let frame0 = CoordFrame3D::from_origin_z_x(pos0, tan0, None).map_err(|err| err.to_string())?;
    let mut stations = Vec::with_capacity(num_stations);
    stations.push((0.0, frame0));
    let mut cur = frame0;
    for i in 1..num_stations {
        let u = i as f64 / (num_stations - 1) as f64;
        let (pos, tan) = eval_at(u)?;
        let frame = if keep_normal {
            CoordFrame3D {
                origin: pos,
                ..frame0
            }
        } else {
            cur = advance_rmf_frame(cur, pos, tan)?;
            cur
        };
        stations.push((u, frame));
    }
    Ok(stations)
}

pub(super) fn resolve_cached_point(
    inputs: &NodeInputs<'_>,
    point_id: &NodeId,
) -> Result<[f64; 3], FeatureError> {
    match inputs.cache.outputs.get(point_id) {
        Some(CachedOutput::Point3(pt)) => Ok(*pt),
        _ => Err(format!("node `{point_id}` has no evaluated datum point").into()),
    }
}

pub(super) fn resolve_cached_frame(
    inputs: &NodeInputs<'_>,
    frame_id: &NodeId,
) -> Result<CoordFrame3D, FeatureError> {
    match inputs.cache.outputs.get(frame_id) {
        Some(CachedOutput::Frame(frame)) => Ok(*frame),
        _ => Err(format!("node `{frame_id}` has no evaluated datum frame").into()),
    }
}

pub(super) fn resolve_offset_frame(
    inputs: &NodeInputs<'_>,
    frame_id: &NodeId,
    offset: Option<&SketchDimValue>,
) -> Result<CoordFrame3D, FeatureError> {
    let frame = resolve_cached_frame(inputs, frame_id)?;
    let Some(dim) = offset else { return Ok(frame) };
    let shifted = frame.offset_local([0.0, 0.0, resolve_sketch_dim(inputs, dim, IrType::Length)?]);
    if !finite3(shifted.origin) {
        return Err("offset datum frame origin is not finite".into());
    }
    Ok(shifted)
}

pub(super) fn resolve_cached_plane(
    inputs: &NodeInputs<'_>,
    plane_id: &NodeId,
) -> Result<CoordFrame3D, FeatureError> {
    match inputs.cache.outputs.get(plane_id) {
        Some(CachedOutput::Plane(plane)) => Ok(*plane),
        _ => Err(format!("node `{plane_id}` has no evaluated datum plane").into()),
    }
}

pub(super) fn resolve_offset_plane(
    inputs: &NodeInputs<'_>,
    plane_id: &NodeId,
    offset: Option<&SketchDimValue>,
) -> Result<CoordFrame3D, FeatureError> {
    let plane = resolve_cached_plane(inputs, plane_id)?;
    let Some(dim) = offset else { return Ok(plane) };
    let shifted = plane.offset_local([0.0, 0.0, resolve_sketch_dim(inputs, dim, IrType::Length)?]);
    if !finite3(shifted.origin) {
        return Err("offset datum plane origin is not finite".into());
    }
    Ok(shifted)
}

pub(super) fn resolve_cached_curve<'a>(
    inputs: &'a NodeInputs<'_>,
    curve_id: &NodeId,
) -> Result<&'a EvaluatedCurve3D, FeatureError> {
    match inputs.cache.outputs.get(curve_id) {
        Some(CachedOutput::Curve3D(curve)) => Ok(curve.as_ref()),
        _ => Err(format!("node `{curve_id}` has no evaluated 3D curve").into()),
    }
}

pub(super) fn resolve_point3_input(
    inputs: &NodeInputs<'_>,
    pt: &Point3Input,
    parent: Option<&CoordFrame3D>,
) -> Result<[f64; 3], FeatureError> {
    let world_pos = match pt {
        Point3Input::Literal { position_mm } => {
            if !finite3(*position_mm) {
                return Err("literal 3D point position is not finite".into());
            }
            match parent {
                Some(frame) => frame.local_to_world_point(*position_mm),
                None => *position_mm,
            }
        }
        Point3Input::DatumPoint { node_id } => match inputs.cache.outputs.get(node_id) {
            Some(CachedOutput::Point3(world_pt)) => *world_pt,
            _ => return Err(format!("node `{node_id}` has no evaluated datum point").into()),
        },
    };
    if !finite3(world_pos) {
        return Err("resolved 3D point position is not finite".into());
    }
    Ok(world_pos)
}

fn plane_basis_from_frame(base: CoordFrame3D, plane: DatumPlane) -> Result<CoordFrame3D, FeatureError> {
    match plane {
        DatumPlane::Xy => Ok(base),
        DatumPlane::Xz => CoordFrame3D::from_origin_x_y(base.origin, base.x_axis, base.z_axis)
            .map_err(|err| FeatureError::from(err.to_string())),
        DatumPlane::Yz => CoordFrame3D::from_origin_x_y(base.origin, base.y_axis, base.z_axis)
            .map_err(|err| FeatureError::from(err.to_string())),
    }
}

pub(super) fn eval_datum_point(inputs: &NodeInputs<'_>) -> Result<Evaluated, FeatureError> {
    let FeatureSpec::DatumPoint {
        position_mm,
        parent_frame,
    } = feature_spec(inputs)?
    else {
        return Err("datum point node is missing a DatumPoint feature spec".into());
    };
    let world_pos = match parent_frame {
        Some(id) => resolve_cached_frame(inputs, &id)?.local_to_world_point(position_mm),
        None => position_mm,
    };
    if !finite3(world_pos) {
        return Err("datum point world position is not finite".into());
    }
    Ok(Evaluated::Track(CachedOutput::Point3(world_pos)))
}

pub(super) fn eval_datum_frame(inputs: &NodeInputs<'_>) -> Result<Evaluated, FeatureError> {
    let FeatureSpec::DatumFrame {
        definition,
        parent_frame,
    } = feature_spec(inputs)?
    else {
        return Err("datum frame node is missing a DatumFrame feature spec".into());
    };
    let parent = parent_frame
        .as_ref()
        .map(|id| resolve_cached_frame(inputs, id))
        .transpose()?;
    let world_frame = match definition {
        DatumFrameDef::ThreePointRefs {
            origin,
            x_point,
            xy_point,
        } => {
            let p0 = resolve_point3_input(inputs, &origin, parent.as_ref())?;
            let p1 = resolve_point3_input(inputs, &x_point, parent.as_ref())?;
            let p2 = resolve_point3_input(inputs, &xy_point, parent.as_ref())?;
            CoordFrame3D::from_three_points(p0, p1, p2).map_err(|err| err.to_string())?
        }
        DatumFrameDef::OnCurve {
            curve,
            parameter,
            up_hint,
        } => {
            if !parameter.is_finite() {
                return Err("datum frame curve parameter must be finite".into());
            }
            let world_up = up_hint.map(|hint| match parent.as_ref() {
                Some(frame) => frame.local_to_world_dir(hint),
                None => hint,
            });
            let eval_curve = resolve_cached_curve(inputs, &curve)?;
            eval_curve.frame_at(parameter, world_up)?
        }
        local_def => {
            let local = match local_def {
                DatumFrameDef::OriginNormalX {
                    origin_mm,
                    normal,
                    x_axis,
                } => CoordFrame3D::from_origin_z_x(origin_mm, normal, x_axis),
                DatumFrameDef::OriginXY {
                    origin_mm,
                    x_axis,
                    y_hint,
                } => CoordFrame3D::from_origin_x_y(origin_mm, x_axis, y_hint),
                DatumFrameDef::ThreePoints {
                    origin_mm,
                    x_point_mm,
                    xy_point_mm,
                } => CoordFrame3D::from_three_points(origin_mm, x_point_mm, xy_point_mm),
                DatumFrameDef::Pose {
                    translation_mm,
                    rotation_deg,
                } => Ok(CoordFrame3D::from_pose(translation_mm, rotation_deg)),
                DatumFrameDef::FromMatrix { matrix } => {
                    CoordFrame3D::from_mat4(Mat4::from_rows(matrix))
                }
                DatumFrameDef::ThreePointRefs { .. } | DatumFrameDef::OnCurve { .. } => {
                    unreachable!("handled above")
                }
            }
            .map_err(|err| err.to_string())?;
            match parent {
                Some(ref frame) => frame.compose(&local),
                None => local,
            }
        }
    };
    if !finite3(world_frame.origin) {
        return Err("datum frame world placement is not finite".into());
    }
    Ok(Evaluated::Track(CachedOutput::Frame(world_frame)))
}

pub(super) fn eval_datum_plane(inputs: &NodeInputs<'_>) -> Result<Evaluated, FeatureError> {
    let FeatureSpec::DatumPlane { definition } = feature_spec(inputs)? else {
        return Err("datum plane node is missing a DatumPlane feature spec".into());
    };
    let world_plane = match definition {
        DatumPlaneDef::FromFrame {
            frame,
            plane,
            offset,
        } => {
            let base = resolve_cached_frame(inputs, &frame)?;
            let mut result = plane_basis_from_frame(base, plane)?;
            if let Some(dim) = offset {
                let shift = resolve_sketch_dim(inputs, &dim, IrType::Length)?;
                result = result.offset_local([0.0, 0.0, shift]);
            }
            result
        }
        DatumPlaneDef::OffsetDatum { plane, offset } => {
            let shift = resolve_sketch_dim(inputs, &offset, IrType::Length)?;
            plane_basis_from_frame(CoordFrame3D::world(), plane)?.offset_local([0.0, 0.0, shift])
        }
        DatumPlaneDef::ThroughThreePoints {
            origin,
            x_point,
            xy_point,
        } => {
            let p0 = resolve_point3_input(inputs, &origin, None)?;
            let p1 = resolve_point3_input(inputs, &x_point, None)?;
            let p2 = resolve_point3_input(inputs, &xy_point, None)?;
            CoordFrame3D::from_three_points(p0, p1, p2).map_err(|err| err.to_string())?
        }
        DatumPlaneDef::NormalToCurve {
            curve,
            parameter,
            up_hint,
        } => {
            if !parameter.is_finite() {
                return Err("datum plane curve parameter must be finite".into());
            }
            let eval_curve = resolve_cached_curve(inputs, &curve)?;
            eval_curve.frame_at(parameter, up_hint)?
        }
    };
    if !finite3(world_plane.origin) {
        return Err("datum plane world origin is not finite".into());
    }
    Ok(Evaluated::Track(CachedOutput::Plane(world_plane)))
}

fn build_bspline_curve(
    world_pts: Vec<[f64; 3]>,
    closed: bool,
    start_tan: Option<[f64; 3]>,
    end_tan: Option<[f64; 3]>,
    uniform_preview_samples_per_span: Option<usize>,
) -> Result<EvaluatedCurve3D, FeatureError> {
    let bspline = BSpline3D::interpolate(&world_pts, closed, start_tan, end_tan)
        .map_err(|err| err.to_string())?;
    // Formula curves keep the adaptively accepted points instead of resampling
    // the fitted spline and discarding the original chord tolerance and budget.
    let sampled_points = match uniform_preview_samples_per_span {
        Some(segs) => bspline.sample(segs),
        None => world_pts.clone(),
    };
    let segs = uniform_preview_samples_per_span.unwrap_or(4);
    let arc_length_mm = bspline.arc_length(segs);
    if !arc_length_mm.is_finite() || arc_length_mm <= 0.0 {
        return Err("3D B-spline has invalid arc length".into());
    }
    let start_tangent = bspline.tangent(0.0).map_err(|err| err.to_string())?;
    let end_tangent = bspline.tangent(1.0).map_err(|err| err.to_string())?;
    let propagate_ends = !closed && world_pts.len() >= 3;
    let spine = SweepSpine3D::BSplineInterpolate {
        points: world_pts,
        closed,
        start_tangent: if propagate_ends {
            start_tan.or(Some(start_tangent))
        } else {
            start_tan
        },
        end_tangent: if propagate_ends {
            end_tan.or(Some(end_tangent))
        } else {
            end_tan
        },
        samples_per_span: segs,
    };
    Ok(EvaluatedCurve3D {
        closed,
        arc_length_mm,
        sampled_points,
        start_tangent,
        end_tangent,
        bspline: Some(bspline),
        helix: None,
        spine,
    })
}

pub(super) fn eval_curve_3d(inputs: &NodeInputs<'_>) -> Result<Evaluated, FeatureError> {
    let FeatureSpec::Curve3D {
        definition,
        parent_frame,
    } = feature_spec(inputs)?
    else {
        return Err("curve_3d node is missing a Curve3D feature spec".into());
    };
    let parent = parent_frame
        .as_ref()
        .map(|id| resolve_cached_frame(inputs, id))
        .transpose()?;

    let evaluated = match definition {
        Curve3DDef::SplineInterpolate {
            points,
            closed,
            start_tangent,
            end_tangent,
            samples_per_span,
        } => {
            let mut world_pts = Vec::with_capacity(points.len());
            for pt in &points {
                world_pts.push(resolve_point3_input(inputs, pt, parent.as_ref())?);
            }
            let transform_dir = |dir: Option<[f64; 3]>| match (dir, parent.as_ref()) {
                (Some(d), Some(frame)) => Some(frame.local_to_world_dir(d)),
                (Some(d), None) => Some(d),
                (None, _) => None,
            };
            let start_tan = transform_dir(start_tangent);
            let end_tan = transform_dir(end_tangent);
            let segs = samples_per_span.unwrap_or(16).clamp(4, 64) as usize;
            build_bspline_curve(world_pts, closed, start_tan, end_tan, Some(segs))?
        }
        Curve3DDef::Parametric {
            t_param,
            t_min,
            t_max,
            x_expr,
            y_expr,
            z_expr,
            closed,
            chord_tolerance_mm,
            max_samples,
        } => {
            let sampled = sample_parametric_curve(
                &t_param,
                &t_min,
                &t_max,
                [&x_expr, &y_expr, &z_expr],
                chord_tolerance_mm,
                max_samples,
                &inputs.graph.parameters,
            )?;
            let mut world_pts = sampled.points;
            if closed {
                let start = world_pts[0];
                let end = world_pts
                    .last_mut()
                    .expect("parametric samples include endpoints");
                if dist3(start, *end) > LINEAR_TOLERANCE_MM {
                    return Err("closed parametric curve endpoints do not coincide".into());
                }
                *end = start;
            }
            let parent = parent.unwrap_or_else(CoordFrame3D::world);
            for point in &mut world_pts {
                *point = parent.local_to_world_point(*point);
            }
            let tangent_direction = |derivative: [f64; 3]| {
                let scale = derivative.into_iter().map(f64::abs).fold(0.0, f64::max);
                // A stationary endpoint has no first-derivative direction. Let
                // the spline provide its natural endpoint tangent in that case.
                (!closed && scale > 0.0)
                    .then(|| parent.local_to_world_dir(derivative.map(|v| v / scale)))
            };
            build_bspline_curve(
                world_pts,
                closed,
                tangent_direction(sampled.start_tangent),
                tangent_direction(sampled.end_tangent),
                None,
            )?
        }
        Curve3DDef::Polyline { points, closed } => {
            let mut world_pts = Vec::with_capacity(points.len());
            for pt in &points {
                world_pts.push(resolve_point3_input(inputs, pt, parent.as_ref())?);
            }
            if world_pts
                .windows(2)
                .any(|w| dist3(w[0], w[1]) < LINEAR_TOLERANCE_MM)
            {
                return Err("polyline curve requires distinct consecutive points".into());
            }
            if closed
                && world_pts.len() > 2
                && dist3(*world_pts.last().expect("non-empty"), world_pts[0]) < LINEAR_TOLERANCE_MM
            {
                world_pts.pop();
            }
            let min_pts = if closed { 3 } else { 2 };
            if world_pts.len() < min_pts {
                return Err(
                    format!("polyline curve requires at least {min_pts} distinct points").into(),
                );
            }
            let mut sampled_points = world_pts.clone();
            if closed {
                sampled_points.push(world_pts[0]);
            }
            let arc_length_mm: f64 = sampled_points.windows(2).map(|w| dist3(w[0], w[1])).sum();
            let start_tangent = normalize3(sub3(sampled_points[1], sampled_points[0]))
                .map_err(|err| err.to_string())?;
            let end_tangent = normalize3(sub3(
                sampled_points[sampled_points.len() - 1],
                sampled_points[sampled_points.len() - 2],
            ))
            .map_err(|err| err.to_string())?;
            let spine = SweepSpine3D::Polyline {
                points: world_pts,
                closed,
            };
            EvaluatedCurve3D {
                closed,
                arc_length_mm,
                sampled_points,
                start_tangent,
                end_tangent,
                bspline: None,
                helix: None,
                spine,
            }
        }
        Curve3DDef::Helix {
            radius,
            pitch,
            turns,
            origin_mm,
            left_handed,
            samples_per_turn,
        } => {
            let parent = parent.unwrap_or_else(CoordFrame3D::world);
            let spine = SweepSpine3D::Helix {
                radius_mm: resolve_dim(inputs, &radius, IrType::Length)?,
                pitch_mm: resolve_dim(inputs, &pitch, IrType::Length)?,
                turns,
                origin_mm: parent.local_to_world_point(origin_mm),
                axis: parent.z_axis,
                x_dir: parent.x_axis,
                left_handed,
                samples_per_turn: samples_per_turn
                    .map(|samples| samples as usize)
                    .unwrap_or(crate::sketch_sample::DEFAULT_HELIX_SEGMENTS_PER_TURN),
            };
            let helix = spine.helix_geometry()?;
            EvaluatedCurve3D {
                closed: false,
                arc_length_mm: helix.arc_length_mm(),
                sampled_points: helix.sample_points(),
                start_tangent: helix.tangent_at(0.0),
                end_tangent: helix.tangent_at(1.0),
                bspline: None,
                helix: Some(helix),
                spine,
            }
        }
    };

    Ok(Evaluated::Track(CachedOutput::Curve3D(Box::new(evaluated))))
}

pub(super) fn eval_transform(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let FeatureSpec::Transform {
        solid,
        transform,
        copy,
    } = feature_spec(inputs)?
    else {
        return Err("transform node is missing a Transform feature spec".into());
    };
    let mat = match transform {
        TransformSpec::TranslateRotate {
            translation_mm,
            rotation_deg,
        } => Mat4::from_pose(translation_mm, rotation_deg),
        TransformSpec::RotateAxis {
            axis_origin_mm,
            axis_direction,
            angle,
        } => {
            let angle_deg = resolve_dim(inputs, &angle, IrType::Angle)?;
            Mat4::from_axis_angle_about(axis_origin_mm, axis_direction, angle_deg.to_radians())
                .map_err(|err| err.to_string())?
        }
        TransformSpec::Matrix { matrix } => Mat4::from_rows(matrix),
        TransformSpec::FrameToFrame {
            from_frame,
            to_frame,
        } => {
            let from = match from_frame {
                Some(id) => resolve_cached_frame(inputs, &id)?,
                None => CoordFrame3D::world(),
            };
            let to = resolve_cached_frame(inputs, &to_frame)?;
            from.transform_to(&to)
        }
    };
    if !mat.is_rigid(1e-4) {
        return Err("solid transform must be a rigid motion".into());
    }
    if let Some(output) = inputs.cache.outputs.get(&solid) {
        let rule = crate::instanced_pattern::PatternTransformRule::RigidTransforms {
            matrices: if copy {
                vec![Mat4::identity().m, mat.m]
            } else {
                vec![mat.m]
            },
        };
        match output {
            CachedOutput::InstancedPattern(pat) => {
                let chained = pat.chain(rule).map_err(FeatureError::from)?;
                if copy && !chained.is_disjoint {
                    return Err("copy transform produces overlapping instanced pattern copies".into());
                }
                return Ok(Evaluated::Track(CachedOutput::InstancedPattern(chained)));
            }
            CachedOutput::DatumArray(arr) => {
                let chained = arr.chain(rule).map_err(FeatureError::from)?;
                return Ok(Evaluated::Track(CachedOutput::DatumArray(chained)));
            }
            _ => {}
        }
    }
    let shape = solid_of(inputs, &solid)?;
    let placed = kernel
        .transform(&shape, mat.into())
        .map_err(|err| err.to_string())?;
    let result = if copy {
        kernel.try_boolean_union_detailed(vec![shape, placed], &inputs.node.name)?
    } else {
        placed
    };
    accept(kernel, result)
}
