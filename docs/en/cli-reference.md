# `cad-cli` Command-Line Reference

[简体中文](../zh/cli-reference.md) | **English** | [Docs Index](../README.md)

`cad-cli` is the unified command-line tool for AI-Native CAD, covering model checks, exports, `.aicad` project management, external model repair, MCP gateway hosting, and 5-tier verification. All core subcommands support deterministic `--json` output.

Use the global `--lang <TAG>` option or set `AICAD_LOCALE` to choose the language for supported diagnostics and editor help. `--lang` takes precedence. The catalogs are `en`, `zh-CN`, `ja`, and `de`. Tags such as `de-DE` resolve to `de`, and unsupported requests fall back to English. For example, run `cad-cli --lang de check model.kcl` or `cad-cli --lang ja lsp --stdio`. Diagnostic codes and machine-readable output fields stay stable. For drawing commands, the locale sets generated text when drafting and can select the PDF font locale when rendering. [Locale resolution and drawing examples](i18n-and-drawing-standards.md)

---

## 1. All 19 Top-Level Subcommands

> `cad-cli` also exposes two internal host commands (`serve` and `geom-worker`) used by desktop and daemon integrations.

### Modeling & Export
| Subcommand | What It Does | Example |
| :--- | :--- | :--- |
| `check` | Compile `.kcl` and check syntax, units, sketch constraints, and watertightness | `cad-cli check model.kcl --json` |
| `build` | Compile `.kcl` and export STEP, 3MF, SceneMesh, DXF, SVG drawings, and PNGs | `cad-cli build model.kcl --out-step out/part.step --json` |
| `lsp` | Query completions/unit hover at a cursor position, or run a full stdio LSP server (`--stdio`) | `cad-cli lsp model.kcl --line 12 --col 10 --json` / `cad-cli lsp --stdio` |
| `drawing` | Draft an engineering drawing or export drawing sheets and STEP PMI (Section 4) | `cad-cli drawing auto-draft model.kcl --out drawing.json` |

### `.aicad` Project Management
| Subcommand | What It Does | Example |
| :--- | :--- | :--- |
| `project` | Create, inspect, pack/unpack, branch, and export `.aicad` projects (Section 3) | `cad-cli project inspect part.aicad --json` |
| `open` | Attach to an active Live-Attach session or launch Desktop `--open` when an interactive display is available (reports `R017_NON_INTERACTIVE_DISPLAY` in headless/isolated sessions; supports `--allow-non-interactive` and `--dry-run`) | `cad-cli open part.aicad --dry-run --json` |

### External Model Inspection, Repair & Splitting
| Subcommand | What It Does | Example |
| :--- | :--- | :--- |
| `inspect` | Inspect STEP / IGES / BREP / 3MF / STL / OBJ / glTF assets and emit interface summaries | `cad-cli inspect asset.step --json` |
| `repair` | Repair open shells, shared faces, and missing faces into watertight B-Rep solids | `cad-cli repair model.step --out-step repaired.step --json` |
| `split` | Split multi-body or assembly models into standalone world-coordinate AP242 `.stp` parts and/or `.aicad` | `cad-cli split asm.step --out-dir out/parts --json` |
| `compare` | Measure exact symmetric volume difference between a compiled solid and a reference STEP | `cad-cli compare model.kcl ref.step --json` |
| `decompile` | Recognize prismatic B-Rep features into a parametric `CanonicalGraph` (experimental; exits `0` on `pass`, `1` on `fail`/`unknown`) | `cad-cli decompile part.step --json` |

`cad-cli inspect asset.step --detailed --json` reports per-body topology. CLI builds with exact B-Rep inspection support also include `issues` and `brep_diagnostics` for native OCCT geometry.

Add `--check-interference` to check for overlapping solids. With that flag, `--min-clearance <MM>` also checks for gaps below the specified minimum. The minimum defaults to `0` and must be finite and nonnegative. A completed check adds `interferences` to the JSON summary, with `[]` for a clean assembly or `overlap` and `clearance_violation` entries for the affected pairs. Violations set `status` to `error`, exit with code `1`, and report `E411_ASSEMBLY_INTERFERENCE` in text mode. If the native OCCT backend is unavailable, inspection fails with `E412_EXACT_INTERFERENCE_UNAVAILABLE`.

