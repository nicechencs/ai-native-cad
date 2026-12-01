//! Native sheet-metal B-Rep evaluation for base flanges, edge flanges, and curls.
//!
//! Produces exact planar/cylindrical B-Rep geometry via `ProfileLoop2D` and
//! maintains [`SheetMetalBodyState`] metadata for downstream flat-pattern unfolding.

use cad_ir::{
    DesignAssertionKind, FeatureSpec, FlangeHoleSpec, FlatPatternCircle, IrType,
    SheetMetalBendPosition, SheetMetalBendSide, SheetMetalReliefKind, SheetMetalReliefSpec,
};
use cad_kernel_occt::{
    GeometryKernel, KernelPayload, Mat4, ProfileLoop2D, ProfileSegment2D, SketchPlane, SolidShape,
};
use cad_stdlib::{compute_bend_allowance, default_k_factor};
use cad_syntax::Span;
use serde::{Deserialize, Serialize};

use super::graph_sketch_form::{
    classify_profile_loops, feature_spec, point_in_polygon_2d, require_sketch, resolve_dim,
};
use super::{Evaluated, FeatureError, NodeInputs, positive, valid_bbox};

const ARC_SAMPLE_SEGMENTS_PER_90_DEG: usize = 16;

/// Recorded 3D planar wall frame mapped into the base sheet 2D unfold coordinate system.
/// Enables multi-stage secondary bends (flange on flange) without ambiguity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlangeWallFrame3D {
    pub origin_3d: [f64; 3],
    pub u_axis_3d: [f64; 3],
    pub v_axis_3d: [f64; 3],
    pub normal_3d: [f64; 3],
    pub flat_origin_2d: [f64; 2],
    pub flat_u_2d: [f64; 2],
    pub flat_v_2d: [f64; 2],
}

/// One recorded bend, flange, or curl attached to a sheet-metal body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedSheetMetalBend {
    pub feature_id: String,
    pub bend_line_start_2d: [f64; 2],
    pub bend_line_end_2d: [f64; 2],
    pub outward_dir_2d: [f64; 2],
    pub bend_side: SheetMetalBendSide,
    pub angle_deg: f64,
    pub inner_radius_mm: f64,
    pub k_factor: f64,
    pub bend_allowance_mm: f64,
    pub bend_deduction_mm: f64,
    pub straight_leg_mm: f64,
    #[serde(default)]
    pub inward_shift_mm: f64,
    #[serde(default)]
    pub outside_setback_mm: f64,
    pub centerline_offset_mm: f64,
    pub is_curl: bool,
    pub holes: Vec<RecordedFlangeHole>,
    #[serde(default)]
    pub custom_profile_uv: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    pub parent_bend_id: Option<String>,
    #[serde(default)]
    pub wall_frame_3d: Option<FlangeWallFrame3D>,
}

/// Hole or obround slot recorded on a bent flange for 2D flat-pattern projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedFlangeHole {
    pub u_along_edge_mm: f64,
    pub v_from_bend_mm: f64,
    pub v_flat_from_tangent_mm: f64,
    pub diameter_mm: f64,
    pub slot_length_mm: Option<f64>,
    pub slot_axis_along_edge: bool,
}

/// Persistent sheet-metal state propagated across valid downstream features.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetMetalBodyState {
    pub thickness_mm: f64,
    pub default_bend_radius_mm: f64,
    pub k_factor: f64,
    pub default_relief: SheetMetalReliefSpec,
    pub base_origin_mm: [f64; 3],
    pub base_x_axis: [f64; 3],
    pub base_y_axis: [f64; 3],
    pub base_normal: [f64; 3],
    pub base_outer_loops_2d: Vec<Vec<[f64; 2]>>,
    pub base_hole_loops_2d: Vec<Vec<[f64; 2]>>,
    pub base_hole_circles_2d: Vec<FlatPatternCircle>,
    pub bends: Vec<RecordedSheetMetalBend>,
}

struct BendFrame {
    u_axis: [f64; 3],
    v_axis: [f64; 3],
    edge_axis: [f64; 3],
    origin_base: [f64; 3],
    p0: [f64; 3],
    p1: [f64; 3],
    span: f64,
    w_align_positive: bool,
    mat4: Mat4,
}

pub(super) fn eval_sheet_metal_base_flange(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::SheetMetalBaseFlange {
        sketch,
        thickness,
        default_bend_radius,
        k_factor,
        relief,
    } = spec
    else {
        return Err("node is missing a SheetMetalBaseFlange feature spec".into());
    };

    let solved = require_sketch(inputs, &sketch)?;
    let thickness_mm = positive(
        resolve_dim(inputs, &thickness, IrType::Length)?,
        "sheet thickness",
    )?;
    let default_bend_radius_mm = positive(
        resolve_dim(inputs, &default_bend_radius, IrType::Length)?,
        "default bend radius",
    )?;
    validate_relief(&relief)?;

    let k_factor = resolve_k_factor(
        k_factor,
        None,
        contract_material(inputs).as_deref().unwrap_or("SPCC"),
        default_bend_radius_mm / thickness_mm,
    )?;

    let solid = super::graph_sketch_form::extrude_solved(kernel, solved, thickness_mm, false)?;
    validate_solid(&solid)?;

    let classified = classify_profile_loops(solved);
    let mut base_outer_loops_2d = Vec::new();
    let mut base_hole_loops_2d = Vec::new();
    let mut base_hole_circles_2d = Vec::new();

    for lp in classified {
        if lp.is_outer {
            if lp.polygon_2d.len() >= 3 {
                base_outer_loops_2d.push(lp.polygon_2d);
            }
        } else if let [ProfileSegment2D::Circle { center, radius, .. }] = lp.segments.as_slice() {
            // Only circles use the flat-pattern circle channel. Other curves
            // keep their sampled boundary here and exact geometry in the solid.
            base_hole_circles_2d.push(FlatPatternCircle {
                center_mm: *center,
                radius_mm: *radius,
                feature_id: inputs.node.id.0.clone(),
            });
        } else if lp.polygon_2d.len() >= 3 {
            base_hole_loops_2d.push(lp.polygon_2d);
        }
    }

    if base_outer_loops_2d.is_empty() {
        return Err("sheet_metal::base_flange sketch has no closed outer loop".into());
    }

    let state = SheetMetalBodyState {
        thickness_mm,
        default_bend_radius_mm,
        k_factor,
        default_relief: relief,
        base_origin_mm: solved.frame.origin,
        base_x_axis: solved.frame.x_axis,
        base_y_axis: solved.frame.y_axis,
        base_normal: solved.frame.normal,
        base_outer_loops_2d,
        base_hole_loops_2d,
        base_hole_circles_2d,
        bends: Vec::new(),
    };

    Ok(Evaluated::SheetMetal(solid, None, state))
}

