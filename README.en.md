# AI-Native CAD

**English** | [简体中文](./README.md)

AI-Native CAD is an open-source parametric CAD platform for mechanical design and human-AI collaboration. Centered on the unit-aware **`.aicad` project format**, it lets you work on the exact same model through a desktop/web workbench, declarative `.kcl` code, the official Python SDK, or external and built-in AI agents.

> **Scope & Honesty Note**: The current release focuses on **parametric mechanical parts and rigid assemblies**. It offers a pure-Rust build (no C++ required) for fast local exploration and mesh imports, plus an optional `--features occt-ffi` build linking OpenCASCADE (`OCCT 7.9+`) for exact B-Rep modeling and STEP/IGES exchange. All checks follow tri-state reporting (`PASS / FAIL / UNKNOWN`): checks that did not run or require OCCT honestly report `UNKNOWN` instead of silently passing. See [Import/Export & Verification](docs/en/import-export-and-verification.md).

---

## Key Capabilities

- **Unified `.aicad` Project Format**: Stores unit-checked parameters, 2D sketches with constraints, 3D feature steps, materials, tolerances, binary attachments, and full multi-branch `oplog`/`redo` history in single-file SQLite workspaces, with active-branch snapshot conversion (`pack` / `unpack`) to and from Git-friendly directories.
- **Three Ways to Edit the Same Model**:
  - **Studio Workbench (Web + Tauri Desktop)** offers NX/Creo mouse controls with SolidWorks and trackpad presets, live sectioning and exploded views, and `Alt + A` AI edits on selected faces or edges. The interactive 2D sketch canvas supports lines, rectangles, circles, and arcs, with snapping and constraint feedback. Export associative drawings directly as native vector PDF.
  - **Declarative `.kcl` scripts** catch invalid unit math at compile time, flag ambiguous face or edge selectors, and convert 1:1 with `.aicad` projects. Configure your editor to launch `cad-cli lsp --stdio` for completions and diagnostics.
  - **Official Python SDK (`aicad`)**: Build parametric part families, preview candidate branches, verify geometry, and export files from Python scripts (see [packages/python-sdk](packages/python-sdk/README.md) and [examples/developer-platform](examples/developer-platform/README.md)).
- **Safe AI Collaboration**:
  - `cad-cli mcp` provides 8 focused tools and on-demand standard-part/material catalogs over Desktop Live-Attach, Headless, and local HTTP modes (setup templates in [skills/aicad-engineering/SKILL.md](skills/aicad-engineering/SKILL.md)).
  - AI changes run on an isolated **preview branch** until you review and approve them in the workbench. The built-in `services/cad-agent` service also supports multi-candidate exploration (see [services/cad-agent/README.md](services/cad-agent/README.md)).
- **Format Exchange & 5-Tier Checks**: Supports `STEP AP242`, `IGES`, `BREP`, `3MF`, `STL`, `OBJ`, `glTF/GLB`, `DXF`, and `SVG` drawings, backed by 5-tier L0–L4 verification.

---

## 5-Minute Quick Start

### 1. Build the CLI (Pure Rust, No C++ Needed)

Prerequisite: Rust toolchain supporting Rust 2024 Edition.

```sh
# Build the Rust workspace
cargo build --workspace --locked

# List all cad-cli subcommands
cargo run -p cad-cli -- --help

# Check a sample mounting plate (units, watertightness, volume)
cargo run -p cad-cli -- check examples/mvp-tier1-plates/01_mounting_plate.kcl --json

# Export STEP, 3D mesh, DXF, and 2D drawing SVG for an assembly
cargo run -p cad-cli -- build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --out-step tmp_out/bearing_asm.step \
  --out-mesh tmp_out/bearing_asm.mesh.json \
  --out-dxf tmp_out/bearing_asm.dxf \
  --out-drawing tmp_out/bearing_asm.drawing.svg \
  --json

# Inspect an .aicad starter project and export its .kcl view
cargo run -p cad-cli -- project inspect examples/aicad-projects/01_mounting_plate.aicad --json
cargo run -p cad-cli -- project emit-kcl examples/aicad-projects/01_mounting_plate.aicad
```

> For exact B-Rep operations, STEP/IGES/BREP exchange, and exact hidden-line drawings, follow [Getting Started & Build Guide](docs/en/getting-started.md) to enable `--features occt-ffi`.

### 2. Launch the Studio Workbench (Web or Desktop)

Prerequisites: Node.js 22+ and pnpm 9+.

```sh
pnpm install
cargo build -p cad-cli --locked

# Option A: Build the UI and start the local server (http://127.0.0.1:5173)
pnpm build
pnpm dev:server

# Option B: Hot-reload frontend dev server (two terminals)
# Terminal 1 (macOS/Linux: PORT=4173 pnpm dev:server | PowerShell: $env:PORT='4173'; pnpm dev:server)
# Terminal 2 (macOS/Linux: CAD_STUDIO_API_PROXY=http://127.0.0.1:4173 pnpm dev)
```

The Tauri desktop app embeds the Rust engine directly and needs no Node server. See [Getting Started & Build Guide](docs/en/getting-started.md) for local desktop builds and portable archives.

