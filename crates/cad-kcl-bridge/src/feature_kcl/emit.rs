//! `FeatureSpec` -> deterministic `.kcl` block.

use cad_ir::{
    Curve3DDef, DatumFrameDef, DatumPlaneDef, DesignAssertionKind, DimInput, DirectFaceEditOp,
    ExtrudeDepthSpec, FeatureBodyOp, FeatureSpec, FlangeHoleSpec, HoleDepthSpec, HoleProfileSpec,
    IntInput, IrNode, LinearPatternAxisSpec, MateKindSpec, OUTPUT_PORT, Point3Input,
    SheetMetalBendPosition, SheetMetalBendSide, SheetMetalReliefKind, SheetMetalReliefSpec,
    SketchAnchor, SketchConstraint2D, SketchDimValue, SketchEntity2D, SketchPattern2D,
    SketchPlaneSpec, SketchPointRef, SweepPathSpec, TransformSpec,
};

use crate::model::{
    format_binding, format_blob_ref, format_f64, format_key, format_node_ref, format_quantity,
    format_scalar, format_string, operator_name, type_name,
};

const ZERO: [f64; 3] = [0.0, 0.0, 0.0];
const Z_AXIS: [f64; 3] = [0.0, 0.0, 1.0];
const NEG_Z: [f64; 3] = [0.0, 0.0, -1.0];
const X_AXIS: [f64; 3] = [1.0, 0.0, 0.0];

/// Emit `node` as a feature block when it is exactly a `from_feature_spec` node.
///
/// Annotations (`@name`, `@suppressed`, …) stay in the caller. Returns `None`
/// for legacy port maps so existing `.kcl` text is unchanged.
pub(crate) fn try_emit_feature(node: &IrNode) -> Option<String> {
    let spec = node.try_feature_spec().ok()?;
    let rebuilt =
        IrNode::from_feature_spec(node.id.0.as_str(), node.name.clone(), spec.clone()).ok()?;
    if rebuilt.kind != node.kind
        || rebuilt.output_type != node.output_type
        || rebuilt.inputs != node.inputs
    {
        return None;
    }
    Some(render_let(&node.id.0, &spec))
}

fn render_let(id: &str, spec: &FeatureSpec) -> String {
    let body = render_fields(&fields_of(spec));
    let head = format!("let {} = {}", format_binding(id), feature_operator(spec));
    let tail = format!(" -> {}", type_name(spec.output_type()));
    if body.is_empty() {
        format!("{head} {{}}{tail}")
    } else {
        format!("{head} {{\n{body}}}{tail}")
    }
}

fn feature_operator(spec: &FeatureSpec) -> &'static str {
    match spec {
        FeatureSpec::StdFastenerHole { .. } => "std_fastener_hole",
        FeatureSpec::SpurGear { .. } => "spur_gear",
        FeatureSpec::HelicalGear { .. } => "helical_gear",
        FeatureSpec::KeywayBore { .. } => "keyway_bore",
        FeatureSpec::HelicalSpring { .. } => "helical_spring",
        FeatureSpec::PrimitiveSphere { .. } => "primitive_sphere",
        FeatureSpec::PrimitiveTorus { .. } => "primitive_torus",
        FeatureSpec::SplitBody { .. } => "split_body",
        other => operator_name(&other.node_kind()),
    }
}

struct Field {
    key: &'static str,
    value: String,
}

fn render_fields(fields: &[Field]) -> String {
    let mut out = String::new();
    for field in fields {
        out.push_str("    ");
        out.push_str(field.key);
        out.push_str(" = ");
        out.push_str(&field.value);
        out.push_str(",\n");
    }
    out
}

fn field(key: &'static str, value: impl Into<String>) -> Field {
    Field {
        key,
        value: value.into(),
    }
}