pub(super) fn eval_sheet_metal_edge_flange(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::SheetMetalEdgeFlange {
        solid: _,
        edge_ref: _,
        bend_line_start_mm,
        bend_line_end_mm,
        sheet_normal,
        outward_dir,
        bend_side,
        bend_position,
        angle,
        flange_length,
        inner_radius,
        k_factor,
        start_offset,
        end_offset,
        relief,
        holes,
        profile_2d,
    } = spec
    else {
        return Err("node is missing a SheetMetalEdgeFlange feature spec".into());
    };

    let (mut body, mut state) = require_parent_sheet_metal(inputs, "edge_flange")?;
    let t = state.thickness_mm;

    let angle_deg = resolve_dim(inputs, &angle, IrType::Angle)?;
    if !angle_deg.is_finite() || angle_deg <= 0.0 || angle_deg >= 180.0 {
        return Err(format!(
            "sheet_metal::edge_flange angle must be strictly between 0 and 180 deg (got {angle_deg})"
        )
        .into());
    }
    let flange_length_mm = positive(
        resolve_dim(inputs, &flange_length, IrType::Length)?,
        "flange_length",
    )?;
    let r_in = match inner_radius {
        Some(dim) => positive(resolve_dim(inputs, &dim, IrType::Length)?, "inner_radius")?,
        None => state.default_bend_radius_mm,
    };
    let effective_k = match k_factor {
        Some(k) if k.is_finite() && k > 0.0 && k < 1.0 => k,
        Some(k) => return Err(format!("k_factor must be within (0, 1) (got {k})").into()),
        None => state.k_factor,
    };
    let start_off = match start_offset {
        Some(dim) => non_negative(resolve_dim(inputs, &dim, IrType::Length)?, "start_offset")?,
        None => 0.0,
    };
    let end_off = match end_offset {
        Some(dim) => non_negative(resolve_dim(inputs, &dim, IrType::Length)?, "end_offset")?,
        None => 0.0,
    };
    let effective_relief = relief.unwrap_or_else(|| state.default_relief.clone());
    validate_relief(&effective_relief)?;

    let theta = angle_deg.to_radians();
    let outside_setback = (r_in + t) * (0.5 * theta).tan();
    let inward_shift_mm = match bend_position {
        SheetMetalBendPosition::BendOutside => 0.0,
        SheetMetalBendPosition::MaterialInside => outside_setback,
        SheetMetalBendPosition::MaterialOutside => r_in * (0.5 * theta).tan(),
    };
    let raw_straight_leg = flange_length_mm - outside_setback;
    if !raw_straight_leg.is_finite() || raw_straight_leg < -1e-6 {
        return Err(format!(
            "flange_length ({flange_length_mm:.3} mm) is shorter than outside bend setback ({outside_setback:.3} mm)"
        )
        .into());
    }
    let straight_leg_mm = if raw_straight_leg < 1e-9 {
        0.0
    } else {
        raw_straight_leg
    };

    let base_frame = build_bend_frame(
        bend_line_start_mm,
        bend_line_end_mm,
        sheet_normal,
        outward_dir,
        bend_side,
        t,
        start_off,
        end_off,
    )?;
    let frame = shift_bend_frame(&base_frame, -inward_shift_mm);

    let custom_uv_ccw = match profile_2d {
        Some(pts) => Some(validate_and_normalize_custom_profile(&pts)?),
        None => None,
    };

    let is_analytic = matches!(body.payload, KernelPayload::Analytic);
    let eps_root = if is_analytic { 0.0 } else { (0.1 * t).min(0.05) };

    body = trim_parent_for_bend_position(
        kernel,
        body,
        &base_frame,
        t,
        inward_shift_mm,
        if is_analytic { 2e-3 } else { 0.0 },
    )?;
    body = apply_bend_reliefs(
        kernel,
        body,
        &frame,
        t,
        r_in,
        start_off,
        end_off,
        &effective_relief,
    )?;

    let placement_mat = if is_analytic && inward_shift_mm <= 1e-6 {
        analytic_clearance_mat4(&frame, 2e-4)
    } else {
        frame.mat4
    };

    if let Some(custom_pts) = custom_uv_ccw.as_deref() {
        let bend_stub = if is_analytic { 0.0 } else { (0.05 * t).min(0.02) };
        let bend_loop_2d = build_edge_flange_profile(t, r_in, theta, bend_stub, eps_root);
        let bend_local = kernel.try_extrude_profile(
            SketchPlane::Xy,
            0.0,
            &[bend_loop_2d],
            frame.span,
            false,
            Span::default(),
        )?;
        let bend_3d = kernel
            .transform(&bend_local, placement_mat)
            .map_err(|e| FeatureError::from(e.to_string()))?;

        let clipped_uv = clip_profile_min_v(custom_pts, outside_setback);
        if clipped_uv.len() < 3 {
            return Err("custom flange profile_2d has no area past bend setback".into());
        }
        let s_clear = if is_analytic { 2e-4 } else { 0.0 };
        let plate_loop = build_custom_plate_loop(&clipped_uv, outside_setback, s_clear)?;
        let plate_local = kernel.try_extrude_profile(
            SketchPlane::Xy,
            0.0,
            &[plate_loop],
            t,
            false,
            Span::default(),
        )?;
        let plate_mat = build_custom_plate_mat4(&frame, t, r_in, theta)?;
        let plate_3d = kernel
            .transform(&plate_local, plate_mat)
            .map_err(|e| FeatureError::from(e.to_string()))?;

        body = kernel.try_boolean_union_detailed(vec![body, bend_3d, plate_3d], &inputs.node.name)?;
    } else {
        let loop_2d = build_edge_flange_profile(t, r_in, theta, straight_leg_mm, eps_root);
        let flange_local = kernel.try_extrude_profile(
            SketchPlane::Xy,
            0.0,
            &[loop_2d],
            frame.span,
            false,
            Span::default(),
        )?;
        let flange_3d = kernel
            .transform(&flange_local, placement_mat)
            .map_err(|e| FeatureError::from(e.to_string()))?;
        body = kernel.try_boolean_union_detailed(vec![body, flange_3d], &inputs.node.name)?;
    }

    let allowance = compute_bend_allowance(t, r_in, angle_deg, effective_k)
        .map_err(|e| FeatureError::from(e.to_string()))?;

    let mut recorded_holes = Vec::with_capacity(holes.len());
    let mut hole_tools = Vec::with_capacity(holes.len());
    for (idx, hole) in holes.iter().enumerate() {
        let (tool, rec) = build_flange_hole_tool(
            kernel,
            hole,
            idx,
            &frame,
            t,
            r_in,
            theta,
            outside_setback,
            allowance.bend_allowance_mm,
            effective_k,
            flange_length_mm,
            custom_uv_ccw.as_deref(),
        )?;
        hole_tools.push(tool);
        recorded_holes.push(rec);
    }
    if !hole_tools.is_empty() {
        body = kernel.try_boolean_cut_many(body, hole_tools)?;
    }

    validate_solid(&body)?;

    let (parent_bend_id, bend_start_2d, bend_end_2d, outward_2d) =
        map_bend_onto_flat_sheet(&state, base_frame.p0, base_frame.p1, base_frame.u_axis, t)?;
    let centerline_offset_mm = 0.5 * allowance.bend_allowance_mm;
    let wall_frame_3d = build_wall_frame_3d(
        &base_frame,
        &frame,
        t,
        r_in,
        theta,
        inward_shift_mm,
        allowance.bend_allowance_mm,
        bend_start_2d,
        bend_end_2d,
        outward_2d,
    );

    state.bends.push(RecordedSheetMetalBend {
        feature_id: inputs.node.id.0.clone(),
        bend_line_start_2d: bend_start_2d,
        bend_line_end_2d: bend_end_2d,
        outward_dir_2d: outward_2d,
        bend_side,
        angle_deg,
        inner_radius_mm: r_in,
        k_factor: effective_k,
        bend_allowance_mm: allowance.bend_allowance_mm,
        bend_deduction_mm: allowance.bend_deduction_mm,
        straight_leg_mm,
        inward_shift_mm,
        outside_setback_mm: outside_setback,
        centerline_offset_mm,
        is_curl: false,
        holes: recorded_holes,
        custom_profile_uv: custom_uv_ccw,
        parent_bend_id,
        wall_frame_3d: Some(wall_frame_3d),
    });

    Ok(Evaluated::SheetMetal(body, None, state))
}

