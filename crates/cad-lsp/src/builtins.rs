use crate::CompletionItem;

struct Builtin {
    name: &'static str,
    signature: &'static str,
}
impl Builtin {
    fn completion(&self) -> CompletionItem {
        CompletionItem {
            label: self.name.into(),
            kind: if self.name == "assembly" || self.name == "part" {
                "keyword"
            } else if self.name.contains("::") {
                "namespace"
            } else {
                "operator"
            },
            detail: self.signature.into(),
            insert_text: if self.name == "assembly" || self.name == "part" {
                self.name.into()
            } else {
                format!("{}(", self.name)
            },
        }
    }
}

macro_rules! builtins {
    ($($name:literal => $signature:literal),* $(,)?) => {
        const OPERATORS: &[Builtin] = &[$(Builtin { name: $name, signature: $signature }),*];
    };
}

builtins! {
    "part" => " Name(params) -> Solid { ... }",
    "assembly" => " Name(params) -> Assembly { ... }",
    "box" => "(size: Length[3], origin?: Length[3]) -> Solid",
    "cylinder" => "(d: Length, h: Length, origin?: Length[3], axis?: Direction) -> Solid",
    "sketch" => "(plane: Plane) { ... } -> Sketch2D",
    "datum_point" => " { position: f64[3], parent_frame?: Frame } -> Point3",
    "datum_frame" => " { definition: DatumFrameDef, parent_frame?: Frame } -> Frame",
    "datum_plane" => " { definition: DatumPlaneDef } -> Plane",
    "curve_3d" => " { definition: Curve3DDef, parent_frame?: Frame } -> Curve3D",
    "point_ref" => "(node_id: Point3) -> Point3Input",
    "plane" => "(node_id: Plane, offset?: Length) -> Plane",
    "curve" => "(node_id: Curve3D) -> SweepPath",
    "three_point_refs" => "(origin: Point3Input, x_point: Point3Input, xy_point: Point3Input) -> DatumFrameDef",
    "on_curve" => "(curve: Curve3D, parameter?: f64, up_hint?: f64[3]) -> DatumFrameDef",
    "extrude" => "(h: Length) -> Solid",
    "extrude_symmetric" => "(thickness: Length) -> Solid",
    "revolve" => "(angle?: Angle, axis?: Direction) -> Solid",
    "sweep" => "(profile: Sketch2D, path: Length[3][]) -> Solid",
    "loft" => "(sections: Sketch2D[], height?: Length, offsets?: Length[]) -> Solid",
    "point" => "(x: Length, y: Length) -> SketchPoint",
    "line" => "(from: SketchPoint, to: SketchPoint) -> SketchEntity",
    "arc" => "(from: SketchPoint, to: SketchPoint) -> SketchEntity",
    "circle" => "(center: Length[2], d: Length) -> SketchEntity",
    "ellipse" => "(rx: Length, ry: Length, center?: Length[2], segments?: u32) -> SketchEntity",
    "profile::ellipse" => "(rx: Length, ry: Length, center?: Length[2], segments?: u32, plane?: Plane) -> Sketch2D",
    "spline" => "(points: Length[2][], closed?: Bool, segments_per_span?: u32) -> SketchEntity",
    "profile::spline" => "(points: Length[2][], closed?: Bool, segments_per_span?: u32, plane?: Plane) -> Sketch2D",
    "path::helix" => "(radius: Length, pitch: Length, turns?: f64, height?: Length, origin?: Length[3], segments_per_turn?: u32, left_handed?: Bool) -> Path3D",
    "path::spline3d" => "(points: Length[3][], segments_per_span?: u32) -> Path3D",
    "region::closed" => "(SketchEntity[]) -> Sketch2D",
    "region::path" => "(SketchEntity[]) -> Path",
    "translate" => "(solid: Solid, offset: Length[3], copy?: Bool) -> Solid",
    "rotate" => "(solid: Solid, axis: Direction, angle: Angle, origin?: Length[3], copy?: Bool) -> Solid",
    "transform" => "(solid: Solid, matrix: f64[16] | f64[4][4], copy?: Bool) | (solid: Solid, translation: Length[3], rotation: Angle[3], copy?: Bool) -> Solid",
    "sin" => "(angle: Angle | f64 in radians) -> f64",
    "cos" => "(angle: Angle | f64 in radians) -> f64",
    "tan" => "(angle: Angle | f64 in radians) -> f64",
    "atan2" => "(y: Number, x: Number of the same dimension) -> Angle",
    "dot" => "(a: Vector, b: Vector, at least one dimensionless) -> f64 | Length",
    "cross" => "(a: Vector, b: Vector, at least one dimensionless) -> f64[3] | Length[3]",
    "norm" => "(v: Vector) -> f64 | Length",
    "normalize" => "(v: Vector) -> Dimensionless vector",
    "dist" => "(a: Vector, b: Vector of the same dimension) -> f64 | Length",
    "rotate_vec" => "(v: Vector, axis: Direction, angle: Angle) -> f64[3] | Length[3]",
    "shell" => "(thickness: Length, open_faces?: FaceSet[]) -> Solid",
    "mirror" => "(plane: Plane, merge?: Bool) -> Solid",
    "fillet" => "(r: Length) -> Solid",
    "chamfer" => "(d: Length) -> Solid",
    "draft" => "Solid |> (faces?: FaceSet, pull_direction: Direction, neutral_plane: Plane, angle: Angle) -> Solid",
    "boolean::union" => "(items: Solid[]) -> Solid",
    "boolean::subtract" => "(tools: Solid[], preserve_exact_interfaces?: Bool) -> Solid",
    "boolean::intersect" => "Solid |> (tools: Solid[]) -> Solid",
    "hole::simple" => "(d: Length, depth: Length, origin?: Length[3]) -> Solid",
    "hole::counterbore" => "(d_through: Length, d_cbore: Length, depth_cbore: Length) -> Solid",
    "hole::tapped" => "(spec: String, depth: Length, origin?: Length[3]) -> Solid",
    "array::linear" => "(feature: Solid, count: u32, spacing: Length, axis?: Direction) -> Solid",
    "array::polar" => "(feature: Solid, count: u32, axis?: Direction) -> Solid",
    "component" => "(part: Solid, origin?: Length[3], rotation?: Angle[3]) -> Component",
    "mate::coaxial" => "(a: Component, b: Component, axis?: Direction) -> Bool",
    "mate::coincident" => "(a: Component, b: Component, offset?: Length) -> Bool",
    "import::step" => "(path: String, sha256?: String, deflection?: Length, component?: String, allow_open_shell?: Bool, heal?: Bool, sewing_tol?: Length) -> Solid",
    "import::mesh" => "(path: String, source_unit?: String, sha256?: String, cluster_analytic_faces?: Bool, allow_open_shell?: Bool) -> Solid",
    "tag::faces" => "(tag: String, faces?: FaceSet) -> Solid | FaceSet (matches pipe input)",
    "face::offset" => "Solid |> (faces: FaceSet, delta: Length) -> Solid; select one full cylindrical through-hole wall from the input solid. Positive delta grows the radius.",
    "face::move" => "Solid |> (faces: FaceSet, offset: [Length, Length, Length]) -> Solid; move a full cylindrical through-hole perpendicular to its axis.",
    "face::delete" => "Solid |> (faces: FaceSet) -> Solid; fill a full cylindrical through-hole on the input solid.",
    "pmi::datum" => "(label: String, flatness?: Length)",
    "pmi::flatness" => "(tol: Length)",
    "pmi::perpendicularity" => "(datum: String, tol: Length)",
    "pmi::thread" => "(spec: String)",
    "pmi::tolerance" => "(label: String, roughness?: String)",
    "pmi::roughness" => "(value?: Length | Scalar in µm, parameter?: String = Ra, process?: any | machined | unmachined, extra_note?: String)",
    "pmi::runout" => "(tol: Length, datum?: String, kind?: circular | total, datums?: String[], diameter_zone?: Bool, modifier?: rfs | mmc | lmc)",
    "pmi::concentricity" => "(tol: Length, datum?: String, datums?: String[], diameter_zone?: Bool, modifier?: rfs | mmc | lmc)",
    "pmi::parallelism" => "(tol: Length, datum?: String, datums?: String[], diameter_zone?: Bool, modifier?: rfs | mmc | lmc)",
    "pmi::symmetry" => "(tol: Length, datum?: String, datums?: String[], diameter_zone?: Bool, modifier?: rfs | mmc | lmc)",
    "pmi::position" => "(tol: Length, datum?: String, datums?: String[], diameter_zone?: Bool, modifier?: rfs | mmc | lmc)",
    "pmi::cylindricity" => "(tol: Length)",
    "pmi::circularity" => "(tol: Length)",
    "pmi::profile" => "(tol: Length, datum?: String, kind?: surface | line, datums?: String[], diameter_zone?: Bool, modifier?: rfs | mmc | lmc)",
    "pmi::weld" => "(weld_type: fillet | v_groove | bevel_groove | double_v_groove | plug | spot | seam, leg_size?: Length, pitch?: Length, angle?: Angle, root_gap?: Length, arrow_side?: Bool, both_sides?: Bool, all_around?: Bool, field_weld?: Bool, tail_note?: String)",
    "pmi::note" => "(text: String)",
    "force::distributed" => "(faces: FaceSet, dir: Direction, magnitude: Force) -> ForceLoad",
    "assert::physics" => "(target: Solid, fixed?: FaceSet[], loads?: ForceLoad[], min_safety_factor?: Scalar, material?: String) -> Bool",
    "assert::dfm_accessible" => "(target: Solid, axes?: Direction[], min_wall_thickness?: Length) -> Bool",
    "assert::bbox" => "(target: Solid, max_size: Length[3]) -> Bool",
    "assert::no_interference" => "(a: Solid | Component, b: Solid | Component, min_clearance: Length) -> Bool; requires exact OCCT solids. Use 0mm for overlap only.",
}

