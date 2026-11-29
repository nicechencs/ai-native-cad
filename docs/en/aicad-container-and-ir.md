# `.aicad` Hybrid Container & Canonical Graph IR

[简体中文](../zh/aicad-container-and-ir.md) | **English** | [Docs Index](../README.md)

`.aicad` is AI-Native CAD's primary project format. It keeps unit-checked parameters, modeling steps, attachments, drawings, and edit history in one place while converting losslessly to and from human-readable `.kcl` code.

---

## 1. Why Not Plain `.kcl` Text Alone?

Plain `.kcl` files work cleanly for simple plates and brackets in Git, but full engineering workflows hit three limits with text alone:

1. **Large binary payloads belong outside source text**: NURBS control meshes, SubD cages, imported assets, and field data overwhelm both human readers and AI context windows.
2. **Engineering metadata grows orthogonally**: GD&T tolerances, material specs, design contracts, and associative 2D drawings attach cleanly to persistent face/edge IDs outside feature syntax.
3. **Transactional undo and multi-branch previews**: Interactive parameter drags, persistent undo/redo, and Best-of-N AI previews require fast incremental saves and node-level geometry caching.

`.aicad` stores the full project reliably and projects a 1:1 `.kcl` view whenever you want to read or edit code.

---

## 2. Storage Modes & Streaming Cache

`crates/cad-container` automatically detects the storage layout from file headers and directory metadata behind one unified API:

| Mode | Signature | When to Use |
| :--- | :--- | :--- |
| **Single-file SQLite** (save/pack default) | Header `SQLite format 3\0`, `application_id = 0x41494344` (`AICD`) | Everyday desktop/workbench modeling, default for `project save-document` and `project pack`; persists per-branch `oplog` undo and `redo` stacks across processes (cleared on forward mutations), instant preview branches, streaming Zstd blobs, and node caching; automatically switches from `WAL` to `DELETE` journal on SMB/NFS/UNC shares |
| **Unpacked / Sharded Directory** (`project init` default) | Folder with `manifest.json` and `graph.ir.json` (or `graphs/*.ir.json`) | Git version control, code review diffs, team collaboration, and repository samples (`examples/aicad-projects/`); stores a single-branch snapshot only (no non-active branches, `oplog`, or `redo` stacks) |
| **Streaming Render Pack (`.cadpack`)** | Header `CPK1` | Large-assembly multi-level meshes (HLOD 0/1/2), exact pick tables, virtual assembly trees, and interface digests |

### Unpacked `.aicad/` Directory Layout

```text
01_mounting_plate.aicad/
├── manifest.json              # Format version, document_kind (part|assembly), kernel fingerprint, KCL policy
├── graph.ir.json              # Deterministically ordered CanonicalGraph (or graphs/*.ir.json when sharded)
├── engineering.json           # DesignContract, materials, PMI/GD&T, and BOM metadata attached to TopoRefs
├── drawings/                  # Optional: associative 2D drawing definitions anchored to 3D TopoRefs
├── blobs/                     # Optional: content-addressed (SHA-256) external assets, splines, and fields
└── cache/                     # Safely purgeable / vacuumable acceleration cache
```

---

## 3. What Lives Inside the Feature Graph

Full JSON schemas are in [graph-ir.schema.json](../../schemas/graph-ir.schema.json) and [graph-patch.schema.json](../../schemas/graph-patch.schema.json):

1. **Unit-Checked Parameters & Formulas**: Supports `length` (`mm`/`m`/`in`/`um`/`cm`/`ft`), `angle` (`deg`/`rad`), `force` (`N`/`kN`), `pressure` (`MPa`/`Pa`), `mass` (`kg`/`g`), `density` (`kg/m³`), and scalars. Formulas evaluate in dependency order and reject cycles or unit mismatches.
2. **2D Sketches & Constraints**: Stores sketch planes, 2D entities (points, lines, arcs, circles, rectangles, ellipses, splines), and constraints, recording convergence and remaining degrees of freedom (DOF). Spline data supports both JSON arrays and the binary `SPLN` v1 blob format shared with the Python SDK.
3. **Typed 3D Feature Nodes**: Primitives, sketch extrusions/revolves/sweeps/lofts, standard/counterbore/tapped holes, fillets/chamfers/shells/drafts, native sheet metal (`SheetMetalBaseFlange`, `SheetMetalEdgeFlange`, `SheetMetalCurl`), `DirectFaceEdit`, surfaces/SubD/implicit fields, patterns/mirrors, booleans, imports, assembly mates, plus `Suppressed` and rollback states.
4. **Kernel-Agnostic Face/Edge References (`TopoRef`)**:
   - **`LineageTopoRef`**: Tracks creator nodes, splits/merges, and geometric fingerprints;
   - **`QueryTopoRef`**: Deterministic selectors (surface type, normal, bounding box, radius, tag) independent of OCCT's internal `TNaming`.
5. **Node-Level Cache**: Hashes each node's inputs, upstream keys, and kernel fingerprint so downstream edits or preview branches reuse unchanged upstream solids immediately.

### Spatial Datums, Planes & 3D Curves

