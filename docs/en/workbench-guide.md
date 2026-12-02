# Studio Workbench Guide

[简体中文](../zh/workbench-guide.md) | **English** | [Docs Index](../README.md)

The Studio Workbench (Web and Desktop) follows the layout conventions of **Siemens NX** and **PTC Creo**, adding inline AI editing and isolated preview branches so AI edits are always reviewed before touching your main model.

---

## 1. Workspace Layout

- **Title Bar & File Menu**:
  - Left `File` menu centers on `.aicad` projects (**New Part / New Assembly / Open Project / Save Project**), with flyouts for `Import`, `Export`, `Materials & Check`, and `Settings`.
  - Center displays the document kind (`Part` / `Assembly`) and global command search (`Ctrl + K`).
  - Right holds layout presets, the Settings gear menu (`Settings → Privacy & Diagnostics…`, `Updates & About…`), Light/Dark theme toggle (`Ctrl + Shift + T`, defaulting to **Light theme**), and desktop window controls. In Desktop builds installed via formal installers (`setup.exe` / `.dmg` / `.AppImage`), Studio checks signed updates automatically on startup and via **Updates & About…** (portable `.zip` / `.tar.gz` bundles do not auto-update); whenever `airgapped`, `intranet-relay`, or `AICAD_OFFLINE=1` is active, update checks are suppressed (`Suppressed by privacy mode` / `已受隐私模式抑制`).
  - Press `Ctrl + ,` and open **Settings → Appearance & Fonts → Language & Regional Format** to change the interface language, decimal display, default drawing standard, or PDF font mode. Decimal display defaults to `12.5`. German can show `12,5` when regional format is selected. [Languages, Drawing Standards & PDF Fonts](i18n-and-drawing-standards.md)
- **Ribbon & Selection Bar**:
  - **7 permanent tabs** (`Model`, `Assembly`, `Inspect`, `Export & Draw`, `View`, `Code & Tools`, `AI Assistant`) plus **2 contextual tabs** that appear when needed (`Sketch` and `2D Drawing`).
  - Below the Ribbon sits the selection bar with entity filters (`Alt + 1..4`), selection intent (`Tangent Chain` / `Boundary Loop` / `Feature Group`), step prompts, inline AI edit (`Alt + A`), and pending review indicators.
- **Left Navigator**:
  - Shows 3 tabs by default: **Model Tree** (datum planes, inline-editable parameters, feature history with reorder & "Insert Here" rollback bar, collapsible faces/edges), **Diagnostics** (including the design contract), and the **`.kcl` Code Editor**.
  - For assemblies, a **Virtual Assembly Tree** tab appears automatically (supporting search by `name` and `part_number`, bidirectional 3D viewport selection sync, explode linkage, and `placeholder_envelope` badges).
  - On narrow screens (`< 1280px`), the left and right panels collapse mutually to keep the 3D canvas roomy.
- **Center 3D / 2D Viewport**:
  - Includes **ViewCube**, floating **Mini Toolbar**, **QuickPick** for overlapping picks, an **8-way Right-Click Radial Menu** (customizable alongside keyboard shortcuts in Settings), live section planes, an assembly explode slider, and an **Interactive 2D Sketch Canvas** overlay when editing sketches (grid/endpoint snap, vertex drag, rotated/partial ellipses, `ParametricCurve` preview, read-only dashed `SketchPattern2D` previews, constraint badges, and live DOF).
  - Use the bottom status bar to switch between **3D View** and **Associative 2D Drawing** (with reference overlay diffing, opacity slider, out-of-tolerance filter, one-click AI fix prompts, and direct SVG / DXF / vector PDF exports).
- **Right Tool Rail**:
  - Collapsed to a slim icon strip by default (keeping at least 78% of the window for the 3D canvas). Expand on demand for the **AI Assistant** or **Properties Inspector** (parameters, provenance Explain, mass/materials, and 5-tier verification).
  - Exports live in `File → Export`, the `Export & Draw` Ribbon tab, `Ctrl + K`, and the **Export Deliverables** modal (supporting STEP AP242, IGES, 3MF, URDF, OpenUSD `.usda`, DXF, SVG, and PDF).
