# Getting Started & Build Guide

**English** | [简体中文](../zh/getting-started.md) | [Docs Index](../README.md)

This guide walks you through building `cad-cli`, optionally enabling the high-precision OpenCASCADE (`OCCT`) kernel, launching the web and desktop workbenches, and installing the Python SDK.

---

## 0. Install Prebuilt Releases (No Build Tools Needed)

If you want to launch the desktop workbench, `cad-cli`, and built-in AI assistant without compiling from source, download a release artifact from [GitHub Releases](https://github.com/nicechencs/ai-native-cad/releases) (each bundle includes OCCT 7.9+ shared libraries, a standalone Python 3.12 runtime, `fonts/` for the optional OFL-1.1 PDF font pack, `locales/` for interface translations, `docs/`, `skills/aicad-engineering/`, starter `examples/`, plus `LICENSE`, `THIRD_PARTY_NOTICES.md`, and `CHANGELOG.md`):

- **Windows (x64)**:
  - **Formal NSIS Installer (Recommended, `AI-Native-CAD-Studio_<version>_x64-setup.exe`)**: Provides standard install/uninstall, `.aicad` file associations, and signed automatic updates (uses the Windows 10/11 WebView2 runtime). Because a commercial Authenticode code-signing certificate is not yet attached, Windows SmartScreen may show *"Windows protected your PC / Unknown publisher"* on first launch or upgrade—click **More info → Run anyway** (auto-updater payloads are still verified cryptographically against the embedded Ed25519 public key).
  - **Portable Archive (`ai-native-cad-v<version>-windows-x64.zip`)**: Extract and run `ai-native-cad-desktop.exe` or `cad-cli.exe` directly; **does not auto-update**.
- **macOS (Apple Silicon `aarch64`)**:
  - Open `AI-Native-CAD-Studio_<version>_aarch64.dmg` and drag the app to `/Applications` (portable archive: `ai-native-cad-v<version>-macos-arm64.tar.gz`). For an unnotarized build, control-click → **Open** or allow it under **System Settings → Privacy & Security → Open Anyway**. Formal `.app` installs support signed auto-updates via `.app.tar.gz`.
- **Linux (x64)**:
  - Make `AI-Native-CAD-Studio_<version>_amd64.AppImage` executable and run it (`chmod +x AI-Native-CAD-Studio_*.AppImage && ./AI-Native-CAD-Studio_*.AppImage`). If FUSE is missing, install `libfuse2` or run with `--appimage-extract-and-run`. Portable archive: `ai-native-cad-v<version>-linux-x64.tar.gz`.
- **Signed Auto-Updates**:
  - Formal installer builds check `https://github.com/nicechencs/ai-native-cad/releases/latest/download/latest.json` on startup when `online` and verify Ed25519 `.sig` signatures before installing. You can also check manually via **Settings → Updates & About…**. Update checks are automatically suppressed under `airgapped`, `intranet-relay`, or `AICAD_OFFLINE=1`.

---

## 1. Prerequisites

| Tool | Minimum Version | What It Is Used For |
| :--- | :--- | :--- |
| **Rust Toolchain** | Rust 2024 Edition (`cargo` / `rustc`) | Builds the core crates, `cad-cli`, and the Tauri desktop backend |
| **Node.js & pnpm** | Node.js `>= 22`, `pnpm >= 9` (do not use `npm`) | Builds and runs the React 19 Studio Workbench UI |
| **Python** | Python `>= 3.12` | Runs the `aicad` Python SDK, built-in `cad-agent`, and helper scripts |
| **CMake + C++20 + OCCT 7.9+** (Optional) | CMake 3.22+, MSVC / Clang / GCC | Enables exact B-Rep modeling, STEP/IGES exchange, and exact hidden-line drawings |

### Unified Developer CLI (`pnpm cad` / `scripts/dev.py`)

The repository root includes a zero-dependency cross-platform CLI entrypoint at `scripts/dev.py` (also exposed as `pnpm cad <subcommand>`, with `--dry-run` support on every command):

```sh
pnpm cad list                                  # List all subcommands and examples
pnpm cad check                                 # Run workspace checks (cargo check + pnpm typecheck)
pnpm cad build [--target all|rust|cli|ui|desktop] [--release]
pnpm cad dev [--target web|web-hot|desktop]    # Launch the web or desktop workbench
pnpm cad package [--cli-only] [--without-occt] [--dry-run]
pnpm cad clean [--all] [--test-bins] [--cargo-cache] [--dry-run]  # Clean rebuildable caches, temp outputs, and stale Cargo artifacts
```

If you prefer calling Python directly, replace `pnpm cad` with `python -X utf8 scripts/dev.py`.

---

## 2. Track A: Quick Start (Pure Rust, No C++ Needed)

To try parametric modeling, CLI checks, and common mesh imports (`3MF` / `STL` / `OBJ` / `glTF`) right away, build the default workspace:

```sh
# 1. Build all Rust crates
cargo build --workspace --locked

# 2. Check a sample mounting plate (syntax, units, watertightness, bounding box)
cargo run -p cad-cli -- check examples/mvp-tier1-plates/01_mounting_plate.kcl --json

# 3. Export STEP, SceneMesh JSON, 1:1 mm DXF, and 2D drawing SVG for an assembly
cargo run -p cad-cli -- build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --out-step tmp_out/bearing_asm.step \
  --out-mesh tmp_out/bearing_asm.mesh.json \
  --out-dxf tmp_out/bearing_asm.dxf \
  --out-drawing tmp_out/bearing_asm.drawing.svg \
  --json

# 4. Export a single part from an assembly
cargo run -p cad-cli -- build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --component comp_0_HousingBase \
  --out-step tmp_out/housing_base.step \
  --json

# 5. Inspect and build an external 3MF mesh fixture
cargo run -p cad-cli -- inspect examples/mvp-tier4-import/assets/custom_rel.3mf --json
cargo run -p cad-cli -- build examples/mvp-tier4-import/custom_rel.kcl \
  --workspace-root examples/mvp-tier4-import \
  --out-mesh tmp_out/custom_rel.mesh.json \
  --json

# 6. Inspect an .aicad starter project and export its .kcl script view
cargo run -p cad-cli -- project inspect examples/aicad-projects/01_mounting_plate.aicad --json
cargo run -p cad-cli -- project emit-kcl examples/aicad-projects/01_mounting_plate.aicad

# 7. Check OS/GPU/OCCT runtime, log storage, and privacy gate status
cargo run -p cad-cli -- doctor --json
```

> **Optional compile-time telemetry stripping**: `cad-cli` (`default = ["wgpu-renderer", "wgpu-compute", "telemetry"]`) and the desktop host include `cad-telemetry` by default (strictly opt-in and off unless enabled). To strip network/spool telemetry in `cad-cli` while preserving GPU rendering and compute, build with `--no-default-features --features wgpu-renderer,wgpu-compute` (passing `--no-default-features` alone strips all default features including `telemetry`; `doctor`, `export-summary`, and local logs remain functional in both cases).

---

## 3. Track B: Enable the High-Precision OCCT Kernel (`--features occt-ffi`)

Exact STEP AP242 / IGES / BREP import and export, complex fillets/chamfers/shells, exact B-Rep booleans, and L4 STEP round-trip checks require building `cpp/occt-bridge` against OpenCASCADE 7.9+ shared libraries.

### Windows (PowerShell + Visual Studio Developer Environment + `micromamba` or `conda`)

```powershell
# 1. Fetch prebuilt OCCT shared libraries (preview plan first, then download)
./scripts/fetch-occt-prebuilt.ps1 -DryRun
./scripts/fetch-occt-prebuilt.ps1

# 2. Build the C++ bridge (automatically copies OCCT runtime DLLs to output directories)
cmake -S cpp/occt-bridge -B build/occt-bridge
cmake --build build/occt-bridge --config Release

# Optional manual sync into a custom folder:
# python scripts/sync-occt-runtime.py --dest <release_dir>

# 3. Build native cad-cli into a separate target directory (auto-stages OCCT DLLs)
cargo build -p cad-cli --features occt-ffi --target-dir target/occt-ffi --locked

# 4. Verify setup and inspect a STEP file
./target/occt-ffi/debug/cad-cli.exe doctor-agent --json
./scripts/run-cad-cli-occt.ps1 -- inspect examples/mvp-tier4-import/assets/nema17_mm.step --json
```

### Linux / macOS

```sh
./scripts/fetch-occt-prebuilt.sh --dry-run
./scripts/fetch-occt-prebuilt.sh
cmake -S cpp/occt-bridge -B build/occt-bridge -DCMAKE_BUILD_TYPE=Release
cmake --build build/occt-bridge --parallel

cargo build -p cad-cli --features occt-ffi --target-dir target/occt-ffi --locked

./target/occt-ffi/debug/cad-cli doctor-agent --json
./scripts/run-cad-cli-occt.sh inspect examples/mvp-tier4-import/assets/nema17_mm.step --json
```

> **Troubleshooting missing libraries**: With `--features occt-ffi`, the build script automatically locates and stages required OCCT runtime libraries into the active Cargo output directory while keeping OCCT dynamically linked (LGPL-2.1). You can override paths via `OCCT_BRIDGE_LIB_DIR` or `OCCT_RUNTIME_BIN_DIR` (or disable auto-steps with `AICAD_STAGE_OCCT_RUNTIME=0` / `AICAD_AUTO_BUILD_OCCT_BRIDGE=0`). If running directly on Windows fails with `0xC0000135`, launch via `./scripts/run-cad-cli-occt.ps1` to diagnose missing DLLs.

---

## 4. Launch the Studio Workbench (Web & Desktop)

### Web Workbench (Connected to Local Compiler)

```sh
pnpm install
cargo build -p cad-cli --locked
pnpm build
pnpm dev:server
```

Open `http://127.0.0.1:5173/` to use the built React Studio UI (open `/legacy` for the legacy page; if `pnpm build` has not been run yet, `/` also shows the legacy page).

To use the OCCT-enabled CLI in the web workbench, set `CAD_CLI_BIN` to `target/occt-ffi/debug/cad-cli(.exe)` and make sure OCCT shared libraries are on your loader path.

For frontend hot-reload development, use two terminals:

```powershell
# PowerShell Terminal 1: compiler API server
$env:PORT = '4173'; pnpm dev:server

# PowerShell Terminal 2: Vite dev server with /api proxy
$env:CAD_STUDIO_API_PROXY = 'http://127.0.0.1:4173'; pnpm dev
```

```sh
# macOS / Linux
PORT=4173 pnpm dev:server
CAD_STUDIO_API_PROXY=http://127.0.0.1:4173 pnpm dev
```

### Tauri Desktop Workbench

The desktop app runs the Rust engine in-process (including STEP / 3MF / DXF / SVG exports and Live-Attach AI support) and does not need a Node server.

- **Windows x64 one-click build (with OCCT)**: Double-click `build.cmd` in the repository root. It builds the desktop app and `cad-cli.exe` with native OCCT and places binaries, DLLs, and a portable ZIP under `dist/build/`. If prebuilt OCCT is missing, it fetches it using `micromamba` or `conda` on `PATH`; missing build tools stop the build instead of falling back to pure Rust.
- **Launch the desktop app on Windows**. Double-click `start-desktop.cmd`. It launches the package with the most recently modified EXE across `dist/build/` and `dist/release/`. After editing source files, run `build.cmd` to rebuild the package.
- **Pure-Rust desktop build** or **portable archive script**:

```sh
# Build pure-Rust desktop app
pnpm build:desktop

# (Optional) Bundle a standalone Python 3.12 runtime so the built-in AI assistant needs no system Python
python scripts/fetch-python-standalone.py

# (Optional) Download and verify the OFL-1.1 static TrueType PDF font pack (stages into bundle/fonts/)
python scripts/fetch-pdf-fonts.py

# Preview or build a portable archive (includes OCCT by default; auto-bundles standalone Python and PDF fonts if staged)
./scripts/package-release.ps1 -DryRun
./scripts/package-release.ps1 -WithoutOcct -WithPdfFonts
# Also accepts -WithoutPdfFonts or -PdfFontsDir <path>
```

On Linux and macOS, use `./scripts/package-release.sh` (`--dry-run`, `--cli-only`, `--without-occt`, `--with-python`, `--without-python`, `--with-pdf-fonts`, `--without-pdf-fonts`, `--pdf-fonts-dir <path>`).

> **Offline & Privacy Environment Fuses**: Both the Desktop app and `dev-server.mjs` respect `AICAD_OFFLINE=1` (forces `airgapped` mode), `AICAD_TELEMETRY=0`, and `DO_NOT_TRACK=1`, and store logs and telemetry state under per-user app data directories (overridable via `AICAD_LOG_DIR` and `AICAD_TELEMETRY_DIR`). See [Studio Workbench Guide](workbench-guide.md#6-privacy-diagnostics--offline-run-modes).

---

## 5. Install the Python SDK & Run Examples

```sh
# Install the official Python SDK (aicad)
python -m pip install -e packages/python-sdk

# Run the three end-to-end scripts (requires a built cad-cli)
python -X utf8 examples/developer-platform/01_inspect_and_measure.py
python -X utf8 examples/developer-platform/02_parametric_commit_and_verify.py
python -X utf8 examples/developer-platform/03_branch_preview_and_promote.py
```

`cad-agent` uses `aicad` for profile verification. For local agent development, install both packages in editable mode from the repository root:

```sh
python -m pip install -e packages/python-sdk -e services/cad-agent
```

---

## Next Steps

- Learn the UI and shortcuts: [Studio Workbench Guide](workbench-guide.md)
- Configure interface languages, drawing standards, and PDF fonts: [Languages, Drawing Standards & PDF Fonts](i18n-and-drawing-standards.md)
- Connect external AI agents or script with Python: [AI Ecosystem, MCP & Python SDK Guide](agent-and-mcp-guide.md)