### AI Gateway, Sessions & Verification
| Subcommand | What It Does | Example |
| :--- | :--- | :--- |
| `session` | Read active session state (`revision`, `mode`, active branch, viewport selection; explicit `--project` mismatches run isolated headless, or pass `--headless`) | `cad-cli session status --project part.aicad --json` |
| `api` | Apply an atomic batch of `SemanticCommand` JSON commands | `cad-cli api apply --project part.aicad --commands @cmds.json --json` |
| `query` | Read document `summary` or `explain --target <ID>` provenance; geometry queries & measurements run via MCP `cad_query_geometry` | `cad-cli query --project part.aicad summary --json` |
| `verify` | Run 5-tier L0–L4 tri-state checks (`fast` or `release`; exits `0` on `PASS` and `UNKNOWN` by default, `1` on `FAIL`, pass `--require-pass` to also exit `1` on `UNKNOWN`) | `cad-cli verify --project part.aicad --require-pass --json` |
| `mcp` | Serve the external-agent MCP gateway (stdio / loopback HTTP) or export OpenAI tool schemas (explicit `--project` isolated from mismatched desktop session; `--headless` forces headless) | `cad-cli mcp --workspace . --project part.aicad` |
| `daemon` | Run a persistent JSON-RPC process over `stdin`/`stdout` | `cad-cli daemon` |
| `doctor-agent` | Check CLI health, OCCT status, MCP token budget, workspace access, and Live-Attach status | `cad-cli doctor-agent --json` |

### Diagnostics & Privacy-Gated Telemetry
| Subcommand | What It Does | Example |
| :--- | :--- | :--- |
| `doctor` | Inspect OS/GPU/OCCT runtime, logs, and privacy gate, or export a decoupled diagnostic ZIP bundle (Section 5) | `cad-cli doctor --bundle out/diag.zip --json` |
| `telemetry` | Manage run modes (`online` / `intranet-relay` / `airgapped`), opt-in toggles, `install_id`, payload preview, spool flush, and plaintext usage summary export (Section 5) | `cad-cli telemetry --export-summary out/usage.zip --json` |

---

## 2. Common `build` Export Options

```sh
cad-cli build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --out-step tmp_out/asm.step \
  --out-3mf tmp_out/asm.3mf \
  --out-mesh tmp_out/asm.mesh.json \
  --out-cms2 tmp_out/asm.cm2e \
  --out-dxf tmp_out/asm.dxf \
  --out-dxf-view tmp_out/asm_view.dxf \
  --out-drawing tmp_out/asm.drawing.svg \
  --out-views tmp_out/views \
  --json
```

- `--workspace-root <DIR>`: Sets the asset sandbox root when `.kcl` files and imported models live in different directories.
- `--component <ID>`: Exports a single assembly component in its local coordinates.
- `--require-authoritative-step` makes `--out-step` require exact OCCT geometry. For example, `cad-cli build assembly.kcl --out-step assembly.step --require-authoritative-step` exports native OCCT assemblies as XCAF-backed STEP AP242 assemblies, preserving the component hierarchy and placements. Use `--allow-non-authoritative-preview` to explicitly permit analytic preview STEP exports.
- `--out-iges <PATH>`: Exports exact B-Rep IGES via native OCCT (`occt-ffi`); the pure-Rust analytic backend reports an explicit error without deleting other artifacts in the same `build` call.
- `--out-urdf-zip <PATH>`: Exports a ZIP bundle containing `<stem>.urdf` (SI metres, exact tetrahedral inertia tensor) and companion binary `.stl` meshes.
- `--out-usda <PATH>`: Exports deterministic OpenUSD ASCII (`.usda`) with `PhysicsArticulationRootAPI`, `PhysicsMassAPI`, `PhysicsCollisionAPI`, and physics joints.
- `--out-cms2 <PATH>`: Writes a compact binary `CM2E`/`CMS2` mesh buffer for fast Web and Desktop GPU upload.
- `--pmi <FILE>`: Adds annotations from a `PmiDocument` JSON file to `--out-mesh` and `--out-cms2` alongside the model's annotations. Use `drawing render --out-step-pmi` to export PMI to STEP.
- `--out-render <PATH>` (`wgpu-renderer` and `wgpu-compute` are enabled by default in `cad-cli`): Combine with `--render-views iso,front,top,right`, `--render-size 1024x768`, and `--emit-semantic-mask` for multi-view shaded PNGs and face-ID masks.

