# CAD-DSL (`.kcl`) Language & Operator Reference

[简体中文](../zh/cad-dsl-reference.md) | **English** | [Docs Index](../README.md)

CAD-DSL (`.kcl`) is a declarative modeling language for parametric mechanical parts and assemblies. It works both as readable, Git-friendly source code and as a 1:1 lossless view of `.aicad` project graphs.

---

## 1. Three Core Rules

1. **Always terminates**: No arbitrary loops, reflection, or external network/file I/O. Every valid `.kcl` file evaluates deterministically.
2. **Unit-safe math**: Built-in `Length` (`mm`, `cm`, `m`, `in`), `Angle` (`deg`, `rad`), `Force` (`N`, `kN`), and `Pressure` (`Pa`, `MPa`, `GPa`) types (`.kcl 2.0` graph views also support `um`/`ft`, `Mass` `g`/`kg`, and `Density` `kg_m3`). Mixing incompatible units (e.g., `10mm + 5deg`) fails at compile time with `E102_UNIT_MISMATCH`.
3. **Unambiguous face/edge selection**: Whenever an operator needs a single face or edge and more than one candidate matches, compilation stops with `E201_AMBIGUOUS_TOPOLOGY` until you break ties with `.max_by(...)`, `.min_by(...)`, or `.then_by(...)`.

---

## 2. Example & Coordinate System

```kcl
@unit(length = "mm", angle = "deg", force = "N")
@material("Al-6061-T6")
@manufacturing(method = "CNC_3AXIS_MILLING", min_tool_radius = 2.0mm)

part Plate(
    width: Length = 80.0mm,
    depth: Length = 40.0mm,
    thickness: Length = 10.0mm,
    bore_d: Length = 16.0mm @pmi::tolerance("H7", roughness = "Ra1.6")
) -> Solid {
    let base = box(size = [width, depth, thickness], origin = [-width / 2.0, -depth / 2.0, 0.0mm])
        |> fillet(r = 4.0mm)
    let bore = cylinder(d = bore_d, h = thickness + 2.0mm, origin = [0.0mm, 0.0mm, -1.0mm], exact_brep = true)
        |> tag::cylindrical_faces("center_bore")
    let final_part = base |> boolean::subtract(tools = [bore], preserve_exact_interfaces = true)
    assert::bbox(target = final_part, max_size = [90.0mm, 50.0mm, 15.0mm])
    return final_part
}

assembly StackedPlates() -> Assembly {
    let base = component(part = Plate, origin = [0mm, 0mm, 0mm])
    let cap = component(part = Plate(width = 60mm), origin = [0mm, 0mm, 10mm], rotation = [0deg, 0deg, 0deg])
    mate::coaxial(a = base, b = cap, axis = Z_AXIS)
    mate::coincident(a = base, b = cap, offset = 0mm)
    return [base, cap]
}
```

### Coordinate System & Constants
- **Right-handed, Z-up** frame; internal base units are `mm` and `deg`.
- Directions: `+X`, `-X`, `+Y`, `-Y`, `+Z`, `-Z`; axes: `X_AXIS`, `Y_AXIS`, `Z_AXIS`.
- Datum planes: `XY_PLANE` (`Z=0`), `XZ_PLANE` (`Y=0`), `YZ_PLANE` (`X=0`).
- Pipeline `|>`: passes the left-hand geometry as the first argument to the next feature, tagger, or PMI check.

---

## 3. 2D Sketches & Constraints

Profiles for `extrude`, `revolve`, and `sweep` must close cleanly (`E204_OPEN_SKETCH_REGION` rejects open or self-intersecting loops). Sweep paths use `region::path([...])`:

| Category | Operators | Notes |
| :--- | :--- | :--- |
| **Sketch Block** | `sketch(plane = ...)` | Datum plane or uniquely selected planar face |
| **Entities** | `point`, `line`, `arc`, `circle`, `rectangle`, `ellipse`, `spline`, `parametric_curve` | 2D local sketch geometry (`ellipse` supports rotation & arc angles; `spline`/`parametric_curve` pass exact 2D NURBS to OCCT) |
| **Sketch Patterns** | `sketch_pattern` (`polar` / `linear`) | Solves seed constraints first, then rigid-transforms exact 2D segments (up to 256 copies, optional closed-loop chaining) |
| **Regions** | `region::closed([...])`, `region::path([...])` | Closed profile loop / open sweep trajectory |
| **Constraints** | `constraint::coincident`, `fixed`, `equal`, `horizontal`, `vertical`, `parallel`, `perpendicular`, `tangent`, `distance`, `radius` | Solved with anti-flip homotopy continuation and DOF reporting |

---

## 4. 3D Features, Holes, Booleans & Assemblies

| Category | Operators | Notes |
| :--- | :--- | :--- |
| **Primitives** | `box(size = [w, d, h], origin = [x, y, z])`<br>`cylinder(d = ..., h = ..., origin = [...], axis = Z_AXIS)`<br>`primitive_sphere(radius = ..., origin = [...])`<br>`primitive_torus(major_radius = ..., minor_radius = ..., origin = [...], axis = ...)` | `box` `origin` is its min corner; `cylinder` `origin` is its base center; supports native spheres and tori |
| **Sketch Solids** | `extrude(height = ..., depth_spec = ..., direction = +Z)`<br>`extrude_symmetric(thickness = ...)`<br>`revolve(axis = ..., angle = 360deg)` | `depth_spec` supports `blind`, `through_all`, `up_to_next`, `up_to_face`; auto-splits `> 179°` arcs and guards coplanar `Join` with thickness-bounded micro-overlap |
| **Sweep & Loft** | `sweep(profile = ..., path = ...)`<br>`loft(sections = [...], height = ...)` | Swept path or multi-section lofted solids |
| **Dress-Up & Split** | `fillet(r = ..., end_radius = ...)`, `chamfer(d = ..., d2 = ..., angle = ...)`<br>`draft(...)`, `shell(...)`, `mirror(...)`, `split_body(plane = ... \| tool_solid = ...)` | Supports variable fillets (`end_radius`), asymmetric chamfers, selective draft, shells, and plane/tool-solid splitting |
| **Engineering Primitives** | `spur_gear(...)`, `helical_gear(...)`<br>`keyway_bore(...)`, `helical_spring(...)` | ISO 53 / DIN 867 involute gears (exact 2D NURBS flanks), DIN 6885-A keyways, and DIN 2095 helical springs; L2 checks `MateKindSpec::Gear` mesh compatibility |
| **Holes** | `hole::simple(...)`, `hole::counterbore(...)`<br>`hole::tapped(spec = "M6x1.0-6H", depth = ..., ...)` | `hole::tapped` models the tap-drill bore with thread annotation (no physical helical threads); `cad-stdlib::electromech` also provides ISO 4161 flange nuts and ISO 8820 automotive fuses |
| **Patterns & Booleans** | `array::linear(...)`, `array::polar(...)`<br>`boolean::union(...)`, `boolean::subtract(tools = [...], preserve_exact_interfaces = true)` | Preserves face provenance tags and inner loops across subtractions |
| **Assemblies** | `component(part = ..., origin = [...], rotation = [...])`<br>`component_instance { placeholder_envelope = true, placeholder_note = "..." }`<br>`mate::coaxial(...)`, `mate::coincident(...)` | Instantiates subparts with BOM metadata and mate checks; `placeholder_envelope` marks OEM/molded parts governed by 3D master data |

### Rigid Transforms (CAD-DSL v0.2)

