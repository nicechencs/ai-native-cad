# `aicad` — Official Python Generative SDK for AI-Native CAD

`aicad` is the official Python 3.12+ SDK for building canonical AI-Native CAD graphs, inspecting `.aicad` project containers (single-graph directory, Git-friendly sharded directory, ZIP archive, and SQLite), directly writing single-graph and sharded `.aicad` directories (`save_aicad_directory` / `save_aicad_sharded_directory`), and driving headless `cad-cli` sessions (including SQLite container mutations) with optimistic revision concurrency, preview branches, undo/redo, verification, and manufacturing artifact export.

## Installation

From the repository root:

```bash
python -m pip install -e "./packages/python-sdk[dev]"
```

To drive live `RuntimeSession` operations, build `cad-cli` or point `CAD_CLI_BIN` at a prebuilt binary:

```bash
cargo build -p cad-cli
export CAD_CLI_BIN="$PWD/target/debug/cad-cli"
```

## Unit Conventions

All physical quantities are strongly typed `Quantity` values that validate dimensional compatibility before serialization to `graph-ir.schema.json`:

| Dimension | Constructors | Canonical Internal Unit |
| :--- | :--- | :--- |
| `length` | `mm(v)`, `inch(v)`, `meter(v)` | `mm` |
| `angle` | `deg(v)`, `rad(v)` | `deg` |
| `force` | `newton(v)` | `N` |
| `pressure` | `mpa(v)` | `MPa` |
| `mass` | `kg(v)`, `g(v)` | `kg` |

Mixed compatible units (such as `mm(10) + inch(1)` or `kg(1) + g(250)`) convert automatically while preserving the left-hand display unit. Incompatible dimensions (such as `mm(10) + deg(90)`) raise `TypeError`.

## Minimal Runnable Example

### 1. Build and Save an `.aicad` Container

```python
from pathlib import Path
from aicad import AicadProject, GraphBuilder, inspect_aicad_container_metadata, mm

builder = GraphBuilder("mounting-plate")
builder.add_parameter("width", "length", mm(40.0))
builder.add_parameter("depth", "length", mm(30.0))
builder.add_parameter("thickness", "length", mm(10.0))
builder.add_node(
    "plate",
    "Mounting Plate",
    "primitive_box",
    {
        "width": mm(40.0),
        "depth": mm(30.0),
        "height": mm(10.0),
        "origin": {"type": "vec3", "value": [-20.0, -15.0, 0.0]},
    },
    "solid",
)
builder.set_outputs(["plate"])

project_dir = AicadProject("Mounting Plate", builder).save(Path("out/plate.aicad"))
meta = inspect_aicad_container_metadata(project_dir)
print(meta["project_name"], meta["node_count"])
```

### 2. Drive a Headless `RuntimeSession` via `cad-cli`

```python
from pathlib import Path
from aicad import CliError, RuntimeSession, SemanticModelBuilder, mm

workspace = Path(".").resolve()
model = SemanticModelBuilder()
model.upsert_parameter("width", mm(40.0))
model.create_box("BasePlate", mm(40.0), mm(30.0), mm(10.0))

with RuntimeSession("work/plate.aicad", workspace=workspace, timeout=120.0) as session:
    outcome = session.apply(model.commands)
    print("revision:", outcome["revision"])

    session.open_candidate()
    session.apply_candidate([
        {
            "command": "upsert_parameter",
            "args": {
                "name": "width",
                "ir_type": "length",
                "value": {"type": "quantity", "value": mm(50.0).to_json()},
            },
        }
    ])
    diff = session.diff_branch()
    session.commit_preview()
    report = session.verify()
    export = session.export_artifacts("step", "out/plate.step")
    print(report["report"]["overall_status"], export["resolved_path"])
```

By default, `RuntimeSession(..., use_daemon=True)` reuses a persistent `cad-cli daemon` JSON-RPC process pool per workspace (automatically falling back to one-shot `cad-cli` invocations on unsupported methods or when `AICAD_NO_DAEMON=1` is set; call `close_daemon_pool()` on shutdown if explicit cleanup is needed outside a `with` block).

### 2b. Mechanical Components & Parametric Sketch Features / 机械特征与参数化草图

```python
from aicad import SemanticModelBuilder, ellipse_entity, extrude_depth_through_all

model = SemanticModelBuilder()
gear = model.create_spur_gear("Gear", module=2, teeth=24, face_width=8)
bore = model.create_keyway_bore("Keyed bore", gear, shaft_diameter=10, origin_mm=(0, 0, 8))
sketch = model.create_sketch("Oval cut", entities=[ellipse_entity("oval", (15, 0), 3, 2)])
model.extrude_sketch("Cut through gear", sketch, distance=8, depth_spec=extrude_depth_through_all(),
                     operation="cut", target=bore)
```