> **Persistent `cad-cli daemon`**: Alongside stateless RPCs (`ping`, `check_kcl`, `eval_project`, `dfm_check`, `cadpack_tree`, `cadpack_digest`), the daemon serves stateful V2 session RPCs (`session_status`, `api_apply`, `query_summary`, `query_slice`, `query_explain`, `verify_project`, `branch_op`, `batch_verify_branches`) reused by `services/cad-agent` and the Python SDK (set `AICAD_NO_DAEMON=1` or `CAD_AGENT_DISABLE_DAEMON=1` to fall back to per-call CLI spawns).

---

## 3. `cad-cli project` Subcommands

### Create, Inspect & Pack
| Command | Description |
| :--- | :--- |
| `init <DIR> --name <NAME> [--format directory\|sharded-dir\|sqlite]` | Create a starter `.aicad` project (defaults to `directory`) |
| `inspect <PATH> [--metadata-only] [--json]` | Inspect SQLite, directory, or sharded `.aicad` metadata and node counts |
| `open-document <PATH>` | Open a workspace `.aicad` project and return its compiled view and status summary |
| `save-document <PATH> --name <NAME> [--kcl <FILE>] [--graph <FILE>] [--document-kind part\|assembly]` | Save `.kcl` source or a `CanonicalGraph` JSON into `.aicad` with explicit document kind (preserving `oplog` and branches) |
| `emit-kcl <PATH> [--out <FILE>]` | Export the 1:1 `.kcl 2.0` script view |
| `pack <SRC_DIR> --out <FILE>` / `unpack <FILE> --out <DIR> [--sharded]` | Convert the **active-branch snapshot** between directory and SQLite formats (`unpack` omits non-active branches, `oplog`, and `redo` with a warning; keep SQLite for full history archival) |
| `pack-and-go` / `vacuum` | Inline external references into a self-contained bundle (requires `--workspace-root`) / reclaim orphan blobs |

### Branches, Patches & Context Slices
| Command | Description |
| :--- | :--- |
| `apply-patch <PATH> --patch <FILE> [--branch <NAME>]` | Apply a structured `GraphPatch` atomically |
| `branch <PATH> <list\|create\|checkout\|rollback>` | Manage lightweight SQLite branches (`project checkout` is a compatibility alias) |
| `slice-context <PATH> --focus <NODE_ID>...` | Extract a minimal closed context slice around focus nodes |

### Exports, Profiles & Checks
| Command | Description |
| :--- | :--- |
| `export-3mf <PATH> --out <FILE> [--resolution <N>] [--deflection <MM>] [--allow-non-manifold-preview]` | Export a discrete `3MF` mesh directly from an `.aicad` project |
| `import-step-xcaf` / `export-step-xcaf` | Multi-component XCAF STEP exchange (requires `--features occt-ffi`; import supports `--mount-geometry` / `--replace-outputs`) |
| `decompile <INPUT> [--out-project <PATH>] [--out-kcl <PATH>] [--hybrid]` | Reconstruct parametric features from B-Rep/STL models (`--hybrid` preserves freeform `ImportAsset` fallback and blobs; exits `0` only on `pass`, `1` on `fail`/`unknown` while preserving outputs, `2` on I/O errors) |
| `import-profile <PATH> --input <FILE.dxf\|FILE.svg> [--extrude-mm <MM>]` | Import a 2D DXF / SVG cross-section into `StructuredSketch2D` (auto outer/hole nesting, optional extrusion) |
| `unfold <PATH> [--mode auto\|history\|brep] [--k-factor <K>] [--out-dxf <FILE>] [--out-json <FILE>]` | Unfold sheet-metal `.aicad`/`.kcl` history or `.step`/`.brep` B-Rep models (`--mode brep`) using K-factor allowance into flat-pattern DXF layers (`CUT_OUTER`, `CUT_HOLES`, `BEND_UP`, `BEND_DOWN`, `BEND_NOTE`) |
| `stdlib` | Query the 7 built-in stdlib kinds (`cbore`, `csink`, `tap`, `bearing`, `material`, `profile`, `iso286`); electromechanical specs (`electromech`) live in `cad-stdlib` and the Python SDK/agent catalog |
| `dfm-check` / `slice` | Run DFM audits or generate additive slices (`--beam-offset-mm`, `--hatch-spacing-mm`, `--hatch-angle-deg`, `--verify-contours`) |
| `render-drawing <PATH> --sheet <ID> --out-svg <FILE> [--out-dxf <FILE>] [--out-pdf <FILE>] [--pdf-font-mode embed-subset\|reference-only\|outline-paths] [--drawing-lang <TAG>]` | Export a stored drawing sheet by ID. SVG is required; DXF, PDF, `--pdf-font-mode`, and `--drawing-lang` are optional. |
| `export-cadpack` / `cadpack-tree` / `cadpack-digest` | Build and query `.cadpack` streaming assembly packs |

