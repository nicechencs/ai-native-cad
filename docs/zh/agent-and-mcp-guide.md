# AI 生态、MCP 网关与 Python SDK 指南

[English](../en/agent-and-mcp-guide.md) | **简体中文** | [文档索引](../README.md)

AI-Native CAD 让 **外部 AI 助手（Claude Code / OpenAI Codex / Cursor / xAI Grok / Antigravity）**、**内置 `services/cad-agent`** 与 **官方 Python SDK（`aicad`）** 共用同一套文档会话与结构化修改接口，确保三种入口的行为、撤销记录和质检结果完全一致。

---

## 1. 接入外部 AI 助手（MCP + CLI）

外部 AI 通过 `cad-cli mcp` 接入，提供 **8 个常用工具** 和按需读取的 **`aicad://` 标准件与规则资源**，避免在对话上下文里塞入冗长的说明。

### 第一步：检查本地环境

```sh
cad-cli doctor-agent --json
```

重点看两个字段：
- `kernel.authoritative`：`true` 表示已加载高精度 OCCT 内核（L4 STEP 往返可达 `PASS`）；`false` 表示纯 Rust 轻量内核（L4 保持 `UNKNOWN`）。
- `live_attach.status`：`live` 表示桌面端已开启联动并在工作区写入 `.aicad-runtime.json`。若为 `absent` 或 `stale`，请先在桌面端开启联动，或用 `--headless --project <path.aicad>` 独立运行。

### 第二步：在桌面端开启联动或生成配置

1. 在桌面端打开或保存 `.aicad` 工程后，点击 **文件 → 启动 Live Attach**（或在 **设置中心 → 高级与连接** 点击 **「一键保存并启动 Live-Attach」** 与 **「一键写入工作区配置」**，自动写入 `.mcp.json`、`.cursor/mcp.json` 或 `.codex/config.toml` 并填入本地 `cad-cli` 路径）。
2. 连接同一工作区后：
   - 你在桌面视口选中面或边时，选区会实时同步给 AI 读取；
   - AI 提交修改或请求审阅后，桌面端会立刻显示 3D 预览，点击 **确认合入** 才写入正式模型。
3. 联动仅限本机生效；点击「停止 Live Attach」或切换工程会结束当前会话，不会自动为新工程开启。

### 三种运行模式

| 模式 | 启动命令 | 适用场景 |
| :--- | :--- | :--- |
| **桌面联动（Live-Attach）** | `cad-cli mcp --workspace .` | 挂载运行中的桌面端，共享当前选中的面/边，AI 修改进入桌面「变更预览」等待确认（若显式传入与桌面 `.aicad-runtime.json` 不匹配的 `--project`，则自动隔离为无头会话） |
| **无头独立（Headless）** | `cad-cli mcp --headless --workspace . --project part.aicad` | 终端、Git Worktree 或 CI 自动化；即使桌面端开着，也不会连过去 |
| **本机 HTTP（Loopback）** | `cad-cli mcp --transport http --bind 127.0.0.1:0 --project part.aicad --token "<secret>" --allowed-origin http://127.0.0.1` | 远程/HTTP 客户端（如 Grok）；强制校验 Bearer Token、`Origin` 白名单与宿主绑定身份；可用 `--export-tool-schema openai` 导出工具定义 |

Loopback HTTP 在自己的进程中打开 `--project` 指定的工程，不会连接桌面端当前文档，也不会共享实时选择。连接同一个 HTTP 服务的客户端仍共享该服务的工程会话；不同外部 Agent 应使用不同的 `client` 和 `session_id` 组合来隔离预览分支。

开箱配置模板位于 `skills/aicad-engineering/`：
- 操作规范：[skills/aicad-engineering/SKILL.md](../../skills/aicad-engineering/SKILL.md)
- Claude Code / Cursor 模板：`skills/aicad-engineering/templates/claude-code.mcp.json`（联动）与 `claude-code.headless.mcp.json`（无头）
- Codex 模板：`skills/aicad-engineering/templates/codex-config.toml`
- Grok / HTTP 细则：[skills/aicad-engineering/templates/grok-http-setup.md](../../skills/aicad-engineering/templates/grok-http-setup.md)

### 8 个 MCP 工具与对应命令行