pub(super) fn eval_sheet_metal_curl(
    inputs: &NodeInputs<'_>,
    kernel: &dyn GeometryKernel,
) -> Result<Evaluated, FeatureError> {
    let spec = feature_spec(inputs)?;
    let FeatureSpec::SheetMetalCurl {
        solid: _,
        edge_start_mm,
        edge_end_mm,
        sheet_normal,
        outward_dir,
        bend_side,
        inner_radius,
        sweep_angle,
        lead_in,
        symmetric_u_crimp,
        k_factor,
        relief,
    } = spec
    else {
        return Err("node is missing a SheetMetalCurl feature spec".into());
    };

    let (mut body, mut state) = require_parent_sheet_metal(inputs, "curl")?;
    let t = state.thickness_mm;

    let r_in = positive(
        resolve_dim(inputs, &inner_radius, IrType::Length)?,
        "curl inner_radius",
    )?;
    let sweep_deg = resolve_dim(inputs, &sweep_angle, IrType::Angle)?;
    if !sweep_deg.is_finite() || sweep_deg <= 0.0 || sweep_deg > 330.0 {
        return Err(format!(
            "sheet_metal::curl sweep_angle must be within (0, 330] deg (got {sweep_deg})"
        )
        .into());
    }
    let lead_in_mm = match lead_in {
        Some(dim) => non_negative(resolve_dim(inputs, &dim, IrType::Length)?, "lead_in")?,
        None => 0.0,
    };
    let effective_k = match k_factor {
        Some(k) if k.is_finite() && k > 0.0 && k < 1.0 => k,
        Some(k) => return Err(format!("k_factor must be within (0, 1) (got {k})").into()),
        None => state.k_factor,
    };
    let effective_relief = relief.unwrap_or_else(|| state.default_relief.clone());
    validate_relief(&effective_relief)?;

    let frame = build_bend_frame(
        edge_start_mm,
        edge_end_mm,
        sheet_normal,
        outward_dir,
        bend_side,
        t,
        0.0,
        0.0,
    )?;

    let is_analytic = matches!(body.payload, KernelPayload::Analytic);
    let eps_root = if is_analytic { 0.0 } else { (0.1 * t).min(0.05) };
    let theta = sweep_deg.to_radians();
    let loop_2d = if symmetric_u_crimp {
        build_symmetric_u_crimp_profile(t, r_in, theta, lead_in_mm)
    } else {
        build_standard_curl_profile(t, r_in, theta, lead_in_mm, eps_root)
    };
    let analytic_shift = if is_analytic {
        let min_u = loop_2d
            .polygon_2d
            .iter()
            .map(|p| p[0])
            .fold(f64::INFINITY, f64::min);
        if min_u.is_finite() {
            (-min_u).max(0.0) + 2e-4
        } else {
            2e-4
        }
    } else {
        0.0
    };

    let curl_local = kernel.try_extrude_profile(
        SketchPlane::Xy,
        0.0,
        &[loop_2d],
        frame.span,
        false,
        Span::default(),
    )?;
    let placement_mat = if is_analytic {
        analytic_clearance_mat4(&frame, analytic_shift)
    } else {
        frame.mat4
    };
    let curl_3d = kernel
        .transform(&curl_local, placement_mat)
        .map_err(|e| FeatureError::from(e.to_string()))?;

    body = apply_bend_reliefs(kernel, body, &frame, t, r_in, 0.0, 0.0, &effective_relief)?;
    body = kernel.try_boolean_union_detailed(vec![body, curl_3d], &inputs.node.name)?;
    validate_solid(&body)?;

    let lead_in_total = if symmetric_u_crimp {
        2.0 * lead_in_mm
    } else {
        lead_in_mm
    };
    let arc_ba = theta * (r_in + effective_k * t);
    let bend_allowance_mm = lead_in_total + arc_ba;
    let centerline_offset_mm = if symmetric_u_crimp {
        0.5 * bend_allowance_mm
    } else {
        lead_in_mm + 0.5 * arc_ba
    };

    state.bends.push(RecordedSheetMetalBend {
        feature_id: inputs.node.id.0.clone(),
        bend_line_start_2d: project_to_base_2d(&state, frame.p0),
        bend_line_end_2d: project_to_base_2d(&state, frame.p1),
        outward_dir_2d: project_dir_to_base_2d(&state, frame.u_axis)?,
        bend_side,
        angle_deg: sweep_deg,
        inner_radius_mm: r_in,
        k_factor: effective_k,
        bend_allowance_mm,
        bend_deduction_mm: 0.0,
        straight_leg_mm: 0.0,
        inward_shift_mm: 0.0,
        outside_setback_mm: 0.0,
        centerline_offset_mm,
        is_curl: true,
        holes: Vec::new(),
        custom_profile_uv: None,
        parent_bend_id: None,
        wall_frame_3d: None,
    });

    Ok(Evaluated::SheetMetal(body, None, state))
}

/// Project a through-base `Hole` or `StdFastenerHole` onto `state.base_hole_circles_2d`
/// when its drill axis is parallel to `state.base_normal`.
pub(super) fn try_record_base_hole(
    state: &mut SheetMetalBodyState,
    feature_id: &str,
    origin_mm: [f64; 3],
    axis: [f64; 3],
    diameter_mm: f64,
) {
    let Ok(axis_u) = unit_vec3(axis, "hole axis") else {
        return;
    };
    if dot3(axis_u, state.base_normal).abs() < 0.99 {
        return;
    }
    let uv = project_to_base_2d(state, origin_mm);
    if !state.base_outer_loops_2d.is_empty()
        && !state
            .base_outer_loops_2d
            .iter()
            .any(|poly| point_in_polygon_2d(uv, poly))
    {
        return;
    }
    state.base_hole_circles_2d.push(FlatPatternCircle {
        center_mm: uv,
        radius_mm: 0.5 * diameter_mm,
        feature_id: feature_id.to_owned(),
    });
}

fn require_parent_sheet_metal(
    inputs: &NodeInputs<'_>,
    op_name: &str,
) -> Result<(SolidShape, SheetMetalBodyState), FeatureError> {
    let parent = inputs
        .primary()
        .ok_or_else(|| FeatureError::from(format!("sheet_metal::{op_name} requires a parent solid")))?;
    let solid = parent
        .solid
        .clone()
        .ok_or_else(|| FeatureError::from("missing effective upstream solid"))?;
    let state = parent.sheet_metal.clone().ok_or_else(|| {
        FeatureError::from(format!(
            "sheet_metal::{op_name} requires an upstream sheet_metal::base_flange body"
        ))
    })?;
    Ok((solid, state))
}