### 3. Run Python Examples & Check AI Setup

```sh
# Cross-platform developer helper (list subcommands, run checks, or launch workbench)
pnpm cad list
# or: python -X utf8 scripts/dev.py list

# Run a Python SDK example (requires Python 3.12+ and a built cad-cli)
python -X utf8 examples/developer-platform/01_inspect_and_measure.py

# Check CLI binary, OCCT availability, MCP setup, and desktop connection status
cargo run -p cad-cli -- doctor-agent --json
```

---

## Documentation

Browse the full bilingual index at [docs/README.md](docs/README.md):

| English | 简体中文 | What It Covers |
| :--- | :--- | :--- |
| [Getting Started & Build Guide](docs/en/getting-started.md) | [快速开始与构建指南](docs/zh/getting-started.md) | Prerequisites, Pure Rust vs OCCT builds, Web/Desktop launch, local packaging |
| [Studio Workbench Guide](docs/en/workbench-guide.md) | [Studio 工作台使用指南](docs/zh/workbench-guide.md) | Layout, mouse presets, Feature Dashboard, AI edits, import/export |
| [Languages, Drawing Standards & PDF Fonts](docs/en/i18n-and-drawing-standards.md) | [多语言、制图标准与 PDF 字体](docs/zh/i18n-and-drawing-standards.md) | 4-language UI & number formats, GB/T / DIN/ISO / JIS / ASME standards, and PDF font modes |
| [`.aicad` Container & Graph IR](docs/en/aicad-container-and-ir.md) | [`.aicad` 混合容器与特征图](docs/zh/aicad-container-and-ir.md) | Storage modes, feature graph, caching, and `project` CLI workflows |
| [CAD-DSL (`.kcl`) Reference](docs/en/cad-dsl-reference.md) | [CAD-DSL (`.kcl`) 语言参考](docs/zh/cad-dsl-reference.md) | Unit-safe syntax, 2D constraints, 3D features, sheet metal, selectors |
| [`cad-cli` Reference](docs/en/cli-reference.md) | [`cad-cli` 命令行参考](docs/zh/cli-reference.md) | All 19 subcommands, `project` workflows, `doctor`/`telemetry`, env vars, and exit codes |
| [AI Ecosystem, MCP & Python SDK](docs/en/agent-and-mcp-guide.md) | [AI 生态、MCP 与 Python SDK](docs/zh/agent-and-mcp-guide.md) | External AI agents (MCP), built-in `cad-agent`, and `aicad` Python SDK |
| [Import/Export & Verification](docs/en/import-export-and-verification.md) | [导入导出与五级验证](docs/zh/import-export-and-verification.md) | Format matrix, solid repair, L0–L4 tri-state checks, diagnostic codes |

---

## Repository Layout

```text
ai-native-cad/
├── crates/                 # 28 Rust crates (math, IR, topology, container, evaluator, OCCT bridge, render, telemetry, MCP, CLI)
├── cpp/                    # C++20 OCCT shared-library bridge (occt-bridge) & service skeleton (cad-geometry-engine)
├── apps/
│   ├── studio-ui/          # React 19 web workbench UI
│   └── desktop/            # Tauri v2 desktop app host
├── packages/
│   ├── python-sdk/         # Official Python SDK (aicad)
│   └── workbench-shared/   # Shared TypeScript scene/IR types & binary decoder for Web and Desktop
├── services/cad-agent/     # Built-in Python semantic planning & branch exploration service
├── skills/aicad-engineering/ # Ready-to-use MCP templates & playbook for Claude Code, Codex, Cursor, Grok
├── locales/                # Locale manifest, terminology catalog, and 8-namespace translations (en / zh-CN / ja / de)
├── assets/fonts/           # Bundled OFL-1.1 static TrueType PDF font pack manifest (manifest.json)
├── schemas/                # Cross-language JSON Schemas & single-source-of-truth catalogs (materials.json, contracts-ssot.json)
├── examples/               # Sample models (.kcl parts/assemblies, import fixtures, .aicad projects, Python scripts)
├── docs/                   # Bilingual documentation (docs/en/ and docs/zh/)
└── scripts/                # OCCT prebuilt fetchers, launchers, schema sync, and release packaging scripts
```

---

## Sample Models

Browse all curated examples in [examples/README.md](examples/README.md):
- **`examples/aicad-projects/`**: Directory-format `.aicad` starter projects (inspect with `cad-cli project`, or pack into a single file to open in Studio).
- **`examples/mvp-tier1-plates/`** – **`mvp-tier3-advanced/`**: 14 parametric `.kcl` parts and assemblies (plates, flanges, brackets, shelled control box, swept pipe, bearing housing).
- **`examples/mvp-tier4-import/`**: STEP, 3MF, and STL external import fixtures.
- **`examples/developer-platform/`**: 3 runnable Python SDK (`aicad`) scripts.

---

## Contributing & License

- Contribution guidelines and issue reporting: [CONTRIBUTING.md](CONTRIBUTING.md).
- Licensed under [LGPL-2.1-or-later](LICENSE), aligned with OpenCASCADE (LGPL-2.1). Third-party dependency licenses and OpenCASCADE dynamic-linking details are documented in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