- `datum_point` outputs `Point3` (`point3`) and `datum_frame` outputs a right-handed `Frame` (`frame`); either can nest under `parent_frame`. `DatumFrameDef` also supports `three_point_refs` (using `Point3Input` to reference `datum_point` nodes or literal coordinates) and `on_curve` (evaluated along a `curve_3d` at normalized `parameter ∈ [0, 1]` with optional `up_hint`).
- `DatumPlane` (`datum_plane`) outputs a `Plane` (`plane` IR type) via `from_frame`, `offset_datum`, `through_three_points` (`Point3Input`), or `normal_to_curve`. `SketchPlaneSpec::plane_ref` (alongside `frame_ref`) binds sketches, mirrors, or drafts to a `DatumPlane` node with an optional normal `offset`.
- `Curve3D` (`curve_3d`) outputs a `Curve3D` (`curve_3d` IR type) via `spline_interpolate` (supporting `Point3Input` `datum_point` refs), `polyline`, or `helix`, optionally in a `parent_frame`. `SweepPathSpec::curve_3d` lets `Sweep` follow a `Curve3D` node: `keep_normal = false` (default) uses a Rotation Minimizing Frame (RMF) keeping the section perpendicular to the local spine tangent, while `keep_normal = true` (`BRepOffsetAPI_MakePipeShell::SetMode(gp_Ax2)` on OCCT) maintains fixed parallel section orientation along non-reversing open/polyline paths (tangents must not reverse by >= 90°); open sweep paths also support optional `twist_angle` (default `0deg`) and `end_scale` (positive scalar, default `1.0`).
- `transform` applies a rigid transform to a solid; all spatial references above are tracked as graph dependencies (see [CAD-DSL Reference](cad-dsl-reference.md#spatial-features-kcl-20-graph-view)).
- **Extended `FeatureSpec` Fields & Port Contracts** (`crates/cad-ir/src/ports.rs`):

| `NodeKind` / `FeatureSpec` | Port / Field | IR Port Type / Rust Type | Purpose |
| :--- | :--- | :--- | :--- |
| `Sweep` (`FeatureSpec::Sweep`) | `twist_angle` / `end_scale` | `Angle` (`Option<DimInput>`) / `Option<f64>` | Linear twist angle and positive end scale on open sweep paths |
| `LoftGuided` (`FeatureSpec::Loft`) | `guides` | `List(&[Sketch, Curve3D])` (`Vec<NodeId>`) | 1 centerline guide or 2+ rail guides controlling loft pose & scale |
| `Revolve` (`FeatureSpec::Revolve`) | `axis_frame` / `axis_point` | `Frame` / `Point3` (`Option<NodeId>`) | Transforms revolve axis into frame space and snaps origin to point |
| `PatternLinear` (`FeatureSpec::LinearPattern`) | `frame` | `Frame` (`Option<NodeId>`) | Transforms `direction` and `second.direction` into frame space |
| `PatternPolar` (`FeatureSpec::PolarPattern`) | `frame` / `axis_point` | `Frame` / `Point3` (`Option<NodeId>`) | Binds polar pattern axis frame and datum origin point |

- In Python, `aicad.spatial` provides `CoordFrame3D`, `Mat4`, `Quat`, `Plane3D`, `Line3D`, `frame_plane(...)`, and `align_point_sets_rigid(src, dst)`. Calling MCP `cad_query_geometry(query="datum")` returns `datum_points`, `datum_frames`, `datum_planes`, `curves_3d`, and `curve_sample` (for `curve_id` + `parameter`).

---

## 4. Common Project CLI Commands

```sh
# 1. Create a directory or single-file SQLite project
cad-cli project init work/plate.aicad --name "Mounting Plate" --format directory
cad-cli project init work/plate_sql.aicad --name "Mounting Plate" --format sqlite

# 2. Inspect metadata and node counts (use --metadata-only to skip scanning large blobs)
cad-cli project inspect examples/aicad-projects/01_mounting_plate.aicad --json

# 3. Export the 1:1 .kcl 2.0 script view
cad-cli project emit-kcl examples/aicad-projects/01_mounting_plate.aicad

# 4. Pack/unpack active-branch snapshots (omits non-active branches, oplog, and redo stacks with a warning on unpack; keep SQLite `.aicad` for full history archival)
cad-cli project pack examples/aicad-projects/01_mounting_plate.aicad --out tmp_out/plate.aicad
cad-cli project unpack tmp_out/plate.aicad --out tmp_out/plate_unpacked.aicad

# 5. Bundle external references (requires --workspace-root) and reclaim unused space
cad-cli project pack-and-go tmp_out/plate.aicad --workspace-root . --out tmp_out/plate_bundle.aicad
cad-cli project vacuum tmp_out/plate.aicad
```

---

## 5. Syncing Feature Edits in Web Studio

In Web Studio under **Model Tree → Graph IR**, expand the workspace `.aicad` sync section and initialize a project. After editing a feature, click **Sync Patch** to save the latest change into the workspace container. If the local dev server temporarily disconnects, your edit stays in the page so you can retry once reconnected; verify anytime with `cad-cli project emit-kcl <project-path>`.

---

## Next Steps

- Learn the `.kcl` text language: [CAD-DSL (`.kcl`) Reference](cad-dsl-reference.md)
- Browse all CLI commands: [`cad-cli` Reference](cli-reference.md)