fn contract_material(inputs: &NodeInputs<'_>) -> Option<String> {
    let contract_node = inputs.graph.nodes.get("__design_contract")?;
    let spec = contract_node.try_feature_spec().ok()?;
    let FeatureSpec::DesignAssertion {
        kind: DesignAssertionKind::Custom { expression, params },
        ..
    } = spec
    else {
        return None;
    };
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&expression)
        && let Some(mat) = json.get("material").and_then(|v| v.as_str())
    {
        let trimmed = mat.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    params
        .get("material")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn resolve_k_factor(
    explicit: Option<f64>,
    fallback: Option<f64>,
    material: &str,
    r_over_t: f64,
) -> Result<f64, FeatureError> {
    if let Some(k) = explicit {
        if !k.is_finite() || k <= 0.0 || k >= 1.0 {
            return Err(format!("k_factor must be within (0, 1) (got {k})").into());
        }
        return Ok(k);
    }
    if let Some(k) = fallback {
        return Ok(k);
    }
    Ok(default_k_factor(material, r_over_t))
}

fn validate_relief(relief: &SheetMetalReliefSpec) -> Result<(), FeatureError> {
    if let Some(w) = relief.width_mm {
        positive(w, "relief.width_mm")?;
    }
    if let Some(d) = relief.depth_mm {
        positive(d, "relief.depth_mm")?;
    }
    Ok(())
}

fn non_negative(value: f64, label: &str) -> Result<f64, FeatureError> {
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(format!("{label} must be finite and nonnegative").into())
    }
}

