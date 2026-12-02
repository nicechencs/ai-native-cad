# Documentation Index / 文档总览

**English** | **简体中文**

Welcome to the AI-Native CAD documentation. Every guide is maintained in both English and Simplified Chinese and matches the actual code in this repository.

欢迎阅读 AI-Native CAD 文档。所有指南均同步提供中英文版本，内容与仓库里的真实实现保持一致。

---

## Choose by Goal / 按你的目的选文档

| What you want to do / 你想做什么 | 简体中文 | English |
| :--- | :--- | :--- |
| **Download installer, build, or launch the app** / 下载安装包、编译或启动程序 | [快速开始与安装/构建指南](zh/getting-started.md) | [Getting Started & Install/Build Guide](en/getting-started.md) |
| **Model parts in the desktop or web UI** / 在工作台里画图改图 | [Studio 工作台使用指南](zh/workbench-guide.md) | [Studio Workbench Guide](en/workbench-guide.md) |
| **Write `.kcl` modeling scripts** / 用代码写参数化模型 | [CAD-DSL (`.kcl`) 语言参考](zh/cad-dsl-reference.md) | [CAD-DSL (`.kcl`) Reference](en/cad-dsl-reference.md) |
| **Connect Claude Code, Cursor, Codex, Grok, or Python** / 接入 AI 或写脚本 | [AI 生态、MCP 与 Python SDK](zh/agent-and-mcp-guide.md) | [AI Ecosystem, MCP & Python SDK](en/agent-and-mcp-guide.md) |
| **Change language, choose drawing standards, or export PDF fonts** / 切换语言、选择制图标准或设置 PDF 字体 | [多语言、制图标准与 PDF 字体](zh/i18n-and-drawing-standards.md) | [Languages, Drawing Standards & PDF Fonts](en/i18n-and-drawing-standards.md) |
| **Import/export CAD files & read test verdicts** / 导入导出与看懂质检结果 | [导入导出与五级验证](zh/import-export-and-verification.md) | [Import/Export & Verification](en/import-export-and-verification.md) |
| **Look up CLI commands or `.aicad` project files** / 查命令与工程文件格式 | [`cad-cli` 命令行参考](zh/cli-reference.md) · [`.aicad` 工程容器](zh/aicad-container-and-ir.md) | [`cad-cli` Reference](en/cli-reference.md) · [`.aicad` Container](en/aicad-container-and-ir.md) |
| **Configure privacy, offline modes & diagnostics** / 配置隐私设置、离线模式与故障诊断 | [工作台隐私与诊断](zh/workbench-guide.md#6-隐私设置故障诊断与离线运行模式) · [`doctor` / `telemetry`](zh/cli-reference.md#5-故障诊断与隐私可控遥测doctor-与-telemetry) | [Privacy & Offline Modes](en/workbench-guide.md#6-privacy-diagnostics--offline-run-modes) · [`doctor` / `telemetry`](en/cli-reference.md#5-diagnostics--privacy-gated-telemetry-doctor--telemetry) |

---

## Plain-Language Glossary / 常用概念一分钟看懂

- **`.aicad` project / 工程文件**：主工程格式，把带单位的参数、建模步骤、附件、工程图和修改历史集中保存在一个文件或文件夹中。
- **`.kcl` script / 建模脚本**：可读可写的文本建模语言，和 `.aicad` 里的特征图一一对应，可以互相无损转换。
- **Pure Rust vs. OCCT / 轻量模式与高精度内核**：默认纯 Rust 模式不用装 C++ 环境，适合快速试用和网格导入；启用 OpenCASCADE (`OCCT`) 后才支持高精度实体造型和 STEP/IGES 互操作。
- **B-Rep vs. Mesh / 精确实体与三角网格**：B-Rep 是精确几何边界（适合加工和布尔计算），STL/3MF/OBJ 是三角网格（只适合预览、测量和 3D 打印）。
- **Preview Branch / 预览分支**：AI 或外部助手修改模型时默认先改在独立副本上，你在画面里确认无误后再合入正式模型。
- **`PASS / FAIL / UNKNOWN`**：五级质检结果的三种状态——通过、未通过、或当前环境无法确认（未检查绝不冒充通过）。
- **Privacy & Offline Modes / 隐私与运行模式**：支持 `online`（默认严格 Opt-in、无硬编码公网地址、3 次失败熔断）、`intranet-relay`（零公网、仅发内网 `Endpoint` 且抑制自动更新）与 `airgapped`（`AICAD_OFFLINE=1`，物理零网络与零 Spool）；故障诊断 ZIP（`cad-cli doctor --bundle`）与纯明文使用摘要（`cad-cli telemetry --export-summary`）严格物理隔离。

---

## Full Guide List / 完整指南目录

| Topic / 主题 | 简体中文 (`docs/zh/`) | English (`docs/en/`) |
| :--- | :--- | :--- |
| **Quick Start & Build** | [快速开始与构建指南](zh/getting-started.md) | [Getting Started & Build Guide](en/getting-started.md) |
| **Studio Workbench** | [Studio 工作台使用指南](zh/workbench-guide.md) | [Studio Workbench Guide](en/workbench-guide.md) |
| **`.aicad` Container & Graph** | [`.aicad` 混合容器与特征图](zh/aicad-container-and-ir.md) | [`.aicad` Container & Graph IR](en/aicad-container-and-ir.md) |
| **CAD-DSL (`.kcl`)** | [CAD-DSL (`.kcl`) 语言参考](zh/cad-dsl-reference.md) | [CAD-DSL (`.kcl`) Reference](en/cad-dsl-reference.md) |
| **Command-Line Tool** | [`cad-cli` 命令行参考](zh/cli-reference.md) | [`cad-cli` Reference](en/cli-reference.md) |
| **AI Agents, MCP & SDK** | [AI 生态、MCP 与 Python SDK](zh/agent-and-mcp-guide.md) | [AI Ecosystem, MCP & Python SDK](en/agent-and-mcp-guide.md) |
| **Languages, Drawing Standards & PDF Fonts** | [多语言、制图标准与 PDF 字体](zh/i18n-and-drawing-standards.md) | [Languages, Drawing Standards & PDF Fonts](en/i18n-and-drawing-standards.md) |
| **Import/Export & Checks** | [导入导出与五级验证](zh/import-export-and-verification.md) | [Import/Export & Verification](en/import-export-and-verification.md) |

---

## Companion Resources / 配套入口

- **Root Overview / 项目总览**: [README.md](../README.md) (中文) · [README.en.md](../README.en.md) (English)
- **Sample Models / 示例模型库**: [examples/README.md](../examples/README.md)
- **Python SDK (`aicad`)**: [packages/python-sdk/README.md](../packages/python-sdk/README.md)
- **Built-in Agent Service**: [services/cad-agent/README.md](../services/cad-agent/README.md)
- **External Agent MCP Skill**: [skills/aicad-engineering/SKILL.md](../skills/aicad-engineering/SKILL.md)
- **Data Schemas & Materials**: [schemas/](../schemas/)
- **Release Notes / 更新日志**: [CHANGELOG.md](../CHANGELOG.md)
- **License & Third-Party Notices / 开源许可与声明**: [LICENSE](../LICENSE) · [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)