The SDK also supports `create_helical_gear`, `create_helical_spring`, `create_primitive_sphere`, `create_primitive_torus`, and `split_body`. For sketches, use `parametric_curve_entity` for formula curves and `polar_sketch_pattern` or `linear_sketch_pattern` with `create_sketch(patterns=...)` for repetition. Use `create_parametric_curve_3d` for spatial formula curves and `fillet_edges(end_radius=...)` for a variable radius. `extrude_sketch` requires `distance` even when `depth_spec` controls the termination.

SDK 也支持斜齿轮、螺旋弹簧、球体、圆环体和实体分割。草图可用 `parametric_curve_entity` 表达公式曲线，并通过 `patterns` 添加极轴或线性阵列。空间公式曲线用 `create_parametric_curve_3d` 创建，变半径圆角通过 `fillet_edges(end_radius=...)` 指定。使用 `depth_spec` 控制挤出终点时，仍需传入 `distance`。

### 3. Standard Aluminum Extrusion Profiles, Sheet Metal, `.xlsx` Catalogs & 2D Raster/DXF/SVG Import

```python
from aicad import (
    EngineeringDocument,
    apply_profile_adjustments_to_project,
    batch_adjust_aicad_projects,
    build_profile_adjustment_commands,
    cross_section_image_to_svg,
    detect_cross_section_roi,
    estimate_profile_linear_mass_kg_per_m,
    extract_xlsx_profile_catalog,
    extrusion_profile_commands,
    list_extrusion_profiles,
    load_dxf_sketch_commands,
    load_image_profile_commands,
    load_svg_sketch_commands,
    lookup_extrusion_profile,
    parametric_extrusion_profile_commands,
    profile_end_tap_hole_commands,
    profile_miter_cut_commands,
    profile_wrench_access_hole_commands,
    vectorize_cross_section_image,
    verify_profile_fidelity,
)

# `extrusion_profile_commands` defaults to `parametric=False` (literal sketch values);
# pass `parametric=True` or use `parametric_extrusion_profile_commands` to bind
# `extrude_length`, fixed-center `bore_diameter` constraints, and custom dimensions:
cmds_2020 = extrusion_profile_commands("FL-4040R", length_mm=300.0)
cmds_param = parametric_extrusion_profile_commands("4040", length_mm=500.0, wall_thickness_mm=3.2)
mass_kg_m = estimate_profile_linear_mass_kg_per_m("FL-4040R")
cmds_tap = profile_end_tap_hole_commands("2020", "body_id", length_mm=300.0, thread_size="M5")
cmds_dxf = load_dxf_sketch_commands("section.dxf", extrude_mm=120.0)
cmds_svg = load_svg_sketch_commands("section.svg", extrude_mm=120.0)  # supports <path d="M/L/H/V/Z">

# Native sheet-metal & assembly placeholder builders on SemanticModelBuilder (also exposed via EngineeringDocument):
# - create_sheet_metal_base_flange(...)
# - add_sheet_metal_flange(..., bend_position="material_inside" | "bend_outside" | "material_outside", profile_2d=...)
# - add_sheet_metal_curl(...)
# - insert_component(..., placeholder_envelope=True, placeholder_note="...")

# Extract cross-section images from an .xlsx workbook (OOXML drawings + WPS DISPIMG),
# auto-crop composite sheets, fit arcs/circles, and verify silhouette IoU + linear mass:
rows = extract_xlsx_profile_catalog("profiles_catalog.xlsx", output_image_dir="out/images")
roi = detect_cross_section_roi(rows[0].image_bytes)
vec = vectorize_cross_section_image(rows[0].image_bytes, width_mm=80.0, height_mm=40.0, crop_box=roi)
report = verify_profile_fidelity(vec, reference_image=rows[0].image_bytes, expected_linear_mass_kg_per_m=mass_kg_m)
cmds_img = vec.to_commands(extrude_mm=150.0, parametric=True)

# Batch-adjust existing .aicad projects (both parametric & static sections): e.g. +1000 mm length & -1.5 mm all-hole diameters:
apply_profile_adjustments_to_project("work/profile.aicad", length_delta_mm=1000.0, hole_diameter_delta_mm=-1.5)
batch_adjust_aicad_projects(["work/row_001.aicad", "work/row_002.aicad"], length_delta_mm=1000.0, hole_diameter_delta_mm=-1.5)
```

Structured CLI failures raise `CliError` with `.code`, `.payload`, `.recovery_hints`, `.returncode`, `.stdout`, and `.stderr`.
