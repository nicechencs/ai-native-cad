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
    "primitive_sphere" => "(radius: Length, origin?: Length[3]) -> Solid",
    "primitive_torus" => "(major_radius: Length, minor_radius: Length, origin?: Length[3], axis?: Direction) -> Solid",
    "spur_gear" => "(module: Length, teeth: u32, face_width: Length, pressure_angle?: Angle, profile_shift_x?: f64, backlash?: Length, bore_diameter?: Length, keyway?: Bool, hub_diameter?: Length, hub_length?: Length, origin?: Length[3], axis?: Direction) -> Solid",
    "helical_gear" => "(module: Length, teeth: u32, face_width: Length, helix_angle: Angle, pressure_angle?: Angle, profile_shift_x?: f64, backlash?: Length, bore_diameter?: Length, keyway?: Bool, origin?: Length[3], axis?: Direction) -> Solid",
    "keyway_bore" => "(solid: Solid, shaft_diameter: Length, depth: Length | HoleDepthSpec, origin?: Length[3], axis?: Direction, key_direction?: Direction, standard_din6885?: Bool, custom_width?: Length, custom_depth?: Length) -> Solid",
    "helical_spring" => "(wire_diameter: Length, mean_diameter: Length, active_coils: f64, free_length: Length, end_style?: String, left_handed?: Bool, origin?: Length[3], axis?: Direction) -> Solid",
    "split_body" => "(solid: Solid, plane?: Plane, tool_solid?: Solid, keep_positive?: Bool) -> Solid",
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
    "extrude" => "(h: Length, depth_spec?: ExtrudeDepthSpec) -> Solid",
    "blind" => "(distance: Length) -> ExtrudeDepthSpec | HoleDepthSpec",
    "through_all" => "() -> ExtrudeDepthSpec | HoleDepthSpec",
    "up_to_next" => "() -> ExtrudeDepthSpec",
    "up_to_face" => "(face: FaceSet) -> ExtrudeDepthSpec",
    "extrude_symmetric" => "(thickness: Length, depth_spec?: ExtrudeDepthSpec) -> Solid",
    "revolve" => "(angle?: Angle, axis?: Direction) -> Solid",
    "sweep" => "(profile: Sketch2D, path: Length[3][]) -> Solid",
    "loft" => "(sections: Sketch2D[], height?: Length, offsets?: Length[]) -> Solid",
    "point" => "(x: Length, y: Length) -> SketchPoint",
    "line" => "(from: SketchPoint, to: SketchPoint) -> SketchEntity",
    "arc" => "(from: SketchPoint, to: SketchPoint) -> SketchEntity",
    "circle" => "(center: Length[2], d: Length) -> SketchEntity",
    "ellipse" => "(rx: Length, ry: Length, center?: Length[2], rotation?: Angle, start_angle?: Angle, end_angle?: Angle, segments?: u32) -> SketchEntity",
    "profile::ellipse" => "(rx: Length, ry: Length, center?: Length[2], rotation?: Angle, start_angle?: Angle, end_angle?: Angle, segments?: u32, plane?: Plane) -> Sketch2D",
    "parametric_curve" => "(t_min: String, t_max: String, x_expr: String, y_expr: String, t_param?: String, closed?: Bool, chord_tolerance_mm?: Length | f64, max_samples?: u32, construction?: Bool) -> SketchEntity",
    "sketch_pattern" => "(kind: String, sources: SketchEntity[], count: u32, center?: Length[2], total_angle?: Angle, include_end?: Bool, join_into_closed_loop?: Bool, direction?: f64[2], spacing?: Length, second_direction?: SketchLinearPatternAxis2D) -> SketchPattern2D",
    "polar" => "(id: String, sources: String[], center: f64[2], count: u32, total_angle: Angle, include_end?: Bool, join_into_closed_loop?: Bool) -> SketchPattern2D",
    "linear" => "(id: String, sources: String[], direction: f64[2], count: u32, spacing: Length, second_direction?: SketchLinearPatternAxis2D) -> SketchPattern2D",
    "axis" => "(direction: f64[2], count: u32, spacing: Length) -> SketchLinearPatternAxis2D",
    "spline" => "(points: Length[2][], closed?: Bool, segments_per_span?: u32) -> SketchEntity",
    "profile::spline" => "(points: Length[2][], closed?: Bool, segments_per_span?: u32, plane?: Plane) -> Sketch2D",
    "path::helix" => "(radius: Length, pitch: Length, turns?: f64, height?: Length, origin?: Length[3], segments_per_turn?: u32, left_handed?: Bool) -> Path3D",
    "path::spline3d" => "(points: Length[3][], segments_per_span?: u32) -> Path3D",
    "path::parametric_curve" => "(t_min: String, t_max: String, x_expr: String, y_expr: String, z_expr: String, t_param?: String, closed?: Bool, chord_tolerance_mm?: Length | f64, max_samples?: u32, parent_frame?: Frame) -> Curve3D",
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
    "fillet" => "(r: Length, end_radius?: Length) -> Solid",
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