- `body |> translate(offset = [10mm, 0mm, 0mm])` moves the solid by a three-component length vector.
- `body |> rotate(axis = Z_AXIS, angle = 90deg, origin = [10mm, 0mm, 0mm])` rotates around a nonzero, dimensionless axis. Omit `origin` to pivot at `[0mm, 0mm, 0mm]`.
- `body |> transform(translation = [10mm, 0mm, 0mm], rotation = [0deg, 0deg, 90deg])` combines translation and Euler rotation (`R = Rz Ry Rx`). For a matrix-defined rigid transform, use `transform(matrix = ...)` with a 4×4 homogeneous matrix and translation in millimetres.

All three calls also take `solid = body` as an input and lower directly to `NodeKind::Transform` for `GraphEvaluator`.

### Sheet Metal (`.kcl 2.0` Graph View)

Used inside `@ir_schema(1)` `.kcl 2.0` graph views (not inside CAD-DSL v0.2 `part { ... }` call expressions):
- `sheet_metal_base_flange { ... }`: creates the base sheet-metal plate.
- `sheet_metal_edge_flange { bend_position = material_inside, profile_2d = [...], ... }`: supports `bend_outside` / `material_inside` / `material_outside`, custom `profile_2d` contours, flange-on-flange secondary bends, rectangular/obround bend reliefs, and flange holes with exact concentric cylindrical bends (`R_in` / `R_in + T`).
- `sheet_metal_curl { ... }`: creates rolled hems / crimp barrels.
- **Unfolding**: Run `cad-cli project unfold --mode <auto|history|brep> [--k-factor <f>]` to export K-factor flat-pattern DXFs from parametric history or `.step`/`.brep` files.

### Spatial Features (`.kcl 2.0` Graph View)

- `datum_point { position = [x, y, z], parent_frame = fixture } -> Point3`: defines a point in `parent_frame` (or world coordinates if omitted).
- `datum_frame { definition = ..., parent_frame = fixture } -> Frame`: defines a right-handed frame, optionally nested under `parent_frame`.
- `datum_plane { definition = ... } -> Plane`: defines a spatial datum plane referenced via `plane(node_id)`.
- `curve_3d { definition = ..., parent_frame = fixture } -> Curve3D`: defines a parametric 3D curve (interpolated spline, polyline, or helix).
- `transform { solid = body, transform = ..., copy = true } -> Solid`: applies a rigid transform to `body` (`copy` defaults to `false`).
- `sweep { profile = sk, path = curve(pipe_axis), keep_normal = false, twist_angle = 45deg, end_scale = 0.5 } -> Solid`: sweeps along a sketch, `curve(node_id)`, or 3D polyline:
  - `keep_normal` semantics: `false` (default) uses a **Rotation Minimizing Frame (RMF)** so the cross-section stays perpendicular to the local curve tangent along the spine; `true` uses **fixed parallel orientation** (on OCCT, `BRepOffsetAPI_MakePipeShell::SetMode(gp_Ax2)`), keeping the starting section orientation parallel along non-reversing open or polyline paths (requires the path tangent not to reverse by >= 90 deg).
  - `twist_angle` (optional angle, default `0deg`, accepts `param(...)`) and `end_scale` (optional positive scalar, default `1.0`) apply linear twist and end scaling along open sweep paths.
- `loft_guided { sections = [sk1, sk2], guides = [guide_curve], closed = false, as_surface = false } -> Solid`: multi-section loft where `guides` accepts `curve_3d` or `sketch` nodes (1 centerline guide shifts and orients sections along the guide; 2+ rail guides modulate section position and cross-section scale).
- `revolve { sketch = sk, origin = [0, 0, 0], axis = [0, 0, 1], angle = 180deg, axis_frame = frame_a, axis_point = pt_a } -> Solid`: optional `axis_frame` (`datum_frame`) transforms local `origin`/`axis` into frame space, and optional `axis_point` (`datum_point`) snaps the axis origin to a datum point.
- `pattern_linear { solid = body, direction = [1, 0, 0], count = 3, spacing = 15mm, second = { direction = [0, 1, 0], count = 2, spacing = 10mm }, frame = frame_a } -> Solid`: optional `frame` (`datum_frame`) transforms `direction` and `second.direction` into frame space.
- `pattern_polar { solid = body, axis_origin = [0, 0, 0], axis = [0, 0, 1], count = 6, angle = 360deg, frame = frame_a, axis_point = pt_a } -> Solid`: optional `frame` (`datum_frame`) and `axis_point` (`datum_point`) transform the polar axis into frame space and snap the axis origin to a datum point.