| MCP 工具 | 对应 CLI 命令 | 作用说明 |
| :--- | :--- | :--- |
| `cad_session_context` | `cad-cli session status` | 读取当前版本号 `revision`、运行模式、活动分支、桌面选中目标与设计契约 |
| `cad_inspect_and_slice` | `cad-cli project inspect` / `slice-context` / `cadpack-digest` | 获取工程摘要、焦点节点周围的局部上下文切片，或 `.cadpack` 空间区域摘要（`granularity: "roi"`，传 `roi: { cadpack_path, min_mm, max_mm }`） |
| `cad_query_geometry` | `cad-cli query` | 筛选面/边引用、做精确测量、追溯参数/节点血缘（`explain`），或传 `query="datum"` 返回 `datum_points`、`datum_frames`、`datum_planes`、`curves_3d` 与按 `curve_id` + `parameter` 采样的 `curve_sample` |
| `cad_apply_commands` | `cad-cli api apply` | 唯一的修改写入口，一次原子提交批量 `SemanticCommand`（共 **38 个 Semantic API 命令**，含 `create_datum_plane` 与 `create_curve_3d`；`revolve_sketch`、`sweep_profile`、`loft_sections`、`pattern_feature` 分别支持 `axis_frame`/`axis_point`、`twist_angle`/`end_scale`、`curve_3d`/`sketch` 引导线与 `frame` 绑定；需带 `expected_revision`；`set_feature_input` 支持就地修改长方体、圆柱、孔、拉伸及原生钣金参数） |
| `cad_sync_kcl_view` | `cad-cli project emit-kcl` / 同步 | 导出或替换 `.kcl 2.0` 代码视图并更新到当前分支 |
| `cad_verify_and_render` | `cad-cli verify` | 运行五级验证（含 GPU 加速的可制造性/干涉/体素检查修复提示；网关本身不生成 PNG，故 `render.status` 恒为 `"UNKNOWN"`、`render.images` 为 `[]`；传 `branches` 可并发验证多候选分支） |
| `cad_branch_control` | `cad-cli project branch` | `list`、`diff`、`request_review`、`commit_preview`、`discard_preview`、`undo`、`redo`（按分支跨进程持久化 SQLite `oplog`/`redo` 栈，前向新修改会清空同分支 `redo`，为空时返回 `E_NOTHING_TO_REDO`） |
| `cad_export_artifacts` | `cad-cli build` / `drawing auto-draft` / `drawing refresh` | 在工作区沙箱内导出 `STEP`、`3MF`、`DXF`、`SVG`，或通过 `gbt_svg`/`gbt_dxf`/`gbt_pdf`/`gbt_drawing_json` 与可选 `drawing_options` 自动生成/刷新带关联标注与审计报告（`auto_dim_report` / `refresh_report`）的 GB/T 工程图（越界路径报 `E_PATH_ESCAPE`） |

**按需读取的 `aicad://` 资源**：`aicad://schema/semantic-commands`（列出 38 个 Semantic API 命令，含 `create_datum_plane` / `create_curve_3d`）、`aicad://schema/feature/<kind>`（含 `create_datum_plane` / `create_curve_3d` / `create_sheet_metal_base_flange` / `add_sheet_metal_flange` / `add_sheet_metal_curl`）、`aicad://schema/drawing-auto-dim`（2D 工程图自动标注策略、详细度与关联刷新参数说明）、`aicad://stdlib/fasteners`、`aicad://stdlib/bearings`、`aicad://stdlib/iso286`、`aicad://stdlib/materials`、`aicad://stdlib/profiles`（列举 18 种基础 T/V 槽铝型材 `1020`–`2040-V`，其余封槽与圆弧变体由标准库接口与 Python SDK 动态解析）、`aicad://stdlib/sheet-metal`（K 因子与弯曲余量表）及 `aicad://diagnostics/catalog`。

---

## 2. 怎么防止 AI 误改正式模型

- **版本锁防覆盖**：每次修改必须带上当前 `expected_revision`。如果用户在工作台抢先保存了新版本，AI 提交会收到 `E409_REVISION_CONFLICT`，不会悄悄覆盖人类操作。
- **默认先改在预览分支与宿主单次授权绑定**：在桌面联动模式（`live_attached`）或本机 HTTP 传输下，服务端在传输边界强制校验 `external_agent` 非空身份（忽略伪造的 `human_ui` 调用者）；`agent/<client>/<session_id>` 预览分支上的编辑保持隔离无需授权，而所有直接影响正式分支或会话历史的操作（写入 `active`/`main`/`named:<branch>`、KCL `sync`、`commit_preview`、`discard_preview`、`undo` 与 `redo`）均须持有桌面宿主签发并绑定 `(operation, branch, revision)` 的一次性 `approval_token`。在桌面点击 **确认合入** 才进入主分支（点 **放弃回滚** 直接丢弃；若期间主分支已前进，桌面会提示版本冲突并保留两边修改）。
- **防外部文件文本注入**：导入的 STEP/IGES/网格零件名会清洗控制字符后放进 `untrusted_asset_labels` 字段，提醒 AI 仅把它当作名称数据，不执行其中的任何文字指令。
- **可观测性与 AI 遥测隐私边界**：`cad-mcp`、`services/cad-agent`、`aicad` Python SDK 与 `cad-cli` 统一支持 `AICAD_TRACE_ID` 跨进程链路追踪，并执行一致的密钥/URL/路径脱敏与 `512` 字符截断；运行日志与可选 Opt-in 习惯统计（仅记录 `generate`/`edit`/点选、`ChangePreviewCard` 采纳/丢弃、修复轮次分布、三值验证计数与 MCP 工具名称）绝不采集或外发 Prompt、`.kcl` 源码、模型几何、API 密钥、URL 或本机路径。