fn fields_of(spec: &FeatureSpec) -> Vec<Field> {
    match spec {
        FeatureSpec::PrimitiveBox {
            width,
            depth,
            height,
            origin_mm,
        } => {
            let mut fields = vec![
                field("width", emit_dim(width)),
                field("depth", emit_dim(depth)),
                field("height", emit_dim(height)),
            ];
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            fields
        }
        FeatureSpec::PrimitiveCylinder {
            radius,
            height,
            origin_mm,
            axis,
        } => {
            let mut fields = vec![
                field("radius", emit_dim(radius)),
                field("height", emit_dim(height)),
            ];
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis, Z_AXIS);
            fields
        }
        FeatureSpec::DatumPoint {
            position_mm,
            parent_frame,
        } => {
            let mut fields = vec![field("position", emit_number_list(position_mm))];
            if let Some(parent) = parent_frame {
                fields.push(field("parent_frame", emit_node(parent)));
            }
            fields
        }
        FeatureSpec::DatumFrame {
            definition,
            parent_frame,
        } => {
            let mut fields = vec![field("definition", emit_frame_definition(definition))];
            if let Some(parent) = parent_frame {
                fields.push(field("parent_frame", emit_node(parent)));
            }
            fields
        }
        FeatureSpec::DatumPlane { definition } => {
            vec![field("definition", emit_plane_definition(definition))]
        }
        FeatureSpec::Curve3D {
            definition,
            parent_frame,
        } => {
            let mut fields = vec![field("definition", emit_curve_definition(definition))];
            if let Some(parent) = parent_frame {
                fields.push(field("parent_frame", emit_node(parent)));
            }
            fields
        }
        FeatureSpec::Transform {
            solid,
            transform,
            copy,
        } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("transform", emit_transform(transform)),
            ];
            push_bool(&mut fields, "copy", *copy, false);
            fields
        }
        FeatureSpec::Sketch2D(sketch) => {
            let mut fields = vec![field("plane", emit_plane(&sketch.plane))];
            if !sketch.entities.is_empty() {
                let items = sketch.entities.iter().map(emit_entity).collect::<Vec<_>>();
                fields.push(field("entities", render_lines(&items)));
            }
            if !sketch.profiles.is_empty() {
                let items = sketch.profiles.iter().map(emit_profile).collect::<Vec<_>>();
                fields.push(field("profiles", render_lines(&items)));
            }
            if !sketch.constraints.is_empty() {
                let items = sketch
                    .constraints
                    .iter()
                    .map(emit_constraint)
                    .collect::<Vec<_>>();
                fields.push(field("constraints", render_lines(&items)));
            }
            if !sketch.patterns.is_empty() {
                let items = sketch
                    .patterns
                    .iter()
                    .map(emit_sketch_pattern)
                    .collect::<Vec<_>>();
                fields.push(field("patterns", render_lines(&items)));
            }
            if let Some(dof) = sketch.remaining_dof {
                fields.push(field("dof", dof.to_string()));
            }
            fields
        }
        FeatureSpec::Extrude {
            sketch,
            distance,
            depth_spec,
            direction,
            symmetric,
            operation,
            target,
        } => {
            let mut fields = vec![
                field("sketch", emit_node(sketch)),
                field("distance", emit_dim(distance)),
            ];
            if let Some(depth) = depth_spec {
                let text = match depth {
                    ExtrudeDepthSpec::Blind { distance } => {
                        format!("blind({})", emit_dim(distance))
                    }
                    ExtrudeDepthSpec::ThroughAll => "through_all".to_owned(),
                    ExtrudeDepthSpec::UpToNext => "up_to_next".to_owned(),
                    ExtrudeDepthSpec::UpToFace { face } => {
                        format!("up_to_face({})", emit_topo(face))
                    }
                };
                fields.push(field("depth_spec", text));
            }
            if let Some(direction) = direction {
                fields.push(field("direction", emit_vec3(direction)));
            }
            push_bool(&mut fields, "symmetric", *symmetric, false);
            if *operation != FeatureBodyOp::NewBody {
                fields.push(field("operation", body_op_name(*operation)));
            }
            if let Some(target) = target {
                fields.push(field("target", emit_node(target)));
            }
            fields
        }
        FeatureSpec::Revolve {
            sketch,
            axis_origin_mm,
            axis_direction,
            angle,
            operation,
            target,
            axis_frame,
            axis_point,
        } => {
            let mut fields = vec![field("sketch", emit_node(sketch))];
            push_vec3(&mut fields, "origin", axis_origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis_direction, Z_AXIS);
            fields.push(field("angle", emit_dim(angle)));
            if *operation != FeatureBodyOp::NewBody {
                fields.push(field("operation", body_op_name(*operation)));
            }
            if let Some(target) = target {
                fields.push(field("target", emit_node(target)));
            }
            if let Some(frame) = axis_frame {
                fields.push(field("axis_frame", emit_node(frame)));
            }
            if let Some(point) = axis_point {
                fields.push(field("axis_point", emit_node(point)));
            }
            fields
        }
        FeatureSpec::Sweep {
            profile,
            path,
            keep_normal,
            twist_angle,
            end_scale,
        } => {
            let mut fields = vec![
                field("profile", emit_node(profile)),
                field("path", emit_sweep_path(path)),
            ];
            push_bool(&mut fields, "keep_normal", *keep_normal, false);
            if let Some(twist_angle) = twist_angle {
                fields.push(field("twist_angle", emit_dim(twist_angle)));
            }
            if let Some(end_scale) = end_scale {
                fields.push(field("end_scale", format_scalar(*end_scale)));
            }
            fields
        }
        FeatureSpec::Loft {
            sections,
            guides,
            closed,
            as_surface,
        } => {
            let mut fields = vec![field("sections", emit_node_list(sections))];
            if !guides.is_empty() {
                fields.push(field("guides", emit_node_list(guides)));
            }
            push_bool(&mut fields, "closed", *closed, false);
            push_bool(&mut fields, "as_surface", *as_surface, false);
            fields
        }
        FeatureSpec::Hole {
            solid,
            target_face,
            origin_mm,
            axis,
            diameter,
            depth,
            profile,
        } => {
            let mut fields = vec![field("solid", emit_node(solid))];
            if let Some(face) = target_face {
                fields.push(field("face", emit_topo(face)));
            }
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis, NEG_Z);
            fields.push(field("diameter", emit_dim(diameter)));
            if let Some(depth) = emit_depth(depth) {
                fields.push(field("depth", depth));
            }
            if let Some(profile) = emit_hole_profile(profile) {
                fields.push(field("profile", profile));
            }
            fields
        }
        FeatureSpec::StdFastenerHole {
            solid,
            target_face,
            origin_mm,
            axis,
            standard,
            designation,
            clearance_class,
            depth,
            thread_depth,
        } => {
            let mut fields = vec![field("solid", emit_node(solid))];
            if let Some(face) = target_face {
                fields.push(field("face", emit_topo(face)));
            }
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis, NEG_Z);
            fields.push(field("standard", fastener_name(*standard)));
            fields.push(field("designation", format_string(designation)));
            if let Some(class) = clearance_class {
                fields.push(field("clearance", format_string(class)));
            }
            if let Some(depth) = emit_depth(depth) {
                fields.push(field("depth", depth));
            }
            if let Some(thread) = thread_depth {
                fields.push(field("thread_depth", emit_dim(thread)));
            }
            fields
        }
        FeatureSpec::Fillet {
            solid,
            edges,
            radius,
            end_radius,
        } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("edges", emit_topo_list(edges)),
                field("radius", emit_dim(radius)),
            ];
            push_dim(&mut fields, "end_radius", end_radius.as_ref());
            fields
        }
        FeatureSpec::Chamfer {
            solid,
            edges,
            distance,
            distance2,
            angle,
        } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("edges", emit_topo_list(edges)),
                field("distance", emit_dim(distance)),
            ];
            if let Some(distance2) = distance2 {
                fields.push(field("distance2", emit_dim(distance2)));
            }
            if let Some(angle) = angle {
                fields.push(field("angle", emit_dim(angle)));
            }
            fields
        }
        FeatureSpec::Shell {
            solid,
            open_faces,
            thickness,
            inward,
        } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("open_faces", emit_topo_list(open_faces)),
                field("thickness", emit_dim(thickness)),
            ];
            push_bool(&mut fields, "inward", *inward, true);
            fields
        }
        FeatureSpec::Draft {
            solid,
            faces,
            pull_direction,
            neutral_plane,
            angle,
        } => vec![
            field("solid", emit_node(solid)),
            field("faces", emit_topo_list(faces)),
            field("pull_direction", emit_vec3(pull_direction)),
            field("neutral_plane", emit_plane(neutral_plane)),
            field("angle", emit_dim(angle)),
        ],
        FeatureSpec::LinearPattern {
            solid,
            direction,
            count,
            spacing,
            second_direction,
            frame,
        } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("direction", emit_vec3(direction)),
                field("count", emit_int(count)),
                field("spacing", emit_dim(spacing)),
            ];
            if let Some(second) = second_direction {
                fields.push(field("second", emit_pattern_axis(second)));
            }
            if let Some(frame) = frame {
                fields.push(field("frame", emit_node(frame)));
            }
            fields
        }
        FeatureSpec::PolarPattern {
            solid,
            axis_origin_mm,
            axis_direction,
            count,
            total_angle,
            radius,
            start_angle,
            frame,
            axis_point,
        } => {
            let mut fields = vec![field("solid", emit_node(solid))];
            push_vec3(&mut fields, "axis_origin", axis_origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis_direction, Z_AXIS);
            fields.push(field("count", emit_int(count)));
            fields.push(field("angle", emit_dim(total_angle)));
            if let Some(radius) = radius {
                fields.push(field("radius", emit_dim(radius)));
            }
            if let Some(start_angle) = start_angle {
                fields.push(field("start_angle", emit_dim(start_angle)));
            }
            if let Some(frame) = frame {
                fields.push(field("frame", emit_node(frame)));
            }
            if let Some(axis_point) = axis_point {
                fields.push(field("axis_point", emit_node(axis_point)));
            }
            fields
        }
        FeatureSpec::Mirror {
            solid,
            plane,
            keep_original,
        } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("plane", emit_plane(plane)),
            ];
            push_bool(&mut fields, "keep_original", *keep_original, true);
            fields
        }
        FeatureSpec::Boolean {
            op: _,
            target,
            tools,
        } => vec![
            field("target", emit_node(target)),
            field("tools", emit_node_list(tools)),
        ],
        FeatureSpec::DirectFaceEdit { solid, face, edit } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("face", emit_topo(face)),
            ];
            match edit {
                DirectFaceEditOp::Offset { distance } => {
                    fields.push(field("offset", emit_dim(distance)));
                }
                DirectFaceEditOp::Move { delta_mm } => {
                    fields.push(field("move", emit_vec3(delta_mm)));
                }
                DirectFaceEditOp::DeleteAndHeal => {
                    fields.push(field("delete", "true"));
                }
            }
            fields
        }
        FeatureSpec::ImportStep {
            blob,
            path,
            scale,
            as_reference_only,
        } => {
            let mut fields = Vec::new();
            if let Some(blob) = blob {
                fields.push(field("blob", format_blob_ref(&blob.0)));
            }
            if let Some(path) = path {
                fields.push(field("path", format_string(path)));
            }
            if *scale != 1.0 {
                fields.push(field("scale", format_scalar(*scale)));
            }
            push_bool(&mut fields, "reference_only", *as_reference_only, false);
            fields
        }
        FeatureSpec::ComponentInstance {
            source,
            translation_mm,
            rotation_deg,
            grounded,
            placeholder_envelope,
            placeholder_note,
        } => {
            let mut fields = Vec::new();
            match source {
                cad_ir::ComponentSourceSpec::LocalNode { node_id } => {
                    fields.push(field("geometry", emit_node(node_id)));
                }
                cad_ir::ComponentSourceSpec::ExternalRef { ref_id } => {
                    fields.push(field(
                        "external_ref",
                        format!("@extref({})", format_string(&ref_id.0)),
                    ));
                }
            }
            push_vec3(&mut fields, "translation", translation_mm, ZERO);
            push_vec3(&mut fields, "rotation", rotation_deg, ZERO);
            push_bool(&mut fields, "grounded", *grounded, false);
            push_bool(
                &mut fields,
                "placeholder_envelope",
                *placeholder_envelope,
                false,
            );
            if let Some(note) = placeholder_note {
                fields.push(field("placeholder_note", format_string(note)));
            }
            fields
        }
        FeatureSpec::MateConstraint {
            left,
            right,
            left_ref,
            right_ref,
            mate_kind,
            flip,
        } => {
            let mut fields = vec![
                field("left", emit_node(left)),
                field("right", emit_node(right)),
                field("left_ref", emit_topo(left_ref)),
                field("right_ref", emit_topo(right_ref)),
                field("kind", emit_mate_kind(mate_kind)),
            ];
            push_bool(&mut fields, "flip", *flip, false);
            fields
        }
        FeatureSpec::TagTopology {
            solid,
            tag,
            targets,
        } => vec![
            field("solid", emit_node(solid)),
            field("tag", format_string(tag)),
            field("targets", emit_topo_list(targets)),
        ],
        FeatureSpec::DesignAssertion {
            target,
            assertion_id,
            kind,
        } => {
            let mut fields = Vec::new();
            if let Some(target) = target {
                fields.push(field("target", emit_node(target)));
            }
            fields.push(field("id", format_string(assertion_id)));
            fields.push(field("rule", emit_rule(kind)));
            fields
        }
        FeatureSpec::SpurGear {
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
            ..
        }
        | FeatureSpec::HelicalGear {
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
            ..
        } => {
            let mut fields = vec![
                field("module", emit_dim(module)),
                field("teeth", emit_int(teeth)),
                field("face_width", emit_dim(face_width)),
            ];
            if let FeatureSpec::HelicalGear { helix_angle, .. } = spec {
                fields.push(field("helix_angle", emit_dim(helix_angle)));
            }
            push_dim(&mut fields, "pressure_angle", pressure_angle.as_ref());
            if let Some(value) = profile_shift_x {
                fields.push(field("profile_shift_x", format_scalar(*value)));
            }
            push_dim(&mut fields, "backlash", backlash.as_ref());
            push_dim(&mut fields, "bore_diameter", bore_diameter.as_ref());
            push_bool(&mut fields, "keyway", *keyway, false);
            if let FeatureSpec::SpurGear {
                hub_diameter,
                hub_length,
                ..
            } = spec
            {
                push_dim(&mut fields, "hub_diameter", hub_diameter.as_ref());
                push_dim(&mut fields, "hub_length", hub_length.as_ref());
            }
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis, Z_AXIS);
            fields
        }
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
            let depth = emit_depth(depth).unwrap_or_else(|| "through_all".to_owned());
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("shaft_diameter", emit_dim(shaft_diameter)),
                field("depth", depth),
            ];
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis, NEG_Z);
            push_vec3(&mut fields, "key_direction", key_direction, X_AXIS);
            push_bool(&mut fields, "standard_din6885", *standard_din6885, true);
            push_dim(&mut fields, "custom_width", custom_width.as_ref());
            push_dim(&mut fields, "custom_depth", custom_depth.as_ref());
            fields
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
            let mut fields = vec![
                field("wire_diameter", emit_dim(wire_diameter)),
                field("mean_diameter", emit_dim(mean_diameter)),
                field("active_coils", format_scalar(*active_coils)),
                field("free_length", emit_dim(free_length)),
                field("end_style", format_string(end_style)),
            ];
            push_bool(&mut fields, "left_handed", *left_handed, false);
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis, Z_AXIS);
            fields
        }
        FeatureSpec::PrimitiveSphere { radius, origin_mm } => {
            let mut fields = vec![field("radius", emit_dim(radius))];
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            fields
        }
        FeatureSpec::PrimitiveTorus {
            major_radius,
            minor_radius,
            origin_mm,
            axis,
        } => {
            let mut fields = vec![
                field("major_radius", emit_dim(major_radius)),
                field("minor_radius", emit_dim(minor_radius)),
            ];
            push_vec3(&mut fields, "origin", origin_mm, ZERO);
            push_vec3(&mut fields, "axis", axis, Z_AXIS);
            fields
        }
        FeatureSpec::SplitBody {
            solid,
            plane,
            tool_solid,
            keep_positive,
        } => {
            let mut fields = vec![field("solid", emit_node(solid))];
            if let Some(plane) = plane {
                fields.push(field("plane", emit_plane(plane)));
            }
            if let Some(tool) = tool_solid {
                fields.push(field("tool_solid", emit_node(tool)));
            }
            push_bool(&mut fields, "keep_positive", *keep_positive, true);
            fields
        }
        FeatureSpec::SheetMetalBaseFlange {
            sketch,
            thickness,
            default_bend_radius,
            k_factor,
            relief,
        } => {
            let mut fields = vec![
                field("sketch", emit_node(sketch)),
                field("thickness", emit_dim(thickness)),
                field("default_bend_radius", emit_dim(default_bend_radius)),
            ];
            if let Some(k) = k_factor {
                fields.push(field("k_factor", format_scalar(*k)));
            }
            if relief != &SheetMetalReliefSpec::default() {
                fields.push(field("relief", emit_relief(relief)));
            }
            fields
        }
        FeatureSpec::SheetMetalEdgeFlange {
            solid,
            edge_ref,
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
        } => {
            let mut fields = vec![field("solid", emit_node(solid))];
            if let Some(edge) = edge_ref {
                fields.push(field("edge_ref", emit_topo(edge)));
            }
            fields.push(field("bend_line_start", emit_vec3(bend_line_start_mm)));
            fields.push(field("bend_line_end", emit_vec3(bend_line_end_mm)));
            fields.push(field("sheet_normal", emit_vec3(sheet_normal)));
            fields.push(field("outward_dir", emit_vec3(outward_dir)));
            if *bend_side != SheetMetalBendSide::Up {
                fields.push(field("bend_side", bend_side_name(*bend_side)));
            }
            if *bend_position != SheetMetalBendPosition::BendOutside {
                fields.push(field("bend_position", bend_position_name(*bend_position)));
            }
            fields.push(field("angle", emit_dim(angle)));
            fields.push(field("flange_length", emit_dim(flange_length)));
            if let Some(radius) = inner_radius {
                fields.push(field("inner_radius", emit_dim(radius)));
            }
            if let Some(k) = k_factor {
                fields.push(field("k_factor", format_scalar(*k)));
            }
            if let Some(offset) = start_offset {
                fields.push(field("start_offset", emit_dim(offset)));
            }
            if let Some(offset) = end_offset {
                fields.push(field("end_offset", emit_dim(offset)));
            }
            if let Some(relief) = relief {
                fields.push(field("relief", emit_relief(relief)));
            }
            if !holes.is_empty() {
                let items = holes.iter().map(emit_flange_hole).collect::<Vec<_>>();
                fields.push(field("holes", render_lines(&items)));
            }
            if let Some(pts) = profile_2d {
                let items = pts.iter().map(emit_vec2).collect::<Vec<_>>();
                fields.push(field("profile_2d", render_inline(&items)));
            }
            fields
        }
        FeatureSpec::SheetMetalCurl {
            solid,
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
        } => {
            let mut fields = vec![
                field("solid", emit_node(solid)),
                field("edge_start", emit_vec3(edge_start_mm)),
                field("edge_end", emit_vec3(edge_end_mm)),
                field("sheet_normal", emit_vec3(sheet_normal)),
                field("outward_dir", emit_vec3(outward_dir)),
            ];
            if *bend_side != SheetMetalBendSide::Up {
                fields.push(field("bend_side", bend_side_name(*bend_side)));
            }
            fields.push(field("inner_radius", emit_dim(inner_radius)));
            fields.push(field("sweep_angle", emit_dim(sweep_angle)));
            if let Some(lead_in) = lead_in {
                fields.push(field("lead_in", emit_dim(lead_in)));
            }
            push_bool(&mut fields, "symmetric_u_crimp", *symmetric_u_crimp, false);
            if let Some(k) = k_factor {
                fields.push(field("k_factor", format_scalar(*k)));
            }
            if let Some(relief) = relief {
                fields.push(field("relief", emit_relief(relief)));
            }
            fields
        }
    }
}