fn validate_solid(solid: &SolidShape) -> Result<(), FeatureError> {
    if solid.faces.is_empty() || !valid_bbox(solid.csg.bbox()) {
        return Err("kernel returned an empty solid or invalid bounding box".into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_bend_frame(
    edge_start: [f64; 3],
    edge_end: [f64; 3],
    sheet_normal: [f64; 3],
    outward_dir: [f64; 3],
    bend_side: SheetMetalBendSide,
    thickness: f64,
    start_offset: f64,
    end_offset: f64,
) -> Result<BendFrame, FeatureError> {
    let raw = sub3(edge_end, edge_start);
    let raw_len = norm3(raw);
    if !raw_len.is_finite() || raw_len <= 1e-4 {
        return Err("bend line length must be greater than 1e-4 mm".into());
    }
    let edge_axis = scale3(raw, 1.0 / raw_len);
    let span = raw_len - start_offset - end_offset;
    if !span.is_finite() || span <= 1e-4 {
        return Err(format!(
            "effective bend span ({span:.6} mm) must be greater than 1e-4 mm"
        )
        .into());
    }

    let p0 = add3(edge_start, scale3(edge_axis, start_offset));
    let p1 = add3(p0, scale3(edge_axis, span));

    let n = unit_vec3(reject3(sheet_normal, edge_axis), "sheet_normal")?;
    let u_raw = reject3(reject3(outward_dir, edge_axis), n);
    let u_axis = unit_vec3(u_raw, "outward_dir")?;

    let (origin_base, v_axis) = match bend_side {
        SheetMetalBendSide::Up => (p0, n),
        SheetMetalBendSide::Down => (add3(p0, scale3(n, thickness)), negate3(n)),
    };

    let w_rh = unit_vec3(cross3(u_axis, v_axis), "bend frame w axis")?;
    let w_align_positive = dot3(w_rh, edge_axis) >= 0.0;
    let frame_origin = if w_align_positive {
        origin_base
    } else {
        add3(origin_base, scale3(edge_axis, span))
    };

    let mat4 = Mat4 {
        m: [
            [u_axis[0], v_axis[0], w_rh[0], frame_origin[0]],
            [u_axis[1], v_axis[1], w_rh[1], frame_origin[1]],
            [u_axis[2], v_axis[2], w_rh[2], frame_origin[2]],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    Ok(BendFrame {
        u_axis,
        v_axis,
        edge_axis,
        origin_base,
        p0,
        p1,
        span,
        w_align_positive,
        mat4,
    })
}

fn shift_bend_frame(frame: &BendFrame, u_shift: f64) -> BendFrame {
    if u_shift.abs() <= 1e-12 {
        return BendFrame {
            u_axis: frame.u_axis,
            v_axis: frame.v_axis,
            edge_axis: frame.edge_axis,
            origin_base: frame.origin_base,
            p0: frame.p0,
            p1: frame.p1,
            span: frame.span,
            w_align_positive: frame.w_align_positive,
            mat4: frame.mat4,
        };
    }
    let delta = scale3(frame.u_axis, u_shift);
    BendFrame {
        u_axis: frame.u_axis,
        v_axis: frame.v_axis,
        edge_axis: frame.edge_axis,
        origin_base: add3(frame.origin_base, delta),
        p0: add3(frame.p0, delta),
        p1: add3(frame.p1, delta),
        span: frame.span,
        w_align_positive: frame.w_align_positive,
        mat4: analytic_clearance_mat4(frame, u_shift),
    }
}

fn trim_parent_for_bend_position(
    kernel: &dyn GeometryKernel,
    body: SolidShape,
    base_frame: &BendFrame,
    t: f64,
    inward_shift_mm: f64,
    analytic_clearance: f64,
) -> Result<SolidShape, FeatureError> {
    if inward_shift_mm <= 1e-6 {
        return Ok(body);
    }
    let u_left = -inward_shift_mm - analytic_clearance;
    let loop_2d = build_relief_loop(
        SheetMetalReliefKind::Rectangular,
        u_left,
        (0.5 * t).max(0.5),
        0.0,
        base_frame.span,
    );
    let local = kernel.try_extrude_profile(
        SketchPlane::Xz,
        -0.25 * t,
        &[loop_2d],
        1.5 * t,
        false,
        Span::default(),
    )?;
    let cutter = kernel
        .transform(&local, base_frame.mat4)
        .map_err(|e| FeatureError::from(e.to_string()))?;
    Ok(kernel.try_boolean_cut_many(body, vec![cutter])?)
}

fn bend_section_pt(center: [f64; 2], radius: f64, phi: f64) -> [f64; 2] {
    [
        center[0] + radius * phi.sin(),
        center[1] - radius * phi.cos(),
    ]
}

fn bend_radial(phi: f64) -> [f64; 2] {
    [phi.sin(), -phi.cos()]
}

fn bend_tangent(phi: f64) -> [f64; 2] {
    [phi.cos(), phi.sin()]
}

struct LoopBuilder {
    segments: Vec<ProfileSegment2D>,
    polygon: Vec<[f64; 2]>,
}

impl LoopBuilder {
    fn new() -> Self {
        Self {
            segments: Vec::new(),
            polygon: Vec::new(),
        }
    }

    fn push_line(&mut self, start: [f64; 2], end: [f64; 2]) {
        if (end[0] - start[0]).hypot(end[1] - start[1]) <= 1e-9 {
            return;
        }
        self.segments.push(ProfileSegment2D::Line { start, end });
        self.polygon.push(start);
    }

    fn push_arc(&mut self, center: [f64; 2], radius: f64, phi_start: f64, phi_end: f64) {
        let delta = phi_end - phi_start;
        if delta.abs() <= 1e-9 {
            return;
        }
        let n_sub = ((delta.abs() / std::f64::consts::FRAC_PI_2).ceil() as usize).max(1);
        for k in 0..n_sub {
            let a = phi_start + delta * (k as f64 / n_sub as f64);
            let b = phi_start + delta * ((k + 1) as f64 / n_sub as f64);
            let mid = 0.5 * (a + b);
            self.segments.push(ProfileSegment2D::Arc {
                start: bend_section_pt(center, radius, a),
                mid: bend_section_pt(center, radius, mid),
                end: bend_section_pt(center, radius, b),
            });
            let steps = ((b - a).abs() / std::f64::consts::FRAC_PI_2
                * ARC_SAMPLE_SEGMENTS_PER_90_DEG as f64)
                .ceil()
                .max(4.0) as usize;
            for s in 0..steps {
                let phi = a + (b - a) * (s as f64 / steps as f64);
                self.polygon.push(bend_section_pt(center, radius, phi));
            }
        }
    }

    fn finish(self) -> ProfileLoop2D {
        ProfileLoop2D {
            segments: self.segments,
            polygon_2d: self.polygon,
            is_outer: true,
        }
    }
}

fn analytic_clearance_mat4(frame: &BendFrame, u_shift: f64) -> Mat4 {
    let mut mat = frame.mat4;
    mat.m[0][3] += frame.u_axis[0] * u_shift;
    mat.m[1][3] += frame.u_axis[1] * u_shift;
    mat.m[2][3] += frame.u_axis[2] * u_shift;
    mat
}

fn build_edge_flange_profile(
    t: f64,
    r_in: f64,
    theta: f64,
    straight_leg: f64,
    eps_root: f64,
) -> ProfileLoop2D {
    let r_out = r_in + t;
    let center = [0.0, t + r_in];

    let root_bot = [-eps_root, 0.0];
    let arc_start_outer = [0.0, 0.0];
    let arc_end_outer = bend_section_pt(center, r_out, theta);
    let t_dir = bend_tangent(theta);
    let tip_outer = [
        arc_end_outer[0] + t_dir[0] * straight_leg,
        arc_end_outer[1] + t_dir[1] * straight_leg,
    ];
    let arc_end_inner = bend_section_pt(center, r_in, theta);
    let tip_inner = [
        arc_end_inner[0] + t_dir[0] * straight_leg,
        arc_end_inner[1] + t_dir[1] * straight_leg,
    ];
    let arc_start_inner = [0.0, t];
    let root_top = [-eps_root, t];

    let mut lb = LoopBuilder::new();
    if eps_root > 1e-9 {
        lb.push_line(root_bot, arc_start_outer);
    }
    lb.push_arc(center, r_out, 0.0, theta);
    if straight_leg > 1e-6 {
        lb.push_line(arc_end_outer, tip_outer);
        lb.push_line(tip_outer, tip_inner);
        lb.push_line(tip_inner, arc_end_inner);
    } else {
        lb.push_line(arc_end_outer, arc_end_inner);
    }
    lb.push_arc(center, r_in, theta, 0.0);
    if eps_root > 1e-9 {
        lb.push_line(arc_start_inner, root_top);
        lb.push_line(root_top, root_bot);
    } else {
        lb.push_line(arc_start_inner, arc_start_outer);
    }
    lb.finish()
}

fn build_standard_curl_profile(
    t: f64,
    r_in: f64,
    theta: f64,
    lead_in: f64,
    eps_root: f64,
) -> ProfileLoop2D {
    let r_out = r_in + t;
    let center = [lead_in, t + r_in];

    let root_bot = [-eps_root, 0.0];
    let arc_start_outer = [lead_in, 0.0];
    let arc_end_outer = bend_section_pt(center, r_out, theta);
    let arc_end_inner = bend_section_pt(center, r_in, theta);
    let arc_start_inner = [lead_in, t];
    let root_top = [-eps_root, t];

    let mut lb = LoopBuilder::new();
    if eps_root > 1e-9 || lead_in > 1e-9 {
        lb.push_line(root_bot, arc_start_outer);
    }
    lb.push_arc(center, r_out, 0.0, theta);
    lb.push_line(arc_end_outer, arc_end_inner);
    lb.push_arc(center, r_in, theta, 0.0);
    if eps_root > 1e-9 || lead_in > 1e-9 {
        lb.push_line(arc_start_inner, root_top);
        lb.push_line(root_top, root_bot);
    } else {
        lb.push_line(arc_start_inner, arc_start_outer);
    }
    lb.finish()
}

fn build_symmetric_u_crimp_profile(
    t: f64,
    r_in: f64,
    theta: f64,
    lead_in: f64,
) -> ProfileLoop2D {
    let r_out = r_in + t;
    let center = [0.0, t + r_in];
    let half = 0.5 * theta;
    let phi_a = -half;
    let phi_b = half;

    let p_out_a = bend_section_pt(center, r_out, phi_a);
    let p_in_a = bend_section_pt(center, r_in, phi_a);
    let p_out_b = bend_section_pt(center, r_out, phi_b);
    let p_in_b = bend_section_pt(center, r_in, phi_b);

    let t_a = bend_tangent(phi_a);
    let t_b = bend_tangent(phi_b);

    let wing_out_a = [p_out_a[0] - t_a[0] * lead_in, p_out_a[1] - t_a[1] * lead_in];
    let wing_in_a = [p_in_a[0] - t_a[0] * lead_in, p_in_a[1] - t_a[1] * lead_in];
    let wing_out_b = [p_out_b[0] + t_b[0] * lead_in, p_out_b[1] + t_b[1] * lead_in];
    let wing_in_b = [p_in_b[0] + t_b[0] * lead_in, p_in_b[1] + t_b[1] * lead_in];

    let mut lb = LoopBuilder::new();
    if lead_in > 1e-6 {
        lb.push_line(wing_out_a, p_out_a);
    }
    lb.push_arc(center, r_out, phi_a, phi_b);
    if lead_in > 1e-6 {
        lb.push_line(p_out_b, wing_out_b);
        lb.push_line(wing_out_b, wing_in_b);
        lb.push_line(wing_in_b, p_in_b);
    } else {
        lb.push_line(p_out_b, p_in_b);
    }
    lb.push_arc(center, r_in, phi_b, phi_a);
    if lead_in > 1e-6 {
        lb.push_line(p_in_a, wing_in_a);
        lb.push_line(wing_in_a, wing_out_a);
    } else {
        lb.push_line(p_in_a, p_out_a);
    }
    lb.finish()
}

#[allow(clippy::too_many_arguments)]
fn apply_bend_reliefs(
    kernel: &dyn GeometryKernel,
    body: SolidShape,
    frame: &BendFrame,
    t: f64,
    r_in: f64,
    start_offset: f64,
    end_offset: f64,
    relief: &SheetMetalReliefSpec,
) -> Result<SolidShape, FeatureError> {
    if relief.kind == SheetMetalReliefKind::None {
        return Ok(body);
    }
    let w_rel = relief.width_mm.unwrap_or_else(|| (0.5 * t).max(0.5));
    let d_rel = relief.depth_mm.unwrap_or(r_in + 0.5 * t);

    let mut z_ranges = Vec::new();
    if start_offset > 1e-4 {
        if frame.w_align_positive {
            z_ranges.push((-w_rel, 0.0));
        } else {
            z_ranges.push((frame.span, frame.span + w_rel));
        }
    }
    if end_offset > 1e-4 {
        if frame.w_align_positive {
            z_ranges.push((frame.span, frame.span + w_rel));
        } else {
            z_ranges.push((-w_rel, 0.0));
        }
    }
    if z_ranges.is_empty() {
        return Ok(body);
    }

    let u_right = (0.5 * t).max(0.5);
    let mut tools = Vec::with_capacity(z_ranges.len());
    for (z_lo, z_hi) in z_ranges {
        let loop_2d = build_relief_loop(relief.kind, -d_rel, u_right, z_lo, z_hi);
        let local = kernel.try_extrude_profile(
            SketchPlane::Xz,
            -0.25 * t,
            &[loop_2d],
            1.5 * t,
            false,
            Span::default(),
        )?;
        let placed = kernel
            .transform(&local, frame.mat4)
            .map_err(|e| FeatureError::from(e.to_string()))?;
        tools.push(placed);
    }

    Ok(kernel.try_boolean_cut_many(body, tools)?)
}

fn build_relief_loop(
    kind: SheetMetalReliefKind,
    u_left: f64,
    u_right: f64,
    z_lo: f64,
    z_hi: f64,
) -> ProfileLoop2D {
    let mut lb = LoopBuilder::new();
    match kind {
        SheetMetalReliefKind::Obround => {
            let r_cap = 0.5 * (z_hi - z_lo);
            let u_center = (u_left + r_cap).min(u_right - 1e-3);
            let z_mid = 0.5 * (z_lo + z_hi);
            lb.push_line([u_right, z_lo], [u_center, z_lo]);
            // Semicircle on the -u side: angles from -PI/2 (at z_lo) through PI (at -u) to +PI/2 (at z_hi)
            let p_bot = [u_center, z_lo];
            let p_mid_bot = [
                u_center - r_cap * std::f64::consts::FRAC_1_SQRT_2,
                z_mid - r_cap * std::f64::consts::FRAC_1_SQRT_2,
            ];
            let p_tip = [u_center - r_cap, z_mid];
            let p_mid_top = [
                u_center - r_cap * std::f64::consts::FRAC_1_SQRT_2,
                z_mid + r_cap * std::f64::consts::FRAC_1_SQRT_2,
            ];
            let p_top = [u_center, z_hi];
            lb.segments.push(ProfileSegment2D::Arc {
                start: p_bot,
                mid: p_mid_bot,
                end: p_tip,
            });
            lb.segments.push(ProfileSegment2D::Arc {
                start: p_tip,
                mid: p_mid_top,
                end: p_top,
            });
            for k in 0..32 {
                let ang = -std::f64::consts::FRAC_PI_2
                    - std::f64::consts::PI * (k as f64 / 32.0);
                lb.polygon
                    .push([u_center + r_cap * ang.cos(), z_mid + r_cap * ang.sin()]);
            }
            lb.push_line(p_top, [u_right, z_hi]);
            lb.push_line([u_right, z_hi], [u_right, z_lo]);
            lb.finish()
        }
        SheetMetalReliefKind::Rectangular | SheetMetalReliefKind::None => {
            let pts = [
                [u_left, z_lo],
                [u_right, z_lo],
                [u_right, z_hi],
                [u_left, z_hi],
            ];
            for i in 0..4 {
                lb.push_line(pts[i], pts[(i + 1) % 4]);
            }
            lb.finish()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_flange_hole_tool(
    kernel: &dyn GeometryKernel,
    hole: &FlangeHoleSpec,
    index: usize,
    frame: &BendFrame,
    t: f64,
    r_in: f64,
    theta: f64,
    outside_setback: f64,
    bend_allowance: f64,
    k_factor: f64,
    flange_length: f64,
    custom_profile_uv: Option<&[[f64; 2]]>,
) -> Result<(SolidShape, RecordedFlangeHole), FeatureError> {
    if !hole.u_along_edge_mm.is_finite() || !hole.v_from_bend_mm.is_finite() {
        return Err(format!("holes[{index}] coordinates must be finite").into());
    }
    if let Some(custom_pts) = custom_profile_uv {
        if hole.v_from_bend_mm <= 0.0
            || !point_in_polygon_2d([hole.u_along_edge_mm, hole.v_from_bend_mm], custom_pts)
        {
            return Err(format!(
                "holes[{index}] ({:.3}, {:.3}) must lie inside custom flange profile_2d",
                hole.u_along_edge_mm, hole.v_from_bend_mm
            )
            .into());
        }
    } else {
        if hole.u_along_edge_mm <= 0.0 || hole.u_along_edge_mm >= frame.span {
            return Err(format!(
                "holes[{index}].u_along_edge_mm ({:.3}) must lie within (0, {:.3})",
                hole.u_along_edge_mm, frame.span
            )
            .into());
        }
        if hole.v_from_bend_mm <= 0.0 || hole.v_from_bend_mm >= flange_length {
            return Err(format!(
                "holes[{index}].v_from_bend_mm ({:.3}) must lie within (0, {:.3})",
                hole.v_from_bend_mm, flange_length
            )
            .into());
        }
    }
    positive(hole.diameter_mm, &format!("holes[{index}].diameter_mm"))?;

    let r_out = r_in + t;
    let center_2d = [0.0, t + r_in];
    let s_leg = hole.v_from_bend_mm - outside_setback;
    let (p_2d, r_2d, t_2d, v_flat_from_tangent_mm) = if s_leg >= -1e-6 {
        let s = s_leg.max(0.0);
        let t_dir = bend_tangent(theta);
        let base_pt = bend_section_pt(center_2d, r_out, theta);
        (
            [base_pt[0] + t_dir[0] * s, base_pt[1] + t_dir[1] * s],
            bend_radial(theta),
            t_dir,
            bend_allowance + s,
        )
    } else {
        let phi = (hole.v_from_bend_mm / r_out).clamp(0.0, theta);
        (
            bend_section_pt(center_2d, r_out, phi),
            bend_radial(phi),
            bend_tangent(phi),
            phi * (r_in + k_factor * t),
        )
    };

    let p_edge = add3(frame.origin_base, scale3(frame.edge_axis, hole.u_along_edge_mm));
    let p_outer_3d = add3(
        p_edge,
        add3(scale3(frame.u_axis, p_2d[0]), scale3(frame.v_axis, p_2d[1])),
    );
    let r_world = unit_vec3(
        add3(scale3(frame.u_axis, r_2d[0]), scale3(frame.v_axis, r_2d[1])),
        "flange normal",
    )?;
    let t_world = unit_vec3(
        add3(scale3(frame.u_axis, t_2d[0]), scale3(frame.v_axis, t_2d[1])),
        "flange leg direction",
    )?;

    // Span [-t, +2*t] relative to inner face -> [p_outer - 2*t * r_world, p_outer + t * r_world].
    let cyl_origin = sub3(p_outer_3d, scale3(r_world, 2.0 * t));
    let cyl_height = 3.0 * t;

    let tool = match hole.slot_length_mm {
        Some(slot_len) if slot_len > hole.diameter_mm + 1e-6 => {
            positive(slot_len, &format!("holes[{index}].slot_length_mm"))?;
            let slot_x = if hole.slot_axis_along_edge {
                frame.edge_axis
            } else {
                t_world
            };
            let slot_y = unit_vec3(cross3(r_world, slot_x), "slot orthogonal axis")?;
            let loop_2d = build_obround_slot_loop(slot_len, hole.diameter_mm);
            let local = kernel.try_extrude_profile(
                SketchPlane::Xy,
                0.0,
                &[loop_2d],
                cyl_height,
                false,
                Span::default(),
            )?;
            let mat = Mat4 {
                m: [
                    [slot_x[0], slot_y[0], r_world[0], cyl_origin[0]],
                    [slot_x[1], slot_y[1], r_world[1], cyl_origin[1]],
                    [slot_x[2], slot_y[2], r_world[2], cyl_origin[2]],
                    [0.0, 0.0, 0.0, 1.0],
                ],
            };
            kernel
                .transform(&local, mat)
                .map_err(|e| FeatureError::from(e.to_string()))?
        }
        Some(slot_len) => {
            positive(slot_len, &format!("holes[{index}].slot_length_mm"))?;
            kernel.try_make_cylinder(
                hole.diameter_mm,
                cyl_height,
                cyl_origin,
                r_world,
                Span::default(),
            )?
        }
        None => kernel.try_make_cylinder(
            hole.diameter_mm,
            cyl_height,
            cyl_origin,
            r_world,
            Span::default(),
        )?,
    };

    Ok((
        tool,
        RecordedFlangeHole {
            u_along_edge_mm: hole.u_along_edge_mm,
            v_from_bend_mm: hole.v_from_bend_mm,
            v_flat_from_tangent_mm,
            diameter_mm: hole.diameter_mm,
            slot_length_mm: hole.slot_length_mm,
            slot_axis_along_edge: hole.slot_axis_along_edge,
        },
    ))
}

fn build_obround_slot_loop(slot_length: f64, diameter: f64) -> ProfileLoop2D {
    let radius = 0.5 * diameter;
    let half_flat = 0.5 * (slot_length - diameter);
    let mut lb = LoopBuilder::new();
    lb.push_line([-half_flat, -radius], [half_flat, -radius]);
    lb.push_arc_circle([half_flat, 0.0], radius, -std::f64::consts::FRAC_PI_2, std::f64::consts::FRAC_PI_2);
    lb.push_line([half_flat, radius], [-half_flat, radius]);
    lb.push_arc_circle([-half_flat, 0.0], radius, std::f64::consts::FRAC_PI_2, 3.0 * std::f64::consts::FRAC_PI_2);
    lb.finish()
}

impl LoopBuilder {
    fn push_arc_circle(&mut self, center: [f64; 2], radius: f64, ang_start: f64, ang_end: f64) {
        let pt = |a: f64| [center[0] + radius * a.cos(), center[1] + radius * a.sin()];
        let delta = ang_end - ang_start;
        let n_sub = ((delta.abs() / std::f64::consts::FRAC_PI_2).ceil() as usize).max(1);
        for k in 0..n_sub {
            let a = ang_start + delta * (k as f64 / n_sub as f64);
            let b = ang_start + delta * ((k + 1) as f64 / n_sub as f64);
            let mid = 0.5 * (a + b);
            self.segments.push(ProfileSegment2D::Arc {
                start: pt(a),
                mid: pt(mid),
                end: pt(b),
            });
            let steps = 16usize;
            for s in 0..steps {
                self.polygon.push(pt(a + (b - a) * (s as f64 / steps as f64)));
            }
        }
    }
}

fn project_to_base_2d(state: &SheetMetalBodyState, pt: [f64; 3]) -> [f64; 2] {
    let rel = sub3(pt, state.base_origin_mm);
    [dot3(rel, state.base_x_axis), dot3(rel, state.base_y_axis)]
}

fn project_dir_to_base_2d(
    state: &SheetMetalBodyState,
    dir: [f64; 3],
) -> Result<[f64; 2], FeatureError> {
    let x = dot3(dir, state.base_x_axis);
    let y = dot3(dir, state.base_y_axis);
    let len = x.hypot(y);
    if !len.is_finite() || len <= 1e-9 {
        return Err("bend outward direction has zero projection on base sheet plane".into());
    }
    Ok([x / len, y / len])
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn negate3(a: [f64; 3]) -> [f64; 3] {
    [-a[0], -a[1], -a[2]]
}

fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn reject3(v: [f64; 3], onto: [f64; 3]) -> [f64; 3] {
    sub3(v, scale3(onto, dot3(v, onto)))
}

fn unit_vec3(v: [f64; 3], label: &str) -> Result<[f64; 3], FeatureError> {
    let len = norm3(v);
    if !len.is_finite() || len <= 1e-9 {
        return Err(format!("{label} must be a finite nonzero vector").into());
    }
    Ok([v[0] / len, v[1] / len, v[2] / len])
}

fn validate_and_normalize_custom_profile(pts: &[[f64; 2]]) -> Result<Vec<[f64; 2]>, FeatureError> {
    let mut cleaned = pts.to_vec();
    if cleaned.len() >= 3
        && let (Some(a), Some(b)) = (cleaned.first(), cleaned.last())
        && (a[0] - b[0]).hypot(a[1] - b[1]) <= 1e-9
    {
        cleaned.pop();
    }
    if cleaned.len() < 3 {
        return Err("sheet_metal::edge_flange profile_2d requires at least 3 distinct vertices".into());
    }
    let mut area2 = 0.0;
    for i in 0..cleaned.len() {
        let p = cleaned[i];
        let q = cleaned[(i + 1) % cleaned.len()];
        if !p[0].is_finite() || !p[1].is_finite() {
            return Err("sheet_metal::edge_flange profile_2d contains non-finite coordinates".into());
        }
        if p[1] < -1e-6 {
            return Err("sheet_metal::edge_flange profile_2d v coordinates must be >= 0".into());
        }
        area2 += p[0] * q[1] - q[0] * p[1];
    }
    if area2.abs() <= 1e-6 {
        return Err("sheet_metal::edge_flange profile_2d must enclose positive area".into());
    }
    if area2 < 0.0 {
        cleaned.reverse();
    }
    Ok(cleaned)
}

fn clip_profile_min_v(poly: &[[f64; 2]], min_v: f64) -> Vec<[f64; 2]> {
    let mut out = Vec::with_capacity(poly.len() + 2);
    let inside = |p: [f64; 2]| p[1] >= min_v - 1e-9;
    let intersect = |a: [f64; 2], b: [f64; 2]| {
        let dv = b[1] - a[1];
        if dv.abs() <= 1e-12 {
            [a[0], min_v]
        } else {
            let t = ((min_v - a[1]) / dv).clamp(0.0, 1.0);
            [a[0] + t * (b[0] - a[0]), min_v]
        }
    };
    for i in 0..poly.len() {
        let prev = poly[(i + poly.len() - 1) % poly.len()];
        let curr = poly[i];
        match (inside(prev), inside(curr)) {
            (true, true) => out.push(curr),
            (false, true) => {
                out.push(intersect(prev, curr));
                out.push(curr);
            }
            (true, false) => out.push(intersect(prev, curr)),
            (false, false) => {}
        }
    }
    out
}

fn build_custom_plate_loop(
    clipped_uv: &[[f64; 2]],
    outside_setback: f64,
    s_clear: f64,
) -> Result<ProfileLoop2D, FeatureError> {
    let mut pts_us: Vec<[f64; 2]> = clipped_uv
        .iter()
        .map(|&[u, v]| {
            let raw_s = (v - outside_setback).max(0.0);
            let s = if raw_s <= 1e-7 { s_clear } else { raw_s + s_clear };
            [u, s]
        })
        .collect();
    if pts_us.len() < 3 {
        return Err("custom flange plate loop collapsed after clipping".into());
    }
    let mut lb = LoopBuilder::new();
    for i in 0..pts_us.len() {
        lb.push_line(pts_us[i], pts_us[(i + 1) % pts_us.len()]);
    }
    if lb.polygon.len() < 3 {
        // Fallback ensures zero-area collinear edges are avoided cleanly.
        pts_us.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) <= 1e-9);
        if pts_us.len() < 3 {
            return Err("custom flange profile_2d collapsed after deduplication".into());
        }
    }
    Ok(lb.finish())
}

fn build_custom_plate_mat4(
    frame: &BendFrame,
    t: f64,
    r_in: f64,
    theta: f64,
) -> Result<Mat4, FeatureError> {
    let center_2d = [0.0, t + r_in];
    let arc_end_outer = bend_section_pt(center_2d, r_in + t, theta);
    let arc_end_inner = bend_section_pt(center_2d, r_in, theta);
    let r_2d = bend_radial(theta);
    let t_2d = bend_tangent(theta);

    let r_world = unit_vec3(
        add3(scale3(frame.u_axis, r_2d[0]), scale3(frame.v_axis, r_2d[1])),
        "flange normal",
    )?;
    let t_world = unit_vec3(
        add3(scale3(frame.u_axis, t_2d[0]), scale3(frame.v_axis, t_2d[1])),
        "flange leg direction",
    )?;

    let e_x = frame.edge_axis;
    let e_y = t_world;
    let e_z = unit_vec3(cross3(e_x, e_y), "plate extrusion axis")?;

    let p_arc_inner = add3(
        frame.origin_base,
        add3(
            scale3(frame.u_axis, arc_end_inner[0]),
            scale3(frame.v_axis, arc_end_inner[1]),
        ),
    );
    let p_arc_outer = add3(
        frame.origin_base,
        add3(
            scale3(frame.u_axis, arc_end_outer[0]),
            scale3(frame.v_axis, arc_end_outer[1]),
        ),
    );
    let origin = if dot3(e_z, r_world) >= 0.0 {
        p_arc_inner
    } else {
        p_arc_outer
    };

    Ok(Mat4 {
        m: [
            [e_x[0], e_y[0], e_z[0], origin[0]],
            [e_x[1], e_y[1], e_z[1], origin[1]],
            [e_x[2], e_y[2], e_z[2], origin[2]],
            [0.0, 0.0, 0.0, 1.0],
        ],
    })
}

fn map_bend_onto_flat_sheet(
    state: &SheetMetalBodyState,
    p0: [f64; 3],
    p1: [f64; 3],
    outward_dir: [f64; 3],
    t: f64,
) -> Result<(Option<String>, [f64; 2], [f64; 2], [f64; 2]), FeatureError> {
    let sheet_normal = unit_vec3(
        cross3(sub3(p1, p0), outward_dir),
        "bend plane normal",
    )?;
    if dot3(sheet_normal, state.base_normal).abs() >= 0.99 {
        return Ok((
            None,
            project_to_base_2d(state, p0),
            project_to_base_2d(state, p1),
            project_dir_to_base_2d(state, outward_dir)?,
        ));
    }

    for bend in state.bends.iter().rev() {
        let Some(wf) = &bend.wall_frame_3d else {
            continue;
        };
        if dot3(sheet_normal, wf.normal_3d).abs() < 0.99 {
            continue;
        }
        let plane_dist = dot3(sub3(p0, wf.origin_3d), wf.normal_3d).abs();
        if plane_dist > 2.0 * t + 0.5 {
            continue;
        }
        let map_pt = |p: [f64; 3]| -> [f64; 2] {
            let rel = sub3(p, wf.origin_3d);
            let u = dot3(rel, wf.u_axis_3d);
            let v = dot3(rel, wf.v_axis_3d);
            [
                wf.flat_origin_2d[0] + u * wf.flat_u_2d[0] + v * wf.flat_v_2d[0],
                wf.flat_origin_2d[1] + u * wf.flat_u_2d[1] + v * wf.flat_v_2d[1],
            ]
        };
        let u = dot3(outward_dir, wf.u_axis_3d);
        let v = dot3(outward_dir, wf.v_axis_3d);
        let out_raw = [
            u * wf.flat_u_2d[0] + v * wf.flat_v_2d[0],
            u * wf.flat_u_2d[1] + v * wf.flat_v_2d[1],
        ];
        let len = out_raw[0].hypot(out_raw[1]);
        if !len.is_finite() || len <= 1e-9 {
            continue;
        }
        return Ok((
            Some(bend.feature_id.clone()),
            map_pt(p0),
            map_pt(p1),
            [out_raw[0] / len, out_raw[1] / len],
        ));
    }

    Err("bend outward direction and sheet_normal do not match base sheet or any prior bend wall".into())
}

#[allow(clippy::too_many_arguments)]
fn build_wall_frame_3d(
    _base_frame: &BendFrame,
    frame: &BendFrame,
    t: f64,
    r_in: f64,
    theta: f64,
    inward_shift_mm: f64,
    bend_allowance_mm: f64,
    bend_start_2d: [f64; 2],
    bend_end_2d: [f64; 2],
    outward_2d: [f64; 2],
) -> FlangeWallFrame3D {
    let center_2d = [0.0, t + r_in];
    let arc_end_outer = bend_section_pt(center_2d, r_in + t, theta);
    let r_2d = bend_radial(theta);
    let t_2d = bend_tangent(theta);

    let origin_3d = add3(
        frame.origin_base,
        add3(
            scale3(frame.u_axis, arc_end_outer[0]),
            scale3(frame.v_axis, arc_end_outer[1]),
        ),
    );
    let normal_3d = unit_vec3(
        add3(scale3(frame.u_axis, r_2d[0]), scale3(frame.v_axis, r_2d[1])),
        "flange wall normal",
    )
    .unwrap_or([0.0, 0.0, 1.0]);
    let v_axis_3d = unit_vec3(
        add3(scale3(frame.u_axis, t_2d[0]), scale3(frame.v_axis, t_2d[1])),
        "flange wall v axis",
    )
    .unwrap_or([1.0, 0.0, 0.0]);
    let edge_dx = bend_end_2d[0] - bend_start_2d[0];
    let edge_dy = bend_end_2d[1] - bend_start_2d[1];
    let edge_len = edge_dx.hypot(edge_dy).max(1e-9);
    let seam_shift = bend_allowance_mm - inward_shift_mm;

    FlangeWallFrame3D {
        origin_3d,
        u_axis_3d: frame.edge_axis,
        v_axis_3d,
        normal_3d,
        flat_origin_2d: [
            bend_start_2d[0] + outward_2d[0] * seam_shift,
            bend_start_2d[1] + outward_2d[1] * seam_shift,
        ],
        flat_u_2d: [edge_dx / edge_len, edge_dy / edge_len],
        flat_v_2d: outward_2d,
    }
}
