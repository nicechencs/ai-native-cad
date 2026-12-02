# 快速开始与构建指南

[English](../en/getting-started.md) | **简体中文** | [文档索引](../README.md)

本指南带你从零编译 `cad-cli` 命令行工具、按需启用高精度 OpenCASCADE (`OCCT`) 内核、启动网页和桌面工作台，以及安装 Python 工具包。

---

## 0. 下载安装包直接使用（无需编译环境）

如果你只是想直接安装使用桌面工作台、命令行工具与内置 AI 助手，请前往 [GitHub Releases](https://github.com/nicechencs/ai-native-cad/releases) 下载对应平台的预构建产物（已内置 OCCT 7.9+ 动态库、独立 Python 3.12 运行时、可选 OFL-1.1 PDF 字体包 `fonts/`、本地化语言目录 `locales/`、`docs/`、`skills/aicad-engineering/`、`examples/` 示例工程，以及 `LICENSE` / `THIRD_PARTY_NOTICES.md` / `CHANGELOG.md`）：

- **Windows（x64）**：
  - **正式安装版（推荐，`AI-Native-CAD-Studio_<版本>_x64-setup.exe`）**：支持一键安装/卸载、`.aicad` 工程双击文件关联与签名自动更新（依赖 Windows 10/11 系统自带的 WebView2 运行时）。由于目前尚未购买商业微软 Authenticode 代码签名证书，首次安装或自动升级时如遇到 Windows SmartScreen 提示“Windows 已保护你的电脑 / 未知发布者”，点击 **“更多信息 → 仍要运行”** 即可继续（更新包本身通过内置 Ed25519 公钥做完整性防篡改校验）。
  - **便携免安装版（`ai-native-cad-v<版本>-windows-x64.zip`）**：解压后双击 `ai-native-cad-desktop.exe` 或命令行运行 `cad-cli.exe` 即可使用，**不支持应用内自动更新**。
- **macOS（Apple Silicon `aarch64`）**：
  - 打开 `AI-Native-CAD-Studio_<版本>_aarch64.dmg` 并将应用拖入 `/Applications`（便携压缩包为 `ai-native-cad-v<版本>-macos-arm64.tar.gz`）。首次运行未公证应用如遇 Gatekeeper 拦截，可右键应用点击 **「打开」**，或在 **系统设置 → 隐私与安全性** 中点击 **「仍要打开」**；正式 `.app` 安装包支持通过签名 `.app.tar.gz` 自动更新。
- **Linux（x64）**：
  - 赋予 `AI-Native-CAD-Studio_<版本>_amd64.AppImage` 可执行权限后运行（`chmod +x AI-Native-CAD-Studio_*.AppImage && ./AI-Native-CAD-Studio_*.AppImage`）；若系统缺少 FUSE（如部分 Ubuntu/容器环境），请安装 `libfuse2` 或附加 `--appimage-extract-and-run` 运行。便携归档为 `ai-native-cad-v<版本>-linux-x64.tar.gz`。
- **签名自动更新说明**：
  - 通过正式安装包（`setup.exe` / `.dmg` / `.AppImage`）安装的桌面端在默认 `online` 模式下，启动时会自动向 `https://github.com/nicechencs/ai-native-cad/releases/latest/download/latest.json` 检查新版并通过内嵌 Ed25519 公钥校验 `.sig` 签名，也可随时在工作台右上角 **设置 → 软件更新与关于…** 手动检查或下载升级；当切换为 `airgapped`、`intranet-relay` 或设置 `AICAD_OFFLINE=1` 时会自动抑制公网更新检查。

---

## 1. 环境准备

| 工具 | 最低要求 | 用来做什么 |
| :--- | :--- | :--- |
| **Rust 工具链** | 支持 Rust 2024 Edition（`cargo` / `rustc`） | 编译核心引擎、命令行工具与桌面端后端 |
| **Node.js 与 pnpm** | Node.js `>= 22`、`pnpm >= 9`（不要用 `npm`） | 编译和运行 Studio 网页/桌面工作台界面 |
| **Python** | Python `>= 3.12` | 运行 `aicad` Python 工具包、内置 `cad-agent` 与辅助脚本 |
| **CMake + C++20 + OCCT 7.9+**（可选） | CMake 3.22+、MSVC / Clang / GCC | 启用高精度实体造型、STEP/IGES 互操作与精确工程图消隐 |

### 统一开发命令入口（`pnpm cad` / `scripts/dev.py`）

仓库根目录提供了零外部依赖的跨平台统一命令行入口 `scripts/dev.py`（也可通过 `pnpm cad <subcommand>` 调用，支持全局或子命令 `--dry-run` 预览命令）：

```sh
pnpm cad list                                  # 查看全部子命令与示例
pnpm cad check                                 # 运行代码检查（cargo check + pnpm typecheck 等）
pnpm cad build [--target all|rust|cli|ui|desktop] [--release]
pnpm cad dev [--target web|web-hot|desktop]    # 启动本地网页或桌面工作台
pnpm cad package [--cli-only] [--without-occt] [--dry-run]
pnpm cad clean [--all] [--test-bins] [--cargo-cache] [--dry-run]  # 清理可重建缓存、临时输出与过期 Cargo 产物
```

未安装 pnpm 或希望直接用 Python 调用时，可替换为 `python -X utf8 scripts/dev.py <subcommand>`。

---

## 2. 路线 A：轻量模式快速上手（纯 Rust，不用装 C++）

如果只想先体验参数化建模、命令行检查与常见网格导入（3MF / STL / OBJ / glTF），直接编译默认工作区即可：

```sh
# 1. 编译所有 Rust 模块
cargo build --workspace --locked

# 2. 检查示例零件（验证语法、物理单位、封闭性与尺寸范围）
cargo run -p cad-cli -- check examples/mvp-tier1-plates/01_mounting_plate.kcl --json

# 3. 导出两件轴承座装配体的 STEP、3D 网格、DXF 与 2D 工程图 SVG
cargo run -p cad-cli -- build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --out-step tmp_out/bearing_asm.step \
  --out-mesh tmp_out/bearing_asm.mesh.json \
  --out-dxf tmp_out/bearing_asm.dxf \
  --out-drawing tmp_out/bearing_asm.drawing.svg \
  --json

# 4. 单独导出装配体中的某一个子零件
cargo run -p cad-cli -- build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --component comp_0_HousingBase \
  --out-step tmp_out/housing_base.step \
  --json

# 5. 检查外部 3MF 网格并编译预览
cargo run -p cad-cli -- inspect examples/mvp-tier4-import/assets/custom_rel.3mf --json
cargo run -p cad-cli -- build examples/mvp-tier4-import/custom_rel.kcl \
  --workspace-root examples/mvp-tier4-import \
  --out-mesh tmp_out/custom_rel.mesh.json \
  --json

# 6. 查看内置 .aicad 示例工程并导出为 .kcl 文本脚本
cargo run -p cad-cli -- project inspect examples/aicad-projects/01_mounting_plate.aicad --json
cargo run -p cad-cli -- project emit-kcl examples/aicad-projects/01_mounting_plate.aicad

# 7. 检查 OS/GPU/OCCT 运行时、本地日志目录与隐私闸门状态
cargo run -p cad-cli -- doctor --json
```

> **可选编译期裁剪遥测模块**：`cad-cli`（`default = ["wgpu-renderer", "wgpu-compute", "telemetry"]`）与桌面端默认包含 `cad-telemetry`（默认严格关闭、绝不自动外发）。如需在 `cad-cli` 中仅裁剪网络上报与 Spool 代码同时保留 GPU 渲染与计算，请使用 `--no-default-features --features wgpu-renderer,wgpu-compute` 编译（单独使用 `--no-default-features` 会一并关闭含 `telemetry` 在内的全部默认特性；两种方式下 `doctor`、本地纯明文 `export-summary` 与本地日志均保持完整可用）。

---

## 3. 路线 B：启用高精度 OCCT 内核（`--features occt-ffi`）

需要导入导出精确 STEP AP242 / IGES / BREP、执行复杂圆角/倒角/抽壳、精确实体布尔运算或 L4 STEP 往返验证时，需要编译 `cpp/occt-bridge` 并链接 OpenCASCADE 7.9+ 动态库。

### Windows（PowerShell + Visual Studio 开发者环境 + `micromamba` 或 `conda`）

```powershell
# 1. 下载预编译 OCCT 动态库（先预览计划再下载）
./scripts/fetch-occt-prebuilt.ps1 -DryRun
./scripts/fetch-occt-prebuilt.ps1

# 2. 编译 C++ 桥接动态库（构建完成后会自动同步运行库到输出目录）
cmake -S cpp/occt-bridge -B build/occt-bridge
cmake --build build/occt-bridge --config Release

# 如需额外复制到指定目录，可手动运行：
# python scripts/sync-occt-runtime.py --dest <release_dir>

# 3. 使用独立 target 目录编译支持 OCCT 的 cad-cli（自动复制所需动态库）
cargo build -p cad-cli --features occt-ffi --target-dir target/occt-ffi --locked

# 4. 验证环境并测试导入 STEP 模型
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

> **常见缺库排查**：编译 `--features occt-ffi` 时，构建脚本会自动查找并复制所需的 OCCT 动态库。如需手动指定路径，可设置 `OCCT_BRIDGE_LIB_DIR` 或 `OCCT_RUNTIME_BIN_DIR`（也可用 `AICAD_STAGE_OCCT_RUNTIME=0` 或 `AICAD_AUTO_BUILD_OCCT_BRIDGE=0` 关闭自动步骤）。如果在 Windows 上直接运行出现 `0xC0000135`（缺少动态库），改用 `./scripts/run-cad-cli-occt.ps1` 启动即可定位缺失文件。

---

## 4. 启动 Studio 工作台（网页端与桌面端）

### 网页工作台（连接本地编译器）

```sh
pnpm install
cargo build -p cad-cli --locked
pnpm build
pnpm dev:server
```

执行完上面命令后，打开浏览器访问 `http://127.0.0.1:5173/` 即可使用 Studio 界面（访问 `/legacy` 可切到旧版界面；如果未先运行 `pnpm build`，`/` 也会显示旧版界面）。

如果想在网页工作台中使用高精度 OCCT 内核，请在启动前把环境变量 `CAD_CLI_BIN` 设为 `target/occt-ffi/debug/cad-cli(.exe)`，并确保 OCCT 动态库在系统搜索路径中。

如果需要边改前端代码边看效果（热更新模式），请开两个终端：

```powershell
# PowerShell 终端 1：启动编译 API 服务
$env:PORT = '4173'; pnpm dev:server

# PowerShell 终端 2：启动前端开发服务并转发 /api 请求
$env:CAD_STUDIO_API_PROXY = 'http://127.0.0.1:4173'; pnpm dev
```

```sh
# macOS / Linux
PORT=4173 pnpm dev:server
CAD_STUDIO_API_PROXY=http://127.0.0.1:4173 pnpm dev
```

### Tauri 桌面工作台

桌面端直接内置核心引擎（含 STEP / 3MF / DXF / SVG 导出和外部 AI 联动服务），不用单独启动 Node 服务。

- **Windows x64 一键打包（含 OCCT）**：直接双击仓库根目录的 `build.cmd`，会在 `dist/build/` 生成桌面端、命令行工具、OCCT 动态库与便携压缩包。首次构建会自动通过 `PATH` 中的 `micromamba` 或 `conda` 拉取 OCCT；缺少编译工具时会直接报错中止，不会悄悄退回纯 Rust 版。
- **Windows 启动桌面端**：双击 `start-desktop.cmd`。它按 EXE 的修改时间，从 `dist/build/` 和 `dist/release/` 中启动最新的完整包。改动源码后，先运行 `build.cmd` 重新打包。
- **纯 Rust 模式构建桌面端**或 **本地打便携包**：

```sh
# 纯 Rust 模式构建桌面端
pnpm build:desktop

# （可选）下载独立 Python 3.12 运行时，让内置 AI 助手不依赖系统 Python
python scripts/fetch-python-standalone.py

# （可选）下载并校验 OFL-1.1 静态 TrueType PDF 字体包（打包时会暂存至 bundle/fonts/）
python scripts/fetch-pdf-fonts.py

# 使用打包脚本预览或生成便携压缩包（默认包含 OCCT；存在独立 Python 与 PDF 字体包时也会自动打入）
./scripts/package-release.ps1 -DryRun
./scripts/package-release.ps1 -WithoutOcct -WithPdfFonts
# 也支持 -WithoutPdfFonts 或 -PdfFontsDir <路径>
```

Linux / macOS 下对应脚本为 `./scripts/package-release.sh`（支持 `--dry-run`、`--cli-only`、`--without-occt`、`--with-python`、`--without-python`、`--with-pdf-fonts`、`--without-pdf-fonts`、`--pdf-fonts-dir <路径>`）。

> **离线与隐私环境变量熔断**：桌面端与网页服务 `dev-server.mjs` 均统一遵守 `AICAD_OFFLINE=1`（强制进入 `airgapped` 离线隔离模式）、`AICAD_TELEMETRY=0` 与 `DO_NOT_TRACK=1`，并将日志与遥测配置保存在用户级数据目录中（可通过 `AICAD_LOG_DIR` 与 `AICAD_TELEMETRY_DIR` 覆盖）。详见 [Studio 工作台使用指南](workbench-guide.md#6-隐私设置故障诊断与离线运行模式)。

---

## 5. 安装 Python 工具包与运行示例

```sh
# 安装官方 Python SDK（aicad）
python -m pip install -e packages/python-sdk

# 运行三个端到端示例（需先编译 cad-cli）
python -X utf8 examples/developer-platform/01_inspect_and_measure.py
python -X utf8 examples/developer-platform/02_parametric_commit_and_verify.py
python -X utf8 examples/developer-platform/03_branch_preview_and_promote.py
```

内置 `cad-agent` 依赖 `aicad` 做轮廓检验。本地开发 Agent 时，请在仓库根目录同时安装两个包：

```sh
python -m pip install -e packages/python-sdk -e services/cad-agent
```

---

## 下一步

- 界面操作与快捷键：[Studio 工作台使用指南](workbench-guide.md)
- 设置界面语言、制图标准与 PDF 字体：[多语言、制图标准与 PDF 字体](i18n-and-drawing-standards.md)
- 连接外部 AI 助手或写 Python 脚本：[AI 生态、MCP 与 Python SDK 指南](agent-and-mcp-guide.md)