---

## 4. Engineering Drawings, Auto-Dimensioning & 3D PMI

Use `drawing auto-draft` to generate an editable drawing with topology-bound associative feature dimensions (hole pattern folding, PCD bolt circles, planar steps, 3D PMI projection, and collision-free layout). Use `drawing refresh` to update dimensions after 3D edits while preserving user layout locks, and `drawing render` to export SVG, DXF, PDF, or STEP AP242. `MODEL` is a `.kcl` source file or an `.aicad` project.

```text
cad-cli drawing auto-draft MODEL --out FILE
    [--standard gbt|din-iso|din_iso|jis|asme] [--projection first-angle|third-angle]
    [--paper A0|A1|A2|A3|A4|ANSI-A|ANSI-B|ANSI-C|ANSI-D|ANSI-E]
    [--drawing-lang TAG] [--out-pdf FILE]
    [--pdf-font-mode embed-subset|reference-only|outline-paths]
    [--scale FLOAT] [--title STR] [--drawing-number STR] [--material STR]
    [--pmi FILE] [--dim-level envelope|essential|full]
    [--dim-style auto|baseline|chain] [--auto-section]
    [--allow-hidden-dims] [--no-group-patterns]
    [--flat-pattern auto|combined|flat-only|off] [--no-bend-table]
    [--no-balloons] [--no-bom] [--dim-report FILE] [--json]
cad-cli drawing refresh MODEL --out FILE [--drawing FILE] [--workspace-root DIR] [--json]
cad-cli drawing render MODEL [--drawing FILE] [--pmi FILE] [--workspace-root DIR]
    [--out-svg FILE] [--out-dxf FILE] [--out-pdf FILE] [--out-step-pmi FILE]
    [--drawing-lang TAG] [--pdf-font-mode embed-subset|reference-only|outline-paths]
    [--out-aicad FILE] [--json]
```

- `auto-draft --out` writes a `GbtDrawingDocument` JSON with front, top, right, and isometric views plus associative dimensions. The flag `--standard` selects GB/T (default), DIN/ISO (`din-iso` or `din_iso`), JIS, or ASME. GB/T and DIN/ISO default to first-angle projection, and JIS and ASME default to third-angle projection. Use `--projection` to override that default and `--drawing-lang <TAG>` to override the standard's default drawing language (taking precedence over global `--lang`). Paper defaults to `ANSI-B` for ASME and `A3` for the other standards. Omit `--scale` to use the largest standard scale that fits.
  - `--dim-level` selects detail granularity. Use `envelope` for L/W/H bounds, `essential` for the default level, or `full` for all dimensions.
  - `--dim-style` selects linear style (`auto`, `baseline`, `chain`). `--auto-section` converts the front view to Section A-A when internal features are occluded in all orthographic views. `--no-group-patterns` disables `N×⌀`/`N×R` folding. `--dim-report <FILE>` writes the structured quality audit report with overlaps, out-of-sheet counts, binding states, bend/BOM/balloon metrics, and omission reasons.
  - `--flat-pattern` supports `auto` (default, unfolds sheet-metal bodies automatically), `combined` (folded views and flat pattern on one sheet), `flat-only` (dedicated flat blank sheet), and `off`. Flat patterns include `BEND_UP`/`BEND_DOWN` dashed lines, bend-line datum dimensions, bend direction/angle/radius and folded hole callouts, and a localized bend table (`--no-bend-table` to omit).
  - Multi-component assemblies automatically use visible surface anchors for clockwise balloons, group identical fasteners by quantity, and place a localized bill of materials above the title block. Use `--no-balloons` or `--no-bom` to omit either feature.
