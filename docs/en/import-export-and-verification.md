# Import/Export Capabilities & 5-Tier Verification

[简体中文](../zh/import-export-and-verification.md) | **English** | [Docs Index](../README.md)

Silent fallbacks break trust in engineering software. AI-Native CAD enforces explicit, machine-readable rules for kernel capabilities, format boundaries, and 5-tier L0–L4 verification verdicts.

---

## 1. Pure Rust vs. Native OCCT Kernel

| Capability | Default Pure Rust | Native OCCT (`--features occt-ffi`) |
| :--- | :--- | :--- |
| **Dependencies** | Zero C++ needed; compiles out of the box | Requires CMake + C++20 + OpenCASCADE 7.9+ shared libraries (LGPL-2.1 isolated) |
| **Plates, Holes, Patterns, Simple Booleans** | Supported for quick exploration and starter parts | **Authoritative exact B-Rep** (complex booleans, fillets, chamfers, shells, direct hole edits) |
| **Mesh Imports (`3MF / STL / OBJ / glTF / GLB`)** | Native pure-Rust support with manifold checks | Supported |
| **Exact B-Rep Imports (`STEP / IGES / BREP`)** | Unavailable (returns clear diagnostic requesting `occt-ffi`) | **Native support** (unit normalization, XCAF assemblies, optional healing) |
| **2D HLR Drawings & STEP Export** | Simplified projection / basic output (not certified) | **Exact OCCT hidden-line removal & authoritative STEP AP242 export** |
| **L4 STEP Round-Trip Verdict** | Honestly reports **`UNKNOWN`** | Re-imports exported STEP and checks volume/topology (**`PASS`** when valid) |

---

## 2. Supported Import Formats

### Formats & Unit Rules

| Format | Backend | Units & Rules |
| :--- | :---: | :--- |
| **3MF** | Default Rust | Resolves OPC relationships and normalizes source file units to `mm` |
| **STL / OBJ** | Default Rust | Defaults to `mm`; non-manifold/open meshes fail with `E505_IMPORT_NON_MANIFOLD_OR_OPEN` unless `allow_open_shell = true` (preview/measurement only) |
| **glTF (embedded) / GLB** | Default Rust | Defaults to `m` and normalizes to `mm` |
| **STEP / IGES / BREP** | `occt-ffi` | Detects source units (e.g., `in` → `25.4 mm`), preserves multi-part poses, IGES assemblies, and UTF-8/GBK names; recovers canonical analytic surfaces (Plane/Cylinder/Cone/Sphere/Torus); healing is off by default (`heal = true`, `sewing_tol`, or use `cad-cli repair`) |
| **Parasolid (`.x_t` / `.x_b`)** | External adapter | Commercial format unreadable by open-source OCCT; parses header metadata and returns `E504_UNSUPPORTED_IMPORT_FORMAT` suggesting STEP AP242 or IGES |
| **DXF / SVG (2D profiles)** | Default Rust | Imports closed 2D lines, arcs, circles, and SVG paths via `cad-cli project import-profile` with automatic outer/hole nesting; `occt-ffi` extrudes exact cylindrical faces |
| **Excel Catalogs & Images (`.xlsx` / PNG)** | Python SDK / Studio UI | Extracts workbook drawings & WPS images, crops multi-view sheets, fits circles/arcs/contours, and verifies linear mass; Studio UI offers an interactive 2D profile wizard |

**Size Limits & Safety Rules**:
- Browser uploads cap at **32 MiB**.
- Workspace files already on disk up to **128 MiB** (meshes) and **2 GiB** (`STEP/IGES/BREP` and `.cadpack`) mount directly via streaming SHA-256 handles without copying into browser memory.
- Filenames with spaces, dots, parentheses, and Unicode are supported; path traversal, control characters, and Windows reserved device names are rejected.
- Discrete meshes (`import::mesh`) and open shells cannot participate in exact booleans.

---

