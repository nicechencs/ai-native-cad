# AI-Native CAD

[English](./README.en.md) | **简体中文**

AI-Native CAD 是一个面向参数化机械设计与人机协同的开源 CAD 平台。它以带物理单位的 **`.aicad` 工程文件** 为核心，同时支持桌面/网页工作台画图、`.kcl` 代码建模、Python 脚本生成，以及连接外部或内置 AI 助手协同设计。

> **能力与边界说明**：当前版本聚焦**参数化机械零件与刚体装配**。默认提供纯 Rust 轻量模式（无需 C++ 环境，可快速编译并导入常见网格），也支持启用 `--features occt-ffi` 连接 OpenCASCADE (`OCCT 7.9+`) 实现高精度实体造型与 STEP/IGES 互操作。所有检查均遵循如实汇报原则：未启用高精度内核或未运行的检查会明确标注 `UNKNOWN`，绝不冒充通过。详见 [导入导出与五级验证](docs/zh/import-export-and-verification.md)。

---

## 核心特性

- **统一工程格式（`.aicad`）**：把带单位的参数、2D 草图约束、3D 特征步骤、材料公差、大体积附件和修改历史存在同一个 SQLite 单文件工程中（完整保存多分支、操作日志 `oplog` 与 `redo` 栈），并支持按活动分支快照与 Git 友好目录形态转换（`pack` / `unpack`）。
- **三种方式同步设计同一份模型**：
  - **Studio 工作台（Web + Tauri 桌面端）**提供 NX/Creo 操作方式（可切换 SolidWorks 或触控板模式）、实时剖切与爆炸图，以及选中面或边后按 `Alt + A` 发起的局部 AI 修改。交互式 2D 草图画布支持绘制线段、矩形、圆和圆弧，并提供捕捉和约束反馈。关联工程图可直接导出原生矢量 PDF。
  - **`.kcl` 建模语言**支持编译期物理单位检查和选面消歧提示，并可与 `.aicad` 工程 1:1 无损互转。编辑器可通过 `cad-cli lsp --stdio` 启动语言服务器，获取补全和诊断。
  - **官方 Python 工具包（`aicad`）**：适合用代码批量生成零件、管理预览分支和自动导出（见 [packages/python-sdk](packages/python-sdk/README.md) 与 [examples/developer-platform](examples/developer-platform/README.md)）。
- **AI 助手安全协同**：
  - 通过 `cad-cli mcp` 提供 8 个精简工具与标准件/材料资源目录，支持桌面端实时联动（Live-Attach）、无头模式和本机 HTTP（配置模板见 [skills/aicad-engineering/SKILL.md](skills/aicad-engineering/SKILL.md)）。
  - AI 的修改默认先落在隔离的**预览分支**上，在工作台确认无误后才合入正式模型；`services/cad-agent` 也提供内置规划与多方案对比服务（见 [services/cad-agent/README.md](services/cad-agent/README.md)）。
- **常见格式与五级自动质检**：支持 `STEP AP242`、`IGES`、`BREP`、`3MF`、`STL`、`OBJ`、`glTF/GLB`、`DXF` 与 `SVG` 工程图，并通过 L0–L4 五级检查输出 `PASS / FAIL / UNKNOWN` 报告。

---

## 5 分钟快速开始

### 1. 编译命令行工具（纯 Rust，无需 C++）

前置要求：支持 Rust 2024 Edition 的 Rust 工具链。

```sh
# 编译整个 Rust 工作区
cargo build --workspace --locked

# 查看 cad-cli 全部命令
cargo run -p cad-cli -- --help

# 检查示例安装板（验证单位、封闭性与体积）
cargo run -p cad-cli -- check examples/mvp-tier1-plates/01_mounting_plate.kcl --json

# 导出装配体的 STEP、3D 网格、DXF 与 2D 工程图 SVG
cargo run -p cad-cli -- build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --out-step tmp_out/bearing_asm.step \
  --out-mesh tmp_out/bearing_asm.mesh.json \
  --out-dxf tmp_out/bearing_asm.dxf \
  --out-drawing tmp_out/bearing_asm.drawing.svg \
  --json

# 查看内置 .aicad 示例工程并导出为 .kcl 代码
cargo run -p cad-cli -- project inspect examples/aicad-projects/01_mounting_plate.aicad --json
cargo run -p cad-cli -- project emit-kcl examples/aicad-projects/01_mounting_plate.aicad
```

> 如需启用高精度实体建模、STEP/IGES/BREP 互操作与精确工程图消隐，请按 [快速开始与构建指南](docs/zh/getting-started.md) 使用 `--features occt-ffi`。

### 2. 启动 Studio 工作台（网页 / 桌面端）

前置要求：Node.js 22+ 与 pnpm 9+。

```sh
pnpm install
cargo build -p cad-cli --locked

# 方式 A：构建界面并启动本地服务（访问 http://127.0.0.1:5173）
pnpm build
pnpm dev:server

# 方式 B：前端热更新开发（两个终端分别运行）
# 终端 1（macOS/Linux: PORT=4173 pnpm dev:server | PowerShell: $env:PORT='4173'; pnpm dev:server）
# 终端 2（macOS/Linux: CAD_STUDIO_API_PROXY=http://127.0.0.1:4173 pnpm dev）
```

Tauri 桌面端直接内置本地核心引擎，无需启动 Node 服务；本地构建桌面端与便携压缩包的方式见 [快速开始与构建指南](docs/zh/getting-started.md)。