- `refresh` re-resolves `TopoRef` bindings against a modified 3D model, updating nominal values and witness coordinates while preserving `TextPositionLocked`/`UserLocked` placements and `Suppressed` flags. Broken anchors are flagged `Dangling` and rendered in warning red on the `DIM_DANGLING` layer across SVG/DXF/PDF. Supply the existing drawing with `--drawing` or use one stored in the project. Write the refreshed JSON with `--out`.
- `render --drawing` accepts a `GbtDrawingDocument` JSON file or a legacy `DrawingSheetExt` or `DrawingSheet` JSON file. Omit the flag to reuse a single stored engineering drawing, with a single legacy sheet as fallback. If multiple engineering drawings are stored, supply a drawing JSON file or use `project render-drawing --sheet <ID>` to select one by ID. A STEP-only export does not need a drawing.
- `--pmi` takes a `PmiDocument` JSON object with `part_name`. `annotations` defaults to an empty list, and `schema_version`, `material`, and `general_tolerance` are optional. The file's annotations override model annotations with matching IDs. Without a file, the command uses the stored `pmi:document` when present alongside the model's annotations.
- Specify at least one `render` output. `--out-svg`, `--out-dxf`, and `--out-pdf` write vector drawing sheets. `--out-step-pmi` writes STEP AP242 with PMI and requires native OCCT (`occt-ffi`). [Export and round-trip limits](import-export-and-verification.md#4-export-formats--preservation-boundaries)
- **`--drawing-lang` / `--pdf-font-mode`**: On `drawing render` and `project render-drawing`, `--drawing-lang <TAG>` overrides the saved sheet locale for drawing text and PDF font selection (ambient `AICAD_LOCALE` never overwrites a saved sheet's locale). `--pdf-font-mode` controls PDFs written by `auto-draft`, `drawing render`, or `project render-drawing` (`embed-subset` by default, `reference-only` for viewer font references, or `outline-paths` for vector glyph outlines). [PDF font modes](i18n-and-drawing-standards.md#pdf-fonts-and-export-modes)
- `--out-aicad` saves the drawing and PMI with the model. A `.aicad` output path writes SQLite unless it is an existing directory. An extensionless path writes a directory project. `--workspace-root` sets the root for resolving external assets. `--json` returns a structured command report.

```sh
cad-cli --lang en drawing auto-draft bracket.kcl --out bracket.drawing.json \
  --standard asme --projection third-angle --paper ANSI-B --title "Bracket"
cad-cli drawing refresh bracket.kcl --drawing bracket.drawing.json --out bracket.refreshed.json --json
cad-cli drawing render bracket.kcl --drawing bracket.refreshed.json \
  --out-svg bracket.svg --out-dxf bracket.dxf --out-pdf bracket.pdf \
  --pdf-font-mode outline-paths --out-aicad bracket.aicad
```

---

## 5. Diagnostics & Privacy-Gated Telemetry (`doctor` & `telemetry`)

AI-Native CAD keeps **diagnostic bundles** and **anonymous usage telemetry** in two physically decoupled channels.

### `cad-cli doctor` (Hardware/OCCT Check & Diagnostic Bundle)

```text
cad-cli doctor [--bundle [<OUT_ZIP>]] [--out <PATH>] [--log-dir <DIR>] [--telemetry-dir <DIR>] [--json]
```

- **Without `--bundle`**: Probes OS/architecture/CPU core bucket, OCCT availability, GPU compute/renderer status, local log/crash counts, and effective privacy gate status, returning bundle candidate file paths (`bundle_written: false`).
- **With `--bundle [<OUT_ZIP>]`**: Flushes buffered logs and writes a standalone diagnostic `.zip` archive containing **only** `hardware_occt_report.json`, sanitized `logs/*.jsonl` (plus rotated `.jsonl.<N>`), sanitized `crashes/crash-*.json`, and `manifest.json`.
  - Passing `--bundle` without a path and without `--out` writes `cad-diagnostic-bundle-<epoch_ms>.zip` in the current working directory.
  - Passing `--out` without `--bundle`, or passing two conflicting paths, exits with code `2` (`E400_INVALID_ARGUMENT`).
  - **Strict isolation**: `doctor --bundle` never reads or includes `usage-summary*`, `readme_privacy*`, `telemetry*`, `settings*`, `breaker*`, or `spool*`.

### `cad-cli telemetry` (Run Modes, Opt-In Controls & Usage Summary)

```text
cad-cli telemetry [OPTIONS] [export-summary <OUT_PATH> | status | flush | reset-install-id | preview | submit-rollup]
```

- **Action subcommands (and equivalent flags)**:
  - `status` (`--status`): Print effective privacy gate, `run_mode`, anonymous `install_id`, `network_allowed`, `updater_allowed`, `spool_allowed`, spool byte/file counts, and circuit breaker state.
  - `preview [--rollup-file <PATH>]` (`--preview`): Preview the exact sanitized `rollup_envelope` and `usage_summary` JSON conforming to [`schemas/telemetry-envelope.schema.json`](../../schemas/telemetry-envelope.schema.json).
  - `export-summary <OUT_PATH>` (`--export-summary [<OUT_PATH>] [--out <PATH>]`): Export plaintext `usage-summary.json` and the security-audit guide `README_PRIVACY.txt`. If `<OUT_PATH>` ends with `.zip`, writes a ZIP archive; otherwise writes a directory (defaulting to `<telemetry_dir>/exports/usage-summary` when omitted). Never includes runtime logs, crash files, timestamps, file paths, or prompts.
  - `flush` (`--flush`): Flush pending OTLP/HTTP JSON payloads in the short-lived spool (`4 MiB` cap, `48h` TTL) when permitted by the privacy gate and 3-failure circuit breaker (`900s` cooldown).
  - `submit-rollup --rollup-file <PATH>` (`--submit-rollup --rollup-file <PATH>`) / `--submit-sample`: Validate and submit an anonymous session rollup through `PrivacyGate`.
  - `reset-install-id` (`--reset-install-id`): Rotate the local anonymous `install_id`.
- **Persistent settings flags** (applied before running the action, or defaulting to `status` when passed alone):
  - `--set-mode <online|intranet-relay|airgapped>`: Persist the explicit run mode.
  - `--endpoint <URL>` / `--clear-endpoint`: Configure or clear the explicit OTLP/HTTP endpoint URL (`http://` or `https://` with a non-empty host and no embedded userinfo credentials; no public endpoint is hardcoded).
  - `--usage <true|false>`, `--crash-report <true|false>`, `--local-summary <true|false>`: Toggle the three independent opt-in switches (all `false` by default).
  - `--telemetry-dir <DIR>`, `--log-dir <DIR>`, `--json`: Override storage directories and emit machine-readable JSON.
- **Compile-time stripping (`--no-default-features`)**: When built without the `telemetry` Cargo feature, `status` exits `0` (`"status": "disabled"`, `"compiled": false`), `flush` and `--submit-sample` return `E_FEATURE_DISABLED` (exit code `1`), `submit-rollup` reports `"compiled": false, "skipped": true` while honoring `--local-summary`, and `export-summary`, `preview`, `reset-install-id`, and settings updates remain functional.

```sh
# 1. Switch to air-gapped mode and verify zero-network status
cad-cli telemetry --set-mode airgapped --json

# 2. Export decoupled diagnostic logs + hardware report vs plaintext usage summary
cad-cli doctor --bundle tmp_out/diagnostic-bundle.zip --json
cad-cli telemetry --export-summary tmp_out/usage-summary.zip --json
```

---

## 6. Environment Variables & Exit Codes

- **`CAD_CLI_BIN`**: Points `dev-server.mjs`, the Python SDK, and `cad-agent` to a specific `cad-cli` binary (such as `target/occt-ffi/debug/cad-cli`). When unset, `dev-server.mjs` also checks `CARGO_TARGET_DIR` / `CARGO_BUILD_TARGET_DIR` and `target/{release,debug}`.
- **`CAD_CLI_PROGRESS`**: Sets global progress output (`--progress auto|bar|plain|json|off`) strictly on `stderr` so `--json` `stdout` stays clean.
- **`OCCT_BRIDGE_LIB_DIR`**: Points to the `occt_bridge` shared library directory when building or running with `--features occt-ffi` (prefer `./scripts/run-cad-cli-occt.ps1` / `.sh`).
- **`AICAD_MCP_TOKEN`**: Bearer token for `cad-cli mcp --transport http`.
- **`AICAD_OFFLINE`**: Setting `1` forces `airgapped` mode across CLI, Desktop, and Web Dev-Server (zero network requests, zero spool creation, and suppresses desktop auto-updater).
- **`AICAD_TELEMETRY` / `DO_NOT_TRACK`**: Setting `AICAD_TELEMETRY=0` or `DO_NOT_TRACK=1` acts as an environment fuse that disables usage telemetry, crash reporting, local usage summary updates, and network exports.
- **`AICAD_TELEMETRY_ENDPOINT`**: Explicit OTLP/HTTP endpoint URL override (required for `online` or `intranet-relay` network export unless configured in settings).
- **`AICAD_TELEMETRY_DIR` / `AICAD_LOG_DIR`**: Override the per-user telemetry state directory (`settings.json`, `usage-summary.json`, `breaker-state.json`, `spool/`) and runtime JSONL/crash directory (`<component>-<pid>.jsonl`, `crash-*.json`).
- **`AICAD_LOCALE`**: Default locale for human-readable CLI diagnostics, `cad-cli lsp --stdio`, and `cad-agent` (`en`, `zh-CN`, `ja`, `de`; overridden by explicit `--lang` / `--drawing-lang` / `--locale`; ignored on `drawing render` when a sheet already records its locale).
- **`CAD_PDF_FONT_DIR`**: Directory searched first (before bundled `fonts/` and system fonts) when locating static TrueType PDF fonts.
- **`CAD_PDF_FONT_PATH` / `CAD_PDF_CJK_FONT`**: Explicit TrueType `.ttf` font file override for PDF rendering (setting `none` or `disabled` suppresses automatic font discovery).
- **`AICAD_LOG` / `AICAD_TRACE_ID`**: Configure runtime log level filter and propagate cross-process `trace_id` correlation across `cad-cli`, `cad-agent`, `aicad` Python SDK, and `cad-geomd`.
- **Exit Codes**:
  - `0`: Command succeeded; `cad-cli verify` uses tri-state semantics and exits `0` for both `PASS` and `UNKNOWN` by default (use `--require-pass` or check `report.overall_status == "PASS"` in strict release gates), and `telemetry flush` / `submit-rollup` skipped cleanly by `PrivacyGate` or an open circuit breaker, plus `telemetry status` when built without `telemetry`, also exit `0`.
  - `1`: Compile, geometry, watertightness, or verification `FAIL`; `verify --require-pass` with `UNKNOWN`; `decompile` `fail` or `unknown` (written outputs/report are preserved); session/runtime error; or telemetry runtime/network/feature-disabled error (`E_FEATURE_DISABLED` when `flush` or `--submit-sample` runs without `telemetry`).
  - `2`: Invalid CLI arguments (`clap`) or invalid telemetry mode/endpoint (`E400_INVALID_ARGUMENT`), I/O errors (`E001_IO_ERROR` / `E_IO`), sandbox rejections, or `project`/`build`/`decompile` errors (structured details in `--json`). When exporting multiple formats, an individual failure is reported explicitly without discarding other formats that succeeded.

---

## Next Steps

- Connect external AI agents or script with Python: [AI Ecosystem, MCP & Python SDK Guide](agent-and-mcp-guide.md)
- Check format rules and L0–L4 verdicts: [Import/Export & Verification](import-export-and-verification.md)