const DIMENSIONS: &[Builtin] = &[
    Builtin {
        name: "Length",
        signature: ": length (mm)",
    },
    Builtin {
        name: "Angle",
        signature: ": angle (deg)",
    },
    Builtin {
        name: "Force",
        signature: ": force (N)",
    },
    Builtin {
        name: "Pressure",
        signature: ": pressure (MPa)",
    },
    Builtin {
        name: "Area",
        signature: ": area (mm²)",
    },
    Builtin {
        name: "Volume",
        signature: ": volume (mm³)",
    },
];

pub(crate) fn builtin_completions(dimensions: bool) -> impl Iterator<Item = CompletionItem> {
    OPERATORS.iter().map(Builtin::completion).chain(
        DIMENSIONS
            .iter()
            .filter(move |_| dimensions)
            .map(|dim| CompletionItem {
                label: dim.name.into(),
                kind: "type",
                detail: dim.signature.trim_start_matches(": ").into(),
                insert_text: dim.name.into(),
            }),
    )
}

pub(crate) fn builtin_signature(name: &str) -> Option<&'static str> {
    OPERATORS
        .iter()
        .find(|op| op.name == name)
        .map(|op| op.signature)
}

pub(crate) fn dimension_description(name: &str) -> Option<&'static str> {
    DIMENSIONS
        .iter()
        .find(|dim| dim.name == name)
        .map(|dim| dim.signature)
}