fn push_dim(fields: &mut Vec<Field>, key: &'static str, value: Option<&DimInput>) {
    if let Some(value) = value {
        fields.push(field(key, emit_dim(value)));
    }
}

fn push_bool(fields: &mut Vec<Field>, key: &'static str, value: bool, default: bool) {
    if value != default {
        fields.push(field(key, if value { "true" } else { "false" }));
    }
}

fn push_vec3(fields: &mut Vec<Field>, key: &'static str, value: &[f64; 3], default: [f64; 3]) {
    if value != &default {
        fields.push(field(key, emit_vec3(value)));
    }
}

fn emit_dim(dim: &DimInput) -> String {
    match dim {
        DimInput::Literal(quantity) => format_quantity(*quantity),
        DimInput::Param { param_id } => format!("param({})", format_binding(&param_id.0)),
        DimInput::NodeOutput { node_id, port } => emit_output(node_id, port),
    }
}

fn emit_int(value: &IntInput) -> String {
    match value {
        IntInput::Literal { value } => value.to_string(),
        IntInput::Param { param_id } => format!("param({})", format_binding(&param_id.0)),
        IntInput::NodeOutput { node_id, port } => emit_output(node_id, port),
    }
}

fn emit_output(node_id: &cad_ir::NodeId, port: &str) -> String {
    if port == OUTPUT_PORT {
        format_node_ref(&node_id.0)
    } else {
        format!(
            "out({}, {})",
            format_binding(&node_id.0),
            format_string(port)
        )
    }
}