// The DSL names and units are shared by every locale.
const DIMENSIONS: &[(&str, [&str; 4], &str)] = &[
    ("Length", ["length", "长度", "長さ", "Länge"], "mm"),
    ("Angle", ["angle", "角度", "角度", "Winkel"], "deg"),
    ("Force", ["force", "力", "力", "Kraft"], "N"),
    ("Pressure", ["pressure", "压力", "圧力", "Druck"], "MPa"),
    ("Area", ["area", "面积", "面積", "Fläche"], "mm²"),
    ("Volume", ["volume", "体积", "体積", "Volumen"], "mm³"),
];

pub(crate) fn localized_text<'a>(locale: &str, [en, zh, ja, de]: [&'a str; 4]) -> &'a str {
    match cad_observe::i18n_catalog::normalize_locale(locale) {
        "zh-CN" => zh,
        "ja" => ja,
        "de" => de,
        _ => en,
    }
}

pub(crate) fn builtin_completions(
    dimensions: bool,
    locale: &str,
) -> impl Iterator<Item = CompletionItem> + '_ {
    OPERATORS.iter().map(Builtin::completion).chain(
        DIMENSIONS
            .iter()
            .filter(move |_| dimensions)
            .map(move |&(name, names, unit)| CompletionItem {
                label: name.into(),
                kind: "type",
                detail: format!("{} ({unit})", localized_text(locale, names)),
                insert_text: name.into(),
            }),
    )
}

pub(crate) fn builtin_signature(name: &str) -> Option<&'static str> {
    OPERATORS
        .iter()
        .find(|op| op.name == name)
        .map(|op| op.signature)
}

pub(crate) fn dimension_description(name: &str, locale: &str) -> Option<String> {
    let &(_, names, unit) = DIMENSIONS.iter().find(|&&(label, _, _)| label == name)?;
    Some(format!("{} ({unit})", localized_text(locale, names)))
}

pub(crate) fn builtin_summary(name: &str, signature: &str, locale: &str) -> String {
    let Some((syntax, documentation)) = signature.split_once("; ") else {
        return format!("{name}{signature}");
    };
    let translations = match name {
        "face::offset" => [
            documentation,
            "从输入实体中选择一个完整的圆柱通孔壁。正的 `delta` 值会增大半径。",
            "入力ソリッドの完全な円筒貫通穴の壁面を 1 つ選びます。`delta` が正の場合は半径が大きくなります。",
            "Wählt die vollständige zylindrische Wand einer Durchgangsbohrung im Eingabekörper. Ein positives `delta` vergrößert den Radius.",
        ],
        "face::move" => [
            documentation,
            "沿垂直于孔轴的方向移动一个完整的圆柱通孔。",
            "完全な円筒貫通穴を軸に垂直な方向へ移動します。",
            "Verschiebt eine vollständige zylindrische Durchgangsbohrung senkrecht zu ihrer Achse.",
        ],
        "face::delete" => [
            documentation,
            "填平输入实体中的一个完整圆柱通孔。",
            "入力ソリッドの完全な円筒貫通穴を埋めます。",
            "Füllt eine vollständige zylindrische Durchgangsbohrung im Eingabekörper.",
        ],
        "assert::no_interference" => [
            documentation,
            "需要精确的 OCCT 实体。仅检查是否重叠时使用 `0mm`。",
            "正確な OCCT ソリッドが必要です。重なりだけを確認するには `0mm` を指定します。",
            "Erfordert exakte OCCT-Volumenkörper. Mit `0mm` wird nur auf Überschneidung geprüft.",
        ],
        _ => return format!("{name}{signature}"),
    };
    if cad_observe::i18n_catalog::normalize_locale(locale) == "en" {
        format!("{name}{signature}")
    } else {
        format!("{name}{syntax}\n\n{}", localized_text(locale, translations))
    }
}