| Field | Modes |
| :--- | :--- |
| `datum_frame.definition` | `origin_normal_x(origin = ..., normal = ..., x_axis = ...)` (`x_axis` optional)<br>`origin_xy(origin = ..., x_axis = ..., y_hint = ...)`<br>`three_points(origin = ..., x_point = ..., xy_point = ...)`<br>`three_point_refs(origin = ..., x_point = ..., xy_point = ...)` (accepts `point_ref(id)`)<br>`on_curve(curve = ..., parameter = 0.0, up_hint = ...)` (`parameter`, `up_hint` optional)<br>`pose(translation = ..., rotation = ...)`<br>`from_matrix(rows = ...)` |
| `datum_plane.definition` | `from_frame(frame = ..., plane = "xy"\|"xz"\|"yz", offset = ...)`<br>`offset_datum(plane = "xy"\|"xz"\|"yz", offset = ...)`<br>`through_three_points(origin = ..., x_point = ..., xy_point = ...)` (accepts `point_ref(id)`)<br>`normal_to_curve(curve = ..., parameter = 0.0, up_hint = ...)` |
| `curve_3d.definition` | `spline_interpolate(points = [...], closed = false, start_tangent = ..., end_tangent = ..., samples_per_span = ...)`<br>`polyline(points = [...], closed = false)`<br>`helix(radius = ..., pitch = ..., turns = ..., origin = ..., left_handed = false, samples_per_turn = ...)`<br>`parametric(t_min = ..., t_max = ..., x_expr = ..., y_expr = ..., z_expr = ..., closed = false)` |
| `transform.transform` | `translate_rotate(translation = ..., rotation = ...)`<br>`rotate_axis(origin = ..., axis = ..., angle = ...)`<br>`matrix(rows = ...)`<br>`frame_to_frame(from = ..., to = ...)` (omitting `from` starts at world) |

- 3D point inputs in `three_point_refs`, `through_three_points`, `spline_interpolate`, and `polyline` accept `[x, y, z]` literals or `point_ref(datum_point_id)`. Coordinates and translations are in `mm`, `rotation = [rx, ry, rz]` uses Euler angles in degrees (`R = Rz(rz) Ry(ry) Rx(rx)`), and `rows` is a 4×4 homogeneous matrix. `rotate_axis` angles and `helix` `radius`/`pitch` accept literals or `param(...)`.
- Use `frame(fixture, offset = 2mm)` or `plane(ref_plane, offset = 2mm)` (both support `offset = param(gap)`) for `plane` in `sketch_2d` / `mirror` or `neutral_plane` in `draft` to reference a frame's local XY plane or a `datum_plane` offset along its normal; use `path = curve(pipe_axis)` in `sweep` to follow a `curve_3d` node.

### Expression Builtins & Spatial Parameter Formulas

Use these builtins directly in CAD-DSL v0.2 expressions, such as `let rise = 10mm * sin(30deg)`. They are also available in `@formula("...")`.