## 3. Inspecting, Repairing & Splitting Models

- **Live Progress (`--progress` / `CAD_CLI_PROGRESS`)**: `inspect`, `repair`, `split`, `project`, `check`, and `build` support `auto|bar|plain|json|off`. Interactive terminals show a progress bar and ETA; all progress lines go to `stderr` so `--json` `stdout` stays clean.
- **Per-body inspection** with `cad-cli inspect <file> --detailed --json` lists each `closed_solid`, `open_shell`, and `free_face_group` with watertightness, volume, surface area, bounding box, free and non-manifold edge counts, and surface-type counts. CLI builds with exact B-Rep inspection support also report `brep_diagnostics` for native OCCT geometry alongside per-body topology. It includes the exact `BRepCheck` result, measured closed-shell volume in mm³, the self-intersection pair count, and whether solids overlap. Plain `inspect --json` keeps the standard 12-field schema.
- Run `cad-cli inspect assembly.step --check-interference --min-clearance 0.5 --json` to check for overlaps and gaps below 0.5 mm. Omit `--min-clearance <MM>` to check for overlap only. A completed check returns `interferences`, with `[]` for a clean assembly. Each pair includes zero-based body indices (`body_a`, `body_b`), names (`name_a`, `name_b`), `kind` (`overlap` or `clearance_violation`), and measurements (`overlap_volume_mm3`, `clearance_mm`). Violations exit with code `1` and report `E411_ASSEMBLY_INTERFERENCE` in text mode. Native OCCT is required. If it is unavailable, the command reports `E412_EXACT_INTERFERENCE_UNAVAILABLE`.
- **Automated Solid Repair (`cad-cli repair`)**:
  Command: `cad-cli repair <file> [--sewing-tol 0.01] [--max-tol 0.05] [--watertight-only] [--out-step repaired.step --verify-roundtrip]`
  1. Keeps already-watertight solids intact and sews open surfaces first;
  2. Splits non-manifold (≥3-face edge) shared-face clusters and rebuilds independent solids;
  3. Caps missing faces on open shells by matching closed loops to nearby or cross-component faces (preserving through-holes), then re-sews;
  4. Safely upgrades convertible surfaces to exact analytic surfaces with time budgets; optional `--watertight-only` drops unrepairable shells, plus `--verify-roundtrip`, `--out-split-dir`, and `--out-aicad`.
- **Splitting & 3MF Export (`cad-cli split` / `project export-3mf`)**:
  - `cad-cli split <file> --out-dir <dir> [--repair] [--verify-split] [--out-aicad model.aicad]` splits assemblies into world-coordinate AP242 `.stp` files with `split_manifest.json` (`--verify-split` re-imports and checks volume/bbox; `--out-aicad` packages them into `.aicad`).
  - `cad-cli project export-3mf` supports multi-object and translated-instance 3MF archives (splitting large assemblies into 3MF Production Extension parts automatically) with `--deflection` and `--allow-non-manifold-preview`.

---

## 4. Export Formats & Preservation Boundaries