pub(crate) fn import_parameter_documentation(
    parameter: &cad_hir::ImportParameter,
    locale: &str,
) -> &'static str {
    let en = parameter.documentation;
    let translations = match parameter.name {
        "path" => [
            en,
            "相对于工作区根目录的资产路径。",
            "ワークスペースのルートからの相対アセットパス。",
            "Pfad zur Datei relativ zum Stammverzeichnis des Arbeitsbereichs.",
        ],
        "sha256" => [
            en,
            "资产文件的预期 SHA-256 十六进制摘要。",
            "アセットのバイト列に対する期待される SHA-256 ハッシュ（16 進数）。",
            "Erwarteter SHA-256-Hash der Datei als Hexadezimalwert.",
        ],
        "allow_open_shell" => [
            en,
            "允许预览开放壳体。布尔运算仍要求封闭实体。默认值为 `false`。",
            "開いたシェルのプレビューを許可します。ブーリアン演算には閉じたソリッドが必要です。既定値は `false` です。",
            "Erlaubt offene Schalen in der Vorschau. Boolesche Operationen erfordern geschlossene Volumenkörper. Standard: `false`.",
        ],
        "deflection" => [
            en,
            "视口三角剖分的弦高偏差。默认值为 `0.05mm`。",
            "ビューポートのテッセレーションに使う弦偏差。既定値は `0.05mm` です。",
            "Sehnenabweichung bei der Tessellierung für die 3D-Ansicht. Standard: `0.05mm`.",
        ],
        "component" => [
            en,
            "按名称或 ID 选择一个装配体组件。",
            "名前または ID でアセンブリ部品を 1 つ選択します。",
            "Wählt eine Baugruppenkomponente anhand ihres Namens oder ihrer ID aus.",
        ],
        "heal" => [
            en,
            "修复并缝合精确几何，随后合并位于同一曲面上的面。默认值为 `false`。",
            "正確な形状を修復して縫合し、同じ基底曲面上の面を結合します。既定値は `false` です。",
            "Repariert und vernäht die exakte Geometrie und fasst anschließend Flächen mit derselben Grundfläche zusammen. Standard: `false`.",
        ],
        "sewing_tol" => [
            en,
            "`heal` 为 `true` 时使用的正缝合公差。默认值为 `0.001mm`。",
            "`heal` が `true` のときに使う正の縫合公差。既定値は `0.001mm` です。",
            "Positive Nähtoleranz bei `heal = true`. Standard: `0.001mm`.",
        ],
        "source_unit" => [
            en,
            "源文件的长度单位。STL 和 OBJ 默认使用 `mm`，glTF 和 GLB 使用 `m`，3MF 使用文件中指定的单位。",
            "入力ファイルの長さ単位。STL と OBJ は `mm`、glTF と GLB は `m`、3MF はファイル内の単位が既定です。",
            "Längeneinheit der Quelldatei. STL und OBJ verwenden standardmäßig `mm`, glTF und GLB `m`, 3MF die in der Datei angegebene Einheit.",
        ],
        "cluster_analytic_faces" => [
            en,
            "对近似平面和圆柱面的区域进行分组。默认值为 `true`。",
            "平面や円筒面に近い領域をグループ化します。既定値は `true` です。",
            "Gruppiert näherungsweise ebene und zylindrische Flächen. Standard: `true`.",
        ],
        _ => return en,
    };
    localized_text(locale, translations)
}