- `sin(angle)`, `cos(angle)`, and `tan(angle)` return dimensionless values; inverse trig `asin(s)`, `acos(s)`, `atan(s)`, and `atan2(y, x)` return `Angle`; constants include `pi`/`PI` and `tau`/`TAU`.
- `pow(a, b)`, `exp(x)`, `ln(x)`, `floor(x)`, and `ceil(x)` require dimensionless scalars; `clamp(x, lo, hi)` requires matching physical dimensions and preserves that dimension; parametric curves evaluate through the zero-allocation dual-number `CompiledScalarExpr` VM.
- `dot(a, b)` and `cross(a, b)` compute the dot and cross products. At least one input must be dimensionless.
- `norm(v)` returns the vector magnitude, `normalize(v)` returns a unit vector from a nonzero vector, and `dist(a, b)` returns the distance between vectors with matching size and units.
- `rotate_vec(v, axis, angle)` rotates a vector around a nonzero, dimensionless 3D axis by an `Angle`. For example, `rotate_vec([1, 0, 0], Z_AXIS, 90deg)` turns `+X` into `+Y`.

In `@formula("...")`, `+` and `-` combine vectors of the same type (`Vec3Dir` for dimensionless vectors or `Vec3Length` for length vectors), while `*` and `/` scale by a scalar. Multiplying a dimensionless vector by a length yields a length vector, and dividing a length vector by a length yields a dimensionless vector.

---

## 5. Topology Selection, Sandboxed Imports & Assertions

### Topology Selection & Tagging
- Filters: `.faces()`, `.edges()`, `.planar()`, `.cylindrical()`, `.filter(normal = +Z, angle_tol = 1deg)`, `.tagged("...")`
- Tie-breakers: `.max_by(coord = Z)`, `.min_by(coord = Z)`, `.max_by(radius)`, `.min_by(radius)`, `.then_by(coord = X)`
- Tagging & PMI: `tag::faces(...)`, `tag::cylindrical_faces(...)`, `pmi::datum("A", flatness = 0.02mm)`, `pmi::perpendicularity(...)`

### 3D Product Manufacturing Information (PMI)

Use `|>` to attach an annotation to selected model geometry. A standalone `pmi::note` can record a general instruction without a geometry selection. These calls declare manufacturing requirements; they do not measure the finished part or prove it meets the tolerance.

Arguments with `?` are optional. The signatures list positional arguments in order, before the `;`. Named arguments use `name = value`.

| Signature | Meaning and defaults |
| :--- | :--- |
| `pmi::datum(label, flatness?)` | Marks one face as datum `label`, such as `"A"`. Optional `flatness` is a length. Use a selector that resolves to exactly one face. |
| `pmi::flatness(tol)` | Flatness tolerance. `tol` is a length. |
| `pmi::perpendicularity(datum, tol; datums?, diameter_zone?, modifier?)` | Perpendicularity tolerance. Pass `datum` and `tol` (length), or pass `tol` with a named `datums` list instead of `datum`. |
| `pmi::tolerance(label, roughness?)` | ISO fit code, such as `"H7"`. Optional `roughness` adds a surface-finish annotation, for example `"Ra1.6"` in µm. |
| `pmi::thread(spec)` | Thread callout string, such as `"M6x1"`. Does not create thread geometry. |
| `pmi::concentricity(tol, datum?; datums?, diameter_zone?, modifier?)` | Concentricity tolerance; see the shared tolerance options below. |
| `pmi::parallelism(tol, datum?; datums?, diameter_zone?, modifier?)` | Parallelism tolerance; see the shared tolerance options below. |
| `pmi::symmetry(tol, datum?; datums?, diameter_zone?, modifier?)` | Symmetry tolerance; see the shared tolerance options below. |
| `pmi::position(tol, datum?; datums?, diameter_zone?, modifier?)` | Position tolerance; see the shared tolerance options below. |
| `pmi::cylindricity(tol)` | Cylindricity tolerance. No datum is needed. |
| `pmi::circularity(tol)` | Circularity tolerance. No datum is needed. |
| `pmi::runout(tol, datum?; kind?, datums?, diameter_zone?, modifier?)` | `kind` is `"circular"` (default) or `"total"`. |
| `pmi::profile(tol, datum?; kind?, datums?, diameter_zone?, modifier?)` | `kind` is `"surface"` (default) or `"line"`. |
| `pmi::roughness(value?, parameter?; process?, extra_note?)` | `value` is a length, or a bare number in µm. `parameter` defaults to `"Ra"`. `process` defaults to `"machined"`; also accepts `"any"` or `"unmachined"`. Optional `extra_note` is text. |
| `pmi::weld(weld_type, leg_size?; pitch?, angle?, root_gap?, arrow_side?, both_sides?, all_around?, field_weld?, tail_note?)` | `weld_type` is `"fillet"`, `"v_groove"`, `"bevel_groove"`, `"double_v_groove"`, `"plug"`, `"spot"`, or `"seam"`. `leg_size`, `pitch`, and `root_gap` are lengths. `arrow_side` defaults to `true`; `both_sides`, `all_around`, and `field_weld` default to `false`. |
| `pmi::note(text)` | Free-form note. Does not require a selection. |

