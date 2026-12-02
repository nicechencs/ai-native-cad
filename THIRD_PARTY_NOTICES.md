# Third-Party Notices & License Compliance / 第三方许可与合规说明

AI-Native CAD source code is licensed under the **GNU Lesser General Public License v2.1 or later (`LGPL-2.1-or-later`)** ([LICENSE](LICENSE)), aligned with OpenCASCADE Technology (LGPL-2.1) while remaining compatible with Apache-2.0 and MPL-2.0 dependencies via the "or later" clause.

AI-Native CAD 主仓库源码采用 **GNU 宽通用公共许可证 v2.1 或更高版本（`LGPL-2.1-or-later`）**（见 [LICENSE](LICENSE)），与 OpenCASCADE（LGPL-2.1）保持协议对齐，同时通过 `or-later` 条款兼容 Rust/Tauri 生态中的 Apache-2.0 与 MPL-2.0 依赖。以下说明核心第三方组件的许可关系与边界。

---

## 1. OpenCASCADE Technology (OCCT) — LGPL-2.1 (Optional Dynamic Link)

- **Component**: Optional authoritative B-Rep geometry kernel accessed via `cpp/occt-bridge` (`--features occt-ffi`) and prebuilt runtime packages fetched by `scripts/fetch-occt-prebuilt.ps1` / `scripts/fetch-occt-prebuilt.sh`.
- **License**: GNU Lesser General Public License v2.1 (LGPL-2.1) with Open CASCADE Exception.
- **Compliance Boundary**:
  - Default pure-Rust builds (`cargo build --workspace --locked`) have **zero compile-time or runtime dependency on OCCT**.
  - When `--features occt-ffi` is enabled, OCCT is linked **strictly as a dynamic shared library** (`.dll` / `.so` / `.dylib`) behind the C ABI boundary (`cpp/occt-bridge/include/occt_bridge.h`), allowing end users to replace or relink the OCCT runtime libraries independently.
  - Prebuilt OCCT binaries are not committed to this repository; they are downloaded on demand from `conda-forge` (`occt`) or supplied by the user's environment.
- **中文说明**：默认纯 Rust 构建不依赖 OCCT；启用 `--features occt-ffi` 时，OCCT 严格通过 C ABI 动态链接库（`.dll` / `.so` / `.dylib`）隔离调用，遵循 LGPL-2.1 允许用户独立替换动态库的合规要求，预编译二进制不提交至源码仓库。

## 2. Core Rust, Frontend & Python Ecosystem

| Layer / 层级 | Key Dependencies / 核心依赖 | License / 许可证 |
| :--- | :--- | :--- |
| **Rust Core (`crates/`)** | `serde`, `clap`, `rusqlite` (SQLite bundled, public domain), `zstd`, `wgpu`, `bytemuck`, `nalgebra`, `tauri` | MIT / Apache-2.0 / BSD / MPL-2.0 / Public Domain |
| **Desktop Shell (`apps/desktop/`)** | `Tauri v2` runtime & updater (`tauri-plugin-updater`); uses Windows system `WebView2` / macOS `WKWebView` / Linux `WebKitGTK` | MIT / Apache-2.0 (`WebView2` is a Microsoft OS/runtime component) |
| **Frontend (`apps/studio-ui/`)** | `react`, `react-dom`, `monaco-editor`, `@monaco-editor/react`, `vite`, `typescript`, `occt-import-js` (LGPL-2.1 WASM module for optional browser STEP preview) | MIT / Apache-2.0 / LGPL-2.1 (`occt-import-js`) |
| **Python SDK & Agent Core (`packages/`, `services/`)** | When used from source without optional `[pdf]` / `[llm]` extras: **Python 3.12+ standard library only** | PSF-2.0 License |
| **Bundled Desktop Agent Extras (`[pdf]`, Optional)** | Release installers/portable bundles optionally ship standalone CPython 3.12 (`python-build-standalone`), `Pillow`, and `PyMuPDF` (`fitz`) for 2D PDF drawing rasterization (omit via `--skip-python-deps` / `--without-python`) | PSF-2.0 / MIT-CMU (`Pillow`) / **AGPL-3.0-or-later** or Artifex commercial (`PyMuPDF`) |

## 3. Optional PDF Font Pack / 可选 PDF 字体包

Desktop distributions can include three unmodified TrueType fonts under the **SIL Open Font License 1.1 (`OFL-1.1`)**. The bundle includes the upstream copyright and license text. The manifest pins source revisions, filenames, locale coverage, and SHA-256 checksums. [Font manifest](assets/fonts/manifest.json)

| Font / 字体 | Bundle File / 文件名 | Locales / 语言 |
| :--- | :--- | :--- |
| Noto Sans Regular | `NotoSans-Regular.ttf` | `en`, `de` |
| BIZ UD Gothic Regular | `BIZUDGothic-Regular.ttf` | `ja` |
| ZCOOL XiaoWei Regular | `ZCOOLXiaoWei-Regular.ttf` | `zh-CN` |

Use `--without-pdf-fonts` when staging or packaging a custom distribution to omit the pack.

桌面发行包可附带以上三款未经修改的 TrueType 字体，采用 **SIL 开放字体许可证 1.1（`OFL-1.1`）**，并附带上游版权声明和许可全文。清单锁定字体来源、文件名、适用语言与 SHA-256 校验值。自定义打包时可用 `--without-pdf-fonts` 省去字体包。

## 4. Prohibited Copyleft & Proprietary SDK Boundary

- **GPLv3 / strong copyleft modules in core geometry kernels** (Rust crates and C++ `occt-bridge` / `cad-geomd`) are not permitted. Optional PDF drawing rasterization inside the desktop agent's isolated Python environment uses `PyMuPDF` (`AGPL-3.0-or-later`), which is dynamically invoked out-of-process and can be omitted from custom distributions via `--skip-python-deps` / `--without-python`.
- **Commercial format/kernel SDKs** (e.g. proprietary CAD exchange adapters) are never bundled into this open-source repository; any future enterprise adapter must load dynamically across an out-of-process or ABI plugin boundary.
