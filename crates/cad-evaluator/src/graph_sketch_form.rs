//! Sketch and form-feature evaluation for [`super::GraphEvaluator`].
//!
//! A sketch is solved with `cad_gcs`, then extrude, revolve, sweep, and loft
//! turn the solved loops into solids. Parameter formulas are already applied
//! to the graph before this module runs.

use std::collections::{BTreeMap, BTreeSet};

use cad_gcs::{
    Constraint, ContinuationConfig, DofStatus, DrivenMeasurement, EdgeId, OrientationLock, PointId,
    SketchGeom, SketchLoopSegment2D, SketchSystem, SolveReport, SolveStatus, analyze_dof,
    solve_with_continuation,
};
use cad_ir::{
    BlobHandle, DimInput, FeatureBodyOp, FeatureSpec, IrType, IrValue, NodeId, NodeKind, ParamId,
    SketchAnchor, SketchConstraint2D, SketchDimValue, SketchEntity2D, SketchPlaneSpec,
    SketchPointRef, StructuredSketch2D, SweepPathSpec,
};
use cad_kernel_occt::{
    GeometryKernel, Mat4, ProfileFrame3D, ProfileLoop2D, ProfileSegment2D, SketchPlane, SolidShape,
};
use cad_math::{
    BSpline3D, CoordFrame3D, add3, dist3, dot3, lerp3, normalize3, scale3, sub3,
    tolerance::SKETCH_CLOSURE_TOLERANCE_MM,
};
use cad_syntax::Span;

use super::{
    CachedOutput, Evaluated, FeatureError, NodeInputs, graph_mech_features, positive, valid_bbox,
};
use crate::sheet_metal_unfold::signed_area_2d;
use crate::sketch_sample::{
    DEFAULT_SPLINE_SEGMENTS_PER_SPAN, sample_closed_spline_polygon, sample_ellipse_polygon,
    sample_sketch_path,
};

const SOLVE_ITERS: usize = 100;
const SOLVE_TOL: f64 = 1e-6;
const ARC_SEGMENTS: usize = 16;

/// Solve status and profile counts for one sketch node.
#[derive(Debug, Clone, PartialEq)]
pub struct SketchEvalSummary {
    pub status: SolveStatus,
    pub remaining_dof: i64,
    pub iterations: usize,
    pub rms_residual: f64,
    pub closed_loop_count: usize,
    pub open_path_count: usize,
    /// Measured distances, radii and diameters in millimeters, and angles in degrees.
    pub driven_measurements: Vec<DrivenMeasurement>,
    pub diagnostic: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct SolvedLoop {
    pub(super) polygon_2d: Vec<[f64; 2]>,
    pub(super) exact_segments: Vec<ProfileSegment2D>,
    pub(super) is_outer: bool,
}

#[derive(Debug, Clone)]
pub(super) struct SketchFrame {
    pub(super) origin: [f64; 3],
    pub(super) x_axis: [f64; 3],
    pub(super) y_axis: [f64; 3],
    pub(super) normal: [f64; 3],
    /// Datum plane and normal offset, when the sketch lies on XY, XZ, or YZ.
    pub(super) datum: Option<(SketchPlane, f64)>,
}

impl SketchFrame {
    fn map(&self, u: f64, v: f64) -> [f64; 3] {
        [
            self.origin[0] + self.x_axis[0] * u + self.y_axis[0] * v,
            self.origin[1] + self.x_axis[1] * u + self.y_axis[1] * v,
            self.origin[2] + self.x_axis[2] * u + self.y_axis[2] * v,
        ]
    }