fn emit_node(node_id: &cad_ir::NodeId) -> String {
    format_node_ref(&node_id.0)
}

fn emit_vec3(value: &[f64; 3]) -> String {
    format!(
        "vec3({}, {}, {})",
        format_f64(value[0]),
        format_f64(value[1]),
        format_f64(value[2])
    )
}

fn emit_vec2(value: &[f64; 2]) -> String {
    format!("vec2({}, {})", format_f64(value[0]), format_f64(value[1]))
}

fn emit_topo(expr: &str) -> String {
    format!("@topo({})", format_string(expr))
}

fn emit_id(id: &str) -> String {
    format_binding(id)
}

fn emit_topo_list(items: &[String]) -> String {
    render_inline(&items.iter().map(|item| emit_topo(item)).collect::<Vec<_>>())
}

fn emit_node_list(items: &[cad_ir::NodeId]) -> String {
    render_inline(&items.iter().map(emit_node).collect::<Vec<_>>())
}

fn render_inline(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

fn render_lines(items: &[String]) -> String {
    if items.is_empty() {
        return "[]".to_owned();
    }
    let mut out = String::from("[\n");
    for item in items {
        out.push_str("        ");
        out.push_str(item);
        out.push_str(",\n");
    }
    out.push_str("    ]");
    out
}

fn emit_number_list(values: &[f64]) -> String {
    render_inline(
        &values
            .iter()
            .copied()
            .map(format_scalar)
            .collect::<Vec<_>>(),
    )
}

fn emit_matrix(matrix: &[[f64; 4]; 4]) -> String {
    render_inline(&matrix.each_ref().map(|row| emit_number_list(row)))
}

fn emit_point3_input(point: &Point3Input) -> String {
    match point {
        Point3Input::Literal { position_mm } => emit_number_list(position_mm),
        Point3Input::DatumPoint { node_id } => format!("point_ref({})", emit_node(node_id)),
    }
}

fn emit_frame_definition(definition: &DatumFrameDef) -> String {
    match definition {
        DatumFrameDef::OriginNormalX {
            origin_mm,
            normal,
            x_axis,
        } => {
            let mut args = format!(
                "origin = {}, normal = {}",
                emit_number_list(origin_mm),
                emit_number_list(normal)
            );
            if let Some(x_axis) = x_axis {
                args.push_str(&format!(", x_axis = {}", emit_number_list(x_axis)));
            }
            format!("origin_normal_x({args})")
        }
        DatumFrameDef::OriginXY {
            origin_mm,
            x_axis,
            y_hint,
        } => format!(
            "origin_xy(origin = {}, x_axis = {}, y_hint = {})",
            emit_number_list(origin_mm),
            emit_number_list(x_axis),
            emit_number_list(y_hint)
        ),
        DatumFrameDef::ThreePoints {
            origin_mm,
            x_point_mm,
            xy_point_mm,
        } => format!(
            "three_points(origin = {}, x_point = {}, xy_point = {})",
            emit_number_list(origin_mm),
            emit_number_list(x_point_mm),
            emit_number_list(xy_point_mm)
        ),
        DatumFrameDef::ThreePointRefs {
            origin,
            x_point,
            xy_point,
        } => format!(
            "three_point_refs(origin = {}, x_point = {}, xy_point = {})",
            emit_point3_input(origin),
            emit_point3_input(x_point),
            emit_point3_input(xy_point)
        ),
        DatumFrameDef::OnCurve {
            curve,
            parameter,
            up_hint,
        } => {
            let mut args = vec![format!("curve = {}", emit_node(curve))];
            if *parameter != 0.0 {
                args.push(format!("parameter = {}", format_scalar(*parameter)));
            }
            if let Some(up_hint) = up_hint {
                args.push(format!("up_hint = {}", emit_number_list(up_hint)));
            }
            format!("on_curve({})", args.join(", "))
        }
        DatumFrameDef::Pose {
            translation_mm,
            rotation_deg,
        } => format!(
            "pose(translation = {}, rotation = {})",
            emit_number_list(translation_mm),
            emit_number_list(rotation_deg)
        ),
        DatumFrameDef::FromMatrix { matrix } => {
            format!("from_matrix(rows = {})", emit_matrix(matrix))
        }
    }
}

fn emit_plane_definition(definition: &DatumPlaneDef) -> String {
    match definition {
        DatumPlaneDef::FromFrame {
            frame,
            plane,
            offset,
        } => {
            let mut args = vec![format!("frame = {}", emit_node(frame))];
            if *plane != cad_ir::DatumPlane::Xy {
                args.push(format!("plane = {}", format_string(datum_name(*plane))));
            }
            if let Some(offset) = offset {
                args.push(format!("offset = {}", emit_sketch_dim(offset)));
            }
            format!("from_frame({})", args.join(", "))
        }
        DatumPlaneDef::OffsetDatum { plane, offset } => format!(
            "offset_datum(plane = {}, offset = {})",
            format_string(datum_name(*plane)),
            emit_sketch_dim(offset)
        ),
        DatumPlaneDef::ThroughThreePoints {
            origin,
            x_point,
            xy_point,
        } => format!(
            "through_three_points(origin = {}, x_point = {}, xy_point = {})",
            emit_point3_input(origin),
            emit_point3_input(x_point),
            emit_point3_input(xy_point)
        ),
        DatumPlaneDef::NormalToCurve {
            curve,
            parameter,
            up_hint,
        } => {
            let mut args = vec![format!("curve = {}", emit_node(curve))];
            if *parameter != 0.0 {
                args.push(format!("parameter = {}", format_scalar(*parameter)));
            }
            if let Some(up_hint) = up_hint {
                args.push(format!("up_hint = {}", emit_number_list(up_hint)));
            }
            format!("normal_to_curve({})", args.join(", "))
        }
    }
}

fn emit_curve_definition(definition: &Curve3DDef) -> String {
    match definition {
        Curve3DDef::SplineInterpolate {
            points,
            closed,
            start_tangent,
            end_tangent,
            samples_per_span,
        } => {
            let pts = render_inline(&points.iter().map(emit_point3_input).collect::<Vec<_>>());
            let mut text = format!("spline_interpolate(points = {pts}");
            push_call_flag(&mut text, "closed", *closed);
            if let Some(tangent) = start_tangent {
                text.push_str(&format!(", start_tangent = {}", emit_number_list(tangent)));
            }
            if let Some(tangent) = end_tangent {
                text.push_str(&format!(", end_tangent = {}", emit_number_list(tangent)));
            }
            if let Some(samples) = samples_per_span {
                text.push_str(&format!(", samples_per_span = {samples}"));
            }
            text.push(')');
            text
        }
        Curve3DDef::Polyline { points, closed } => {
            let pts = render_inline(&points.iter().map(emit_point3_input).collect::<Vec<_>>());
            let mut text = format!("polyline(points = {pts}");
            push_call_flag(&mut text, "closed", *closed);
            text.push(')');
            text
        }
        Curve3DDef::Helix {
            radius,
            pitch,
            turns,
            origin_mm,
            left_handed,
            samples_per_turn,
        } => {
            let mut text = format!(
                "helix(radius = {}, pitch = {}, turns = {}",
                emit_dim(radius),
                emit_dim(pitch),
                format_scalar(*turns)
            );
            if origin_mm != &ZERO {
                text.push_str(&format!(", origin = {}", emit_number_list(origin_mm)));
            }
            push_call_flag(&mut text, "left_handed", *left_handed);
            if let Some(samples) = samples_per_turn {
                text.push_str(&format!(", samples_per_turn = {samples}"));
            }
            text.push(')');
            text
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
            let expressions = emit_curve_expressions(t_param, t_min, t_max, x_expr, y_expr);
            let mut text = format!(
                "parametric_curve({expressions}, z_expr = {}",
                format_string(z_expr)
            );
            push_curve_sampling(&mut text, *closed, *chord_tolerance_mm, *max_samples);
            text.push(')');
            text
        }
    }
}

fn emit_curve_expressions(
    t_param: &str,
    t_min: &str,
    t_max: &str,
    x_expr: &str,
    y_expr: &str,
) -> String {
    format!(
        "t_param = {}, t_min = {}, t_max = {}, x_expr = {}, y_expr = {}",
        format_string(t_param),
        format_string(t_min),
        format_string(t_max),
        format_string(x_expr),
        format_string(y_expr),
    )
}

fn push_curve_sampling(
    text: &mut String,
    closed: bool,
    tolerance: Option<f64>,
    max_samples: Option<u32>,
) {
    push_call_flag(text, "closed", closed);
    if let Some(tolerance) = tolerance {
        text.push_str(&format!(
            ", chord_tolerance_mm = {}",
            format_scalar(tolerance)
        ));
    }
    if let Some(samples) = max_samples {
        text.push_str(&format!(", max_samples = {samples}"));
    }
}

fn emit_transform(transform: &TransformSpec) -> String {
    match transform {
        TransformSpec::TranslateRotate {
            translation_mm,
            rotation_deg,
        } => format!(
            "translate_rotate(translation = {}, rotation = {})",
            emit_number_list(translation_mm),
            emit_number_list(rotation_deg)
        ),
        TransformSpec::RotateAxis {
            axis_origin_mm,
            axis_direction,
            angle,
        } => format!(
            "rotate_axis(origin = {}, axis = {}, angle = {})",
            emit_number_list(axis_origin_mm),
            emit_number_list(axis_direction),
            emit_dim(angle)
        ),
        TransformSpec::Matrix { matrix } => format!("matrix(rows = {})", emit_matrix(matrix)),
        TransformSpec::FrameToFrame {
            from_frame,
            to_frame,
        } => match from_frame {
            Some(from) => format!(
                "frame_to_frame(from = {}, to = {})",
                emit_node(from),
                emit_node(to_frame)
            ),
            None => format!("frame_to_frame(to = {})", emit_node(to_frame)),
        },
    }
}

fn emit_plane(plane: &SketchPlaneSpec) -> String {
    match plane {
        SketchPlaneSpec::Datum { plane, offset } => match offset {
            Some(offset) => format!(
                "datum({}, offset = {})",
                datum_name(*plane),
                emit_sketch_dim(offset)
            ),
            None => format!("datum({})", datum_name(*plane)),
        },
        SketchPlaneSpec::FaceRef { face, offset } => match offset {
            Some(offset) => format!(
                "face({}, offset = {})",
                emit_topo(face),
                emit_sketch_dim(offset)
            ),
            None => format!("face({})", emit_topo(face)),
        },
        SketchPlaneSpec::FrameRef { frame, offset } => match offset {
            Some(offset) => format!(
                "frame({}, offset = {})",
                emit_node(frame),
                emit_sketch_dim(offset)
            ),
            None => format!("frame({})", emit_node(frame)),
        },
        SketchPlaneSpec::PlaneRef { plane, offset } => match offset {
            Some(offset) => format!(
                "plane({}, offset = {})",
                emit_node(plane),
                emit_sketch_dim(offset)
            ),
            None => format!("plane({})", emit_node(plane)),
        },
        SketchPlaneSpec::Custom {
            origin_mm,
            normal,
            x_axis,
        } => {
            let mut text = format!(
                "custom(origin = {}, normal = {}",
                emit_vec3(origin_mm),
                emit_vec3(normal)
            );
            if let Some(x_axis) = x_axis {
                text.push_str(", x_axis = ");
                text.push_str(&emit_vec3(x_axis));
            }
            text.push(')');
            text
        }
    }
}

fn emit_sketch_dim(value: &SketchDimValue) -> String {
    match value {
        SketchDimValue::Literal(quantity) => format_quantity(*quantity),
        SketchDimValue::Driven(value) => emit_sketch_dim(value),
        SketchDimValue::Param { param_id } => format!("param({})", format_binding(&param_id.0)),
    }
}

fn emit_entity(entity: &SketchEntity2D) -> String {
    match entity {
        SketchEntity2D::Point {
            id,
            position_mm,
            fixed,
            construction,
        } => {
            let mut text = format!("point({}, at = {}", emit_id(id), emit_vec2(position_mm));
            push_call_flag(&mut text, "fixed", *fixed);
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::Line {
            id,
            start_mm,
            end_mm,
            construction,
        } => {
            let mut text = format!(
                "line({}, start = {}, end = {}",
                emit_id(id),
                emit_vec2(start_mm),
                emit_vec2(end_mm)
            );
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::Arc {
            id,
            center_mm,
            start_mm,
            end_mm,
            ccw,
            construction,
        } => {
            let mut text = format!(
                "arc({}, center = {}, start = {}, end = {}",
                emit_id(id),
                emit_vec2(center_mm),
                emit_vec2(start_mm),
                emit_vec2(end_mm)
            );
            push_call_flag(&mut text, "ccw", *ccw);
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::Circle {
            id,
            center_mm,
            radius_mm,
            construction,
        } => {
            let mut text = format!(
                "circle({}, center = {}, radius = {}",
                emit_id(id),
                emit_vec2(center_mm),
                format_f64(*radius_mm)
            );
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::Rectangle {
            id,
            origin_mm,
            width_mm,
            height_mm,
            centered,
            construction,
        } => {
            let mut text = format!(
                "rectangle({}, origin = {}, width = {}, height = {}",
                emit_id(id),
                emit_vec2(origin_mm),
                format_f64(*width_mm),
                format_f64(*height_mm)
            );
            push_call_flag(&mut text, "centered", *centered);
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::SplineBlob {
            id,
            blob,
            closed,
            construction,
        } => {
            let mut text = format!(
                "spline({}, blob = {}",
                emit_id(id),
                format_blob_ref(&blob.0)
            );
            push_call_flag(&mut text, "closed", *closed);
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::Ellipse {
            id,
            center_mm,
            rx_mm,
            ry_mm,
            rotation_deg,
            start_angle_deg,
            end_angle_deg,
            segments,
            construction,
        } => {
            let mut text = format!(
                "ellipse({}, center = {}, rx = {}, ry = {}",
                emit_id(id),
                emit_vec2(center_mm),
                emit_ellipse_radius(*rx_mm),
                emit_ellipse_radius(*ry_mm)
            );
            if *rotation_deg != 0.0 {
                text.push_str(&format!(", rotation = {}", format_scalar(*rotation_deg)));
            }
            if let Some(angle) = start_angle_deg {
                text.push_str(&format!(", start_angle = {}", format_scalar(*angle)));
            }
            if let Some(angle) = end_angle_deg {
                text.push_str(&format!(", end_angle = {}", format_scalar(*angle)));
            }
            if let Some(segments) = segments {
                text.push_str(&format!(", segments = {segments}"));
            }
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::Spline {
            id,
            control_points_mm,
            closed,
            segments_per_span,
            construction,
        } => {
            let pts = render_inline(
                &control_points_mm
                    .iter()
                    .map(emit_vec2)
                    .collect::<Vec<_>>(),
            );
            let mut text = format!("spline({}, points = {pts}", emit_id(id));
            if let Some(segs) = segments_per_span {
                text.push_str(&format!(", segments = {segs}"));
            }
            push_call_flag(&mut text, "closed", *closed);
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
        SketchEntity2D::ParametricCurve {
            id,
            t_param,
            t_min,
            t_max,
            x_expr,
            y_expr,
            closed,
            chord_tolerance_mm,
            max_samples,
            construction,
        } => {
            let expressions = emit_curve_expressions(t_param, t_min, t_max, x_expr, y_expr);
            let mut text = format!("parametric_curve({}, {expressions}", emit_id(id));
            push_curve_sampling(&mut text, *closed, *chord_tolerance_mm, *max_samples);
            push_call_flag(&mut text, "construction", *construction);
            text.push(')');
            text
        }
    }
}

fn emit_ellipse_radius(radius: f64) -> String {
    let text = format_f64(radius);
    // Keep the original integer spelling when the feature parser can read it exactly.
    if radius >= (1_u64 << 53) as f64
        && !text
            .parse::<i64>()
            .is_ok_and(|value| value == radius as i64 && value as f64 == radius)
    {
        return format_scalar(radius);
    }
    text
}

fn emit_sketch_pattern(pattern: &SketchPattern2D) -> String {
    let sources =
        |ids: &[String]| render_inline(&ids.iter().map(|id| emit_id(id)).collect::<Vec<_>>());
    match pattern {
        SketchPattern2D::Polar {
            id,
            source_entity_ids,
            center_mm,
            count,
            total_angle,
            include_end,
            join_into_closed_loop,
        } => {
            let mut text = format!(
                "polar({}, sources = {}, center = {}, count = {}, total_angle = {}",
                emit_id(id),
                sources(source_entity_ids),
                emit_vec2(center_mm),
                emit_int(count),
                emit_sketch_dim(total_angle),
            );
            push_call_flag(&mut text, "include_end", *include_end);
            push_call_flag(&mut text, "join_into_closed_loop", *join_into_closed_loop);
            text.push(')');
            text
        }
        SketchPattern2D::Linear {
            id,
            source_entity_ids,
            direction,
            count,
            spacing,
            second_direction,
        } => {
            let mut text = format!(
                "linear({}, sources = {}, direction = {}, count = {}, spacing = {}",
                emit_id(id),
                sources(source_entity_ids),
                emit_vec2(direction),
                emit_int(count),
                emit_sketch_dim(spacing),
            );
            if let Some(axis) = second_direction {
                text.push_str(&format!(
                    ", second_direction = axis(direction = {}, count = {}, spacing = {})",
                    emit_vec2(&axis.direction),
                    emit_int(&axis.count),
                    emit_sketch_dim(&axis.spacing),
                ));
            }
            text.push(')');
            text
        }
    }
}

fn push_call_flag(text: &mut String, key: &str, value: bool) {
    if value {
        text.push_str(", ");
        text.push_str(key);
        text.push_str(" = true");
    }
}

fn emit_profile(profile: &cad_ir::SketchProfileLoop) -> String {
    let ids = profile
        .entity_ids
        .iter()
        .map(|id| emit_id(id))
        .collect::<Vec<_>>()
        .join(", ");
    if profile.is_outer {
        format!(
            "loop({}, entities = [{ids}], outer = true)",
            emit_id(&profile.id)
        )
    } else {
        format!("loop({}, entities = [{ids}])", emit_id(&profile.id))
    }
}

fn emit_point_ref(point: &SketchPointRef) -> String {
    match point.anchor {
        SketchAnchor::Point => format!("point({})", emit_id(&point.entity_id)),
        other => format!(
            "anchor({}, {})",
            emit_id(&point.entity_id),
            anchor_name(other)
        ),
    }
}

fn emit_constraint(constraint: &SketchConstraint2D) -> String {
    match constraint {
        SketchConstraint2D::Coincident { name, a, b } => format!(
            "coincident({}a = {}, b = {})",
            name_prefix(name),
            emit_point_ref(a),
            emit_point_ref(b)
        ),
        SketchConstraint2D::PointOnLine { name, point, line } => format!(
            "point_on_line({}point = {}, line = {})",
            name_prefix(name),
            emit_point_ref(point),
            emit_id(line)
        ),
        SketchConstraint2D::PointOnCircle {
            name,
            point,
            circle,
        } => format!(
            "point_on_circle({}point = {}, circle = {})",
            name_prefix(name),
            emit_point_ref(point),
            emit_id(circle)
        ),
        SketchConstraint2D::Horizontal { name, entity }
        | SketchConstraint2D::Vertical { name, entity } => {
            let kind = match constraint {
                SketchConstraint2D::Horizontal { .. } => "horizontal",
                _ => "vertical",
            };
            format!("{kind}({}entity = {})", name_prefix(name), emit_id(entity))
        }
        SketchConstraint2D::Parallel { name, a, b }
        | SketchConstraint2D::Collinear { name, a, b }
        | SketchConstraint2D::Perpendicular { name, a, b }
        | SketchConstraint2D::Concentric { name, a, b }
        | SketchConstraint2D::Equal { name, a, b } => {
            let kind = match constraint {
                SketchConstraint2D::Parallel { .. } => "parallel",
                SketchConstraint2D::Collinear { .. } => "collinear",
                SketchConstraint2D::Perpendicular { .. } => "perpendicular",
                SketchConstraint2D::Concentric { .. } => "concentric",
                _ => "equal",
            };
            format!(
                "{kind}({}a = {}, b = {})",
                name_prefix(name),
                emit_id(a),
                emit_id(b)
            )
        }
        SketchConstraint2D::Tangent { name, a, b, at } => {
            let at = at.as_ref().map_or_else(String::new, |point| {
                format!(", at = {}", emit_point_ref(point))
            });
            format!(
                "tangent({}a = {}, b = {}{at})",
                name_prefix(name),
                emit_id(a),
                emit_id(b)
            )
        }
        SketchConstraint2D::Symmetric {
            name,
            a,
            b,
            axis_line,
        } => format!(
            "symmetric({}a = {}, b = {}, axis = {})",
            name_prefix(name),
            emit_point_ref(a),
            emit_point_ref(b),
            emit_id(axis_line)
        ),
        SketchConstraint2D::Distance {
            name,
            a,
            b,
            value,
        } => format!(
            "distance({}a = {}, b = {}, value = {}{})",
            name_prefix(name),
            emit_point_ref(a),
            emit_point_ref(b),
            emit_sketch_dim(value),
            driven_suffix(value.is_driven())
        ),
        SketchConstraint2D::Radius {
            name,
            entity,
            value,
        }
        | SketchConstraint2D::Diameter {
            name,
            entity,
            value,
        } => {
            let kind = match constraint {
                SketchConstraint2D::Radius { .. } => "radius",
                _ => "diameter",
            };
            format!(
                "{kind}({}entity = {}, value = {}{})",
                name_prefix(name),
                emit_id(entity),
                emit_sketch_dim(value),
                driven_suffix(value.is_driven())
            )
        }
        SketchConstraint2D::Angle {
            name,
            a,
            b,
            value,
        } => format!(
            "angle({}a = {}, b = {}, value = {}{})",
            name_prefix(name),
            emit_id(a),
            emit_id(b),
            emit_sketch_dim(value),
            driven_suffix(value.is_driven())
        ),
    }
}

fn driven_suffix(driven: bool) -> &'static str {
    if driven { ", driven = true" } else { "" }
}

fn name_prefix(name: &Option<String>) -> String {
    match name {
        Some(name) => format!("name = {}, ", format_string(name)),
        None => String::new(),
    }
}

fn emit_depth(depth: &HoleDepthSpec) -> Option<String> {
    match depth {
        HoleDepthSpec::ThroughAll => None,
        HoleDepthSpec::Blind { depth } => Some(format!("blind({})", emit_dim(depth))),
    }
}

fn emit_hole_profile(profile: &HoleProfileSpec) -> Option<String> {
    match profile {
        HoleProfileSpec::Simple => None,
        HoleProfileSpec::Counterbore {
            bore_diameter,
            bore_depth,
        } => Some(format!(
            "counterbore(diameter = {}, depth = {})",
            emit_dim(bore_diameter),
            emit_dim(bore_depth)
        )),
        HoleProfileSpec::Countersink {
            sink_diameter,
            sink_angle,
        } => Some(format!(
            "countersink(diameter = {}, angle = {})",
            emit_dim(sink_diameter),
            emit_dim(sink_angle)
        )),
    }
}

fn emit_pattern_axis(axis: &LinearPatternAxisSpec) -> String {
    format!(
        "axis(direction = {}, count = {}, spacing = {})",
        emit_vec3(&axis.direction),
        emit_int(&axis.count),
        emit_dim(&axis.spacing)
    )
}

fn emit_sweep_path(path: &SweepPathSpec) -> String {
    match path {
        SweepPathSpec::Sketch { node_id } => emit_node(node_id),
        SweepPathSpec::Curve3D { node_id } => format!("curve({})", emit_node(node_id)),
        SweepPathSpec::Polyline { points_mm } => render_inline(
            &points_mm
                .iter()
                .map(|point| emit_vec3(point))
                .collect::<Vec<_>>(),
        ),
    }
}

fn emit_mate_kind(kind: &MateKindSpec) -> String {
    match kind {
        MateKindSpec::Coincident => "coincident".to_owned(),
        MateKindSpec::Concentric => "concentric".to_owned(),
        MateKindSpec::Parallel => "parallel".to_owned(),
        MateKindSpec::Perpendicular => "perpendicular".to_owned(),
        MateKindSpec::Distance { value } => format!("distance({})", emit_dim(value)),
        MateKindSpec::Angle { value } => format!("angle({})", emit_dim(value)),
        MateKindSpec::Gear { ratio } => format!("gear({})", format_scalar(*ratio)),
    }
}

fn emit_rule(kind: &DesignAssertionKind) -> String {
    match kind {
        DesignAssertionKind::VolumeBounds { min_mm3, max_mm3 } => {
            let mut parts = Vec::new();
            if let Some(min) = min_mm3 {
                parts.push(format!("min = {}", format_scalar(*min)));
            }
            if let Some(max) = max_mm3 {
                parts.push(format!("max = {}", format_scalar(*max)));
            }
            format!("volume({})", parts.join(", "))
        }
        DesignAssertionKind::MinWallThickness { min } => format!("min_wall({})", emit_dim(min)),
        DesignAssertionKind::BooleanCondition { condition } => {
            format!("condition({})", emit_node(condition))
        }
        DesignAssertionKind::Custom { expression, params } => {
            if params.is_empty() {
                format!("custom({})", format_string(expression))
            } else {
                let pairs = params
                    .iter()
                    .map(|(key, value)| format!("{} = {}", format_key(key), format_string(value)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "custom({}, params = {{ {pairs} }})",
                    format_string(expression)
                )
            }
        }
    }
}

fn datum_name(plane: cad_ir::DatumPlane) -> &'static str {
    match plane {
        cad_ir::DatumPlane::Xy => "xy",
        cad_ir::DatumPlane::Xz => "xz",
        cad_ir::DatumPlane::Yz => "yz",
    }
}

fn anchor_name(anchor: SketchAnchor) -> &'static str {
    match anchor {
        SketchAnchor::Point => "point",
        SketchAnchor::Start => "start",
        SketchAnchor::End => "end",
        SketchAnchor::Center => "center",
        SketchAnchor::Midpoint => "midpoint",
    }
}

fn body_op_name(op: FeatureBodyOp) -> &'static str {
    match op {
        FeatureBodyOp::NewBody => "new_body",
        FeatureBodyOp::Join => "join",
        FeatureBodyOp::Cut => "cut",
        FeatureBodyOp::Intersect => "intersect",
    }
}

fn fastener_name(standard: cad_ir::FastenerHoleStandard) -> &'static str {
    match standard {
        cad_ir::FastenerHoleStandard::Iso4762Counterbore => "iso4762_counterbore",
        cad_ir::FastenerHoleStandard::Iso10642Countersink => "iso10642_countersink",
        cad_ir::FastenerHoleStandard::MetricTapDrill => "metric_tap_drill",
        cad_ir::FastenerHoleStandard::MetricClearance => "metric_clearance",
    }
}

fn bend_side_name(side: SheetMetalBendSide) -> &'static str {
    match side {
        SheetMetalBendSide::Up => "up",
        SheetMetalBendSide::Down => "down",
    }
}

fn bend_position_name(pos: SheetMetalBendPosition) -> &'static str {
    match pos {
        SheetMetalBendPosition::BendOutside => "bend_outside",
        SheetMetalBendPosition::MaterialInside => "material_inside",
        SheetMetalBendPosition::MaterialOutside => "material_outside",
    }
}

fn relief_kind_name(kind: SheetMetalReliefKind) -> &'static str {
    match kind {
        SheetMetalReliefKind::None => "none",
        SheetMetalReliefKind::Rectangular => "rectangular",
        SheetMetalReliefKind::Obround => "obround",
    }
}

fn emit_relief(relief: &SheetMetalReliefSpec) -> String {
    let mut args = vec![format!("kind = {}", relief_kind_name(relief.kind))];
    if let Some(width) = relief.width_mm {
        args.push(format!("width = {}", format_scalar(width)));
    }
    if let Some(depth) = relief.depth_mm {
        args.push(format!("depth = {}", format_scalar(depth)));
    }
    format!("relief({})", args.join(", "))
}

fn emit_flange_hole(hole: &FlangeHoleSpec) -> String {
    let mut text = format!(
        "flange_hole(u = {}, v = {}, diameter = {}",
        format_scalar(hole.u_along_edge_mm),
        format_scalar(hole.v_from_bend_mm),
        format_scalar(hole.diameter_mm),
    );
    if let Some(slot_length) = hole.slot_length_mm {
        text.push_str(&format!(", slot_length = {}", format_scalar(slot_length)));
    }
    push_call_flag(&mut text, "slot_axis_along_edge", hole.slot_axis_along_edge);
    text.push(')');
    text
}