### 3. 运行 Python 示例与检查 AI 接入环境

```sh
# 跨平台统一开发入口（查看所有子命令、检查或启动工作台）
pnpm cad list
# 或: python -X utf8 scripts/dev.py list

# 运行 Python SDK 示例（需 Python 3.12+ 与已编译的 cad-cli）
python -X utf8 examples/developer-platform/01_inspect_and_measure.py

# 检查本地 CLI、OCCT 状态、MCP 与桌面联动状态
cargo run -p cad-cli -- doctor-agent --json
```

---

## 文档导航

完整双语目录与快速导览见 [docs/README.md](docs/README.md)：

| 简体中文 | English | 适合用来做什么 |
| :--- | :--- | :--- |
| [快速开始与构建指南](docs/zh/getting-started.md) | [Getting Started](docs/en/getting-started.md) | 环境安装、纯 Rust / OCCT 编译、启动工作台与本地打包 |
| [Studio 工作台使用指南](docs/zh/workbench-guide.md) | [Workbench Guide](docs/en/workbench-guide.md) | 界面分区、鼠标操作、创建特征、用 AI 改图与导入导出 |
| [多语言、制图标准与 PDF 字体](docs/zh/i18n-and-drawing-standards.md) | [Languages, Drawing Standards & PDF Fonts](docs/en/i18n-and-drawing-standards.md) | 4 语界面与数字格式、GB/T / DIN/ISO / JIS / ASME 标准及 PDF 字体模式 |
| [`.aicad` 混合容器与特征图](docs/zh/aicad-container-and-ir.md) | [`.aicad` Container & IR](docs/en/aicad-container-and-ir.md) | 了解 `.aicad` 文件结构、特征图、缓存与命令行管理 |
| [CAD-DSL (`.kcl`) 语言参考](docs/zh/cad-dsl-reference.md) | [CAD-DSL Reference](docs/en/cad-dsl-reference.md) | 学习 `.kcl` 语法、草图约束、3D 特征、钣金与选面规则 |
| [`cad-cli` 命令行参考](docs/zh/cli-reference.md) | [CLI Reference](docs/en/cli-reference.md) | 查看全部 19 个顶层命令、`project` 子命令、诊断/遥测、环境变量与退出码 |
| [AI 生态、MCP 与 Python SDK](docs/zh/agent-and-mcp-guide.md) | [Agent & MCP Guide](docs/en/agent-and-mcp-guide.md) | 接入外部 AI 助手、使用内置 `cad-agent` 与 `aicad` Python SDK |
| [导入导出与五级验证](docs/zh/import-export-and-verification.md) | [Import/Export & Verification](docs/en/import-export-and-verification.md) | 格式支持边界、破损模型修复、五级检查与常见报错处理 |

---

## 仓库目录速览

```text
ai-native-cad/
├── crates/                 # 28 个 Rust 核心模块（数学公差、IR、拓扑、容器、求值、OCCT 桥接、渲染、遥测、MCP、CLI）
├── cpp/                    # C++20 OCCT 动态链接桥接（occt-bridge）与几何服务骨架（cad-geometry-engine）
├── apps/
│   ├── studio-ui/          # React 19 网页工作台前端
│   └── desktop/            # Tauri v2 桌面端宿主
├── packages/
│   ├── python-sdk/         # 官方 Python 工具包（aicad）
│   └── workbench-shared/   # Web 与桌面端共用的 TypeScript 类型与二进制解码器
├── services/cad-agent/     # 内置 Python 多智能体规划与分支探索服务
├── skills/aicad-engineering/ # 面向 Claude Code / Codex / Cursor / Grok 的 MCP 配置模板
├── locales/                # 多语言清单、术语表与 8 命名空间翻译目录（en / zh-CN / ja / de）
├── assets/fonts/           # 随包 OFL-1.1 静态 TrueType PDF 字体清单（manifest.json）
├── examples/               # 示例模型库（.kcl 零件/装配、外部导入样例、.aicad 工程、Python 示例）
├── schemas/                # 跨语言 JSON Schema 与标准材料库（materials.json / contracts-ssot.json）
├── docs/                   # 中英双语完整文档（docs/zh/ 与 docs/en/）
└── scripts/                # OCCT 预编译拉取、自举脚本、常量同步与打包脚本
```

---

## 示例模型

分类说明与体验命令见 [examples/README.md](examples/README.md)：
- **`examples/aicad-projects/`**：`.aicad` 目录态示例工程（可用 `cad-cli project` 操作，打包为单文件后可在工作台直接打开）。
- **`examples/mvp-tier1-plates/`** ～ **`mvp-tier3-advanced/`**：14 个参数化 `.kcl` 零件与装配示例（安装板、法兰、支架、控制盒、扫掠管、轴承座）。
- **`examples/mvp-tier4-import/`**：STEP / 3MF / STL 外部导入样例。
- **`examples/developer-platform/`**：3 个端到端 Python SDK (`aicad`) 示例脚本。

---

## 贡献与许可证

- 贡献与问题反馈方式见 [CONTRIBUTING.md](CONTRIBUTING.md)。
- 主代码采用 [LGPL-2.1-or-later](LICENSE) 许可证（与 OpenCASCADE 的 LGPL-2.1 对齐）；第三方依赖与 OpenCASCADE 动态链接合规说明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
