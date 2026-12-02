# AI Ecosystem, MCP Gateway & Python SDK Guide

[简体中文](../zh/agent-and-mcp-guide.md) | **English** | [Docs Index](../README.md)

AI-Native CAD connects **external AI agents (Claude Code, OpenAI Codex, Cursor, xAI Grok, Antigravity)**, the **built-in `services/cad-agent`**, and the **official Python SDK (`aicad`)** through the same document runtime and command interface, keeping edits, undo history, and checks consistent everywhere.

---

## 1. Connecting External AI Agents (MCP + CLI)

`cad-cli mcp` exposes **8 focused tools** plus on-demand **`aicad://` resources** so client context stays lean.

### Step 1: Check Your Workspace

```sh
cad-cli doctor-agent --json
```

Check two fields first:
- `kernel.authoritative`: `true` means native OCCT is loaded (L4 STEP round-trip can reach `PASS`); `false` means the pure-Rust fallback is active (L4 stays `UNKNOWN`).
- `live_attach.status`: `live` means Desktop Studio has enabled Live-Attach and written `.aicad-runtime.json`. If it shows `absent` or `stale`, start Live-Attach in Studio or run standalone with `--headless --project <path.aicad>`.

### Step 2: Enable Live-Attach or Write Client Config

1. Open or save an `.aicad` project in Desktop Studio, then choose **File → Start Live Attach** (or open **Settings → Advanced & Live Connect** to click **Save & Start Live-Attach** and **Write Workspace Config**, which resolves your local `cad-cli` path and writes `.mcp.json`, `.cursor/mcp.json`, or `.codex/config.toml`).
2. Once connected to the same workspace:
   - Face/edge selections in the 3D viewport sync immediately for the AI to read;
   - AI edits or review requests show up as a live 3D preview in Studio and only reach `main` when you click **Commit Preview**.
3. Connections are local to this machine; stopping Live-Attach or switching projects ends the session cleanly.

### Three Runtime Modes

| Mode | Command | Best For |
| :--- | :--- | :--- |
| **Desktop Live-Attach** | `cad-cli mcp --workspace .` | Sharing a live Desktop session, reading viewport selections, and pushing edits to `Change Preview` (explicit `--project` differing from `.aicad-runtime.json` runs isolated headless instead of attaching to the wrong open project) |
| **Headless In-Process** | `cad-cli mcp --headless --workspace . --project part.aicad` | Terminal workflows, Git worktrees, and CI (never attaches to Desktop even if running) |
| **Loopback HTTP** | `cad-cli mcp --transport http --bind 127.0.0.1:0 --project part.aicad --token "<secret>" --allowed-origin http://127.0.0.1` | HTTP clients (such as Grok); enforces Bearer token, `Origin` allow-list, and host-bound caller identity; supports `--export-tool-schema openai` |

Loopback HTTP opens the explicit `--project` in its own process; it does not attach to the Desktop Studio document or share its live selection. Clients connected to one HTTP server still share its project session. Give each external agent a distinct `client` and `session_id` combination for isolated preview branches.

Ready-to-use setups live in `skills/aicad-engineering/`:
- Playbook: [skills/aicad-engineering/SKILL.md](../../skills/aicad-engineering/SKILL.md)
- Claude Code / Cursor templates: `skills/aicad-engineering/templates/claude-code.mcp.json` (Live-Attach) & `claude-code.headless.mcp.json` (Headless)
- Codex template: `skills/aicad-engineering/templates/codex-config.toml`
- Grok / HTTP guide: [skills/aicad-engineering/templates/grok-http-setup.md](../../skills/aicad-engineering/templates/grok-http-setup.md)

### 8 MCP Tools & CLI Parity

