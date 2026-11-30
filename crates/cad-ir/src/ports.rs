//! Built-in v1 port contracts. Literal options can be added by a kernel.
//! Dynamic library calls can also define their own connection ports.

use crate::{IrType, NodeKind};

pub(crate) enum InputType {
    Value(&'static [IrType]),
    List(&'static [IrType]),
    ValueOrList {
        value: &'static [IrType],
        item: &'static [IrType],
    },
}

const SOLID_INPUT: &[&str] = &["solid", "base", "target", "body"];
const LATTICE_DOMAIN_INPUT: &[&str] = &["solid", "domain", "base", "target", "body"];

pub(crate) fn required_inputs(kind: &NodeKind) -> &'static [&'static [&'static str]] {
    use NodeKind::*;

    match kind {
        Extrude | Revolve | SheetMetalBaseFlange => &[&["profile", "sketch"]],
        Sweep => &[&["profile", "sketch"], &["path"]],
        SubDFromBlob | FieldFromFeaBlob => &[&["blob"]],
        SubDToNurbs => &[&["subd"]],
        FieldSdf | SheetMetalEdgeFlange | SheetMetalCurl | Transform => &[SOLID_INPUT],
        ImplicitLatticeInfill => &[LATTICE_DOMAIN_INPUT, &["field", "lattice"]],
        _ => &[],
    }
}

pub(crate) fn output_types(kind: &NodeKind) -> Option<&'static [IrType]> {
    use IrType::*;

    Some(match kind {
        NodeKind::ParameterRef { .. } | NodeKind::StdLibCall | NodeKind::ImportAsset => {
            return None;
        }
        NodeKind::Sketch2D => &[Sketch],
        NodeKind::DatumPoint => &[Point3],
        NodeKind::DatumFrame => &[Frame],
        NodeKind::DatumPlane => &[Plane],
        NodeKind::Curve3D => &[Curve3D],
        NodeKind::LoftGuided | NodeKind::SubDToNurbs => &[Surface, Solid],
        NodeKind::SurfaceBoundary | NodeKind::SurfaceTrim => &[Surface],
        NodeKind::SubDFromBlob => &[SubD],
        NodeKind::FieldSdf | NodeKind::FieldTpms { .. } | NodeKind::FieldRamp => &[ScalarField],
        NodeKind::FieldFromFeaBlob => &[ScalarField, VectorField],
        NodeKind::AssemblyComponent => &[Component],
        NodeKind::AssemblyMate => &[Assembly],
        NodeKind::AssertGate => &[Bool],
        NodeKind::TagFaces => &[Solid, Surface],
        NodeKind::ImplicitSmoothBlend => &[Solid, ScalarField],
        NodeKind::PatternLinear | NodeKind::PatternPolar => &[Solid, Point3, Frame],
        NodeKind::PrimitiveBox
        | NodeKind::PrimitiveCylinder
        | NodeKind::Extrude
        | NodeKind::Revolve
        | NodeKind::Sweep
        | NodeKind::Shell
        | NodeKind::Fillet
        | NodeKind::Chamfer
        | NodeKind::Draft
        | NodeKind::Mirror
        | NodeKind::Transform
        | NodeKind::BooleanUnion
        | NodeKind::BooleanSubtract
        | NodeKind::BooleanIntersect
        | NodeKind::Hole
        | NodeKind::SheetMetalBaseFlange
        | NodeKind::SheetMetalEdgeFlange
        | NodeKind::SheetMetalCurl
        | NodeKind::DirectFaceEdit
        | NodeKind::SurfaceKnitToSolid
        | NodeKind::ImplicitLatticeInfill => &[Solid],
    })
}

pub(crate) fn input_type(kind: &NodeKind, port: &str) -> Option<InputType> {
    use InputType::{List, Value, ValueOrList};
    use IrType::*;
    use NodeKind::*;

    Some(match (kind, port) {
        (PrimitiveBox, "width" | "height" | "depth" | "length")
        | (PrimitiveCylinder, "radius" | "height" | "diameter")
        | (Extrude, "height" | "depth" | "distance" | "thickness")
        | (Shell, "thickness")
        | (Fillet, "radius" | "r")
        | (Chamfer, "distance" | "d" | "distance2")
        | (Hole, "diameter" | "depth" | "radius" | "bore_diameter" | "bore_depth" | "sink_diameter")
        | (PatternLinear, "spacing" | "step" | "second_spacing")
        | (PatternPolar, "radius")
        | (DirectFaceEdit, "offset")
        | (AssemblyMate, "distance")
        | (AssertGate, "min_wall_thickness" | "min_clearance")
        | (FieldTpms { .. }, "cell_size" | "period")
        | (ImplicitSmoothBlend, "radius")
        | (ImplicitLatticeInfill, "wall_thickness")
        | (SheetMetalBaseFlange, "thickness" | "default_bend_radius")
        | (
            SheetMetalEdgeFlange,
            "flange_length" | "inner_radius" | "start_offset" | "end_offset"
        )
        | (SheetMetalCurl, "inner_radius" | "lead_in")
        | (NodeKind::Curve3D, "radius" | "pitch") => Value(&[Length]),
        (
            FieldRamp,
            "start_mm" | "start" | "end_mm" | "end" | "min_val" | "min_value" | "min" | "max_val"
            | "max_value" | "max",
        )
        | (FieldFromFeaBlob, "min_thickness_mm" | "max_thickness_mm")
        | (SubDToNurbs, "thickness_mm" | "thickness")
        | (ImplicitLatticeInfill, "skin_thickness_mm") => Value(&[Length, Scalar, Int]),
        (FieldTpms { .. }, "period_mm") => Value(&[Length, Scalar, Int, Vec3Length, Vec3Dir]),
        (FieldTpms { .. }, "thickness_mm" | "thickness") => Value(&[Length, Scalar, Int, ScalarField]),
        (FieldTpms { .. }, "thickness_field") => Value(&[ScalarField]),
        (FieldFromFeaBlob, "min_stress_mpa" | "max_stress_mpa")
        | (AssertGate, "min_safety_factor")
        | (AssemblyMate, "weight") => Value(&[Scalar, Int]),
        (ImplicitLatticeInfill, "resolution") => ValueOrList {
            value: &[Int, Scalar],
            item: &[Int, Scalar],
        },
        (SubDFromBlob, "levels") => Value(&[Int, Scalar]),
        (AssemblyMate, "offset" | "target") => Value(&[Angle, Length, Scalar, Int]),
        (
            Revolve | Draft | PatternPolar | Chamfer | AssemblyMate | SheetMetalEdgeFlange
            | Transform,
            "angle",
        )
        | (SheetMetalCurl, "sweep_angle")
        | (Sweep, "twist_angle")
        | (PatternPolar, "start_angle")
        | (Hole, "sink_angle") => Value(&[Angle]),
        (PatternLinear, "count" | "second_count") | (PatternPolar, "count") => Value(&[Int]),
        (Extrude | Revolve | Sweep | SheetMetalBaseFlange, "profile" | "sketch") => Value(&[Sketch]),
        (Extrude | Revolve, "target") => Value(&[Solid]),
        (Sweep, "path") => ValueOrList {
            value: &[Sketch, IrType::Curve3D],
            item: &[Vec3Length],
        },
        (LoftGuided, "sections") => List(&[Sketch]),
        (LoftGuided, "guides") => List(&[Sketch, IrType::Curve3D]),
        (Extrude | PatternLinear | FieldRamp, "direction")
        | (PatternLinear, "second_direction")
        | (Draft, "pull_direction")
        | (Revolve | Hole | PatternPolar | PrimitiveCylinder, "axis")
        | (SheetMetalEdgeFlange | SheetMetalCurl, "sheet_normal" | "outward_dir") => Value(&[Vec3Dir]),
        (AssemblyComponent, "origin" | "rotation")
        | (AssemblyMate, "origin_a" | "origin_b") => Value(&[Vec3Length, Vec3Dir]),
        (AssemblyMate, "axis_a" | "axis_b") => Value(&[Vec3Dir, Vec3Length]),
        (PrimitiveBox | PrimitiveCylinder | Revolve | Hole | FieldRamp, "origin")
        | (PatternPolar, "axis_origin")
        | (SheetMetalEdgeFlange, "bend_line_start" | "bend_line_end")
        | (SheetMetalCurl, "edge_start" | "edge_end") => Value(&[Vec3Length]),
        (PatternLinear | PatternPolar, port) if SOLID_INPUT.contains(&port) => {
            Value(&[Solid, Point3, Frame])
        }
        (
            Shell
            | Fillet
            | Chamfer
            | Draft
            | Mirror
            | Transform
            | Hole
            | SheetMetalEdgeFlange
            | SheetMetalCurl
            | DirectFaceEdit
            | FieldSdf
            | ImplicitLatticeInfill,
            port,
        ) if SOLID_INPUT.contains(&port) => Value(&[Solid]),
        (ImplicitLatticeInfill, "domain") | (AssertGate, "solid") => Value(&[Solid]),
        (AssemblyComponent, "grounded") | (AssemblyMate, "anti_aligned") => Value(&[Bool]),
        (AssertGate, "material") | (AssemblyMate, "mate_kind") => Value(&[String]),
        (AssemblyMate, "a" | "b") => Value(&[Component]),
        (
            BooleanUnion | BooleanSubtract | BooleanIntersect,
            "left" | "right" | "base" | "target" | "tool" | "a" | "b",
        ) => Value(&[Solid]),
        (ImplicitSmoothBlend, "left" | "right" | "a" | "b") => Value(&[Solid, ScalarField]),
        (ImplicitSmoothBlend, "solids") => List(&[Solid, ScalarField]),
        (BooleanUnion | BooleanSubtract | BooleanIntersect, "solids" | "tools") => List(&[Solid]),
        (DatumPoint | DatumFrame | NodeKind::Curve3D, "parent_frame")
        | (DatumPlane, "frame")
        | (Sketch2D | Mirror | Draft, "plane_frame")
        | (Revolve, "axis_frame")
        | (PatternLinear | PatternPolar, "frame")
        | (Transform, "from_frame" | "to_frame") => Value(&[Frame]),
        (Revolve | PatternPolar, "axis_point") => Value(&[Point3]),
        (Sketch2D | Mirror | Draft, "plane_ref") => Value(&[Plane]),
        (DatumFrame | DatumPlane | NodeKind::Curve3D, "points") => List(&[Point3]),
        (DatumFrame | DatumPlane, "curve") => Value(&[IrType::Curve3D]),
        (Sketch2D, "anchors") => List(&[TopoRef, Solid, Surface]),
        (Sketch2D, "blobs") => List(&[BlobRef]),
        (Fillet | Chamfer, "edges")
        | (Shell, "open_faces")
        | (TagFaces | Draft, "faces") => List(&[TopoRef]),
        (DirectFaceEdit, "face") | (SheetMetalEdgeFlange, "edge_ref") => Value(&[TopoRef]),
        (SurfaceTrim | SurfaceKnitToSolid, "surface") => Value(&[Surface]),
        (SurfaceKnitToSolid, "surfaces") => List(&[Surface]),
        (SubDFromBlob | FieldFromFeaBlob | ImportAsset, "blob") => Value(&[BlobRef]),
        (SubDToNurbs, "subd") => Value(&[SubD]),
        (ImplicitLatticeInfill, "field" | "lattice") => Value(&[ScalarField]),
        (AssemblyComponent, "geometry") => Value(&[Solid, Surface, SubD, Assembly]),
        (AssemblyComponent, "external_ref") => Value(&[ExternalRef]),
        (AssemblyMate, "left" | "right") => Value(&[Component]),
        (TagFaces, "solid" | "surface" | "geometry") => Value(&[Solid, Surface]),
        (AssertGate, "condition") => Value(&[Bool]),
        (AssertGate, "target") => Value(&[Solid, Surface, Assembly, Component]),
        (AssertGate, "a" | "b") => Value(&[Solid, Component]),
        (AssertGate, "max_size" | "bbox_min" | "bbox_max") => Value(&[Vec3Length]),
        (AssertGate, "axes") => ValueOrList {
            value: &[Vec3Dir],
            item: &[Vec3Dir],
        },
        (AssertGate, "fixed" | "loads") => List(&[TopoRef, Force]),
        _ => return None,
    })
}