| Format | Geometry Type | Preserved | Not Preserved / Not Certified |
| :--- | :---: | :--- | :--- |
| **STEP AP242** | `EXACT` (OCCT) / basic writer | Solid faces, inner loops, assembly hierarchy, basic metadata | Commercial semantic PMI, full materials/colors, assembly mates |
| **IGES** (`--out-iges`) | `EXACT` (requires `occt-ffi`) | Millimetre B-Rep solids and exact NURBS faces | Unsupported on pure-Rust analytic backend; proprietary assembly mates |
| **URDF** (`--out-urdf-zip`) | SI links + binary `.stl` meshes | Exact mass, center of mass, positive-definite inertia tensor, tree joints & limits | Closed-loop kinematic chains require external handling; `.stl` drops exact B-Rep |
| **OpenUSD (`.usda`)** (`--out-usda`) | SI links + convex colliders + joints | `PhysicsArticulationRootAPI`, `PhysicsMassAPI` (principal inertia & axes), joint limits | ASCII `.usda` only (zero external USD SDK); excludes PBR textures |
| **3MF** | `MESH` | Triangle mesh in millimetres | Exact B-Rep surfaces, feature history, mates |
| **DXF** (`--out-dxf` / `--out-dxf-view`) | `APPROXIMATE` (polyline-discretized at `0.05 mm` deflection) | 1:1 mm cut contours (`--out-dxf-view` adds solid/dashed engineering views) | Exact B-Rep / exact curves, arbitrary 3D unfold, or CAM toolpaths (for sheet-metal flat DXF, use `cad-cli project unfold --mode auto\|history\|brep --out-dxf`) |
| **SVG Drawings** (`build --out-drawing` / `--out-views`) | `EXACT` only when native OCCT HLR runs; else `APPROXIMATE` | Orthographic/isometric projections | Formal ISO/GB drafting certification |
| **Engineering drawing sheets** (`drawing auto-draft`, `drawing refresh`, `drawing render --out-svg` / `--out-dxf` / `--out-pdf`) | 2D vectors at the selected paper size and view scale. Native OCCT HLR emits exact analytic circles and arcs (DXF `AcDbCircle` / `AcDbArc`, SVG `<circle>` / `<path>`). | GB/T, DIN/ISO, JIS, and ASME sheet layouts, drawing views, localized table labels, and associative dimensions with refresh and layout locks | For manufacturing cut contours or toolpaths, use the corresponding cut or CAM workflow. |
| **STEP AP242 with PMI** (`drawing render --out-step-pmi`) | Native OCCT (`occt-ffi`) | Model geometry and supported PMI | Not every annotation or association transfers as semantic PMI to other CAD systems |
| **SceneMesh JSON / CMS2** | `MESH` | Viewport triangles, deduplicated GPU buffers, topology slots, edit handles | Viewport rendering & picking transport only; not a B-Rep deliverable |

Native OCCT provides exact hidden-line and section geometry when available. The analytic backend produces preview geometry, including in vector outputs. Formal drafting certification requires a separate review.

### Drawing standards and PDF export

In Studio, choose **Drawing standard** in **2D Drawing** before generating dimensions. GB/T and DIN/ISO default to first-angle projection, and JIS and ASME default to third-angle projection. Configure **PDF font mode** in **Settings → Appearance & Fonts** across both Web and Desktop Studio; in the **Desktop app** (Tauri runtime), the **Export Deliverables** modal also exposes the PDF export button and per-export **PDF font mode** override updating the same preference, while Web Studio exports PDFs directly from the **2D Drawing** panel. If the 2D Drawing panel falls back to converting SVG to PDF, the converted PDF uses viewer font references.

- **Embed glyph subset** (`embed_subset`, default) embeds available glyphs with Unicode mappings so they can travel with the PDF and remain searchable and copyable.
- **Reference fonts only** (`reference_only`) usually yields a smaller PDF. Appearance and text extraction depend on the receiving viewer and its fonts.
- **Convert text to paths** (`outline_paths`) preserves the shape of converted glyphs as vectors. Converted text loses copy and search support and can increase file size.

Studio's **Diagnostics** panel displays supported messages in the interface language and retains their diagnostic codes. To check export dialogs for clipped labels, open Web Studio with `/?pseudo=1`. [Languages, Drawing Standards & PDF Fonts](i18n-and-drawing-standards.md)

### STEP AP242 PMI round trip

With a native OCCT-enabled CLI, export a model's PMI to STEP and import it into an existing `.aicad` project:

```sh
cad-cli drawing render bracket.kcl --pmi bracket.pmi.json --out-step-pmi bracket.step
cad-cli project import-step-xcaf target.aicad --step bracket.step --json
```