- **Desktop Single-Instance Open & Display Guard**: Supports `.aicad` file associations, `--open <project.aicad>`, and `cad-cli open <project.aicad>` routing into the active window (prompting before discarding unsaved edits). Launching the Desktop GUI in headless or isolated Windows WindowStations stops with `R017_NON_INTERACTIVE_DISPLAY` unless `--allow-non-interactive` or `AICAD_ALLOW_NON_INTERACTIVE_GUI=1` is set.

### Drawing, export and diagnostics controls

- In **2D Drawing**, select **Drawing standard** before choosing **Generate dimensions**. Choose **GB/T**, **DIN/ISO**, **JIS**, **ASME**, or **Use language default**.
- Set **PDF font mode** in **Settings → Appearance & Fonts** in both Web and Desktop Studio. In the **Desktop app** (Tauri runtime), the **Export Deliverables** modal also exposes the PDF export button and per-export **PDF font mode** override updating the same preference, while Web Studio exports PDFs directly from the **2D Drawing** panel. The modes are **Embed glyph subset** (`embed_subset`, default), **Reference fonts only** (`reference_only`), and **Convert text to paths** (`outline_paths`). [PDF font modes](i18n-and-drawing-standards.md#pdf-fonts-and-export-modes)
- In the left **Diagnostics** panel, supported messages follow the interface language and keep their codes. Older diagnostics can show the original message.
- To check whether long translations fit, open Web Studio with `/?pseudo=1` and inspect the expanded labels in menus, panels, and dialogs at a narrow window width.

---

## 2. Mouse Controls & Shortcuts

The viewport defaults to **NX / Creo mouse controls**, and you can switch anytime to **SolidWorks** or **Web / Trackpad** (saved automatically):

| Action | NX / Creo (Default) | SolidWorks Preset | Web / Trackpad Preset |
| :--- | :--- | :--- | :--- |
| **Rotate** | Hold **Middle Mouse (MMB)** + drag | Hold **MMB** + drag | Left-drag or two-finger drag |
| **Pan** | `Shift + MMB` or `RMB + MMB` drag | `Ctrl + MMB` drag | `Shift + Left-drag` or **Middle-drag** |
| **Zoom** | Scroll wheel (cursor-centered) | Scroll wheel | Scroll wheel / pinch |
| **Fit View** | `Home` (`Ctrl + F` / `0`) or double-click **MMB** | `Home` (`Ctrl + F` / `0`) or double-click MMB (`F` is bound to Fillet) | `Home` (`Ctrl + F` / `0`) or double-click background |
| **Pick / Box Select** | Left-click to pick; left-drag to box select | Left-click to pick; left-drag to box select | Left-click to pick; `Alt + Left-drag` to box select |
| **Context / Radial Menu** | Short right-click for menu; right-drag for 8-way Radial Menu | Same as left | Same as left |

- **Box-select direction**: Dragging **left to right** selects edges and faces completely inside the box. Dragging **right to left** selects any edge or face that touches the box, even if its endpoints or vertices are outside.
- **Selection Intent** (in the top bar): **Tangent Chain** follows tangent edges until a sharp corner; **Boundary Loop** follows a closed contour at the same height; **Feature Group** picks faces or edges belonging to the same feature in one component.
- **Four ways to switch mouse presets**:
  1. Bottom status-bar dropdown;
  2. `File → Settings → Mouse & Navigation...` (or title-bar gear menu);
  3. Press `Ctrl + ,` for **Settings Center → Navigation**;
  4. Type `nav nx`, `nav sw`, or `nav web` in the bottom command bar.

**Key Shortcuts**:
- `Ctrl + K`: Global command search / palette
- `Alt + A`: Open inline **Point-and-Prompt** near the selected face or edge
- `Ctrl + Shift + A`: Open right AI Assistant in Generate mode (`Ctrl + Shift + M` for Edit mode; `Ctrl + J` toggles the right dock)
- `Ctrl + Z` / `Ctrl + Y`: Undo / Redo
- `Ctrl + S`: Save the current `.aicad` project

---

## 3. Creating & Editing Features

When you click a primitive, hole, fillet, chamfer, shell, or pattern tool, a horizontal **Feature Dashboard** opens above the viewport:
- Shows selected geometry references on one side and dimension inputs on the other;
- Supports **Apply** (creates the feature and keeps the bar open for rapid repetition), **OK** (applies and closes), and **Cancel**;
- Every commit updates the 3D model, Model Tree, `.kcl` view, and validation report together.

When opening an `.aicad` project in Desktop or Web Studio (connected to `dev-server`):
- The workbench restores `document_kind` (`Part` / `Assembly`), and you can suppress or restore feature nodes directly in the **Model Tree** to recompute the model. Saving preserves feature states and `document_kind`.
- In Web Studio connected to the local compiler, choose **Inspect → Quality Check → Run Check** to run `cad-cli verify` in `fast` mode on the active KCL source. Clicking a failing item linked to a model node jumps straight to it; checks skipped by `fast` mode stay `UNKNOWN`.

### Spatial Datums, Datum Planes & 3D Curve Sweeps

- **Creating Datums & 3D Curves**: Use **Model → Datums & Position** on the Ribbon (or press `/` and type `datum frame`, `datum point`, `datum plane`, or `curve_3d` in the command bar) to open the Feature Dashboard:
  - **Datum Frames & Points**: Define `datum_point` relative to world or a `parent_frame`, and build `datum_frame` via `pose` (translation + Euler rotation), `three_point_refs`, or `on_curve` (`.kcl 2.0` and the API also support `origin_normal_x`, `origin_xy`, `three_points`, and `from_matrix`);
  - **Datum Planes (`datum_plane`)**: The dashboard natively supports all 4 modes: `from_frame` (frame plane + normal offset), `offset_datum` (global datum plane + offset), `through_three_points` (3 datum points), and `normal_to_curve` (plane normal to a `curve_3d` at `t ∈ [0, 1]`);
  - **3D Curves (`curve_3d`)**: The dashboard natively supports all 3 curve kinds: `spline_interpolate` (spatial spline with optional closed loop and start/end tangents), `polyline` (spatial polyline), and `helix` (radius, pitch, turns, origin, and handedness).
- **Plane-Ref Sketches, Guided Lofts, Sweeps & Datum Axis Bindings**:
  - Select a **Datum Plane (`plane_ref`)** as the plane source for a sketch, mirror, or draft;
  - In **Sweep (`sweep`)**, pick a `sketch`, `polyline`, or **3D Curve (`curve_3d`)** path, toggle **Keep Normal (`keep_normal`)**, and optionally specify **Twist Angle (`twist_angle`)** and **End Scale (`end_scale`)** on open sweep paths;
  - In **Loft (`loft`)**, attach optional **Guides (`guides`)** referencing `curve_3d` or `sketch` nodes alongside section sketches;
  - In **Revolve (`revolve`)** and **Patterns (`linear_pattern` / `polar_pattern`)**, bind a **Datum Frame (`axis_frame` / `frame`)** and/or **Datum Point (`axis_point`)** to orient and anchor revolution axes and pattern directions.
- **3D Viewport Datum Overlays & Inspector Editing**: The 3D viewport renders spatial datum overlays (frames, points, datum planes, 3D curves, and PMI datum tags) alongside solid geometry. Selecting any datum or curve node in the **Model Tree** displays its upstream inputs and properties in the right **Properties Inspector**, where you can rename, suppress/restore, or edit graph parameters.

---

## 4. Working with AI & Live 3D Change Preview

1. **Beginner Quick-Start**: Click **Quick Start** at the top of the AI Assistant panel (or search via `Ctrl + K` / Settings) for a 3-step guide: switch to **Web / Trackpad** left-drag rotation, enter an API key or run starter prompts, and configure external MCP clients.
2. **Model Keys & Reference Attachments**: Open AI Settings from the AI panel or title-bar gear (`Settings → AI Model & Keys...`) to store an OpenAI-compatible or Gemini API key locally (formal desktop installers bundle a standalone Python 3.12 runtime, so no system Python is needed). Attach or `Ctrl + V` paste up to 4 files (PNG/JPEG/WebP images or 2D engineering drawing PDFs, max `10 MiB` each) for aluminum profile (`Al-6063-T5`, T/V-slot) or multi-view PDF modeling.
3. **Inline Edits (`Alt + A`)**: Select one or more faces/edges and press `Alt + A` to describe a local change (e.g., *"Change the selected bore to an M6 counterbore"*). Studio passes the selected geometry references and owning `node_id` (when known) to scope the edit; for assemblies, preview checks placed solids and mates before you commit.
4. **Live-Attach & Safe Preview Branches**:
   - In Desktop `Settings → Advanced & Live Connect`, click **Save & Start Live-Attach** and write `.mcp.json`, `.cursor/mcp.json`, or `.codex/config.toml` directly into your workspace so Claude Code, Cursor, or Codex can attach to the open project;
   - Both built-in and external AI edits always run on an **isolated preview branch** and never overwrite `main` directly;
   - When an attached agent submits changes or requests a review, Studio displays a preview bar so you can toggle **Compare Base / View AI 3D Preview** and inspect diffs alongside L0–L4 check results;
   - Click **Commit Preview** to merge into `main`, or **Discard** to leave `main` untouched.

---

## 5. Opening Projects, Importing & Exporting

- **Projects & `.kcl` scripts**: Use `File → Open Project (.aicad)...` for single-file `.aicad` projects, or drag and drop an `.aicad` model file directly into the application window to open it (Desktop supports both single-file and directory-backed `.aicad` containers; Web supports single-file `.aicad`, so pack directory examples under `examples/aicad-projects/` with `cad-cli project pack` first when opening in a browser). Load `.kcl` files via `File → Import → Import Modeling Script (.kcl)...`.
- **Save and Undo**: Web downloads the `.aicad` snapshot returned by a successful single-file save. Edits made while saving stay in the editor and are not included in that download. Web and Desktop send the last observed container revision for SQLite saves and history undo, so a revision conflict does not silently overwrite a newer commit. Undo handles unsaved edits before rolling back saved modeling history.
- **Large Workspace Imports**:
  - Direct browser uploads are capped at **32 MiB**.
  - For files already in your local workspace, open **Import 3D Model** (`Ctrl + I`) and mount by workspace-relative path to reference meshes up to **128 MiB** or exact B-Rep files (`STEP/IGES/BREP`) up to **2 GiB** without copying them through browser memory.
  - A `.cadpack` assembly mesh package streams the assembly tree and loads mesh chunks on demand with hierarchical levels of detail (HLOD). **Mount Handle** accepts workspace-relative paths under `sessions/` or `assets/`, including nested paths such as `assets/assemblies/drive.cadpack`. The browser's **Open in Assembly Tree** action looks up the package by filename. Place the package directly in `sessions/` or `assets/` to open it using that action. Selecting a detail level that references a missing chunk reports which chunk is missing.
  - Open meshes (such as `open_shell.stl`) are limited to preview and measurement and cannot enter exact boolean operations.
- **2D Profile Wizard**: Click **Import Profile** in the Modeling tab to fit closed 2D outlines from `PNG / JPG / WebP / SVG` images.
- **Export Deliverables**: Export `STEP AP242`, `3MF`, `DXF` (1:1 XY cut contours), `SVG` / vector `PDF` associative drawings, or `.kcl` source from `File → Export`, the `Export & Draw` tab, `Ctrl + K`, or **Export Deliverables** (use `cad-cli build --component` to export a single assembly part).
- **Desktop Export & Cancellation**: Desktop writes `3MF`, `DXF`, `SVG`, and `PDF` to `out/` in the workspace. Editing the model or changing the preview cancels an in-progress export. If the export already completed, the written file is kept.

---

## 6. Privacy, Diagnostics & Offline Run Modes

Open `File → Settings → Privacy & Diagnostics…` (or press `Ctrl + ,` and select **Privacy & Diagnostics** / **隐私与诊断**) to manage local logs, run modes, and strictly opt-in telemetry across both Desktop and Web Studio (persisted authoritatively on the host backend, never solely in browser storage).

### Three Independent Switches (All Off by Default)

1. **Usage Statistics (Default Off)** (`使用习惯统计（默认关闭）`): Collects only anonymous, aggregated counts across 5 low-intrusion dimensions:
   - Command execution (`commandId`, trigger `source`, `disabled_hit`, and 30s Undo correlation — never raw command `args`);
   - Allowlisted UI preferences (`mouse_preset`, `selection_rule`, `layout_preset`, `theme`, `custom_shortcut_commands`, and `radial_menu_commands` — strictly excluding `aiPrompt`, `quickParamInput`, `commandHistory`, and custom font names);
   - AI & MCP habits (`generate` / `edit` / `point_select` counts, `ChangePreviewCard` accept/discard counts, repair-round histogram, tri-state verdict counts, and MCP tool counts — never prompts, source code, API keys, or URLs);
   - Import/export format, duration bucket, cancel count, OS/arch/CPU/GPU/OCCT/`R010_GPU_FALLBACK` environment buckets, and coarse `model_scale_bucket`;
   - 60-second active/idle/edit-burst rhythm buckets aggregated in memory (never per-operation timestamps).
2. **Crash & Error Reporting (Default Off)** (`崩溃与错误报告（默认关闭）`): Captures frontend `ErrorBoundary` crashes, global unhandled errors/rejections, and WebGPU fallbacks (`R010_GPU_FALLBACK`) into local sanitized JSONL logs (`studio-ui-<pid>.jsonl` / `studio-ui.jsonl`) without network egress from the WebView and without mixing in usage habits.
3. **Local Plaintext Usage Summary (Default Off)** (`本地纯明文使用摘要（usage-summary.json）`): Maintains a human-readable few-KB aggregate JSON file locally for offline inspection without queuing or auto-sending on future network connections.

> **Never Collected**: Studio never collects AI prompts, `.kcl` source code, model geometry or IP, local file paths, command arguments (`args`), quick-parameter inputs, command history text, custom font names, API keys/URLs, or per-operation timestamps.

### Three Explicit Run Modes & Environment Fuses

- **`online`** (*Online Opt-In · 3-Failure Breaker*): Requires explicit opt-in and an explicit OTLP/HTTP endpoint (no public endpoint is hardcoded). Uses a bounded short-lived spool (`4 MiB` max, `48h` TTL) and trips a circuit breaker after 3 consecutive failures (`900s` cooldown).
- **`intranet-relay`** (*Enterprise Intranet Relay · Zero Public Requests*): Never contacts public hosts; sends only to the configured internal `Endpoint` (`AICAD_TELEMETRY_ENDPOINT` or UI setting) and suppresses `tauri-plugin-updater` public update checks.
- **`airgapped`** (*Offline Isolation · Zero Network · No Spool*): Physical zero network requests, creates no spool files, suppresses `tauri-plugin-updater`, clears any in-memory rollup on mode switch, and never leaks prior offline sessions when switched back online.
- **Environment variable fuses**: `AICAD_OFFLINE=1` forces `airgapped`; `AICAD_TELEMETRY=0` or `DO_NOT_TRACK=1` disables all usage collection, crash reporting, local summary writes, and network exports.

### Live Preview, Dual Decoupled Exports & Local Log Management

- **Live Sanitized Payload Preview & `install_id` Reset**: Inspect the exact sanitized `rollup_envelope` JSON before anything leaves the machine, or click **Reset Anonymous `install_id`** (`重置匿名 install_id`) at any time.
- **Physically Decoupled Export Channels**:
  - **Export Diagnostic Bundle (`.zip`)** (`导出故障诊断包 (.zip)`): Exports only sanitized runtime logs, crash summaries, and the hardware/OCCT report (with inline manifest and hardware/OCCT preview in the Settings modal) — zero usage statistics.
  - **Export Anonymous Usage Summary (`.zip`)** (`导出匿名使用习惯包 (.zip)`): Exports only plaintext `usage-summary.json` and the security audit guide `README_PRIVACY.txt` (with inline preview in the Settings modal) — zero logs, zero timestamps, zero paths.
- **Local Log Storage Management**: View the sanitized log directory, UI/local/crash/dropped-event counts, and clear local logs directly from Settings.

---

## Next Steps

- Learn `.kcl` syntax and modeling operators: [CAD-DSL (`.kcl`) Reference](cad-dsl-reference.md)
- Check format rules and L0–L4 verdicts: [Import/Export & Verification](import-export-and-verification.md)