| MCP Tool | Equivalent CLI Command | Purpose |
| :--- | :--- | :--- |
| `cad_session_context` | `cad-cli session status` | Read `revision`, mode, active branch, viewport selection, and `DesignContract` |
| `cad_inspect_and_slice` | `cad-cli project inspect` / `slice-context` / `cadpack-digest` | Project summary, minimal local context slice around focus nodes, or `.cadpack` ROI digest (`granularity: "roi"` with `roi: { cadpack_path, min_mm, max_mm }`) |
| `cad_query_geometry` | `cad-cli query` | Filter faces/edges, take measurements, `explain` provenance, or pass `query="datum"` to return `datum_points`, `datum_frames`, `datum_planes`, `curves_3d`, and `curve_sample` (for `curve_id` + `parameter`) |
| `cad_apply_commands` | `cad-cli api apply` | Single structured write gate accepting atomic `SemanticCommand` batches across all **38 Semantic API commands** (including `create_datum_plane` and `create_curve_3d`; `revolve_sketch`, `sweep_profile`, `loft_sections`, and `pattern_feature` support `axis_frame`/`axis_point`, `twist_angle`/`end_scale`, `curve_3d`/`sketch` guides, and `frame` bindings) with `expected_revision` (`set_feature_input` supports in-place edits on box, cylinder, hole, extrude, and sheet-metal features) |
| `cad_sync_kcl_view` | `cad-cli project emit-kcl` / sync | Read or replace the `.kcl 2.0` view on the active branch |
| `cad_verify_and_render` | `cad-cli verify` | Run 5-tier verification (with GPU-accelerated DFM/interference/FEA `repair_hints`; gateway never rasterizes PNGs so `render.status` is always `"UNKNOWN"` and `render.images` is `[]`; pass `branches` to check multiple candidates concurrently) |
| `cad_branch_control` | `cad-cli project branch` | `list`, `diff`, `request_review`, `commit_preview`, `discard_preview`, `undo`, `redo` (persists per-branch SQLite `oplog`/`redo` stacks across processes; cleared on forward mutations, returning `E_NOTHING_TO_REDO` when empty) |
| `cad_export_artifacts` | `cad-cli build` / `drawing auto-draft` / `drawing refresh` | Export `STEP`, `3MF`, `DXF`, `SVG`, or auto-dimensioned / associatively refreshed GB/T sheets (`gbt_svg`, `gbt_dxf`, `gbt_pdf`, `gbt_drawing_json` with optional `drawing_options` returning `auto_dim_report` / `refresh_report`) inside the workspace sandbox (`E_PATH_ESCAPE` blocks escapes) |

**On-demand `aicad://` resources**: `aicad://schema/semantic-commands` (lists all 38 Semantic API commands, including `create_datum_plane` and `create_curve_3d`), `aicad://schema/feature/<kind>` (including `create_datum_plane`, `create_curve_3d`, and sheet-metal features), `aicad://schema/drawing-auto-dim` (2D auto-dimensioning policy, detail levels, and associative refresh options), `aicad://stdlib/fasteners`, `aicad://stdlib/bearings`, `aicad://stdlib/iso286`, `aicad://stdlib/materials`, `aicad://stdlib/profiles` (lists 18 base T/V-slot aluminum profiles `1020`–`2040-V`; sealed-slot and quarter-round variants resolve dynamically via catalog lookup and Python SDK), `aicad://stdlib/sheet-metal`, and `aicad://diagnostics/catalog`.

---

## 2. How AI Safety Guardrails Work

- **Optimistic Revision Lock**: Every edit requires `expected_revision`. If you saved newer edits first, the AI receives `E409_REVISION_CONFLICT` instead of overwriting your work.
- **Preview Branch & Host-Bound Single-Use Approval**: In `live_attached` mode and over Loopback HTTP, the transport boundary enforces a non-empty `external_agent` caller identity (ignoring spoofed `human_ui` actors). Edits on `agent/<client>/<session_id>` preview branches remain isolated without approval, whereas any operation affecting official branches or session history (`active`, `main`, `named:<branch>`, KCL `sync`, `commit_preview`, `discard_preview`, `undo`, and `redo`) requires a single-use host-issued `approval_token` bound to `(operation, branch, revision)` (**Commit Preview** promotes to `main`; **Discard** drops the branch; if `main` moved meanwhile, Studio warns of the conflict and preserves both).
- **Untrusted Asset Name Isolation**: Imported STEP/IGES/mesh names are stripped of control characters and placed under `untrusted_asset_labels` so agents treat them strictly as data, never instructions.
- **Observability & Telemetry Privacy Boundaries**: `cad-mcp`, `services/cad-agent`, the `aicad` Python SDK, and `cad-cli` propagate `AICAD_TRACE_ID` across process boundaries and share unified secret/URL/path redaction plus `512`-character message truncation. Runtime logs and optional opt-in usage telemetry (`generate`/`edit`/`point_select`, `ChangePreviewCard` accept/discard counts, repair-round histograms, `PASS`/`FAIL`/`UNKNOWN` verdicts, and MCP tool names) never record or send prompts, `.kcl`/model source code, API keys, URLs, or file paths.

---

## 3. Built-in Agent Service (`services/cad-agent`)

Built on Python 3.12+ stdlib (with optional `[pdf]` extras `pymupdf` / `pillow` for 2D PDF drawings), `services/cad-agent` uses a persistent `cad-cli daemon` pool by default (set `AICAD_NO_DAEMON=1` or `CAD_AGENT_DISABLE_DAEMON=1` to opt out) and provides semantic planning, external asset mating, and Best-of-N candidate selection:

```sh
cargo build -p cad-cli --locked
python -m pip install -e services/cad-agent

# Requires OPENAI_API_KEY or GEMINI_API_KEY (pass --candidates >1 for concurrent Best-of-N rollouts)
python -m cad_agent.cli \
  --semantic-v2 \
  --locale de-DE \
  --project part.aicad \
  --workspace-root . \
  --image cross_section.png \
  --candidates 3 \
  --prompt "80 x 60 x 10 mm aluminum mounting plate with 4 M6 counterbored holes" \
  --json
```

**Image / PDF, 4-Language & Local Edit Support**:
- Pass `--locale <TAG>` (or set `AICAD_LOCALE`, with `--locale` taking precedence) to localize user-facing progress updates and messages across `en`, `zh-CN`, `ja`, and `de`. `i18n_lexicon.py` and the generated `_i18n_terminology.py` index normalize 4-language terminology (such as `Verrundung`, `フィレット`, `圆角`, and `fillet`), units, and localized decimal commas into canonical planner inputs while keeping the system prompt in canonical English.
- With `--image` (up to 4 PNG/JPEG/WebP or 2D PDF files), single cross-sections route through profile extraction (supporting offline `--provider deterministic` vectorization), multi-view part drawings segment view ROIs and verify part mass (`L2_PART_MASS`), and under-constrained assemblies referencing 3D master data return honest diagnostics instead of tracing sheet borders.
- Local edit mode (`--mode edit --target <path>`) accepts 4-language (`en`, `zh-CN`, `ja`, `de`) relative or absolute dimension changes (e.g., `"把型材长度增加1米，把所有孔的尺寸减少1.2毫米"` or `"Durchgangsbohrungen auf 8,5 mm vergrößern"`) across extrusions, sketch circles, and 3D holes.
- Runtime diagnostics write PID-sharded redacted JSONL logs (`cad-agent-<pid>.jsonl`) to `AICAD_LOG_DIR` (or the per-user log directory) with `AICAD_TRACE_ID` correlation and zero prompt/key logging.

See [services/cad-agent/README.md](../../services/cad-agent/README.md) for full details.

---

## 4. Official Python SDK (`packages/python-sdk`)

Use the `aicad` Python SDK for algorithmic part families, batch parametric updates, preview branching, persistent cross-process SQLite `undo`/`redo` (`RuntimeSession`), verification, and automated exports (with automatic `--project` isolation from mismatched live desktop sessions):

- Spatial datum & curve builders: `create_datum_plane`, `create_datum_plane_from_frame`, `create_curve_3d`, and `create_spline_3d`, paired with reference helpers `plane_ref(plane, offset=...)` and `datum_point_ref(node_id)` for sketch planes and curve-driven sweeps.
- Advanced feature bindings in `aicad.semantic` (`SemanticModelBuilder`):

```python
from aicad import SemanticModelBuilder, deg, mm

model = SemanticModelBuilder()
# Given datum_frame("frame_a"), datum_point("pt_a"), curve_3d("guide_curve"), sketches sk1/sk2, and solid box1
swept = model.sweep("TwistedPipe", sk1, guide_curve, keep_normal=False, twist_angle=deg(45.0), end_scale=0.5)
lofted = model.loft("GuidedLoft", [sk1, sk2], guides=[guide_curve])
revolved = model.revolve("LocalRev", sk1, deg(180.0), axis_frame=frame_a, axis_point=pt_a)
lin_pat = model.linear_pattern("FramedLinear", box1, (1, 0, 0), 3, mm(15.0), frame=frame_a)
pol_pat = model.polar_pattern("FramedPolar", box1, 6, deg(360.0), frame=frame_a, axis_point=pt_a)
```

```sh
python -m pip install -e packages/python-sdk
python -X utf8 examples/developer-platform/01_inspect_and_measure.py
python -X utf8 examples/developer-platform/02_parametric_commit_and_verify.py
python -X utf8 examples/developer-platform/03_branch_preview_and_promote.py
```

See [packages/python-sdk/README.md](../../packages/python-sdk/README.md) and [examples/developer-platform/README.md](../../examples/developer-platform/README.md). Python SDK subprocess diagnostics also honor `AICAD_LOG_DIR` and `AICAD_TRACE_ID` (writing sanitized `cad-sdk-<pid>.jsonl` logs with `512`-character message truncation and secret/URL/path redaction).

---

## Next Steps

- Review AI previews in the UI: [Studio Workbench Guide](workbench-guide.md)
- Browse all CLI flags: [`cad-cli` Reference](cli-reference.md)