`--pmi` supplies a PMI JSON file; omit it to use the model's annotations and any stored PMI. The XCAF import merges the PMI that STEP exposes into the target project's engineering metadata. Invalid or unresolvable GD&T is exported as presentation notes, not as semantic tolerances linked to model geometry. Without native OCCT, STEP PMI export fails rather than writing a preview STEP. Add `--mount-geometry` to attach the STEP geometry to the target project as well.

To preserve the full PMI JSON and the editable drawing, use `drawing render --out-aicad`. The project stores the complete PMI document as the `pmi:document` blob and adds compatibility records for annotation types the older engineering metadata can represent. The STEP round trip is not a substitute for preserving that complete document. See the [CLI reference](cli-reference.md) for drawing inputs, outputs, and `auto-draft`.

---

## 5. Reading 5-Tier Verification Results (L0–L4)

`cad-cli verify` and MCP `cad_verify_and_render` emit structured reports ([verification-report.schema.json](../../schemas/verification-report.schema.json)):

| Tier | What It Checks | `PASS` / `FAIL` / `UNKNOWN` Rules |
| :--- | :--- | :--- |
| **`L0_structure_units`** | Graph schema, syntax, physical units, formula DAG | Any unit mismatch or formula cycle is `FAIL` |
| **`L1_geometry_topology`** | Watertight solids, zero open edges, positive volume, no rolled-back nodes | Experimental tracks (SubD, TPMS, implicit fields) stay `UNKNOWN` |
| **`L2_interfaces_constraints`** | Explicit assertions, 2D sketch DOF, assembly mates | Violations are `FAIL`; unevaluable external assertions stay `UNKNOWN` |
| **`L3_manufacturability_physics`** | DFM wall/accessibility checks and optional FEA checks | Declared FEA loads without a solver stay `UNKNOWN` |
| **`L4_interop_roundtrip`** | STEP AP242 export + re-import volume and topology comparison | `PASS` only under native OCCT; always `UNKNOWN` on pure-Rust fallback |

**Overall Verdict Rules**:
1. Any tier `FAIL` → `overall_status = FAIL`;
2. No `FAIL`, but any tier `UNKNOWN` (or missing) → `overall_status = UNKNOWN`;
3. **`overall_status = PASS` only when all five tiers L0–L4 are `PASS`.**
4. Offscreen images always report `render.status = UNKNOWN` (*"Pixels are not a PASS verdict"*).
5. **CLI Exit Code vs. Release Acceptance Gate**: By default `cad-cli verify` exits `0` on both `PASS` and `UNKNOWN` (and `1` on `FAIL` or session errors). For strict release gates where `UNKNOWN` must fail, pass `--require-pass` (which exits `1` unless `overall_status == "PASS"`) or check `report.overall_status == "PASS"` directly.

---

## 6. Common Diagnostic Codes

| Code | Meaning & How to Fix |
| :--- | :--- |
| `E102_UNIT_MISMATCH` | Incompatible physical units (e.g., adding length and angle); align units and retry |
| `E201_AMBIGUOUS_TOPOLOGY` | Selector matched multiple faces/edges; read `recovery_hints` and add normal, bbox, radius, or `.max_by()`/`.then_by()` |
| `E204_OPEN_SKETCH_REGION` | 2D sketch profile is open or self-intersecting; close the contour cleanly |
| `E205_INVALID_FILLET_CHAMFER` / `E206_INVALID_SHELL_THICKNESS` | Radius or shell thickness is non-positive or exceeds geometry bounds; reduce the value |
| `E409_REVISION_CONFLICT` / `E409_PREVIEW_DIVERGED` | Stale `expected_revision` or `main` advanced; refresh session context before retrying |
| `E502_UNSAFE_ASSET_PATH` / `E_PATH_ESCAPE` | Path escapes `--workspace-root` or traverses an external symlink |
| `E505_IMPORT_NON_MANIFOLD_OR_OPEN` | Imported mesh has open or non-manifold edges; repair source or pass `allow_open_shell = true` for preview only |