**Shared tolerance options:** `tol` is a length. Use one datum label (`datum = "A"`) or an ordered list (`datums = ["A", "B"]`), not both. `diameter_zone` defaults to `false`; `modifier` can be `"rfs"`, `"mmc"`, or `"lmc"`.

In an assembly, annotations declared on a part, including standalone part notes, are placed with each occurrence of that part. A standalone assembly note stays at the assembly level. In STEP AP242, different parts can each define a datum `A`. To reference a compound datum such as `A--B`, define both `A` and `B` on the part that owns the tolerance.

For example, given a solid named `body`:

```kcl
let face = body.faces().planar().max_by(coord = Z)
let rough = face |> pmi::roughness(1.6um, process = "machined")
let position = face |> pmi::position(0.02mm, datums = ["A", "B"], diameter_zone = true, modifier = "mmc")
let weld = body.edges() |> pmi::weld("fillet", 3mm, pitch = 10mm, all_around = true)
let note = pmi::note("Deburr all edges")
```

### Sandboxed External Imports
```kcl
let motor = import::step(
    path = "assets/nema17_mm.step",
    sha256 = "3627a7a9af6fa13d5a20f9e69271c8843d260089052489eb3f20942dabc45e59",
    heal = false
)
let scan = import::mesh(path = "assets/open_shell.stl", allow_open_shell = true)
```
- Paths must stay inside `--workspace-root` (`E502_UNSAFE_ASSET_PATH` blocks escapes and symlinks).
- `sha256` mismatches trigger `E503_ASSET_HASH_MISMATCH`; open shells fail with `E505_IMPORT_NON_MANIFOLD_OR_OPEN` unless `allow_open_shell = true` (preview/measurement only).
- History-free direct hole editing supports `face::offset`, `face::move`, and `face::delete` (each step returns a new solid that must be re-queried).

### Engineering Assertions
- `assert::bbox(target = ..., max_size = [x, y, z])`
- `assert::dfm_accessible(target = ..., axes = [+Z, -Z], min_wall_thickness = ...)`
- `assert::no_interference(...)`, `assert::physics(...)`

---

## 6. DFM Audits, Colored STEP & Drawing Diffs

- **Molding & Sheet-Metal DFM**: Checks minimum draft angles, thin walls/bosses, inaccessible undercuts, bend radii/reliefs, and hole-to-bend clearances, reporting `info` / `warning` / `error` findings.
- **Colored STEP AP242 Export**: `cad-cli project export-step-xcaf` exports assemblies via OCCT XCAF with per-part/face RGBA colors, materials, and PMI.
- **Multi-View Drawing Diff**: Classifies `front` / `top` / `right` / `iso` reference views, compares against 3D hidden-line projections (Chamfer/Hausdorff metrics, dimension audit, DFM badges), and displays results in the Studio 2D drawing panel.

See [examples/README.md](../../examples/README.md) for runnable `.kcl` parts and assemblies.
