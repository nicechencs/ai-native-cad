# Changelog / 更新日志

All notable user-facing changes to **AI-Native CAD** are documented in this file.
本文件记录 **AI-Native CAD** 每个公开版本的实质性功能与修复变更。

---

## [0.1.5] - 2026-12-02

### Highlights / 核心更新

- **End-to-End 4-Language Localization / 全链路四语本地化（`en` / `zh-CN` / `ja` / `de`）**
  - Completed full localization across the Studio Workbench (Ribbon, all 7 Settings tabs, File Backstage, Feature Dashboard, fault-tolerant feature & virtual assembly trees, property inspector, interactive 2D sketch canvas, viewport HUD, validation & import/export dialogs, localized command-line parser, QWERTZ/JIS/IME shortcut handling, NFKC engineering number input with regional decimal formatting, and `/?pseudo=1` layout inspection), `cad-cli --lang` / `AICAD_LOCALE`, `cad-cli lsp` locale negotiation & localized hover/completion docs, and `cad-agent --locale` multilingual CAD terminology normalization.
- **4 Engineering Drawing Standards & 3 PDF Font Modes / 四大工程制图标准与三模式 PDF 字体引擎**
  - Added end-to-end support for `GB/T`, `DIN/ISO`, `JIS`, and `ASME` associative 2D engineering drawings with automatic first- and third-angle projection layout, ISO (`A0`–`A4`) & ANSI (`ANSI-A`–`ANSI-E`) paper formats, UTF-8 DXF text styles, and 3 vector PDF font modes (`embed_subset`, `reference_only`, `outline_paths`) backed by an optional bundled SIL `OFL-1.1` static TrueType font pack (`NotoSans-Regular.ttf`, `BIZUDGothic-Regular.ttf`, `ZCOOLXiaoWei-Regular.ttf`) with pinned SHA-256 verification.
- **Signed Desktop Auto-Updates, Release Packaging & Bilingual Guides / 桌面签名自动更新、跨平台打包与双语指南**
  - Localized Tauri v2 Ed25519-signed desktop auto-updater notifications and status messages (`latest.json` + `.sig`), added isolated release bundle smoke verification for bundled `locales/` catalogs and `fonts/` glyph embedding across Windows, Linux, and macOS, and added bilingual localization & drawing standards documentation (`docs/{zh,en}/i18n-and-drawing-standards.md`).

---

## [0.1.4] - 2026-12-01

### Highlights / 核心更新

- **Parametric CAD, Standard Parts, Multi-Language & Simulation / 参数化造型、标准件、多语言与仿真**
  - Ships full 2D/3D parametric modeling (NURBS & elliptical arc sketches, formula-driven curves, sketch patterns, variable-radius fillets, `split_body`), ISO 53 gears, DIN 6885 keyways, DIN 2095 springs, IGES/URDF/OpenUSD export, 4 engineering drawing standards (`GB/T`, `DIN/ISO`, `JIS`, `ASME`) with first- and third-angle projections, 3 PDF font export modes (`embed_subset`, `reference_only`, `outline_paths`) backed by an optional bundled OFL-1.1 TrueType font pack (`NotoSans-Regular.ttf`, `BIZUDGothic-Regular.ttf`, `ZCOOLXiaoWei-Regular.ttf`), and 4-language Workbench, CLI, LSP, and AI agent support (`en`, `zh-CN`, `ja`, `de`).
- **Desktop Workbench & Cryptographically Signed Auto-Updates / 桌面工作台与签名自动更新**
  - Includes single-instance `cad-cli open`, `.aicad` file associations, SQLite CAS snapshots, bundled OCCT 7.9+ & standalone Python 3.12 runtime, and Ed25519-signed Tauri v2 updates (`latest.json` + `.sig`) across Windows, Linux, and macOS.
- **Windows Packaging Fix / Windows 打包修复**
  - Fixed Windows release bundling so OCCT runtime directories are appended rather than prepended to `PATH`, and host `python`/`pip` resolution safely skips minimal `pip`-less Python executables shipped inside prebuilt OCCT environments.

---

## [0.1.3] - 2026-12-01

### Highlights / 核心更新

