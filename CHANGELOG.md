# Changelog / 更新日志

All notable user-facing changes to **AI-Native CAD** are documented in this file.
本文件记录 **AI-Native CAD** 每个公开版本的实质性功能与修复变更。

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