    fn placement(&self) -> Mat4 {
        Mat4 {
            m: [
                [
                    self.x_axis[0],
                    self.y_axis[0],
                    self.normal[0],
                    self.origin[0],
                ],
                [
                    self.x_axis[1],
                    self.y_axis[1],
                    self.normal[1],
                    self.origin[1],
                ],
                [
                    self.x_axis[2],
                    self.y_axis[2],
                    self.normal[2],
                    self.origin[2],
                ],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SketchSplineSpine2D {
    pub(super) control_points_mm: Vec<[f64; 2]>,
    pub(super) closed: bool,
    pub(super) samples_per_span: usize,
}

#[derive(Debug, Clone)]
pub(super) struct SolvedSketch {
    pub(super) summary: SketchEvalSummary,
    pub(super) frame: SketchFrame,
    pub(super) loops: Vec<SolvedLoop>,
    pub(super) open_paths: Vec<Vec<[f64; 2]>>,
    pub(super) spline_spine: Option<SketchSplineSpine2D>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecKind {
    Point,
    Line,
    Arc,
    Circle,
    Rectangle,
    Spline,
}

struct EntityRec {
    kind: RecKind,
    edge: Option<EdgeId>,
    point: Option<PointId>,
    start: Option<PointId>,
    end: Option<PointId>,
    center: Option<PointId>,
    midpoint: Option<PointId>,
    construction: bool,
    closed_polygon: Option<Vec<[f64; 2]>>,
    open_points: Option<Vec<[f64; 2]>>,
}

struct BuiltSketch {
    sys: SketchSystem,
    entities: BTreeMap<String, EntityRec>,
}

pub(super) fn eval_sketch(inputs: &NodeInputs<'_>) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::Sketch2D(sketch) = spec else {
        return Err("sketch node is missing a Sketch2D feature spec".into());
    };
    let frame = match build_frame(inputs, &sketch.plane) {
        Ok(frame) => frame,
        Err(error) => {
            return Err(sketch_failure(
                error.reason,
                SolveStatus::FailedToConverge,
                0,
                0,
                0.0,
                xy_frame(),
            ));
        }
    };
    let built = match build_system(inputs, &sketch, &frame) {
        Ok(built) => built,
        Err(reason) => {
            return Err(sketch_failure(
                reason,
                SolveStatus::FailedToConverge,
                0,
                0,
                0.0,
                frame,
            ));
        }
    };
    let mut sys = built.sys;
    let (report, flipped) = solve_sketch(&mut sys, &built.entities, &sketch);
    let remaining = remaining_dof(&analyze_dof(&sys, 1e-8));
    if flipped || report.status != SolveStatus::Converged {
        let reason = if flipped {
            "sketch solve rejected a chirality flip (a drawn corner changed orientation)".to_owned()
        } else {
            format!(
                "sketch solve {:?}: rms {:.3e}, remaining dof {remaining}",
                report.status, report.rms_residual
            )
        };
        let status = if flipped {
            SolveStatus::FailedToConverge
        } else {
            report.status
        };
        return Err(sketch_failure(
            reason,
            status,
            remaining,
            report.iterations,
            report.rms_residual,
            frame,
        ));
    }
    let (loops, open_paths) = match extract_profiles(&sys, &built.entities, &sketch) {
        Ok(profiles) => profiles,
        Err(reason) => {
            let mut err = sketch_failure(
                reason.clone(),
                SolveStatus::FailedToConverge,
                remaining,
                report.iterations,
                report.rms_residual,
                frame,
            );
            let lower = reason.to_ascii_lowercase();
            if lower.contains("open sketch")
                || lower.contains("not closed")
                || lower.contains("disconnected")
            {
                err.detail = Some(cad_ir::NodeErrorDetail {
                    code: "E204_OPEN_SKETCH_REGION".to_owned(),
                    operation: Some("sketch".to_owned()),
                    native_status: None,
                    message: reason,
                });
            }
            return Err(err);
        }
    };
    let spline_spine = single_spline_spine(&sketch, &built.entities, &loops, &open_paths);
    let summary = SketchEvalSummary {
        status: report.status,
        remaining_dof: remaining,
        iterations: report.iterations,
        rms_residual: report.rms_residual,
        closed_loop_count: loops.len(),
        open_path_count: open_paths.len(),
        driven_measurements: measured_dimensions(&sketch, report.driven_measurements),
        diagnostic: None,
    };
    Ok(Evaluated::Track(CachedOutput::Sketch(Box::new(
        SolvedSketch {
            summary,
            frame,
            loops,
            open_paths,
            spline_spine,
        },
    ))))
}

fn measured_dimensions(
    sketch: &StructuredSketch2D,
    mut measurements: Vec<DrivenMeasurement>,
) -> Vec<DrivenMeasurement> {
    let scales = sketch.constraints.iter().filter_map(|constraint| {
        let value = constraint.dimension()?;
        value.is_driven().then(|| match constraint {
            SketchConstraint2D::Diameter { .. } => 2.0,
            SketchConstraint2D::Angle { .. } => 1.0_f64.to_degrees(),
            _ => 1.0,
        })
    });
    for (measurement, scale) in measurements.iter_mut().zip(scales) {
        for value in &mut measurement.values {
            *value = value.map(|v| v * scale).filter(|v| v.is_finite());
        }
    }
    measurements
}

fn solve_sketch(
    target: &mut SketchSystem,
    entities: &BTreeMap<String, EntityRec>,
    sketch: &StructuredSketch2D,
) -> (SolveReport, bool) {
    let Some(mut initial) = drawn_metric_system(target) else {
        return (target.solve(SOLVE_ITERS, SOLVE_TOL), false);
    };
    let locks = corner_locks(target, entities, sketch);
    if locks.is_empty() {
        return (target.solve(SOLVE_ITERS, SOLVE_TOL), false);
    }
    let rest = initial.solve(SOLVE_ITERS, SOLVE_TOL);
    if rest.status != SolveStatus::Converged {
        return (target.solve(SOLVE_ITERS, SOLVE_TOL), false);
    }

    let config = ContinuationConfig {
        max_backtracks: 4,
        ..ContinuationConfig::default()
    };
    let continuation = solve_with_continuation(&initial, target, &locks, &config);
    let mut solved = continuation.solved_sketch;
    let mut report = if continuation.flipped
        || (continuation.steps_completed == config.steps
            && continuation.final_residual <= SOLVE_TOL)
    {
        // Report the accepted state without moving its geometry again.
        solved.solve(0, SOLVE_TOL)
    } else {
        // Only metric targets differ between the two systems. Keep the last
        // accepted geometry, but restore the requested dimensions before solving.
        solved.constraints.clone_from(&target.constraints);
        solved.solve(SOLVE_ITERS, SOLVE_TOL)
    };
    report.iterations += rest.iterations + continuation.iterations;
    let flipped = continuation.flipped || locks.iter().any(|lock| !lock.is_satisfied(&solved));
    *target = solved;
    (report, flipped)
}

fn drawn_metric_system(target: &SketchSystem) -> Option<SketchSystem> {
    let delta = |from: PointId, to: PointId| {
        let a = target.points[from];
        let b = target.points[to];
        [b.x - a.x, b.y - a.y]
    };
    let distance = |from, to| {
        let [dx, dy] = delta(from, to);
        dx.hypot(dy)
    };
    let mut initial: Option<SketchSystem> = None;
    for (i, constraint) in target.constraints.iter().enumerate() {
        let (current, drawn) = match *constraint {
            Constraint::Distance { p1, p2, target, .. } => (target, distance(p1, p2)),
            Constraint::Radius {
                edge_id,
                target: value,
                ..
            } => {
                let radius = match target.geoms[edge_id] {
                    SketchGeom::Circle { radius, .. } => radius,
                    SketchGeom::Arc { p1, center, .. } => distance(center, p1),
                    _ => continue,
                };
                (value, radius)
            }
            Constraint::Angle {
                a1,
                a2,
                b1,
                b2,
                target_rad,
                ..
            } => {
                let [ax, ay] = delta(a1, a2);
                let [bx, by] = delta(b1, b2);
                (target_rad, (ax * by - ay * bx).atan2(ax * bx + ay * by))
            }
            _ => continue,
        };
        if drawn.is_finite() && current != drawn {
            let constraint = &mut initial.get_or_insert_with(|| target.clone()).constraints[i];
            match constraint {
                Constraint::Distance { target, .. }
                | Constraint::Radius { target, .. }
                | Constraint::Angle {
                    target_rad: target, ..
                } => *target = drawn,
                _ => unreachable!(),
            }
        }
    }
    initial
}

fn corner_locks(
    sys: &SketchSystem,
    entities: &BTreeMap<String, EntityRec>,
    sketch: &StructuredSketch2D,
) -> Vec<OrientationLock> {
    let endpoints = |id: &str| {
        let rec = &entities[id];
        match sys.geoms.get(rec.edge?)? {
            SketchGeom::Line { p1, p2, .. } | SketchGeom::Arc { p1, p2, .. } => Some([*p1, *p2]),
            _ => None,
        }
    };
    let mut locks = Vec::new();
    let mut add_corner = |left: &str, right: &str| {
        let (Some(left), Some(right)) = (endpoints(left), endpoints(right)) else {
            return;
        };
        for (a, b) in [(left[0], left[1]), (left[1], left[0])] {
            for (join, c) in [(right[0], right[1]), (right[1], right[0])] {
                let (pa, pb, pj, pc) = (
                    sys.points[a],
                    sys.points[b],
                    sys.points[join],
                    sys.points[c],
                );
                if (pb.x - pj.x).hypot(pb.y - pj.y) > SKETCH_CLOSURE_TOLERANCE_MM {
                    continue;
                }
                let cross = (pb.x - pa.x) * (pc.y - pa.y) - (pb.y - pa.y) * (pc.x - pa.x);
                if cross.is_finite() && cross.abs() > 1e-3 {
                    locks.push(OrientationLock {
                        a,
                        b,
                        c,
                        expected_sign: cross.signum(),
                    });
                }
            }
        }
    };
    let mut profiled = BTreeSet::new();
    for profile in &sketch.profiles {
        // Missing references are reported by profile extraction, not by the solver.
        if profile
            .entity_ids
            .iter()
            .any(|id| !entities.contains_key(id))
        {
            continue;
        }
        profiled.extend(profile.entity_ids.iter().map(String::as_str));
        for pair in profile.entity_ids.windows(2) {
            add_corner(&pair[0], &pair[1]);
        }
        if profile.entity_ids.len() > 2 {
            add_corner(profile.entity_ids.last().unwrap(), &profile.entity_ids[0]);
        }
    }
    for pair in sketch.entities.windows(2) {
        let (left, right) = (pair[0].id(), pair[1].id());
        if !profiled.contains(left) && !profiled.contains(right) {
            add_corner(left, right);
        }
    }
    locks
}

pub(super) fn eval_extrude(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::Extrude {
        sketch,
        distance,
        direction,
        symmetric,
        operation,
        target,
    } = spec
    else {
        return Err("extrude node is missing an Extrude feature spec".into());
    };
    let solved = require_sketch(inputs, &sketch)?;
    let distance = resolve_dim(inputs, &distance, IrType::Length)?;
    let height = extrusion_height(&solved.frame, direction, distance, symmetric)?;
    let tool = extrude_solved(kernel, solved, height, symmetric)?;
    let solid = apply_body_op(inputs, kernel, operation, target.as_ref(), tool)?;
    accept_solid(solid)
}

pub(super) fn eval_revolve(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::Revolve {
        sketch,
        axis_origin_mm,
        axis_direction,
        angle,
        operation,
        target,
        axis_frame,
        axis_point,
    } = spec
    else {
        return Err("revolve node is missing a Revolve feature spec".into());
    };
    let solved = require_sketch(inputs, &sketch)?;
    let angle = resolve_dim(inputs, &angle, IrType::Angle)?;
    let mut origin = axis_origin_mm;
    let mut dir = axis_direction;
    if let Some(frame_id) = axis_frame.as_ref() {
        let frame = super::graph_spatial::resolve_cached_frame(inputs, frame_id)?;
        origin = frame.local_to_world_point(origin);
        dir = frame.local_to_world_dir(dir);
    }
    if let Some(point_id) = axis_point.as_ref() {
        origin = super::graph_spatial::resolve_cached_point(inputs, point_id)?;
    }
    let use_meridian = axis_frame.is_some() || axis_point.is_some();
    let (material, holes): (Vec<_>, Vec<_>) = classify_profile_loops(solved)
        .into_iter()
        .partition(|profile| profile.is_outer);
    if material.is_empty() {
        return Err("revolve sketch has no closed profile".into());
    }
    let revolve = |profile: &ProfileLoop2D| {
        exact_form_or_else(
            !profile.segments.is_empty(),
            || {
                kernel.try_revolve_profile(
                    exact_form_frame(&solved.frame),
                    &profile.segments,
                    origin,
                    dir,
                    angle,
                    Span::default(),
                )
            },
            || {
                revolve_polygon(
                    kernel,
                    &solved.frame,
                    &profile.polygon_2d,
                    origin,
                    dir,
                    angle,
                    use_meridian,
                )
            },
        )
    };
    let solids = material.iter().map(&revolve).collect::<Result<_, _>>()?;
    let mut body = union_solids(kernel, solids, &inputs.node.name)?;
    if !holes.is_empty() {
        let tools = holes.iter().map(revolve).collect::<Result<_, _>>()?;
        body = kernel.try_boolean_cut_many(body, tools)?;
    }
    let solid = apply_body_op(inputs, kernel, operation, target.as_ref(), body)?;
    accept_solid(solid)
}

pub(super) fn eval_sweep(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::Sweep {
        profile,
        path,
        keep_normal,
        twist_angle,
        end_scale,
    } = spec
    else {
        return Err("sweep node is missing a Sweep feature spec".into());
    };
    let solved = require_sketch(inputs, &profile)?;
    let (loops, outer_idx) =
        partition_single_outer_loops(classify_profile_loops(solved), "sweep profile sketch")?;
    let has_holes = loops.len() > 1;
    let outer = &loops[outer_idx];
    let twist_deg = twist_angle
        .as_ref()
        .map(|d| resolve_dim(inputs, d, IrType::Angle))
        .transpose()?
        .unwrap_or(0.0);
    if !twist_deg.is_finite() {
        return Err("sweep twist_angle must be finite".into());
    }
    let end_scale_val = end_scale.unwrap_or(1.0);
    if !end_scale_val.is_finite() || end_scale_val <= 0.0 {
        return Err("sweep end_scale must be finite and positive".into());
    }
    let has_variation = twist_deg.abs() > 1e-9 || (end_scale_val - 1.0).abs() > 1e-9;
    let span = Span::default();
    let solid = if has_variation {
        sweep_with_twist_and_scale(
            inputs,
            kernel,
            solved,
            &loops,
            outer_idx,
            &path,
            keep_normal,
            twist_deg,
            end_scale_val,
            span,
        )?
    } else {
        match &path {
            SweepPathSpec::Curve3D { node_id } => {
                let curve = super::graph_spatial::resolve_cached_curve(inputs, node_id)?;
                let spine = curve.to_sweep_spine();
                sweep_along_bspline_spine(
                    kernel,
                    &solved.frame,
                    &loops,
                    outer_idx,
                    &spine,
                    curve.start_point(),
                    curve.start_tangent(),
                    keep_normal,
                    span,
                )?
            }
            SweepPathSpec::Sketch { node_id }
                if require_sketch(inputs, node_id)?.spline_spine.is_some() =>
            {
                let path_solved = require_sketch(inputs, node_id)?;
                let spline = path_solved
                    .spline_spine
                    .as_ref()
                    .expect("checked spline_spine.is_some()");
                let points_3d: Vec<[f64; 3]> = spline
                    .control_points_mm
                    .iter()
                    .map(|&[u, v]| path_solved.frame.map(u, v))
                    .collect();
                let bspline =
                    BSpline3D::interpolate(&points_3d, spline.closed, None, None)
                        .map_err(|err| FeatureError::from(err.to_string()))?;
                let start_point = bspline.eval(0.0);
                let start_tangent = bspline
                    .tangent(0.0)
                    .map_err(|err| FeatureError::from(err.to_string()))?;
                let end_tangent = bspline
                    .tangent(1.0)
                    .map_err(|err| FeatureError::from(err.to_string()))?;
                let propagate_ends = !spline.closed && points_3d.len() >= 3;
                let spine = cad_kernel_occt::SweepSpine3D::BSplineInterpolate {
                    points: points_3d,
                    closed: spline.closed,
                    start_tangent: propagate_ends.then_some(start_tangent),
                    end_tangent: propagate_ends.then_some(end_tangent),
                    samples_per_span: spline.samples_per_span,
                };
                sweep_along_bspline_spine(
                    kernel,
                    &solved.frame,
                    &loops,
                    outer_idx,
                    &spine,
                    start_point,
                    start_tangent,
                    keep_normal,
                    span,
                )?
            }
            SweepPathSpec::Polyline { .. } | SweepPathSpec::Sketch { .. } => {
                let path_3d = sweep_path(inputs, &path)?;
                let matches_start =
                    sweep_profile_matches_path_start(&solved.frame, &outer.polygon_2d, &path_3d);
                if keep_normal && path_3d.len() >= 3 {
                    let spine = cad_kernel_occt::SweepSpine3D::Polyline {
                        points: path_3d.clone(),
                        closed: false,
                    };
                    let normalized_loops = split_curve_sweep_circles(&loops);
                    if has_holes {
                        if !matches_start {
                            return Err(
                                "multi-loop sweep profile must start on and perpendicular to the sweep path"
                                    .into(),
                            );
                        }
                        kernel.try_sweep_curve_profile_loops(
                            exact_form_frame(&solved.frame),
                            &normalized_loops,
                            &spine,
                            true,
                            span,
                        )?
                    } else {
                        exact_form_or_else(
                            !outer.segments.is_empty() && matches_start,
                            || {
                                kernel.try_sweep_curve_profile_loops(
                                    exact_form_frame(&solved.frame),
                                    &normalized_loops,
                                    &spine,
                                    true,
                                    span,
                                )
                            },
                            || {
                                kernel
                                    .sweep_curve_polygon(&outer.polygon_2d, &spine, true, span)
                                    .map_err(|err| FeatureError::from(err.to_string()))
                            },
                        )?
                    }
                } else if has_holes {
                    if !matches_start {
                        return Err(
                            "multi-loop sweep profile must start on and perpendicular to the sweep path"
                                .into(),
                        );
                    }
                    kernel.try_sweep_profile_loops(
                        exact_form_frame(&solved.frame),
                        &loops,
                        &path_3d,
                        span,
                    )?
                } else {
                    exact_form_or_else(
                        !outer.segments.is_empty() && matches_start,
                        || {
                            kernel.try_sweep_profile_loops(
                                exact_form_frame(&solved.frame),
                                &loops,
                                &path_3d,
                                span,
                            )
                        },
                        || Ok(kernel.sweep(&outer.polygon_2d, &path_3d, span)?),
                    )?
                }
            }
        }
    };
    accept_solid(solid)
}

// A periodic section edge can leave an invalid seam on the swept surface.
fn split_curve_sweep_circles(loops: &[ProfileLoop2D]) -> Vec<ProfileLoop2D> {
    loops
        .iter()
        .map(|lp| {
            let segments = if lp.segments.len() == 1
                && let ProfileSegment2D::Circle {
                    center,
                    radius,
                    ccw,
                } = lp.segments[0]
            {
                circle_as_four_arcs(center, radius, ccw)
            } else {
                lp.segments.clone()
            };
            ProfileLoop2D {
                segments,
                polygon_2d: lp.polygon_2d.clone(),
                is_outer: lp.is_outer,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn sweep_along_bspline_spine(
    kernel: &dyn GeometryKernel,
    profile_frame: &SketchFrame,
    loops: &[ProfileLoop2D],
    outer_idx: usize,
    spine: &cad_kernel_occt::SweepSpine3D,
    start_point: [f64; 3],
    start_tangent: [f64; 3],
    keep_normal: bool,
    span: Span,
) -> Result<SolidShape, FeatureError> {
    let normalized_loops = split_curve_sweep_circles(loops);
    let outer = &normalized_loops[outer_idx];
    let matches_start = sweep_profile_matches_curve_start(
        profile_frame,
        &outer.polygon_2d,
        start_point,
        start_tangent,
    );
    if normalized_loops.len() > 1 {
        if !matches_start {
            return Err(
                "multi-loop sweep profile must start on and perpendicular to the sweep curve"
                    .into(),
            );
        }
        return kernel
            .try_sweep_curve_profile_loops(
                exact_form_frame(profile_frame),
                &normalized_loops,
                spine,
                keep_normal,
                span,
            )
            .map_err(FeatureError::from);
    }
    exact_form_or_else(
        !outer.segments.is_empty() && matches_start,
        || {
            kernel.try_sweep_curve_profile_loops(
                exact_form_frame(profile_frame),
                &normalized_loops,
                spine,
                keep_normal,
                span,
            )
        },
        || {
            kernel
                .sweep_curve_polygon(&outer.polygon_2d, spine, keep_normal, span)
                .map_err(|err| FeatureError::from(err.to_string()))
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn sweep_with_twist_and_scale(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
    solved: &SolvedSketch,
    loops: &[ProfileLoop2D],
    outer_idx: usize,
    path: &SweepPathSpec,
    keep_normal: bool,
    twist_deg: f64,
    end_scale: f64,
    span: Span,
) -> Result<SolidShape, FeatureError> {
    let profile = &loops[outer_idx];
    let has_holes = loops.len() > 1;
    let num_stations = ((twist_deg.abs() / 12.0).ceil() as usize + 1).clamp(17, 65);
    let (stations, matches_start) = match path {
        SweepPathSpec::Curve3D { node_id } => {
            let curve = super::graph_spatial::resolve_cached_curve(inputs, node_id)?;
            if curve.is_closed() {
                return Err("twist_angle and end_scale are only supported on open sweep paths".into());
            }
            let stations = curve
                .sample_rmf_stations(num_stations, keep_normal)
                .map_err(FeatureError::from)?;
            let matches_start = sweep_profile_matches_curve_start(
                &solved.frame,
                &profile.polygon_2d,
                curve.start_point(),
                curve.start_tangent(),
            );
            (stations, matches_start)
        }
        SweepPathSpec::Sketch { node_id }
            if require_sketch(inputs, node_id)?.spline_spine.is_some() =>
        {
            let path_solved = require_sketch(inputs, node_id)?;
            let spline = path_solved
                .spline_spine
                .as_ref()
                .expect("checked spline_spine.is_some()");
            if spline.closed {
                return Err("twist_angle and end_scale are only supported on open sweep paths".into());
            }
            let points_3d: Vec<[f64; 3]> = spline
                .control_points_mm
                .iter()
                .map(|&[u, v]| path_solved.frame.map(u, v))
                .collect();
            let bspline = BSpline3D::interpolate(&points_3d, false, None, None)
                .map_err(|err| FeatureError::from(err.to_string()))?;
            let stations =
                super::graph_spatial::sample_rmf_stations_bspline(&bspline, num_stations, keep_normal)
                    .map_err(FeatureError::from)?;
            let start_tan = bspline
                .tangent(0.0)
                .map_err(|err| FeatureError::from(err.to_string()))?;
            let matches_start = sweep_profile_matches_curve_start(
                &solved.frame,
                &profile.polygon_2d,
                bspline.eval(0.0),
                start_tan,
            );
            (stations, matches_start)
        }
        SweepPathSpec::Polyline { .. } | SweepPathSpec::Sketch { .. } => {
            if let SweepPathSpec::Sketch { node_id } = path
                && require_sketch(inputs, node_id)?.open_paths.is_empty()
            {
                return Err("twist_angle and end_scale are only supported on open sweep paths".into());
            }
            let path_3d = sweep_path(inputs, path)?;
            if path_3d.len() >= 2 && dist3(path_3d[0], *path_3d.last().expect("non-empty")) <= 1e-6 {
                return Err("twist_angle and end_scale are only supported on open sweep paths".into());
            }
            let stations =
                super::graph_spatial::sample_rmf_stations_polyline(&path_3d, num_stations, keep_normal)
                    .map_err(FeatureError::from)?;
            let matches_start =
                sweep_profile_matches_path_start(&solved.frame, &profile.polygon_2d, &path_3d);
            (stations, matches_start)
        }
    };

    let f0 = stations[0].1;
    let project_to_f0 = |[u, v]: [f64; 2]| -> [f64; 2] {
        let world = solved.frame.map(u, v);
        let rel = sub3(world, f0.origin);
        [dot3(rel, f0.x_axis), dot3(rel, f0.y_axis)]
    };

    if has_holes {
        if !matches_start {
            return Err(
                "multi-loop sweep with twist_angle or end_scale must start on and perpendicular to the sweep path"
                    .into(),
            );
        }
        let mut base_loops = Vec::with_capacity(loops.len());
        for lp in loops {
            let raw_poly = strip_closing_vertex(&lp.polygon_2d);
            if raw_poly.len() < 3 {
                return Err("sweep profile polygon requires at least 3 vertices".into());
            }
            let poly_f0: Vec<[f64; 2]> = raw_poly.into_iter().map(project_to_f0).collect();
            let segs_f0: Vec<ProfileSegment2D> = lp
                .segments
                .iter()
                .map(|seg| match *seg {
                    ProfileSegment2D::Line { start, end } => ProfileSegment2D::Line {
                        start: project_to_f0(start),
                        end: project_to_f0(end),
                    },
                    ProfileSegment2D::Arc { start, mid, end } => ProfileSegment2D::Arc {
                        start: project_to_f0(start),
                        mid: project_to_f0(mid),
                        end: project_to_f0(end),
                    },
                    ProfileSegment2D::Circle {
                        center,
                        radius,
                        ccw,
                    } => ProfileSegment2D::Circle {
                        center: project_to_f0(center),
                        radius,
                        ccw,
                    },
                })
                .collect();
            base_loops.push((segs_f0, poly_f0, lp.is_outer));
        }

        let mut station_frames = Vec::with_capacity(stations.len());
        let mut station_section_loops = Vec::with_capacity(stations.len());
        for (u_i, frame_i) in &stations {
            let theta = twist_deg.to_radians() * *u_i;
            let scale = 1.0 + (end_scale - 1.0) * *u_i;
            let (sin_t, cos_t) = theta.sin_cos();
            let rx = add3(scale3(frame_i.x_axis, cos_t), scale3(frame_i.y_axis, sin_t));
            station_frames.push(ProfileFrame3D {
                origin_mm: frame_i.origin,
                normal: frame_i.z_axis,
                x_dir: rx,
            });
            let section_loops = base_loops
                .iter()
                .map(|(segs, poly, is_outer)| ProfileLoop2D {
                    segments: scale_profile_segments(segs, scale),
                    polygon_2d: poly.iter().map(|&[u, v]| [u * scale, v * scale]).collect(),
                    is_outer: *is_outer,
                })
                .collect();
            station_section_loops.push(section_loops);
        }

        return kernel
            .try_loft_profiles_loops(&station_frames, &station_section_loops, false, span)
            .map_err(FeatureError::from);
    }

    let raw_poly = strip_closing_vertex(&profile.polygon_2d);
    if raw_poly.len() < 3 {
        return Err("sweep profile polygon requires at least 3 vertices".into());
    }
    let expanded_segments: Vec<ProfileSegment2D> = profile
        .segments
        .iter()
        .flat_map(|seg| match *seg {
            ProfileSegment2D::Circle {
                center,
                radius,
                ccw,
            } => circle_as_four_arcs(center, radius, ccw),
            other => vec![other],
        })
        .collect();

    let base_poly: Vec<[f64; 2]> = if matches_start {
        raw_poly.iter().copied().map(project_to_f0).collect()
    } else {
        raw_poly
    };
    let base_segments: Vec<ProfileSegment2D> = if matches_start {
        expanded_segments
            .iter()
            .map(|seg| match *seg {
                ProfileSegment2D::Line { start, end } => ProfileSegment2D::Line {
                    start: project_to_f0(start),
                    end: project_to_f0(end),
                },
                ProfileSegment2D::Arc { start, mid, end } => ProfileSegment2D::Arc {
                    start: project_to_f0(start),
                    mid: project_to_f0(mid),
                    end: project_to_f0(end),
                },
                ProfileSegment2D::Circle {
                    center,
                    radius,
                    ccw,
                } => ProfileSegment2D::Circle {
                    center: project_to_f0(center),
                    radius,
                    ccw,
                },
            })
            .collect()
    } else {
        expanded_segments
    };

    let mut station_frames = Vec::with_capacity(stations.len());
    let mut exact_sections = Vec::with_capacity(stations.len());
    let mut rings = Vec::with_capacity(stations.len());
    for (u_i, frame_i) in &stations {
        let theta = twist_deg.to_radians() * *u_i;
        let scale = 1.0 + (end_scale - 1.0) * *u_i;
        let (sin_t, cos_t) = theta.sin_cos();
        let rx = add3(scale3(frame_i.x_axis, cos_t), scale3(frame_i.y_axis, sin_t));
        let ry = add3(scale3(frame_i.x_axis, -sin_t), scale3(frame_i.y_axis, cos_t));
        station_frames.push(ProfileFrame3D {
            origin_mm: frame_i.origin,
            normal: frame_i.z_axis,
            x_dir: rx,
        });
        if !base_segments.is_empty() {
            exact_sections.push(scale_profile_segments(&base_segments, scale));
        }
        let ring = base_poly
            .iter()
            .map(|&[u, v]| add3(frame_i.origin, add3(scale3(rx, u * scale), scale3(ry, v * scale))))
            .collect();
        rings.push(ring);
    }

    exact_form_or_else(
        !exact_sections.is_empty(),
        || kernel.try_loft_profiles(&station_frames, &exact_sections, false, span),
        || {
            kernel
                .loft_rings("sweep", &rings, false, span)
                .map_err(|err| FeatureError::from(err.to_string()))
        },
    )
}

fn scale_profile_segments(segments: &[ProfileSegment2D], scale: f64) -> Vec<ProfileSegment2D> {
    segments
        .iter()
        .map(|seg| match *seg {
            ProfileSegment2D::Line { start, end } => ProfileSegment2D::Line {
                start: [start[0] * scale, start[1] * scale],
                end: [end[0] * scale, end[1] * scale],
            },
            ProfileSegment2D::Arc { start, mid, end } => ProfileSegment2D::Arc {
                start: [start[0] * scale, start[1] * scale],
                mid: [mid[0] * scale, mid[1] * scale],
                end: [end[0] * scale, end[1] * scale],
            },
            ProfileSegment2D::Circle {
                center,
                radius,
                ccw,
            } => ProfileSegment2D::Circle {
                center: [center[0] * scale, center[1] * scale],
                radius: radius * scale,
                ccw,
            },
        })
        .collect()
}

fn strip_closing_vertex(poly: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut out = poly.to_vec();
    while out.len() > 2 {
        let first = out[0];
        let last = out[out.len() - 1];
        if (first[0] - last[0]).hypot(first[1] - last[1]) <= 1e-9 {
            out.pop();
        } else {
            break;
        }
    }
    out
}

enum GuideCurve {
    BSpline {
        bspline: BSpline3D,
        reversed: bool,
    },
    Polyline {
        points: Vec<[f64; 3]>,
        cum_len: Vec<f64>,
        total_len: f64,
        reversed: bool,
    },
}

impl GuideCurve {
    fn from_bspline(bspline: BSpline3D) -> Self {
        Self::BSpline {
            bspline,
            reversed: false,
        }
    }

    fn from_polyline(points: Vec<[f64; 3]>) -> Result<Self, FeatureError> {
        if points.len() < 2 {
            return Err("loft guide polyline requires at least 2 points".into());
        }
        let mut cum_len = Vec::with_capacity(points.len());
        cum_len.push(0.0);
        let mut total_len = 0.0_f64;
        for w in points.windows(2) {
            total_len += dist3(w[0], w[1]);
            cum_len.push(total_len);
        }
        if !total_len.is_finite() || total_len <= 1e-9 {
            return Err("loft guide polyline has zero arc length".into());
        }
        Ok(Self::Polyline {
            points,
            cum_len,
            total_len,
            reversed: false,
        })
    }

    fn orient_toward(&mut self, start_target: [f64; 3], end_target: [f64; 3]) {
        let p0 = self.point_at(0.0);
        let p1 = self.point_at(1.0);
        let fwd = dist3(p0, start_target) + dist3(p1, end_target);
        let rev = dist3(p1, start_target) + dist3(p0, end_target);
        if rev < fwd {
            match self {
                Self::BSpline { reversed, .. } | Self::Polyline { reversed, .. } => {
                    *reversed = !*reversed;
                }
            }
        }
    }

    fn eval_param(&self, u: f64) -> f64 {
        let u = u.clamp(0.0, 1.0);
        let rev = match self {
            Self::BSpline { reversed, .. } | Self::Polyline { reversed, .. } => *reversed,
        };
        if rev { 1.0 - u } else { u }
    }

    fn point_at(&self, u: f64) -> [f64; 3] {
        let t = self.eval_param(u);
        match self {
            Self::BSpline { bspline, .. } => bspline.eval(t),
            Self::Polyline {
                points,
                cum_len,
                total_len,
                ..
            } => polyline_point_tangent(points, cum_len, *total_len, t)
                .map(|(pt, _)| pt)
                .unwrap_or(points[0]),
        }
    }

    fn tangent_at(&self, u: f64) -> Result<[f64; 3], FeatureError> {
        let t = self.eval_param(u);
        let (tan, rev) = match self {
            Self::BSpline { bspline, reversed } => (
                bspline.tangent(t).map_err(|err| err.to_string())?,
                *reversed,
            ),
            Self::Polyline {
                points,
                cum_len,
                total_len,
                reversed,
            } => (
                polyline_point_tangent(points, cum_len, *total_len, t)?.1,
                *reversed,
            ),
        };
        Ok(if rev { scale3(tan, -1.0) } else { tan })
    }

    fn closest_param(&self, target: [f64; 3], u_min: f64, u_max: f64) -> f64 {
        const SAMPLES: usize = 200;
        let mut best_u = u_min;
        let mut best_d2 = f64::INFINITY;
        for i in 0..=SAMPLES {
            let u = u_min + (u_max - u_min) * (i as f64 / SAMPLES as f64);
            let d = sub3(self.point_at(u), target);
            let d2 = dot3(d, d);
            if d2 < best_d2 {
                best_d2 = d2;
                best_u = u;
            }
        }
        let step = (u_max - u_min) / SAMPLES as f64;
        let mut lo = (best_u - step).max(u_min);
        let mut hi = (best_u + step).min(u_max);
        for _ in 0..16 {
            let m1 = lo + (hi - lo) / 3.0;
            let m2 = hi - (hi - lo) / 3.0;
            let d1 = sub3(self.point_at(m1), target);
            let d2 = sub3(self.point_at(m2), target);
            if dot3(d1, d1) <= dot3(d2, d2) {
                hi = m2;
            } else {
                lo = m1;
            }
        }
        0.5 * (lo + hi)
    }
}

fn polyline_point_tangent(
    points: &[[f64; 3]],
    cum_len: &[f64],
    total_len: f64,
    t: f64,
) -> Result<([f64; 3], [f64; 3]), FeatureError> {
    let target_s = t.clamp(0.0, 1.0) * total_len;
    let last_idx = points.len() - 2;
    for idx in 0..=last_idx {
        if idx == last_idx || cum_len[idx + 1] >= target_s {
            let seg_len = cum_len[idx + 1] - cum_len[idx];
            let alpha = if seg_len > 0.0 {
                ((target_s - cum_len[idx]) / seg_len).clamp(0.0, 1.0)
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
}

fn resolve_guide_curve(inputs: &NodeInputs<'_>, guide_id: &NodeId) -> Result<GuideCurve, FeatureError> {
    match inputs.cache.outputs.get(guide_id) {
        Some(CachedOutput::Curve3D(curve)) => {
            if curve.is_closed() {
                return Err(format!("loft guide `{guide_id}` must be an open curve").into());
            }
            if let Some(bspline) = curve.bspline() {
                Ok(GuideCurve::from_bspline(bspline.clone()))
            } else {
                GuideCurve::from_polyline(curve.sampled_points().to_vec())
            }
        }
        Some(CachedOutput::Sketch(sk)) => {
            if sk.summary.status != SolveStatus::Converged {
                return Err(format!("loft guide sketch `{guide_id}` did not solve").into());
            }
            if let Some(spline) = &sk.spline_spine {
                if spline.closed {
                    return Err(format!("loft guide `{guide_id}` must be an open curve").into());
                }
                let pts_3d: Vec<[f64; 3]> = spline
                    .control_points_mm
                    .iter()
                    .map(|&[u, v]| sk.frame.map(u, v))
                    .collect();
                let bspline = BSpline3D::interpolate(&pts_3d, false, None, None)
                    .map_err(|err| err.to_string())?;
                return Ok(GuideCurve::from_bspline(bspline));
            }
            let Some(uv) = sk.open_paths.first() else {
                return Err(format!("loft guide sketch `{guide_id}` has no open curve").into());
            };
            let pts_3d: Vec<[f64; 3]> = uv.iter().map(|&[u, v]| sk.frame.map(u, v)).collect();
            if pts_3d.len() < 2 {
                return Err(format!("loft guide sketch `{guide_id}` has fewer than 2 points").into());
            }
            if dist3(pts_3d[0], *pts_3d.last().expect("non-empty")) <= 1e-6 {
                return Err(format!("loft guide `{guide_id}` must be an open curve").into());
            }
            GuideCurve::from_polyline(pts_3d)
        }
        _ => Err(format!("loft guide `{guide_id}` must be a 3D curve or sketch").into()),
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

fn mean_points_3d(pts: &[[f64; 3]]) -> [f64; 3] {
    if pts.is_empty() {
        return [0.0; 3];
    }
    let mut sum = [0.0; 3];
    for p in pts {
        sum = add3(sum, *p);
    }
    scale3(sum, 1.0 / pts.len() as f64)
}

fn newell_normal(ring: &[[f64; 3]]) -> [f64; 3] {
    let center = mean_points_3d(ring);
    let mut sum = [0.0; 3];
    for i in 0..ring.len() {
        let a = sub3(ring[i], center);
        let b = sub3(ring[(i + 1) % ring.len()], center);
        sum = add3(sum, cross(a, b));
    }
    sum
}

type AlignedSectionRings = (Vec<Vec<[f64; 3]>>, Vec<[f64; 3]>, Vec<[f64; 3]>);

fn build_aligned_section_rings(
    section_data: &[(&SolvedSketch, ProfileLoop2D)],
    ring_samples: usize,
) -> Result<AlignedSectionRings, FeatureError> {
    let mut rings = Vec::with_capacity(section_data.len());
    let mut centroids = Vec::with_capacity(section_data.len());
    let mut normals = Vec::with_capacity(section_data.len());
    for (idx, (solved, profile)) in section_data.iter().enumerate() {
        let clean = strip_closing_vertex(&profile.polygon_2d);
        if clean.len() < 3 {
            return Err(format!("loft section {idx} has fewer than 3 vertices").into());
        }
        let resampled = resample_polygon_2d(&clean, ring_samples);
        let ring: Vec<[f64; 3]> = resampled
            .into_iter()
            .map(|[u, v]| solved.frame.map(u, v))
            .collect();
        let c = mean_points_3d(&ring);
        let nrm = normalize3(newell_normal(&ring)).map_err(|err| err.to_string())?;
        rings.push(ring);
        centroids.push(c);
        normals.push(nrm);
    }
    let d0 = normalize3(sub3(centroids[1], centroids[0])).unwrap_or(section_data[0].0.frame.normal);
    if dot3(normals[0], d0) < 0.0 {
        rings[0].reverse();
        normals[0] = scale3(normals[0], -1.0);
    }
    for j in 1..rings.len() {
        if dot3(normals[j], normals[j - 1]) < 0.0 {
            rings[j].reverse();
            normals[j] = scale3(normals[j], -1.0);
        }
        let mut best_shift = 0usize;
        let mut best_cost = f64::INFINITY;
        for shift in 0..ring_samples {
            let mut cost = 0.0_f64;
            for k in 0..ring_samples {
                let d = sub3(rings[j - 1][k], rings[j][(k + shift) % ring_samples]);
                cost += dot3(d, d);
            }
            if cost < best_cost {
                best_cost = cost;
                best_shift = shift;
            }
        }
        if best_shift != 0 {
            rings[j].rotate_left(best_shift);
        }
    }
    Ok((rings, centroids, normals))
}

fn segments_from_polygon_2d(poly: &[[f64; 2]]) -> Vec<ProfileSegment2D> {
    let mut pts: Vec<[f64; 2]> = Vec::with_capacity(poly.len());
    for &p in poly {
        if pts
            .last()
            .is_none_or(|&prev| (p[0] - prev[0]).hypot(p[1] - prev[1]) > 1e-6)
        {
            pts.push(p);
        }
    }
    if pts.len() > 2 {
        let first = pts[0];
        let last = pts[pts.len() - 1];
        if (first[0] - last[0]).hypot(first[1] - last[1]) <= 1e-6 {
            pts.pop();
        }
    }
    let n = pts.len();
    (0..n)
        .map(|i| ProfileSegment2D::Line {
            start: pts[i],
            end: pts[(i + 1) % n],
        })
        .collect()
}

fn loft_with_guides(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
    section_data: &[(&SolvedSketch, ProfileLoop2D)],
    guides: &[NodeId],
    span: Span,
) -> Result<SolidShape, FeatureError> {
    const RING_SAMPLES: usize = 32;
    const STEPS_PER_SPAN: usize = 10;

    let m = section_data.len();
    let (rings_3d, centroids, ring_normals) =
        build_aligned_section_rings(section_data, RING_SAMPLES)?;

    let mut guide_curves = Vec::with_capacity(guides.len());
    for guide_id in guides {
        let mut guide = resolve_guide_curve(inputs, guide_id)?;
        guide.orient_toward(centroids[0], centroids[m - 1]);
        guide_curves.push(guide);
    }

    let mut u_sections = vec![0.0_f64; m];
    u_sections[m - 1] = 1.0;
    for j in 1..(m - 1) {
        let u_min = u_sections[j - 1] + 1e-4;
        let u_max = 1.0 - (m - 1 - j) as f64 * 1e-4;
        if u_min >= u_max {
            return Err("loft sections are too tightly spaced along guide curve".into());
        }
        u_sections[j] = guide_curves[0].closest_param(centroids[j], u_min, u_max);
    }

    let mut station_params = Vec::with_capacity((m - 1) * STEPS_PER_SPAN + 1);
    for j in 0..(m - 1) {
        let start_s = if j == 0 { 0 } else { 1 };
        for s in start_s..=STEPS_PER_SPAN {
            let alpha = s as f64 / STEPS_PER_SPAN as f64;
            let u = u_sections[j] + (u_sections[j + 1] - u_sections[j]) * alpha;
            station_params.push((j, alpha, u));
        }
    }

    let mut station_frames = Vec::with_capacity(station_params.len());
    let mut station_segments = Vec::with_capacity(station_params.len());
    let mut station_rings = Vec::with_capacity(station_params.len());

    if guide_curves.len() == 1 {
        let guide = &guide_curves[0];
        let tan0 = guide.tangent_at(0.0)?;
        let x0_hint = section_data[0].0.frame.x_axis;
        let frame0 = CoordFrame3D::from_origin_z_x(guide.point_at(0.0), tan0, Some(x0_hint))
            .or_else(|_| CoordFrame3D::from_origin_z_x(guide.point_at(0.0), tan0, None))
            .map_err(|err| err.to_string())?;
        let mut rmf_frames = Vec::with_capacity(station_params.len());
        rmf_frames.push(frame0);
        let mut cur = frame0;
        for &(_, _, u) in &station_params[1..] {
            let pos = guide.point_at(u);
            let tan = guide.tangent_at(u)?;
            cur = super::graph_spatial::advance_rmf_frame(cur, pos, tan)?;
            rmf_frames.push(cur);
        }

        let sec_frames: Vec<CoordFrame3D> = (0..m)
            .map(|j| rmf_frames[j * STEPS_PER_SPAN])
            .collect();
        let off_local: Vec<[f64; 3]> = (0..m)
            .map(|j| sec_frames[j].world_to_local_dir(sub3(centroids[j], sec_frames[j].origin)))
            .collect();
        let local_pts: Vec<Vec<[f64; 2]>> = (0..m)
            .map(|j| {
                rings_3d[j]
                    .iter()
                    .map(|&pt| {
                        let rel = sub3(pt, centroids[j]);
                        [
                            dot3(rel, sec_frames[j].x_axis),
                            dot3(rel, sec_frames[j].y_axis),
                        ]
                    })
                    .collect()
            })
            .collect();

        for (idx, &(j, alpha, _)) in station_params.iter().enumerate() {
            let f_u = rmf_frames[idx];
            let off = lerp3(off_local[j], off_local[j + 1], alpha);
            let origin = add3(f_u.origin, f_u.local_to_world_dir(off));
            let pts_2d: Vec<[f64; 2]> = (0..RING_SAMPLES)
                .map(|k| {
                    let a = local_pts[j][k];
                    let b = local_pts[j + 1][k];
                    [
                        a[0] + (b[0] - a[0]) * alpha,
                        a[1] + (b[1] - a[1]) * alpha,
                    ]
                })
                .collect();
            station_frames.push(ProfileFrame3D {
                origin_mm: origin,
                normal: f_u.z_axis,
                x_dir: f_u.x_axis,
            });
            station_segments.push(segments_from_polygon_2d(&pts_2d));
            station_rings.push(
                pts_2d
                    .into_iter()
                    .map(|[x, y]| add3(origin, add3(scale3(f_u.x_axis, x), scale3(f_u.y_axis, y))))
                    .collect(),
            );
        }
    } else {
        let mut base_frames = Vec::with_capacity(m);
        let mut prev_x = section_data[0].0.frame.x_axis;
        for j in 0..m {
            let frame = CoordFrame3D::from_origin_z_x(centroids[j], ring_normals[j], Some(prev_x))
                .or_else(|_| CoordFrame3D::from_origin_z_x(centroids[j], ring_normals[j], None))
                .map_err(|err| err.to_string())?;
            prev_x = frame.x_axis;
            base_frames.push(frame);
        }

        let r_count = guide_curves.len();
        let mut rail_centroids = Vec::with_capacity(m);
        let mut rail_spreads = Vec::with_capacity(m);
        let mut local_pts = Vec::with_capacity(m);
        for j in 0..m {
            let g_pts: Vec<[f64; 3]> = guide_curves
                .iter()
                .map(|g| g.point_at(u_sections[j]))
                .collect();
            let mc = mean_points_3d(&g_pts);
            let spreads: Vec<[f64; 2]> = g_pts
                .iter()
                .map(|&gp| {
                    let d = sub3(gp, mc);
                    [
                        dot3(d, base_frames[j].x_axis),
                        dot3(d, base_frames[j].y_axis),
                    ]
                })
                .collect();
            let lpts: Vec<[f64; 2]> = rings_3d[j]
                .iter()
                .map(|&pt| {
                    let d = sub3(pt, centroids[j]);
                    [
                        dot3(d, base_frames[j].x_axis),
                        dot3(d, base_frames[j].y_axis),
                    ]
                })
                .collect();
            rail_centroids.push(mc);
            rail_spreads.push(spreads);
            local_pts.push(lpts);
        }

        for &(j, alpha, u) in &station_params {
            let g_pts: Vec<[f64; 3]> = guide_curves.iter().map(|g| g.point_at(u)).collect();
            let m_rail = mean_points_3d(&g_pts);
            let m_lin = lerp3(rail_centroids[j], rail_centroids[j + 1], alpha);
            let origin = add3(
                lerp3(centroids[j], centroids[j + 1], alpha),
                sub3(m_rail, m_lin),
            );
            let z_blend = normalize3(lerp3(base_frames[j].z_axis, base_frames[j + 1].z_axis, alpha))
                .unwrap_or(base_frames[j].z_axis);
            let x_hint = lerp3(base_frames[j].x_axis, base_frames[j + 1].x_axis, alpha);
            let f_base = CoordFrame3D::from_origin_z_x(origin, z_blend, Some(x_hint))
                .or_else(|_| CoordFrame3D::from_origin_z_x(origin, z_blend, None))
                .map_err(|err| err.to_string())?;

            let mut sum_x2 = 0.0_f64;
            let mut sum_y2 = 0.0_f64;
            let mut sum_x2_lin = 0.0_f64;
            let mut sum_y2_lin = 0.0_f64;
            for (r, &gp) in g_pts.iter().enumerate() {
                let d = sub3(gp, m_rail);
                let dx = dot3(d, f_base.x_axis);
                let dy = dot3(d, f_base.y_axis);
                sum_x2 += dx * dx;
                sum_y2 += dy * dy;

                let dx_lin = rail_spreads[j][r][0]
                    + (rail_spreads[j + 1][r][0] - rail_spreads[j][r][0]) * alpha;
                let dy_lin = rail_spreads[j][r][1]
                    + (rail_spreads[j + 1][r][1] - rail_spreads[j][r][1]) * alpha;
                sum_x2_lin += dx_lin * dx_lin;
                sum_y2_lin += dy_lin * dy_lin;
            }
            let inv_r = 1.0 / r_count as f64;
            let rms_x = (sum_x2 * inv_r).sqrt();
            let rms_y = (sum_y2 * inv_r).sqrt();
            let rms_iso = ((sum_x2 + sum_y2) * inv_r).sqrt();
            let rms_x_lin = (sum_x2_lin * inv_r).sqrt();
            let rms_y_lin = (sum_y2_lin * inv_r).sqrt();
            let rms_iso_lin = ((sum_x2_lin + sum_y2_lin) * inv_r).sqrt();

            let (sx, sy) = if r_count >= 3 && rms_x_lin > 1e-3 && rms_y_lin > 1e-3 {
                (rms_x / rms_x_lin, rms_y / rms_y_lin)
            } else if rms_iso_lin > 1e-3 {
                let s = rms_iso / rms_iso_lin;
                (s, s)
            } else {
                (1.0, 1.0)
            };
            if !sx.is_finite() || !sy.is_finite() || sx <= 1e-4 || sy <= 1e-4 {
                return Err("loft guide rails collapsed or inverted cross-section".into());
            }

            let pts_2d: Vec<[f64; 2]> = (0..RING_SAMPLES)
                .map(|k| {
                    let a = local_pts[j][k];
                    let b = local_pts[j + 1][k];
                    [
                        (a[0] + (b[0] - a[0]) * alpha) * sx,
                        (a[1] + (b[1] - a[1]) * alpha) * sy,
                    ]
                })
                .collect();
            station_frames.push(ProfileFrame3D {
                origin_mm: origin,
                normal: f_base.z_axis,
                x_dir: f_base.x_axis,
            });
            station_segments.push(segments_from_polygon_2d(&pts_2d));
            station_rings.push(
                pts_2d
                    .into_iter()
                    .map(|[x, y]| {
                        add3(
                            origin,
                            add3(scale3(f_base.x_axis, x), scale3(f_base.y_axis, y)),
                        )
                    })
                    .collect(),
            );
        }
    }

    exact_form_or_else(
        !station_segments.is_empty(),
        || kernel.try_loft_profiles(&station_frames, &station_segments, false, span),
        || {
            kernel
                .loft_rings("loft", &station_rings, false, span)
                .map_err(|err| FeatureError::from(err.to_string()))
        },
    )
}

pub(super) fn eval_loft(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::Loft {
        sections,
        guides,
        closed,
        as_surface,
    } = spec
    else {
        return Err("loft node is missing a Loft feature spec".into());
    };
    if closed {
        return Err("closed loft is not supported by the geometry kernel".into());
    }
    if as_surface {
        return Err("loft as_surface is not supported: the profile loft produces a solid".into());
    }
    if sections.len() < 2 {
        return Err("loft requires at least 2 section sketches".into());
    }
    let mut section_entries = Vec::with_capacity(sections.len());
    for section_id in &sections {
        let solved = require_sketch(inputs, section_id)?;
        let (loops, outer_idx) = partition_single_outer_loops(
            classify_profile_loops(solved),
            &format!("loft section sketch `{section_id}`"),
        )?;
        section_entries.push((solved, loops, outer_idx));
    }
    let expected_holes = section_entries[0].1.len() - 1;
    for (idx, (section_id, (_, loops, _))) in sections.iter().zip(&section_entries).enumerate().skip(1)
    {
        let holes = loops.len() - 1;
        if holes != expected_holes {
            return Err(format!(
                "loft section `{section_id}` (index {idx}) has {holes} inner hole loops, expected {expected_holes} to match section `{}`",
                sections[0]
            )
            .into());
        }
    }
    let has_holes = expected_holes > 0;
    let span = Span::default();
    let solid = if guides.is_empty() {
        let mut frames = Vec::with_capacity(section_entries.len());
        let mut section_loops = Vec::with_capacity(section_entries.len());
        let mut section_data = Vec::with_capacity(section_entries.len());
        let mut polygon_sections = Vec::with_capacity(section_entries.len());
        for (solved, loops, outer_idx) in section_entries {
            frames.push(exact_form_frame(&solved.frame));
            let outer = loops[outer_idx].clone();
            polygon_sections.push((outer.polygon_2d.clone(), solved.frame.datum));
            section_data.push((solved, outer));
            section_loops.push(loops);
        }
        if has_holes {
            kernel.try_loft_profiles_loops(&frames, &section_loops, false, span)?
        } else {
            exact_form_or_else(
                section_loops.iter().all(|sec| !sec[0].segments.is_empty()),
                // The kernel flag controls ruled transitions, not whether to produce a surface.
                || kernel.try_loft_profiles_loops(&frames, &section_loops, false, span),
                || {
                    if polygon_sections.iter().all(|(_, datum)| datum.is_some()) {
                        let sections = polygon_sections
                            .into_iter()
                            .map(|(polygon, datum)| {
                                let (plane, offset) =
                                    datum.ok_or("loft sections must lie on a datum plane")?;
                                Ok((polygon, plane, offset))
                            })
                            .collect::<Result<Vec<_>, &str>>()?;
                        Ok(kernel.loft(&sections, span)?)
                    } else {
                        let (rings, _, _) = build_aligned_section_rings(&section_data, 32)?;
                        kernel
                            .loft_rings("loft", &rings, false, span)
                            .map_err(|err| FeatureError::from(err.to_string()))
                    }
                },
            )?
        }
    } else {
        if has_holes {
            return Err("loft with guide curves does not support profiles with inner holes".into());
        }
        let section_data: Vec<(&SolvedSketch, ProfileLoop2D)> = section_entries
            .into_iter()
            .map(|(solved, mut loops, outer_idx)| (solved, loops.swap_remove(outer_idx)))
            .collect();
        loft_with_guides(inputs, kernel, &section_data, &guides, span)?
    };
    accept_solid(solid)
}

pub(super) fn eval_spec_box(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::PrimitiveBox {
        width,
        depth,
        height,
        origin_mm,
    } = spec
    else {
        return Err("box node is missing a PrimitiveBox feature spec".into());
    };
    let origin = if matches!(inputs.raw(&["origin"]), Some(IrValue::NodeRef { .. })) {
        inputs.origin()?
    } else {
        origin_mm
    };
    let size = [
        positive(resolve_dim(inputs, &width, IrType::Length)?, "box width")?,
        positive(resolve_dim(inputs, &depth, IrType::Length)?, "box depth")?,
        positive(resolve_dim(inputs, &height, IrType::Length)?, "box height")?,
    ];
    let solid = kernel.try_make_box(size, origin, inputs.node_span())?;
    accept_solid(solid)
}

pub(super) fn eval_spec_cylinder(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let (diameter, height, origin, axis) = match feature_spec(inputs) {
        Ok(FeatureSpec::PrimitiveCylinder {
            radius,
            height,
            origin_mm,
            axis,
        }) => {
            let origin = if matches!(inputs.raw(&["origin"]), Some(IrValue::NodeRef { .. })) {
                inputs.origin()?
            } else {
                origin_mm
            };
            let radius = positive(
                resolve_dim(inputs, &radius, IrType::Length)?,
                "cylinder radius",
            )?;
            let height = positive(
                resolve_dim(inputs, &height, IrType::Length)?,
                "cylinder height",
            )?;
            (radius * 2.0, height, origin, axis)
        }
        Ok(_) => return Err("cylinder node is missing a PrimitiveCylinder feature spec".into()),
        Err(_)
            if inputs.raw(&[cad_ir::FEATURE_SPEC_PORT]).is_none()
                && inputs.raw(&["diameter", "d"]).is_some() =>
        {
            let diameter = positive(inputs.length(&["diameter", "d"])?, "cylinder diameter")?;
            let height = positive(inputs.length(&["height", "h"])?, "cylinder height")?;
            let origin = inputs.origin()?;
            let axis = inputs
                .input(&["axis"])
                .map(super::vector)
                .transpose()?
                .unwrap_or(super::Z_AXIS);
            (diameter, height, origin, axis)
        }
        Err(err) => return Err(err),
    };
    let solid = kernel.try_make_cylinder(diameter, height, origin, axis, inputs.node_span())?;
    accept_solid(solid)
}

pub(super) fn feature_spec(inputs: &NodeInputs<'_>) -> Result<FeatureSpec, FeatureError> {
    inputs
        .node
        .try_feature_spec()
        .map_err(|err| err.to_string().into())
}

pub(super) fn require_sketch<'a>(
    inputs: &'a NodeInputs<'a>,
    id: &NodeId,
) -> Result<&'a SolvedSketch, FeatureError> {
    match inputs.cache.outputs.get(id) {
        Some(CachedOutput::Sketch(solved)) => {
            if solved.summary.status != SolveStatus::Converged {
                let why = solved
                    .summary
                    .diagnostic
                    .clone()
                    .unwrap_or_else(|| format!("{:?}", solved.summary.status));
                return Err(format!("sketch `{id}` did not solve: {why}").into());
            }
            Ok(solved)
        }
        _ => Err(format!("sketch `{id}` has no solved profile").into()),
    }
}

pub(super) fn resolve_dim(
    inputs: &NodeInputs<'_>,
    dim: &DimInput,
    expected: IrType,
) -> Result<f64, FeatureError> {
    match dim {
        DimInput::Literal(quantity) => quantity_value(quantity, expected),
        DimInput::Param { param_id } => resolve_param(inputs, param_id, expected),
        DimInput::NodeOutput { node_id, port } => resolve_node_output(inputs, node_id, port, expected),
    }
}

pub(super) fn resolve_sketch_dim(
    inputs: &NodeInputs<'_>,
    dim: &SketchDimValue,
    expected: IrType,
) -> Result<f64, String> {
    match dim {
        SketchDimValue::Driven(_) => Err("expected a driving sketch dimension".into()),
        SketchDimValue::Literal(quantity) => {
            quantity_value(quantity, expected).map_err(|error| error.reason)
        }
        SketchDimValue::Param { param_id } => {
            resolve_param(inputs, param_id, expected).map_err(|error| error.reason)
        }
    }
}

fn resolve_param(
    inputs: &NodeInputs<'_>,
    param_id: &ParamId,
    expected: IrType,
) -> Result<f64, FeatureError> {
    let def = inputs
        .graph
        .parameters
        .get(&param_id.0)
        .ok_or_else(|| format!("unknown parameter `{param_id}`"))?;
    match &def.value {
        IrValue::Quantity(quantity) => quantity_value(quantity, expected),
        _ => Err(format!("parameter `{param_id}` is not a {expected:?}").into()),
    }
}

fn resolve_node_output(
    inputs: &NodeInputs<'_>,
    node_id: &NodeId,
    port: &str,
    expected: IrType,
) -> Result<f64, FeatureError> {
    let node = inputs
        .graph
        .nodes
        .get(&node_id.0)
        .ok_or_else(|| format!("unknown node `{node_id}`"))?;
    if let NodeKind::ParameterRef { param_id } = &node.kind {
        return resolve_param(inputs, param_id, expected);
    }
    Err(format!("node output `{node_id}.{port}` is not a resolved {expected:?}").into())
}

fn quantity_value(quantity: &cad_ir::Quantity, expected: IrType) -> Result<f64, FeatureError> {
    if quantity.ir_type() != expected {
        return Err(format!("expected {expected:?}, got {:?}", quantity.ir_type()).into());
    }
    let value = quantity.canonical_value();
    if value.is_finite() {
        Ok(value)
    } else {
        Err("dimension is not finite".into())
    }
}

fn accept_solid(solid: SolidShape) -> Result<Evaluated, FeatureError> {
    if solid.faces.is_empty() || !valid_bbox(solid.csg.bbox()) {
        return Err("kernel returned an empty solid or invalid bounding box".into());
    }
    Ok(Evaluated::Solid(solid, None))
}

fn apply_body_op(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
    operation: FeatureBodyOp,
    target: Option<&NodeId>,
    tool: SolidShape,
) -> Result<SolidShape, FeatureError> {
    let target_id = match operation {
        FeatureBodyOp::NewBody => return Ok(tool),
        FeatureBodyOp::Join => target.ok_or("join requires a target body")?,
        FeatureBodyOp::Cut => target.ok_or("cut requires a target body")?,
        FeatureBodyOp::Intersect => target.ok_or("intersect requires a target body")?,
    };
    let base = inputs
        .cache
        .get(target_id)
        .and_then(|snap| snap.solid.clone())
        .ok_or_else(|| format!("target body `{target_id}` has no solid"))?;
    match operation {
        FeatureBodyOp::NewBody => Ok(tool),
        FeatureBodyOp::Join => {
            Ok(kernel.try_boolean_union_detailed(vec![base, tool], &inputs.node.name)?)
        }
        FeatureBodyOp::Cut => Ok(kernel.try_boolean_subtract_detailed(base, vec![tool])?),
        FeatureBodyOp::Intersect => Ok(kernel.try_boolean_intersect_detailed(base, tool)?),
    }
}

fn extrusion_height(
    frame: &SketchFrame,
    direction: Option<[f64; 3]>,
    distance: f64,
    symmetric: bool,
) -> Result<f64, FeatureError> {
    if !distance.is_finite() || distance.abs() <= 1e-9 {
        return Err("extrude distance must be finite and non-zero".into());
    }
    let sign = match direction {
        None => distance.signum(),
        Some(dir) => parallel_sign(&frame.normal, dir)?,
    };
    if symmetric {
        Ok(distance.abs())
    } else {
        Ok(sign * distance.abs())
    }
}

fn parallel_sign(normal: &[f64; 3], direction: [f64; 3]) -> Result<f64, FeatureError> {
    let len = direction[0].hypot(direction[1]).hypot(direction[2]);
    if !len.is_finite() || len <= 1e-12 {
        return Err("extrude direction must be a finite nonzero vector".into());
    }
    let dot = (direction[0] * normal[0] + direction[1] * normal[1] + direction[2] * normal[2]) / len;
    if dot > 0.999 {
        Ok(1.0)
    } else if dot < -0.999 {
        Ok(-1.0)
    } else {
        Err("extrude direction is not parallel to the sketch normal".into())
    }
}

pub(super) fn extrude_solved(
    kernel: &dyn GeometryKernel,
    solved: &SolvedSketch,
    height: f64,
    symmetric: bool,
) -> Result<SolidShape, FeatureError> {
    let profile_loops = classify_profile_loops(solved);
    if !profile_loops.iter().any(|l| l.is_outer) {
        return Err("extrude sketch has no closed profile".into());
    }
    if solved.frame.datum.is_some() {
        let (plane, offset) = solved.frame.datum.unwrap_or((SketchPlane::Xy, 0.0));
        return Ok(kernel.try_extrude_profile(
            plane,
            offset,
            &profile_loops,
            height,
            symmetric,
            Span::default(),
        )?);
    }
    let solid = kernel.try_extrude_profile(
        SketchPlane::Xy,
        0.0,
        &profile_loops,
        height,
        symmetric,
        Span::default(),
    )?;
    place_solid(kernel, solid, solved.frame.placement())
}

fn revolve_polygon(
    kernel: &dyn GeometryKernel,
    frame: &SketchFrame,
    polygon: &[[f64; 2]],
    axis_origin: [f64; 3],
    axis_direction: [f64; 3],
    angle: f64,
    use_meridian: bool,
) -> Result<SolidShape, FeatureError> {
    if use_meridian {
        return revolve_on_meridian(kernel, frame, polygon, axis_origin, axis_direction, angle);
    }
    let Some((plane, _)) = frame.datum else {
        return revolve_on_meridian(kernel, frame, polygon, axis_origin, axis_direction, angle);
    };
    let mut flat = Vec::with_capacity(polygon.len());
    for &[u, v] in polygon {
        let point = frame.map(u, v);
        let shifted = [
            point[0] - axis_origin[0],
            point[1] - axis_origin[1],
            point[2] - axis_origin[2],
        ];
        let (su, sv, sw) = plane.from_3d(shifted);
        if sw.abs() > 1e-4 {
            return Err(
                "revolve profile must lie in a datum plane that contains the axis origin".into(),
            );
        }
        flat.push([su, sv]);
    }
    let solid = kernel.try_revolve(plane, &flat, axis_direction, angle, Span::default())?;
    place_solid(
        kernel,
        solid,
        Mat4::translate(axis_origin[0], axis_origin[1], axis_origin[2]),
    )
}

fn revolve_on_meridian(
    kernel: &dyn GeometryKernel,
    frame: &SketchFrame,
    polygon: &[[f64; 2]],
    axis_origin: [f64; 3],
    axis_direction: [f64; 3],
    angle: f64,
) -> Result<SolidShape, FeatureError> {
    const PLANE_TOL_MM: f64 = 1e-4;
    let z = unit(axis_direction, "revolve axis")?;
    if dot3(frame.normal, sub3(frame.origin, axis_origin)).abs() > PLANE_TOL_MM
        || dot3(frame.normal, z).abs() > 1e-9
    {
        return Err("revolve profile plane must contain the axis line".into());
    }
    let mut x = unit(cross(frame.normal, z), "revolve radial direction")?;
    let points: Vec<_> = polygon.iter().map(|&[u, v]| frame.map(u, v)).collect();
    // Choose positive radius on the profile's side of the axis, including
    // profiles whose first vertex is on the axis itself.
    let radius = |point| dot3(sub3(point, axis_origin), x);
    if points.iter().copied().map(radius)
        .max_by(|a, b| a.abs().total_cmp(&b.abs()))
        .is_some_and(|r| r < 0.0)
    {
        x = x.map(|component| -component);
    }
    let meridian = CoordFrame3D::from_origin_z_x(axis_origin, z, Some(x))
        .map_err(|err| err.to_string())?;
    let mut flat = Vec::with_capacity(points.len());
    for point in points {
        let [r, off_plane, height] = meridian.world_to_local_point(point);
        if off_plane.abs() > PLANE_TOL_MM {
            return Err("revolve profile plane must contain the axis line".into());
        }
        if r < -PLANE_TOL_MM {
            return Err("revolve profile must not cross the axis".into());
        }
        flat.push([r.max(0.0), height]);
    }
    let solid = kernel.try_revolve(SketchPlane::Xz, &flat, [0.0, 0.0, 1.0], angle, Span::default())?;
    place_solid(kernel, solid, meridian.to_world_matrix().into())
}

fn sweep_path(inputs: &NodeInputs<'_>, path: &SweepPathSpec) -> Result<Vec<[f64; 3]>, FeatureError> {
    match path {
        SweepPathSpec::Polyline { points_mm } => {
            if points_mm.len() < 2 {
                return Err("sweep polyline path requires at least 2 points".into());
            }
            Ok(points_mm.clone())
        }
        SweepPathSpec::Sketch { node_id } => {
            let solved = require_sketch(inputs, node_id)?;
            let uv = if let Some(path) = solved.open_paths.first() {
                path.clone()
            } else if let Some(loop_) = solved.loops.first() {
                let mut points = loop_.polygon_2d.clone();
                if let Some(first) = points.first().copied() {
                    points.push(first);
                }
                points
            } else {
                return Err(format!("sweep path sketch `{node_id}` has no curve").into());
            };
            if uv.len() < 2 {
                return Err(format!("sweep path sketch `{node_id}` has no curve").into());
            }
            Ok(uv
                .into_iter()
                .map(|[u, v]| solved.frame.map(u, v))
                .collect())
        }
        SweepPathSpec::Curve3D { node_id } => {
            let curve = super::graph_spatial::resolve_cached_curve(inputs, node_id)?;
            Ok(curve.sampled_points().to_vec())
        }
    }
}

fn exact_form_frame(frame: &SketchFrame) -> cad_kernel_occt::ProfileFrame3D {
    cad_kernel_occt::ProfileFrame3D {
        origin_mm: frame.origin,
        // The kernel reconstructs Y as normal × X. Derive the normal from the
        // sketch axes so a datum such as XZ is not mirrored.
        normal: cross(frame.x_axis, frame.y_axis),
        x_dir: frame.x_axis,
    }
}

fn circle_as_four_arcs(center: [f64; 2], radius: f64, ccw: bool) -> Vec<ProfileSegment2D> {
    let [cx, cy] = center;
    let s = radius * std::f64::consts::FRAC_1_SQRT_2;
    let e0 = [cx + radius, cy];
    let e1 = [cx, cy + radius];
    let e2 = [cx - radius, cy];
    let e3 = [cx, cy - radius];
    let m0 = [cx + s, cy + s];
    let m1 = [cx - s, cy + s];
    let m2 = [cx - s, cy - s];
    let m3 = [cx + s, cy - s];
    if ccw {
        vec![
            ProfileSegment2D::Arc { start: e0, mid: m0, end: e1 },
            ProfileSegment2D::Arc { start: e1, mid: m1, end: e2 },
            ProfileSegment2D::Arc { start: e2, mid: m2, end: e3 },
            ProfileSegment2D::Arc { start: e3, mid: m3, end: e0 },
        ]
    } else {
        vec![
            ProfileSegment2D::Arc { start: e0, mid: m3, end: e3 },
            ProfileSegment2D::Arc { start: e3, mid: m2, end: e2 },
            ProfileSegment2D::Arc { start: e2, mid: m1, end: e1 },
            ProfileSegment2D::Arc { start: e1, mid: m0, end: e0 },
        ]
    }
}

fn sweep_profile_matches_start(
    frame: &SketchFrame,
    polygon_2d: &[[f64; 2]],
    start_point: [f64; 3],
    start_tangent: [f64; 3],
    min_abs_cos: f64,
) -> bool {
    if polygon_2d.is_empty() {
        return false;
    }
    let rel = sub3(start_point, frame.origin);
    if dot3(rel, frame.normal).abs() > 1e-3 {
        return false;
    }
    let u0 = dot3(rel, frame.x_axis);
    let v0 = dot3(rel, frame.y_axis);
    let mut min_u = f64::INFINITY;
    let mut max_u = f64::NEG_INFINITY;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &[u, v] in polygon_2d {
        min_u = min_u.min(u);
        max_u = max_u.max(u);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    if u0 < min_u - 1e-3 || u0 > max_u + 1e-3 || v0 < min_v - 1e-3 || v0 > max_v + 1e-3 {
        return false;
    }
    let len = (start_tangent[0] * start_tangent[0]
        + start_tangent[1] * start_tangent[1]
        + start_tangent[2] * start_tangent[2])
        .sqrt();
    if !len.is_finite() || len <= 1e-9 {
        return false;
    }
    (dot3(start_tangent, frame.normal) / len).abs() >= min_abs_cos
}

fn sweep_profile_matches_curve_start(
    frame: &SketchFrame,
    polygon_2d: &[[f64; 2]],
    start_point: [f64; 3],
    start_tangent: [f64; 3],
) -> bool {
    sweep_profile_matches_start(frame, polygon_2d, start_point, start_tangent, 0.985)
}

fn sweep_profile_matches_path_start(
    frame: &SketchFrame,
    polygon_2d: &[[f64; 2]],
    path_3d: &[[f64; 3]],
) -> bool {
    if path_3d.len() < 2 {
        return false;
    }
    sweep_profile_matches_start(
        frame,
        polygon_2d,
        path_3d[0],
        sub3(path_3d[1], path_3d[0]),
        0.99,
    )
}

fn exact_form_or_else(
    has_exact_profile: bool,
    exact: impl FnOnce() -> Result<SolidShape, cad_kernel_occt::KernelOperationError>,
    polygon: impl FnOnce() -> Result<SolidShape, FeatureError>,
) -> Result<SolidShape, FeatureError> {
    if has_exact_profile {
        match exact() {
            Ok(solid) => return Ok(solid),
            Err(cad_kernel_occt::KernelOperationError::Unsupported(_)) => {}
            Err(error) => return Err(error.into()),
        }
    }
    polygon()
}

fn to_profile_segment(seg: SketchLoopSegment2D) -> ProfileSegment2D {
    match seg {
        SketchLoopSegment2D::Line { start, end } => ProfileSegment2D::Line { start, end },
        SketchLoopSegment2D::Arc { start, mid, end } => ProfileSegment2D::Arc { start, mid, end },
        SketchLoopSegment2D::Circle {
            center,
            radius,
            ccw,
        } => ProfileSegment2D::Circle {
            center,
            radius,
            ccw,
        },
    }
}

fn partition_single_outer_loops(
    loops: Vec<ProfileLoop2D>,
    owner: &str,
) -> Result<(Vec<ProfileLoop2D>, usize), FeatureError> {
    let mut outer_idx = None;
    let mut outer_count = 0usize;
    for (idx, lp) in loops.iter().enumerate() {
        if lp.is_outer {
            if outer_idx.is_none() {
                outer_idx = Some(idx);
            }
            outer_count += 1;
        }
    }
    if outer_count == 0 {
        return Err(format!("{owner} has no closed profile").into());
    }
    if outer_count > 1 {
        return Err(format!(
            "{owner} has {outer_count} outer loops; multi-outer loops are not supported"
        )
        .into());
    }
    Ok((loops, outer_idx.expect("outer_count == 1")))
}

pub(super) fn classify_profile_loops(solved: &SolvedSketch) -> Vec<ProfileLoop2D> {
    let any_outer = solved.loops.iter().any(|loop_| loop_.is_outer);
    if any_outer {
        return solved
            .loops
            .iter()
            .map(|loop_| ProfileLoop2D {
                segments: loop_.exact_segments.clone(),
                polygon_2d: loop_.polygon_2d.clone(),
                is_outer: loop_.is_outer,
            })
            .collect();
    }
    if solved.loops.len() <= 1 {
        return solved
            .loops
            .iter()
            .map(|loop_| ProfileLoop2D {
                segments: loop_.exact_segments.clone(),
                polygon_2d: loop_.polygon_2d.clone(),
                is_outer: true,
            })
            .collect();
    }
    let areas: Vec<f64> = solved
        .loops
        .iter()
        .map(|l| signed_area_2d(&l.polygon_2d).abs())
        .collect();
    solved
        .loops
        .iter()
        .enumerate()
        .map(|(i, loop_i)| {
            let is_outer = match interior_probe_point(&loop_i.polygon_2d) {
                None => true,
                Some(probe) => {
                    let mut depth = 0usize;
                    for (j, loop_j) in solved.loops.iter().enumerate() {
                        if i == j || areas[j] <= areas[i] + 1e-6 {
                            continue;
                        }
                        if point_in_polygon_2d(probe, &loop_j.polygon_2d) {
                            depth += 1;
                        }
                    }
                    depth % 2 == 0
                }
            };
            ProfileLoop2D {
                segments: loop_i.exact_segments.clone(),
                polygon_2d: loop_i.polygon_2d.clone(),
                is_outer,
            }
        })
        .collect()
}

fn interior_probe_point(poly: &[[f64; 2]]) -> Option<[f64; 2]> {
    if poly.len() < 3 {
        return poly.first().copied();
    }
    let n = poly.len();
    let sign = if signed_area_2d(poly) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    for i in 0..n {
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let c = poly[(i + 1) % n];
        let cross = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
        if cross * sign > 1e-9 {
            let mid = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0];
            if point_in_polygon_2d(mid, poly) {
                return Some(mid);
            }
        }
    }
    let mut vmin = poly[0][1];
    let mut vmax = poly[0][1];
    for p in poly {
        vmin = vmin.min(p[1]);
        vmax = vmax.max(p[1]);
    }
    let span_v = vmax - vmin;
    if span_v > 1e-12 {
        for ratio in [0.5, 0.37, 0.63, 0.27, 0.73, 0.19, 0.81] {
            let scan_v = vmin + span_v * ratio;
            let mut xs = Vec::new();
            for i in 0..n {
                let a = poly[i];
                let b = poly[(i + 1) % n];
                if (a[1] <= scan_v && b[1] > scan_v) || (b[1] <= scan_v && a[1] > scan_v) {
                    let t = (scan_v - a[1]) / (b[1] - a[1]);
                    xs.push(a[0] + t * (b[0] - a[0]));
                }
            }
            xs.sort_by(|u, v| u.total_cmp(v));
            for pair in xs.chunks_exact(2) {
                let cand = [0.5 * (pair[0] + pair[1]), scan_v];
                if point_in_polygon_2d(cand, poly) {
                    return Some(cand);
                }
            }
        }
    }
    poly.first().copied()
}

pub(super) fn point_in_polygon_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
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
        let intersects = ((yi > pt[1]) != (yj > pt[1]))
            && (pt[0] < (xj - xi) * (pt[1] - yi) / (yj - yi) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn union_solids(
    kernel: &dyn GeometryKernel,
    mut solids: Vec<SolidShape>,
    name: &str,
) -> Result<SolidShape, FeatureError> {
    if solids.is_empty() {
        return Err("sketch has no closed profile".into());
    }
    if solids.len() == 1 {
        return Ok(solids.remove(0));
    }
    Ok(kernel.try_boolean_union_detailed(solids, name)?)
}

fn place_solid(
    kernel: &dyn GeometryKernel,
    solid: SolidShape,
    matrix: Mat4,
) -> Result<SolidShape, FeatureError> {
    if is_near_identity(&matrix) {
        return Ok(solid);
    }
    kernel
        .transform(&solid, matrix)
        .map_err(|err| FeatureError::from(err.to_string()))
}

fn is_near_identity(matrix: &Mat4) -> bool {
    let identity = Mat4::identity();
    matrix
        .m
        .iter()
        .zip(identity.m)
        .all(|(row, id_row)| row.iter().zip(id_row).all(|(a, b)| (a - b).abs() <= 1e-9))
}

fn xy_frame() -> SketchFrame {
    SketchFrame {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        normal: [0.0, 0.0, 1.0],
        datum: Some((SketchPlane::Xy, 0.0)),
    }
}

fn sketch_failure(
    reason: impl Into<String>,
    status: SolveStatus,
    remaining_dof: i64,
    iterations: usize,
    rms_residual: f64,
    frame: SketchFrame,
) -> FeatureError {
    let reason = reason.into();
    let summary = SketchEvalSummary {
        status,
        remaining_dof,
        iterations,
        rms_residual,
        closed_loop_count: 0,
        open_path_count: 0,
        driven_measurements: Vec::new(),
        diagnostic: Some(reason.clone()),
    };
    FeatureError {
        reason,
        detail: None,
        sketch: Some(Box::new(SolvedSketch {
            summary,
            frame,
            loops: Vec::new(),
            open_paths: Vec::new(),
            spline_spine: None,
        })),
        recovery_hint: None,
    }
}

fn remaining_dof(analysis: &cad_gcs::DofAnalysis) -> i64 {
    match analysis.status {
        DofStatus::WellConstrained => 0,
        DofStatus::UnderConstrained { free_dof } => free_dof as i64,
        DofStatus::OverConstrained {
            redundant_or_conflicting,
        } => -(redundant_or_conflicting as i64),
    }
}

fn build_frame(inputs: &NodeInputs<'_>, plane: &SketchPlaneSpec) -> Result<SketchFrame, FeatureError> {
    match plane {
        SketchPlaneSpec::Datum { plane, offset } => {
            let offset = match offset {
                Some(dim) => resolve_sketch_dim(inputs, dim, IrType::Length)?,
                None => 0.0,
            };
            let (x_axis, y_axis, normal, datum) = match plane {
                cad_ir::DatumPlane::Xy => (
                    [1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0],
                    [0.0, 0.0, 1.0],
                    SketchPlane::Xy,
                ),
                cad_ir::DatumPlane::Xz => (
                    [1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0],
                    [0.0, 1.0, 0.0],
                    SketchPlane::Xz,
                ),
                cad_ir::DatumPlane::Yz => (
                    [0.0, 1.0, 0.0],
                    [0.0, 0.0, 1.0],
                    [1.0, 0.0, 0.0],
                    SketchPlane::Yz,
                ),
            };
            Ok(SketchFrame {
                origin: [normal[0] * offset, normal[1] * offset, normal[2] * offset],
                x_axis,
                y_axis,
                normal,
                datum: Some((datum, offset)),
            })
        }
        SketchPlaneSpec::FrameRef { frame, offset } => {
            let frame = super::graph_spatial::resolve_offset_frame(inputs, frame, offset.as_ref())?;
            Ok(SketchFrame {
                origin: frame.origin,
                x_axis: frame.x_axis,
                y_axis: frame.y_axis,
                normal: frame.z_axis,
                datum: None,
            })
        }
        SketchPlaneSpec::PlaneRef { plane, offset } => {
            let plane = super::graph_spatial::resolve_offset_plane(inputs, plane, offset.as_ref())?;
            Ok(SketchFrame {
                origin: plane.origin,
                x_axis: plane.x_axis,
                y_axis: plane.y_axis,
                normal: plane.z_axis,
                datum: None,
            })
        }
        SketchPlaneSpec::FaceRef { face, offset } => {
            let offset = match offset {
                Some(dim) => resolve_sketch_dim(inputs, dim, IrType::Length)?,
                None => 0.0,
            };
            let anchor_solid = resolve_anchor_face(inputs, None, Some(face))?;
            let normal = unit(anchor_solid.normal_hint, "sketch face normal")?;
            let origin = [
                anchor_solid.center_hint[0] + normal[0] * offset,
                anchor_solid.center_hint[1] + normal[1] * offset,
                anchor_solid.center_hint[2] + normal[2] * offset,
            ];
            let (x_axis, y_axis, datum) = if normal[0].abs() <= 1e-6 && normal[1].abs() <= 1e-6 {
                if normal[2] > 0.999 {
                    let on_canon_axis = origin[0].abs() <= 1e-9 && origin[1].abs() <= 1e-9;
                    (
                        [1.0, 0.0, 0.0],
                        [0.0, 1.0, 0.0],
                        on_canon_axis.then_some((SketchPlane::Xy, origin[2])),
                    )
                } else if normal[2] < -0.999 {
                    ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0], None)
                } else {
                    let x = perpendicular(normal);
                    (x, cross(normal, x), None)
                }
            } else if normal[0].abs() <= 1e-6 && normal[2].abs() <= 1e-6 {
                if normal[1] > 0.999 {
                    // SketchPlane::Xz uses non-right-handed axes; use SO(3) Frame placement instead.
                    ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], None)
                } else if normal[1] < -0.999 {
                    ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], None)
                } else {
                    let x = perpendicular(normal);
                    (x, cross(normal, x), None)
                }
            } else if normal[1].abs() <= 1e-6 && normal[2].abs() <= 1e-6 {
                if normal[0] > 0.999 {
                    let on_canon_axis = origin[1].abs() <= 1e-9 && origin[2].abs() <= 1e-9;
                    (
                        [0.0, 1.0, 0.0],
                        [0.0, 0.0, 1.0],
                        on_canon_axis.then_some((SketchPlane::Yz, origin[0])),
                    )
                } else if normal[0] < -0.999 {
                    ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0], None)
                } else {
                    let x = perpendicular(normal);
                    (x, cross(normal, x), None)
                }
            } else {
                let x = perpendicular(normal);
                (x, cross(normal, x), None)
            };
            Ok(SketchFrame {
                origin,
                x_axis,
                y_axis,
                normal,
                datum,
            })
        }
        SketchPlaneSpec::Custom {
            origin_mm,
            normal,
            x_axis,
        } => {
            let normal = unit(*normal, "sketch normal")?;
            let x_axis = match x_axis {
                Some(axis) => unit(reject(*axis, normal), "sketch x axis")?,
                None => perpendicular(normal),
            };
            let y_axis = cross(normal, x_axis);
            Ok(SketchFrame {
                origin: *origin_mm,
                x_axis,
                y_axis,
                normal,
                datum: None,
            })
        }
    }
}

fn build_system(
    inputs: &NodeInputs<'_>,
    sketch: &StructuredSketch2D,
    frame: &SketchFrame,
) -> Result<BuiltSketch, String> {
    let mut sys = SketchSystem::new();
    let mut entities = BTreeMap::new();
    let unspecified_ccw: BTreeSet<String> = inputs
        .node
        .metadata
        .get("dsl.arc_unspecified_ccw")
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .map(|items| items.into_iter().collect())
        .unwrap_or_default();
    for entity in &sketch.entities {
        let id = entity.id().to_owned();
        if entities.contains_key(&id) {
            return Err(format!("duplicate sketch entity `{id}`"));
        }
        entities.insert(
            id,
            build_entity(inputs, &mut sys, sketch, entity, &unspecified_ccw)?,
        );
    }
    let mut coincidences = BTreeMap::<PointId, Vec<PointId>>::new();
    if sketch
        .constraints
        .iter()
        .any(|c| matches!(c, SketchConstraint2D::Tangent { at: None, .. }))
    {
        for constraint in &sketch.constraints {
            if let SketchConstraint2D::Coincident { a, b, .. } = constraint {
                let a = anchor_point(&mut sys, &mut entities, a)?;
                let b = anchor_point(&mut sys, &mut entities, b)?;
                coincidences.entry(a).or_default().push(b);
                coincidences.entry(b).or_default().push(a);
            }
        }
    }
    for (index, constraint) in sketch.constraints.iter().enumerate() {
        lower_constraint(
            inputs,
            &mut sys,
            &mut entities,
            &coincidences,
            constraint,
            index,
        )?;
    }
    if let Some(raw_tangents) = inputs.node.metadata.get("dsl.sketch_anchor_tangents")
        && let Ok(tangents) = serde_json::from_str::<Vec<AnchorTangentMeta>>(raw_tangents)
    {
        for (index, tangent) in tangents.into_iter().enumerate() {
            let arc_rec = entity(&entities, &tangent.arc_entity)?;
            let Some(arc_id) = arc_rec.edge else {
                continue;
            };
            let at_point = tangent
                .at_point
                .as_deref()
                .and_then(|pt_id| entities.get(pt_id).and_then(|rec| rec.point));
            let (line_dir, line_point) =
                match resolve_anchor_face(inputs, Some(tangent.anchor_index), tangent.face_query.as_deref()) {
                    Ok(face) => {
                        let (n2, c2) = match frame.datum.map(|(p, _)| p) {
                            Some(SketchPlane::Xz) => (
                                [face.normal_hint[0], face.normal_hint[2]],
                                [face.center_hint[0], face.center_hint[2]],
                            ),
                            Some(SketchPlane::Yz) => (
                                [face.normal_hint[1], face.normal_hint[2]],
                                [face.center_hint[1], face.center_hint[2]],
                            ),
                            _ => (
                                [face.normal_hint[0], face.normal_hint[1]],
                                [face.center_hint[0], face.center_hint[1]],
                            ),
                        };
                        ([-n2[1], n2[0]], c2)
                    }
                    Err(_) => ([1.0, 0.0], [0.0, 0.0]),
                };
            sys.add_constraint(Constraint::TangentLineArc {
                name: format!("anchor_tangent_{index}"),
                arc_id,
                line_dir,
                line_point,
                at_point,
            });
        }
    }
    Ok(BuiltSketch { sys, entities })
}

#[derive(serde::Deserialize)]
struct AnchorTangentMeta {
    arc_entity: String,
    anchor_index: usize,
    face_query: Option<String>,
    at_point: Option<String>,
}

fn resolve_anchor_face(
    inputs: &NodeInputs<'_>,
    anchor_index: Option<usize>,
    face_query: Option<&str>,
) -> Result<cad_kernel_occt::BRepFace, FeatureError> {
    let anchors = match inputs.raw(&["anchors"]) {
        Some(IrValue::List(items)) => items.as_slice(),
        _ => &[],
    };
    let anchor_val = match anchor_index {
        Some(idx) => anchors.get(idx),
        None => anchors.first(),
    };
    let snap = anchor_val
        .and_then(|v| inputs.upstream(v))
        .or_else(|| inputs.primary())
        .ok_or_else(|| FeatureError::from("sketch face reference has no upstream anchor solid"))?;
    let solid = snap
        .solid
        .as_ref()
        .ok_or_else(|| FeatureError::from("sketch anchor node has no solid"))?;
    if let Some(expr) = face_query {
        let topo = snap
            .topo_snapshot
            .as_ref()
            .ok_or_else(|| FeatureError::from("sketch anchor solid has no topology snapshot"))?;
        let indices = graph_mech_features::face_indices_for(topo, solid, &[expr.to_owned()], true)?;
        let idx = *indices
            .iter()
            .next()
            .ok_or_else(|| FeatureError::from("sketch face query matched no face"))?;
        return Ok(solid.faces[idx].clone());
    }
    solid
        .faces
        .first()
        .cloned()
        .ok_or_else(|| FeatureError::from("sketch anchor solid has no faces"))
}

fn build_entity(
    inputs: &NodeInputs<'_>,
    sys: &mut SketchSystem,
    sketch: &StructuredSketch2D,
    entity: &SketchEntity2D,
    unspecified_ccw: &BTreeSet<String>,
) -> Result<EntityRec, String> {
    let mentioned = |id: &str| sketch.constraints.iter().any(|c| constraint_mentions(c, id));
    match entity {
        SketchEntity2D::Point {
            position_mm,
            fixed,
            construction,
            ..
        } => {
            let point = sys.add_point(position_mm[0], position_mm[1], *fixed);
            Ok(record(
                RecKind::Point,
                None,
                Some(point),
                None,
                None,
                None,
                *construction,
                None,
                None,
            ))
        }
        SketchEntity2D::Line {
            start_mm,
            end_mm,
            construction,
            ..
        } => {
            let start = sys.add_point(start_mm[0], start_mm[1], false);
            let end = sys.add_point(end_mm[0], end_mm[1], false);
            let edge = sys.add_line(start, end);
            Ok(record(
                RecKind::Line,
                Some(edge),
                None,
                Some(start),
                Some(end),
                None,
                *construction,
                None,
                None,
            ))
        }
        SketchEntity2D::Arc {
            id,
            center_mm,
            start_mm,
            end_mm,
            ccw,
            construction,
        } => {
            let start = sys.add_point(start_mm[0], start_mm[1], false);
            let end = sys.add_point(end_mm[0], end_mm[1], false);
            let orientation = if unspecified_ccw.contains(id) {
                None
            } else {
                Some(*ccw)
            };
            let edge =
                sys.add_arc_oriented(start, end, Some((center_mm[0], center_mm[1])), orientation);
            let center = geom_center(sys, edge)?;
            Ok(record(
                RecKind::Arc,
                Some(edge),
                None,
                Some(start),
                Some(end),
                Some(center),
                *construction,
                None,
                None,
            ))
        }
        SketchEntity2D::Circle {
            id,
            center_mm,
            radius_mm,
            construction,
        } => {
            let edge = sys.add_circle(center_mm[0], center_mm[1], *radius_mm, !mentioned(id));
            let center = geom_center(sys, edge)?;
            Ok(record(
                RecKind::Circle,
                Some(edge),
                None,
                None,
                None,
                Some(center),
                *construction,
                None,
                None,
            ))
        }
        SketchEntity2D::Rectangle {
            id,
            origin_mm,
            width_mm,
            height_mm,
            centered,
            construction,
        } => {
            let (x, y) = if *centered {
                (origin_mm[0] - width_mm / 2.0, origin_mm[1] - height_mm / 2.0)
            } else {
                (origin_mm[0], origin_mm[1])
            };
            let edge = sys.add_rectangle(x, y, *width_mm, *height_mm, !mentioned(id));
            let corners = match sys.geoms.get(edge) {
                Some(SketchGeom::Rectangle { corners, .. }) => *corners,
                _ => return Err("internal error: rectangle was not created".into()),
            };
            Ok(record(
                RecKind::Rectangle,
                Some(edge),
                None,
                Some(corners[0]),
                Some(corners[2]),
                None,
                *construction,
                None,
                None,
            ))
        }
        SketchEntity2D::SplineBlob {
            blob,
            closed,
            construction,
            ..
        } => {
            let (points, blob_closed) = parse_spline_points(blob_bytes(inputs, blob)?)?;
            if *closed || blob_closed {
                // The periodic sampler closes the polygon itself; do not append a control point.
                let polygon =
                    sample_closed_spline_polygon(&points, DEFAULT_SPLINE_SEGMENTS_PER_SPAN)?;
                Ok(record(
                    RecKind::Spline,
                    None,
                    None,
                    None,
                    None,
                    None,
                    *construction,
                    Some(polygon),
                    None,
                ))
            } else {
                let sampled = sample_open_spline_2d(&points, None)?;
                Ok(record(
                    RecKind::Spline,
                    None,
                    None,
                    None,
                    None,
                    None,
                    *construction,
                    None,
                    Some(sampled),
                ))
            }
        }
        SketchEntity2D::Ellipse {
            center_mm,
            rx_mm,
            ry_mm,
            segments,
            construction,
            ..
        } => {
            let polygon = sample_ellipse_polygon(*center_mm, *rx_mm, *ry_mm, segments.map(f64::from))?;
            Ok(record(
                RecKind::Spline,
                None,
                None,
                None,
                None,
                None,
                *construction,
                Some(polygon),
                None,
            ))
        }
        SketchEntity2D::Spline {
            control_points_mm,
            closed,
            segments_per_span,
            construction,
            ..
        } => {
            if *closed {
                let segs = segments_per_span
                    .map(|n| n as usize)
                    .unwrap_or(DEFAULT_SPLINE_SEGMENTS_PER_SPAN);
                let polygon = sample_closed_spline_polygon(control_points_mm, segs)?;
                Ok(record(
                    RecKind::Spline,
                    None,
                    None,
                    None,
                    None,
                    None,
                    *construction,
                    Some(polygon),
                    None,
                ))
            } else {
                let sampled = sample_open_spline_2d(
                    control_points_mm,
                    segments_per_span.map(|n| n as usize),
                )?;
                Ok(record(
                    RecKind::Spline,
                    None,
                    None,
                    None,
                    None,
                    None,
                    *construction,
                    None,
                    Some(sampled),
                ))
            }
        }
    }
}

fn sample_open_spline_2d(
    points: &[[f64; 2]],
    segments_per_span: Option<usize>,
) -> Result<Vec<[f64; 2]>, String> {
    if points.len() < 2 {
        return Err("open spline requires at least 2 points".to_string());
    }
    if points.len() == 2 {
        return Ok(points.to_vec());
    }
    let segs = segments_per_span.unwrap_or(DEFAULT_SPLINE_SEGMENTS_PER_SPAN);
    cad_math::BSpline2D::interpolate(points, false)
        .map(|bspline| bspline.sample(segs))
        .map_err(|err| err.to_string())
}

fn record(
    kind: RecKind,
    edge: Option<EdgeId>,
    point: Option<PointId>,
    start: Option<PointId>,
    end: Option<PointId>,
    center: Option<PointId>,
    construction: bool,
    closed_polygon: Option<Vec<[f64; 2]>>,
    open_points: Option<Vec<[f64; 2]>>,
) -> EntityRec {
    EntityRec {
        kind,
        edge,
        point,
        start,
        end,
        center,
        midpoint: None,
        construction,
        closed_polygon,
        open_points,
    }
}

fn lower_constraint(
    inputs: &NodeInputs<'_>,
    sys: &mut SketchSystem,
    entities: &mut BTreeMap<String, EntityRec>,
    coincidences: &BTreeMap<PointId, Vec<PointId>>,
    constraint: &SketchConstraint2D,
    index: usize,
) -> Result<(), String> {
    let name_of = |name: &Option<String>, fallback: &str| {
        name.clone()
            .unwrap_or_else(|| format!("{fallback}_{index}"))
    };
    let driven = constraint.dimension().is_some_and(SketchDimValue::is_driven);
    let dimension = |value, unit| {
        if driven {
            Ok(0.0) // A reference dimension has no target in the solver.
        } else {
            resolve_sketch_dim(inputs, value, unit)
        }
    };
    let lowered = match constraint {
        SketchConstraint2D::Coincident { name, a, b } => Constraint::Coincident {
            name: name_of(name, "coincident"),
            p1: anchor_point(sys, entities, a)?,
            p2: anchor_point(sys, entities, b)?,
        },
        SketchConstraint2D::PointOnLine { name, point, line } => {
            let (p1, p2) = line_ends(entities, line)?;
            Constraint::PointOnLine {
                name: name_of(name, "point_on_line"),
                point: anchor_point(sys, entities, point)?,
                line_p1: p1,
                line_p2: p2,
            }
        }
        SketchConstraint2D::PointOnCircle {
            name,
            point,
            circle,
        } => Constraint::PointOnCircle {
            name: name_of(name, "point_on_circle"),
            point: anchor_point(sys, entities, point)?,
            edge_id: curve_edge(entities, circle)?,
        },
        SketchConstraint2D::Horizontal { name, entity } => {
            let (p1, p2) = line_ends(entities, entity)?;
            Constraint::Horizontal {
                name: name_of(name, "horizontal"),
                p1,
                p2,
            }
        }
        SketchConstraint2D::Vertical { name, entity } => {
            let (p1, p2) = line_ends(entities, entity)?;
            Constraint::Vertical {
                name: name_of(name, "vertical"),
                p1,
                p2,
            }
        }
        SketchConstraint2D::Parallel { name, a, b } => {
            let (a1, a2) = line_ends(entities, a)?;
            let (b1, b2) = line_ends(entities, b)?;
            Constraint::Parallel {
                name: name_of(name, "parallel"),
                a1,
                a2,
                b1,
                b2,
            }
        }
        SketchConstraint2D::Perpendicular { name, a, b } => {
            let (a1, a2) = line_ends(entities, a)?;
            let (b1, b2) = line_ends(entities, b)?;
            Constraint::Perpendicular {
                name: name_of(name, "perpendicular"),
                a1,
                a2,
                b1,
                b2,
            }
        }
        SketchConstraint2D::Collinear { name, a, b } => {
            let (a1, a2) = line_ends(entities, a)?;
            let (b1, b2) = line_ends(entities, b)?;
            Constraint::Collinear {
                name: name_of(name, "collinear"),
                a1,
                a2,
                b1,
                b2,
            }
        }
        SketchConstraint2D::Tangent { name, a, b, at } => {
            return lower_tangent(
                sys,
                entities,
                &name_of(name, "tangent"),
                a,
                b,
                at.as_ref(),
                coincidences,
            );
        }
        SketchConstraint2D::Concentric { name, a, b } => Constraint::Concentric {
            name: name_of(name, "concentric"),
            edge_a: curve_edge(entities, a)?,
            edge_b: curve_edge(entities, b)?,
        },
        SketchConstraint2D::Equal { name, a, b } => {
            let left = entity(entities, a)?;
            let right = entity(entities, b)?;
            match (left.kind, right.kind) {
                (RecKind::Line, RecKind::Line) => {
                    let (a1, a2) = line_ends(entities, a)?;
                    let (b1, b2) = line_ends(entities, b)?;
                    Constraint::EqualLength {
                        name: name_of(name, "equal"),
                        a1,
                        a2,
                        b1,
                        b2,
                    }
                }
                (RecKind::Circle | RecKind::Arc, RecKind::Circle | RecKind::Arc) => {
                    let edge_a = curve_edge(entities, a)?;
                    let edge_b = curve_edge(entities, b)?;
                    unlock_circle_radius(sys, edge_a);
                    unlock_circle_radius(sys, edge_b);
                    Constraint::EqualRadius {
                        name: name_of(name, "equal"),
                        edge_a,
                        edge_b,
                    }
                }
                _ => return Ok(()),
            }
        }
        SketchConstraint2D::Symmetric {
            name,
            a,
            b,
            axis_line,
        } => {
            let (axis_p1, axis_p2) = line_ends(entities, axis_line)?;
            Constraint::Symmetric {
                name: name_of(name, "symmetric"),
                p1: anchor_point(sys, entities, a)?,
                p2: anchor_point(sys, entities, b)?,
                axis_p1,
                axis_p2,
            }
        }
        SketchConstraint2D::Distance {
            name, a, b, value, ..
        } => Constraint::Distance {
            name: name_of(name, "distance"),
            p1: anchor_point(sys, entities, a)?,
            p2: anchor_point(sys, entities, b)?,
            target: dimension(value, IrType::Length)?,
        },
        SketchConstraint2D::Radius {
            name,
            entity,
            value,
            ..
        }
        | SketchConstraint2D::Diameter {
            name,
            entity,
            value,
            ..
        } => {
            let (fallback, scale) = if matches!(constraint, SketchConstraint2D::Diameter { .. }) {
                ("diameter", 0.5)
            } else {
                ("radius", 1.0)
            };
            let edge = curve_edge(entities, entity)?;
            if !driven {
                unlock_circle_radius(sys, edge);
            }
            Constraint::Radius {
                name: name_of(name, fallback),
                edge_id: edge,
                target: dimension(value, IrType::Length)? * scale,
            }
        }
        SketchConstraint2D::Angle {
            name, a, b, value, ..
        } => {
            let (a1, a2) = line_ends(entities, a)?;
            let (b1, b2) = line_ends(entities, b)?;
            Constraint::Angle {
                name: name_of(name, "angle"),
                a1,
                a2,
                b1,
                b2,
                target_rad: dimension(value, IrType::Angle)?.to_radians(),
            }
        }
    };
    if driven {
        sys.add_driven_constraint(lowered);
    } else {
        sys.add_constraint(lowered);
    }
    Ok(())
}

fn lower_tangent(
    sys: &mut SketchSystem,
    entities: &mut BTreeMap<String, EntityRec>,
    name: &str,
    a: &str,
    b: &str,
    at: Option<&SketchPointRef>,
    coincidences: &BTreeMap<PointId, Vec<PointId>>,
) -> Result<(), String> {
    let (left, right) = (entity(entities, a)?.kind, entity(entities, b)?.kind);
    if at.is_some()
        && !matches!(
            (left, right),
            (RecKind::Line, RecKind::Arc) | (RecKind::Arc, RecKind::Line)
        )
    {
        return Err("a tangent contact point requires a line and an arc".into());
    }
    match (left, right) {
        (RecKind::Line, RecKind::Circle) => lower_line_circle_tangent(sys, entities, name, a, b),
        (RecKind::Circle, RecKind::Line) => lower_line_circle_tangent(sys, entities, name, b, a),
        (RecKind::Circle, RecKind::Circle | RecKind::Arc) | (RecKind::Arc, RecKind::Circle) => {
            let edge_a = curve_edge(entities, a)?;
            let edge_b = curve_edge(entities, b)?;
            let center_a = geom_center(sys, edge_a)?;
            let center_b = geom_center(sys, edge_b)?;
            let pa = sys.points[center_a];
            let pb = sys.points[center_b];
            let (dx, dy) = (pb.x - pa.x, pb.y - pa.y);
            let distance = dx.hypot(dy);
            let (ux, uy) = if distance > 0.0 {
                (dx / distance, dy / distance)
            } else {
                (1.0, 0.0)
            };
            let radius = |edge| match sys.geoms[edge] {
                SketchGeom::Circle { radius, .. } => radius,
                SketchGeom::Arc { p1, center, .. } => {
                    let (p, c) = (sys.points[p1], sys.points[center]);
                    (p.x - c.x).hypot(p.y - c.y)
                }
                _ => unreachable!("curve_edge accepts only circles and arcs"),
            };
            let (ra, rb) = (radius(edge_a), radius(edge_b));
            if edge_a == edge_b {
                return Err("tangency requires two distinct curves".into());
            }
            // Preserve the closest nondegenerate branch of the drawn configuration.
            let radius_delta = (ra - rb).abs();
            let internal = radius_delta > SKETCH_CLOSURE_TOLERANCE_MM
                && (distance - radius_delta).abs() < (distance - ra - rb).abs();
            let toward_contact = if internal && rb > ra { -ra } else { ra };
            let point = sys.add_point(
                pa.x + ux * toward_contact,
                pa.y + uy * toward_contact,
                false,
            );
            for (suffix, edge_id) in [("first_curve", edge_a), ("second_curve", edge_b)] {
                sys.add_constraint(Constraint::PointOnCircle {
                    name: format!("{name}_{suffix}"),
                    point,
                    edge_id,
                });
            }
            // The common contact lies on radii that point the same way (internal)
            // or opposite ways (external).
            sys.add_constraint(Constraint::Angle {
                name: name.to_owned(),
                a1: center_a,
                a2: point,
                b1: center_b,
                b2: point,
                target_rad: if internal { 0.0 } else { std::f64::consts::PI },
            });
            Ok(())
        }
        (RecKind::Arc, RecKind::Arc) => {
            sys.add_constraint(Constraint::TangentArcs {
                name: name.to_owned(),
                arc1: curve_edge(entities, a)?,
                arc2: curve_edge(entities, b)?,
            });
            Ok(())
        }
        (RecKind::Line, RecKind::Arc) | (RecKind::Arc, RecKind::Line) => {
            let (line, arc) = if left == RecKind::Line {
                (a, b)
            } else {
                (b, a)
            };
            let (line_p1, line_p2) = line_ends(entities, line)?;
            let arc_id = curve_edge(entities, arc)?;
            let at_point = match at {
                Some(point) => Some(anchor_point(sys, entities, point)?),
                None => {
                    let SketchGeom::Arc { p1, p2, .. } = sys.geoms[arc_id] else {
                        unreachable!("arc entity must have arc geometry");
                    };
                    coincident_arc_endpoint(coincidences, [line_p1, line_p2], [p1, p2])
                }
            };
            sys.add_constraint(Constraint::TangentLineArcLive {
                name: name.to_owned(),
                arc_id,
                line_p1,
                line_p2,
                at_point,
            });
            Ok(())
        }
        _ => Err("tangent requires a line and a circular curve, or two circular curves".into()),
    }
}

fn coincident_arc_endpoint(
    coincidences: &BTreeMap<PointId, Vec<PointId>>,
    line_ends: [PointId; 2],
    arc_ends: [PointId; 2],
) -> Option<PointId> {
    // Endpoints may be connected through a named point, as in the DSL.
    let mut pending = Vec::from(line_ends);
    let mut visited = BTreeSet::new();
    while let Some(point) = pending.pop() {
        if arc_ends.contains(&point) {
            return Some(point);
        }
        if visited.insert(point)
            && let Some(neighbors) = coincidences.get(&point)
        {
            pending.extend(neighbors);
        }
    }
    None
}

fn lower_line_circle_tangent(
    sys: &mut SketchSystem,
    entities: &BTreeMap<String, EntityRec>,
    name: &str,
    line: &str,
    circle: &str,
) -> Result<(), String> {
    let (p1, p2) = line_ends(entities, line)?;
    let edge = curve_edge(entities, circle)?;
    let SketchGeom::Circle { center, radius, .. } = sys.geoms[edge] else {
        unreachable!("line-circle tangent requires a circle");
    };
    let (a, b, c) = (sys.points[p1], sys.points[p2], sys.points[center]);
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length = dx.hypot(dy);
    if length <= SKETCH_CLOSURE_TOLERANCE_MM {
        return Err(format!("tangent line `{line}` has zero length"));
    }
    let (nx, ny) = (-dy / length, dx / length);
    let side = ((a.x - c.x) * nx + (a.y - c.y) * ny).signum();
    let point = sys.add_point(c.x + nx * side * radius, c.y + ny * side * radius, false);
    sys.add_constraint(Constraint::PointOnCircle {
        name: format!("{name}_circle"),
        point,
        edge_id: edge,
    });
    sys.add_constraint(Constraint::PointOnLine {
        name: format!("{name}_line"),
        point,
        line_p1: p1,
        line_p2: p2,
    });
    sys.add_constraint(Constraint::Perpendicular {
        name: name.to_owned(),
        a1: p1,
        a2: p2,
        b1: center,
        b2: point,
    });
    Ok(())
}

fn extract_profiles(
    sys: &SketchSystem,
    entities: &BTreeMap<String, EntityRec>,
    sketch: &StructuredSketch2D,
) -> Result<(Vec<SolvedLoop>, Vec<Vec<[f64; 2]>>), String> {
    let mut used = BTreeSet::new();
    let mut loops = Vec::new();
    if sketch.profiles.is_empty() {
        for entity in &sketch.entities {
            let rec = entity_rec(entities, entity.id())?;
            if rec.construction {
                continue;
            }
            if let Some(polygon) = &rec.closed_polygon {
                loops.push(SolvedLoop {
                    polygon_2d: polygon.clone(),
                    exact_segments: Vec::new(),
                    is_outer: false,
                });
                used.insert(entity.id().to_owned());
            } else if matches!(rec.kind, RecKind::Circle | RecKind::Rectangle)
                && let Some(edge) = rec.edge
            {
                let (polygon_2d, gcs_segs) =
                    sys.sample_closed_region_with_segments(&[edge], ARC_SEGMENTS)?;
                loops.push(SolvedLoop {
                    polygon_2d,
                    exact_segments: gcs_segs.into_iter().map(to_profile_segment).collect(),
                    is_outer: false,
                });
                used.insert(entity.id().to_owned());
            }
        }
    } else {
        for profile in &sketch.profiles {
            let (polygon_2d, exact_segments) = sample_profile(sys, entities, profile)?;
            loops.push(SolvedLoop {
                polygon_2d,
                exact_segments,
                is_outer: profile.is_outer,
            });
            used.extend(profile.entity_ids.iter().cloned());
        }
    }

    let mut open_paths = Vec::new();
    let mut chain = Vec::new();
    for entity in &sketch.entities {
        let rec = entity_rec(entities, entity.id())?;
        if rec.construction || used.contains(entity.id()) {
            push_chain(sys, &mut chain, &mut open_paths)?;
            continue;
        }
        if matches!(rec.kind, RecKind::Line | RecKind::Arc)
            && let Some(edge) = rec.edge
        {
            chain.push(edge);
        } else if let Some(points) = &rec.open_points {
            push_chain(sys, &mut chain, &mut open_paths)?;
            open_paths.push(points.clone());
        } else {
            push_chain(sys, &mut chain, &mut open_paths)?;
        }
    }
    push_chain(sys, &mut chain, &mut open_paths)?;
    Ok((loops, open_paths))
}

fn single_spline_spine(
    sketch: &StructuredSketch2D,
    entities: &BTreeMap<String, EntityRec>,
    loops: &[SolvedLoop],
    open_paths: &[Vec<[f64; 2]>],
) -> Option<SketchSplineSpine2D> {
    let find_spline = |id: &str| {
        sketch.entities.iter().find_map(|entity| match entity {
            SketchEntity2D::Spline {
                id: entity_id,
                control_points_mm,
                closed,
                segments_per_span,
                construction: false,
            } if entity_id == id => Some(SketchSplineSpine2D {
                control_points_mm: control_points_mm.clone(),
                closed: *closed,
                samples_per_span: segments_per_span
                    .unwrap_or(DEFAULT_SPLINE_SEGMENTS_PER_SPAN as u32)
                    .clamp(4, 64) as usize,
            }),
            _ => None,
        })
    };

    if open_paths.len() == 1 && loops.is_empty() {
        let mut active = sketch
            .entities
            .iter()
            .filter(|e| !entities.get(e.id()).is_some_and(|rec| rec.construction));
        let first = active.next()?;
        if active.next().is_some() {
            return None;
        }
        return find_spline(first.id()).filter(|s| !s.closed);
    }

    if open_paths.is_empty() && loops.len() == 1 {
        if sketch.profiles.len() == 1 && sketch.profiles[0].entity_ids.len() == 1 {
            return find_spline(&sketch.profiles[0].entity_ids[0]).filter(|s| s.closed);
        }
        if sketch.profiles.is_empty() {
            let mut active = sketch
                .entities
                .iter()
                .filter(|e| !entities.get(e.id()).is_some_and(|rec| rec.construction));
            let first = active.next()?;
            if active.next().is_some() {
                return None;
            }
            return find_spline(first.id()).filter(|s| s.closed);
        }
    }

    None
}

fn sample_profile(
    sys: &SketchSystem,
    entities: &BTreeMap<String, EntityRec>,
    profile: &cad_ir::SketchProfileLoop,
) -> Result<(Vec<[f64; 2]>, Vec<ProfileSegment2D>), String> {
    if profile.entity_ids.len() == 1 {
        let rec = entity_rec(entities, &profile.entity_ids[0])?;
        if rec.construction {
            return Err(format!(
                "profile `{}` references construction entity `{}`",
                profile.id, profile.entity_ids[0]
            ));
        }
        if let Some(polygon) = &rec.closed_polygon {
            return Ok((polygon.clone(), Vec::new()));
        }
    }
    let mut edges = Vec::new();
    for id in &profile.entity_ids {
        let rec = entity_rec(entities, id)?;
        if rec.construction {
            return Err(format!(
                "profile `{}` references construction entity `{id}`",
                profile.id
            ));
        }
        if rec.closed_polygon.is_some() {
            return Err(format!(
                "spline `{id}` must be the only entity in profile `{}`",
                profile.id
            ));
        }
        let edge = rec
            .edge
            .ok_or_else(|| format!("entity `{id}` cannot form a closed profile"))?;
        edges.push(edge);
    }
    sys.sample_closed_region_with_segments(&edges, ARC_SEGMENTS)
        .map(|(poly, segs)| (poly, segs.into_iter().map(to_profile_segment).collect()))
        .map_err(|err| format!("profile `{}`: {err}", profile.id))
}

fn push_chain(
    sys: &SketchSystem,
    chain: &mut Vec<EdgeId>,
    open_paths: &mut Vec<Vec<[f64; 2]>>,
) -> Result<(), String> {
    if chain.is_empty() {
        return Ok(());
    }
    let points = sample_sketch_path(sys, chain, SketchPlane::Xy)?;
    open_paths.push(points.into_iter().map(|point| [point[0], point[1]]).collect());
    chain.clear();
    Ok(())
}

fn constraint_mentions(constraint: &SketchConstraint2D, id: &str) -> bool {
    if constraint.dimension().is_some_and(SketchDimValue::is_driven) {
        return false;
    }
    match constraint {
        SketchConstraint2D::Coincident { a, b, .. } => a.entity_id == id || b.entity_id == id,
        SketchConstraint2D::PointOnLine { point, line, .. }
        | SketchConstraint2D::PointOnCircle { point, circle: line, .. } => {
            point.entity_id == id || line == id
        },
        SketchConstraint2D::Horizontal { entity, .. }
        | SketchConstraint2D::Vertical { entity, .. }
        | SketchConstraint2D::Radius { entity, .. }
        | SketchConstraint2D::Diameter { entity, .. } => entity == id,
        SketchConstraint2D::Parallel { a, b, .. }
        | SketchConstraint2D::Perpendicular { a, b, .. }
        | SketchConstraint2D::Concentric { a, b, .. }
        | SketchConstraint2D::Collinear { a, b, .. }
        | SketchConstraint2D::Equal { a, b, .. }
        | SketchConstraint2D::Angle { a, b, .. } => a == id || b == id,
        SketchConstraint2D::Tangent { a, b, at, .. } => {
            a == id || b == id || at.as_ref().is_some_and(|point| point.entity_id == id)
        }
        SketchConstraint2D::Symmetric {
            a, b, axis_line, ..
        } => a.entity_id == id || b.entity_id == id || axis_line == id,
        SketchConstraint2D::Distance { a, b, .. } => a.entity_id == id || b.entity_id == id,
    }
}

fn anchor_point(
    sys: &mut SketchSystem,
    entities: &mut BTreeMap<String, EntityRec>,
    point_ref: &SketchPointRef,
) -> Result<PointId, String> {
    let entity_id = &point_ref.entity_id;
    let rec = entity(entities, entity_id)?;
    let id = match point_ref.anchor {
        SketchAnchor::Midpoint => {
            if let Some(point) = rec.midpoint {
                return Ok(point);
            }
            let (line_p1, line_p2) = line_ends(entities, entity_id)?;
            let (a, b) = (sys.points[line_p1], sys.points[line_p2]);
            let point = sys.add_point((a.x + b.x) / 2.0, (a.y + b.y) / 2.0, false);
            sys.add_constraint(Constraint::Midpoint {
                name: format!("{entity_id}_midpoint"),
                point,
                line_p1,
                line_p2,
            });
            entities
                .get_mut(entity_id)
                .expect("entity was checked")
                .midpoint = Some(point);
            Some(point)
        }
        SketchAnchor::Point => rec.point.or(rec.start).or(rec.center),
        SketchAnchor::Start => rec.start.or(rec.point),
        SketchAnchor::End => rec.end,
        SketchAnchor::Center => rec.center.or(rec.point),
    };
    id.ok_or_else(|| format!("entity `{entity_id}` has no {:?} anchor", point_ref.anchor))
}

fn line_ends(
    entities: &BTreeMap<String, EntityRec>,
    id: &str,
) -> Result<(PointId, PointId), String> {
    let rec = entity(entities, id)?;
    if rec.kind != RecKind::Line {
        return Err(format!("entity `{id}` is not a line"));
    }
    match (rec.start, rec.end) {
        (Some(start), Some(end)) => Ok((start, end)),
        _ => Err(format!("line `{id}` is missing endpoints")),
    }
}

fn curve_edge(entities: &BTreeMap<String, EntityRec>, id: &str) -> Result<EdgeId, String> {
    let rec = entity(entities, id)?;
    if !matches!(rec.kind, RecKind::Circle | RecKind::Arc) {
        return Err(format!("entity `{id}` is not a circle or arc"));
    }
    rec.edge.ok_or_else(|| format!("entity `{id}` has no curve"))
}

fn entity<'a>(entities: &'a BTreeMap<String, EntityRec>, id: &str) -> Result<&'a EntityRec, String> {
    entities
        .get(id)
        .ok_or_else(|| format!("unknown sketch entity `{id}`"))
}

fn entity_rec<'a>(
    entities: &'a BTreeMap<String, EntityRec>,
    id: &str,
) -> Result<&'a EntityRec, String> {
    entity(entities, id)
}

fn geom_center(sys: &SketchSystem, edge: EdgeId) -> Result<PointId, String> {
    match sys.geoms.get(edge) {
        Some(SketchGeom::Circle { center, .. } | SketchGeom::Arc { center, .. }) => Ok(*center),
        _ => Err("internal error: curve center was not created".into()),
    }
}

fn unlock_circle_radius(sys: &mut SketchSystem, edge: EdgeId) {
    if let Some(SketchGeom::Circle { radius_fixed, .. }) = sys.geoms.get_mut(edge) {
        *radius_fixed = false;
    }
}

fn blob_bytes<'a>(inputs: &'a NodeInputs<'a>, handle: &BlobHandle) -> Result<&'a [u8], String> {
    inputs
        .blob_payload(handle)
        .ok_or_else(|| format!("blob `{handle}` payload is not loaded"))
}

fn parse_spline_points(bytes: &[u8]) -> Result<(Vec<[f64; 2]>, bool), String> {
    if bytes.starts_with(b"SPLN") {
        return parse_binary_spline_points(bytes);
    }
    if let Ok(points) = serde_json::from_slice::<Vec<[f64; 2]>>(bytes) {
        return Ok((points, false));
    }
    #[derive(serde::Deserialize)]
    struct Points {
        points: Vec<[f64; 2]>,
    }
    if let Ok(points) = serde_json::from_slice::<Points>(bytes) {
        return Ok((points.points, false));
    }
    Err("spline blob must be SPLN binary or JSON [x, y] points".into())
}

fn parse_binary_spline_points(bytes: &[u8]) -> Result<(Vec<[f64; 2]>, bool), String> {
    // Python SDK format: <4sIIIBI, followed by little-endian f64 coordinates.
    const HEADER_LEN: usize = 21;
    if bytes.len() < HEADER_LEN {
        return Err("SPLN spline blob header is truncated".into());
    }
    let u32_at = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let version = u32_at(4);
    if version != 1 {
        return Err(format!("unsupported SPLN spline blob version {version}"));
    }
    let dimension = u32_at(8) as usize;
    let degree = u32_at(12);
    let closed = bytes[16];
    let count = u32_at(17) as usize;
    if !matches!(dimension, 2 | 3) || degree == 0 || closed > 1 || count < 2 {
        return Err(format!(
            "invalid SPLN spline blob header: dimension {dimension}, degree {degree}, closed {closed}, point count {count}"
        ));
    }
    let stride = dimension * size_of::<f64>();
    let expected_len = count
        .checked_mul(stride)
        .and_then(|n| n.checked_add(HEADER_LEN));
    if expected_len != Some(bytes.len()) {
        return Err("SPLN spline blob length does not match its header".into());
    }
    let mut points = Vec::with_capacity(count);
    for (index, point) in bytes[HEADER_LEN..].chunks_exact(stride).enumerate() {
        let mut xy = [0.0; 2];
        for (axis, raw) in point.chunks_exact(size_of::<f64>()).enumerate() {
            let coordinate = f64::from_le_bytes(raw.try_into().unwrap());
            if !coordinate.is_finite() {
                return Err(format!(
                    "SPLN spline blob point {index} has a non-finite coordinate"
                ));
            }
            // A sketch takes the XY projection of validated 3D control points.
            if axis < 2 {
                xy[axis] = coordinate;
            }
        }
        points.push(xy);
    }
    Ok((points, closed == 1))
}

fn unit(value: [f64; 3], label: &str) -> Result<[f64; 3], FeatureError> {
    let len = value[0].hypot(value[1]).hypot(value[2]);
    if !len.is_finite() || len <= 1e-12 {
        return Err(format!("{label} must be a finite nonzero vector").into());
    }
    Ok([value[0] / len, value[1] / len, value[2] / len])
}

fn reject(value: [f64; 3], normal: [f64; 3]) -> [f64; 3] {
    let dot = value[0] * normal[0] + value[1] * normal[1] + value[2] * normal[2];
    [
        value[0] - dot * normal[0],
        value[1] - dot * normal[1],
        value[2] - dot * normal[2],
    ]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn perpendicular(normal: [f64; 3]) -> [f64; 3] {
    let hint = if normal[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let axis = cross(normal, hint);
    let len = axis[0].hypot(axis[1]).hypot(axis[2]).max(1e-12);
    [axis[0] / len, axis[1] / len, axis[2] / len]
}