- **Parametric CAD, Mechanical Standard Parts & Simulation / 参数化造型、标准件与仿真导出**
  - Includes 2D B-Spline NURBS & elliptical arc sketches, formula-driven 2D/3D curves, linear/polar sketch patterns, `ExtrudeDepthSpec`, variable-radius fillets, `split_body`, ISO 53 spur & helical gears, DIN 6885 keyway bores, DIN 2095 helical springs, GB/T 2D associative auto-dimensioning (SVG/DXF/vector PDF), plus IGES, URDF, and OpenUSD (`.usda`) export.
- **Desktop Workbench & Signed Auto-Updates / 桌面工作台与签名自动更新**
  - Includes single-instance `cad-cli open`, `.aicad` file associations, SQLite CAS snapshots, bundled OCCT 7.9+ & standalone Python 3.12 runtime, and cryptographic Ed25519 signed Tauri v2 updates (`latest.json` + `.sig`).
- **Cross-Platform Packaging & Portability Fixes / 跨平台打包与可移植性修复**
  - Resolved Windows OCCT prebuilt fetcher executable lookup when PowerShell module wrapper functions shadow `micromamba.exe`.
  - Replaced floating-point `std::from_chars` / `std::to_chars` calls in `occt_xcaf.cpp` and `format_adapters.cpp` with locale-independent strict parsing/formatting for AppleClang libc++ (`macos-arm64`) compatibility.
  - Sanitized release signing secret handling against accidental UTF-8 BOM injection across Windows, Linux, and macOS release workflows.

---

## [0.1.2] - 2026-12-01

### Highlights / 核心更新

- **Parametric Curves & Mechanical Engineering Features / 参数化曲线与机械工程特征**
  - Added 2D B-Spline NURBS and elliptical arc sketch entities, 2D/3D formula-driven parametric curves, linear and polar 2D sketch patterns, `ExtrudeDepthSpec` (`through_all` / `up_to_face`), variable-radius fillets, `split_body`, and primitive spheres/tori across the IR, evaluator, KCL 2.0, LSP, MCP, Python SDK, and Studio UI.
  - Added standard mechanical generators for ISO 53 spur & helical gears, DIN 6885 keyway bores, and DIN 2095 helical springs (`cad-stdlib`, `cad-api`, `cad-mcp`, and `aicad` Python SDK).
- **2D Auto-Dimensioning & Sheet Metal Drawings / 二维自动标注与钣金工程图**
  - Added first-principles GB/T associative 2D auto-dimensioning with exact OCCT analytic hidden-line removal (true arcs in SVG, DXF, and vector PDF exports), automatic section cutting-plane advisor, sheet-metal flat-pattern auto-dimensioning with bend tables, and assembly balloon/BOM views.
- **Simulation & Physics Interop / 仿真与工业格式互操作**
  - Added IGES export, deterministic URDF and OpenUSD (`.usda`) physics export with exact mesh inertia tensors, plus GPU surface deviation and revolve recognition.
- **Desktop Workbench & Workflow / 桌面工作台与稳定性**
  - Added single-instance `cad-cli open` / `--open` routing, `.aicad` file association, interactive display environment guards, SQLite single-transaction CAS snapshots, nested `.cadpack` session path preservation, and signed Tauri v2 automatic updates (`latest.json`).
- **Cross-Platform Release Packaging / 跨平台发版与自动更新打包**
  - Switched Linux/macOS OCCT 7.9+ packaging to transitive ELF/Mach-O shared-library dependency closure, aligned cross-platform release runners (`windows-x64`, `linux-x64`, `macos-arm64`), and enforced signed `.sig` + `latest.json` verification on release tags.

---

## [0.1.1] - 2026-11-30

- Synchronized workspace versioning (`bump-version.py`) across Rust, Node/pnpm, Tauri, and Python packages.
- Isolated Tauri release bundle smoke tests outside the source checkout and sanitized bundle execution environments.

---

## [0.1.0] - 2026-11-24

- Initial public open-source release of AI-Native CAD (`.aicad` SQLite container, `.kcl` language & LSP, Studio Web/Desktop workbench, `cad-cli`, `cad-mcp`, `aicad` Python SDK, and `services/cad-agent`).