---

## 3. 内置 Python Agent 服务（`services/cad-agent`）

`services/cad-agent` 基于 Python 3.12+ 标准库开发（仅 2D PDF 与轮廓检查需要可选 `[pdf]` 扩展 `pymupdf` / `pillow`），默认通过常驻 `cad-cli daemon` 连接池执行，支持规划建模、参考外部零件配作以及多候选方案并行择优（设 `AICAD_NO_DAEMON=1` 或 `CAD_AGENT_DISABLE_DAEMON=1` 可退回单次调用）：

```sh
cargo build -p cad-cli --locked
python -m pip install -e services/cad-agent

# 需先配置 OPENAI_API_KEY 或 GEMINI_API_KEY（--candidates >1 时并发跑多方案并选优）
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

**多语言、图片/PDF 与局部改参说明**：
- 传入 `--locale <TAG>`（或设置环境变量 `AICAD_LOCALE`，`--locale` 优先）可将进度提示与用户消息切换为 `en`、`zh-CN`、`ja` 或 `de`。`i18n_lexicon.py` 与生成的 `_i18n_terminology.py` 索引会把 4 种语言的 CAD 术语（如 `Verrundung`、`フィレット`、「圆角」与 `fillet`）、物理单位与区域小数逗号归一为规范规划输入，同时保持规划器系统提示词为英文。
- 传入 `--image`（PNG/JPEG/WebP 或 2D 工程图 PDF，最多 4 个）时，系统会区分单截面图与多视图工程图：单截面图自动抽取轮廓（支持离线 `--provider deterministic` 矢量化）；多视图零件图会切分视图区域辅助规划并核对总质量（`L2_PART_MASS`）；遇到标注了“未注尺寸按照三维数据执行”等欠约束装配图会如实报错，不盲目乱拟合。
- 局部编辑模式（`--mode edit --target <path>`）支持 `en`、`zh-CN`、`ja`、`de` 四种语言的相对增减与绝对改尺寸（如 `"把型材长度增加1米，把所有孔的尺寸减少1.2毫米"` 或 `"Durchgangsbohrungen auf 8,5 mm vergrößern"`），会联动更新拉伸长度、草图圆孔与 3D 孔特征。
- 运行期诊断支持通过 `AICAD_LOG_DIR`（默认用户级日志目录）落盘按 PID 分片的脱敏 JSONL 日志（`cad-agent-<pid>.jsonl`），配合 `AICAD_TRACE_ID` 关联追踪且绝不记录 Prompt 或密钥。

更多细节见 [services/cad-agent/README.md](../../services/cad-agent/README.md)。

---

## 4. 官方 Python SDK（`packages/python-sdk`）

需要用 `NumPy`/`SciPy` 批量生成参数化系列件、自动管理候选分支或批量导出检查时，使用官方 `aicad` 工具包（`RuntimeSession` 支持与 `cad-cli`/`cad-mcp` 互通的跨进程持久化 SQLite 分支 `undo`/`redo` 及 `--project` 隔离）：

- 空间基准与曲线构造器：`create_datum_plane`、`create_datum_plane_from_frame`、`create_curve_3d`、`create_spline_3d`，配合引用辅助函数 `plane_ref(plane, offset=...)` 与 `datum_point_ref(node_id)` 即可在脚本中构建参考面、空间样条与沿曲线扫掠特征。
- `aicad.semantic`（`SemanticModelBuilder`）高级特征绑定示例：

```python
from aicad import SemanticModelBuilder, deg, mm

model = SemanticModelBuilder()
# 假设已创建 datum_frame("frame_a")、datum_point("pt_a")、curve_3d("guide_curve")、草图 sk1/sk2 与实体 box1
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

接口说明与示例见 [packages/python-sdk/README.md](../../packages/python-sdk/README.md) 与 [examples/developer-platform/README.md](../../examples/developer-platform/README.md)。Python SDK 同样支持通过 `AICAD_LOG_DIR` 与 `AICAD_TRACE_ID` 输出按 PID 分片的脱敏运行日志（`cad-sdk-<pid>.jsonl`，执行统一的密钥/URL/路径脱敏与 `512` 字符截断）。

---

## 下一步

- 了解工作台里的预览合入界面：[Studio 工作台使用指南](workbench-guide.md)
- 查看全部 CLI 命令参数：[`cad-cli` 命令行参考](cli-reference.md)
