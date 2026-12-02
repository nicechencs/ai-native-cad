# `cad-cli` 命令行参考

[English](../en/cli-reference.md) | **简体中文** | [文档索引](../README.md)

`cad-cli` 是 AI-Native CAD 的统一命令行入口，覆盖模型检查与导出、`.aicad` 工程管理、外部模型修复、AI 网关（MCP）与五级验证。所有核心命令均支持 `--json` 输出结构化结果。

用全局选项 `--lang <TAG>` 或环境变量 `AICAD_LOCALE` 选择受支持的诊断和编辑器帮助语言，`--lang` 优先。可用目录为 `en`、`zh-CN`、`ja`、`de`。例如 `de-DE` 匹配 `de`，不支持的语言回退到英语。可运行 `cad-cli --lang de check model.kcl` 或 `cad-cli --lang ja lsp --stdio`。诊断码和机器输出字段保持稳定。出图时，语言可用于选择起稿文案和渲染 PDF 时的字体语言。[语言匹配规则与出图示例](i18n-and-drawing-standards.md)

---

## 1. 全部 19 个顶层子命令（按用途分组）

> 除下表 19 个面向用户的子命令外，`cad-cli` 还包含 `serve` 与 `geom-worker` 两个内部宿主命令。

### 模型检查与导出
| 子命令 | 用来做什么 | 常用写法 |
| :--- | :--- | :--- |
| `check` | 编译 `.kcl` 并检查语法、物理单位、草图约束与封闭性 | `cad-cli check model.kcl --json` |
| `build` | 编译 `.kcl` 并导出 STEP、3MF、网格、DXF、SVG 工程图与渲染图 | `cad-cli build model.kcl --out-step out/part.step --json` |
| `lsp` | 不算几何，查询指定行列的代码补全/单位提示，或以 `--stdio` 启动完整 LSP 服务 | `cad-cli lsp model.kcl --line 12 --col 10 --json` / `cad-cli lsp --stdio` |
| `drawing` | 生成工程图草稿，或导出图纸与带 PMI 的 STEP（详见第 4 节） | `cad-cli drawing auto-draft model.kcl --out drawing.json` |

### `.aicad` 工程管理
| 子命令 | 用来做什么 | 常用写法 |
| :--- | :--- | :--- |
| `project` | 管理 `.aicad` 工程的创建、查看、打包、分支与导出（详见第 3 节） | `cad-cli project inspect part.aicad --json` |
| `open` | 优先通过活跃 Live-Attach 打开，或在交互显示环境中唤起桌面端 `--open`（隔离/无头环境输出 `R017_NON_INTERACTIVE_DISPLAY`，可用 `--allow-non-interactive` 放行或 `--dry-run` 预检） | `cad-cli open part.aicad --dry-run --json` |

### 外部模型检查、修复与拆分
| 子命令 | 用来做什么 | 常用写法 |
| :--- | :--- | :--- |
| `inspect` | 检查外部 3D 模型（STEP / IGES / BREP / 3MF / STL / OBJ / glTF）并生成接口摘要 | `cad-cli inspect asset.step --json` |
| `repair` | 修复开放壳体、共享面与缺失面，重建水密实体并可按体过滤或拆分保存 | `cad-cli repair model.step --out-step repaired.step --json` |
| `split` | 把多体或装配体拆成世界坐标下的独立 AP242 `.stp` 零件，并可打包为 `.aicad` | `cad-cli split asm.step --out-dir out/parts --json` |
| `compare` | 对比编译实体与参考 STEP 模型的精确体积差异 | `cad-cli compare model.kcl ref.step --json` |
| `decompile` | 识别棱柱形 STEP 的特征并反编译为参数化工程图（实验性；仅 `pass` 返回 `0`，`fail` 与 `unknown` 均返回 `1`） | `cad-cli decompile part.step --json` |

`cad-cli inspect asset.step --detailed --json` 报告逐体拓扑。支持精确 B-Rep 检查的 CLI 版本还会为原生 OCCT 几何输出 `issues` 和 `brep_diagnostics`。

加上 `--check-interference` 可检查实体重叠，并可配合 `--min-clearance <MM>` 检查间隙是否低于指定值。最小间隙默认是 `0`，必须为有限的非负数。检查完成后，JSON 摘要会包含 `interferences`。无问题时为 `[]`，有问题时按实体对列出 `overlap` 或 `clearance_violation`。发现干涉时，`status` 为 `error`，退出码为 `1`，文本模式报告 `E411_ASSEMBLY_INTERFERENCE`。原生 OCCT 后端不可用时，检查报错 `E412_EXACT_INTERFERENCE_UNAVAILABLE`。

### AI 接入、会话控制与质检
| 子命令 | 用来做什么 | 常用写法 |
| :--- | :--- | :--- |
| `session` | 查看当前文档会话的版本号（`revision`）、模式、活动分支与选中面/边（传 `--project` 若与桌面联动工程不同则自动以无头隔离运行，可加 `--headless` 强制无头） | `cad-cli session status --project part.aicad --json` |
| `api` | 向文档会话批量提交结构化建模指令（`SemanticCommand` JSON） | `cad-cli api apply --project part.aicad --commands @cmds.json --json` |
| `query` | 读取工程摘要（`summary`）或追溯参数/特征血缘（`explain --target <ID>`）；面/边查询与测量由 MCP `cad_query_geometry` 提供 | `cad-cli query --project part.aicad summary --json` |
| `verify` | 运行 L0–L4 五级三值检查（`fast` 或 `release`；默认 `PASS`/`UNKNOWN` 返回 `0`、`FAIL` 返回 `1`，加 `--require-pass` 时仅 `PASS` 返回 `0`） | `cad-cli verify --project part.aicad --require-pass --json` |
| `mcp` | 启动外部 AI 助手网关（stdio / 本机 HTTP）或导出 OpenAI 工具 Schema（显式 `--project` 不匹配桌面活动工程时不会劫持桌面会话；`--headless` 强制无头） | `cad-cli mcp --workspace . --project part.aicad` |
| `daemon` | 在 `stdin`/`stdout` 运行常驻 JSON-RPC 服务，供 Python SDK 与内置 Agent 复用 | `cad-cli daemon` |
| `doctor-agent` | 自检 CLI、OCCT 状态、MCP Token 开销、目录权限与桌面联动状态 | `cad-cli doctor-agent --json` |

### 故障诊断与隐私可控遥测
| 子命令 | 用来做什么 | 常用写法 |
| :--- | :--- | :--- |
| `doctor` | 检测 OS/GPU/OCCT 运行时、日志与隐私闸门状态，或导出物理隔离的故障诊断 ZIP 包（详见第 5 节） | `cad-cli doctor --bundle out/diag.zip --json` |
| `telemetry` | 管理运行模式（`online` / `intranet-relay` / `airgapped`）、Opt-in 开关、`install_id` 重置、待发样本预览、Spool 上报与纯明文使用摘要导出（详见第 5 节） | `cad-cli telemetry --export-summary out/usage.zip --json` |

---

## 2. `build` 常用导出选项

```sh
cad-cli build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --out-step tmp_out/asm.step \
  --out-3mf tmp_out/asm.3mf \
  --out-mesh tmp_out/asm.mesh.json \
  --out-cms2 tmp_out/asm.cm2e \
  --out-dxf tmp_out/asm.dxf \
  --out-dxf-view tmp_out/asm_view.dxf \
  --out-drawing tmp_out/asm.drawing.svg \
  --out-views tmp_out/views \
  --json
```

- `--workspace-root <DIR>`：指定导入资产的根目录（当脚本与外部模型不在同一目录时使用）。
- `--component <ID>`：从装配体中按局部坐标单独导出指定子零件。
- `--require-authoritative-step` 要求 `--out-step` 使用精确 OCCT 几何。例如，`cad-cli build assembly.kcl --out-step assembly.step --require-authoritative-step` 会通过 XCAF 将原生 OCCT 装配体导出为 STEP AP242，保留组件层级、位置和朝向。使用 `--allow-non-authoritative-preview` 可明确允许导出解析内核生成的预览 STEP。
- `--out-iges <PATH>`：使用原生 OCCT（`occt-ffi`）导出精确 IGES B-Rep（纯 Rust 解析后端会如实拒绝且不破坏同次调用中的其他格式输出）。
- `--out-urdf-zip <PATH>`：打包导出 SI 单位（米）的 `<stem>.urdf`、精确四面体积分惯性张量与伴随二进制 `.stl` 网格压缩包。
- `--out-usda <PATH>`：导出带 `PhysicsArticulationRootAPI`、`PhysicsMassAPI`、`PhysicsCollisionAPI` 与物理关节的 OpenUSD ASCII（`.usda`）文件。
- `--out-cms2 <PATH>`：输出紧凑二进制 `CM2E`/`CMS2` 网格包（含去重顶点缓冲与拓扑元数据，供工作台视口快速加载）。
- `--pmi <FILE>`：读取 `PmiDocument` JSON，将文件中的标注与模型自身的标注一起写入 `--out-mesh` 和 `--out-cms2`。要把 PMI 导出到 STEP，请用 `drawing render --out-step-pmi`。
- `--out-render <PATH>`（默认已开启离线渲染与 GPU 计算）：配合 `--render-views iso,front,top,right`、`--render-size 1024x768` 与 `--emit-semantic-mask`，生成多视角 PNG 与面 ID 语义掩码图。

> **关于常驻服务 `cad-cli daemon`**：除了无状态的编译和查询接口（`ping`、`check_kcl`、`eval_project`、`dfm_check`、`cadpack_tree`、`cadpack_digest`），它还提供有状态会话接口（`session_status`、`api_apply`、`query_summary`、`query_slice`、`query_explain`、`verify_project`、`branch_op`、`batch_verify_branches`），供 `services/cad-agent` 和 Python SDK 进程池复用（设置 `AICAD_NO_DAEMON=1` 或 `CAD_AGENT_DISABLE_DAEMON=1` 可改为每次单独调用 CLI）。

---

## 3. `cad-cli project` 工程子命令速查

### 创建、查看与打包转换
| 命令 | 说明 |
| :--- | :--- |
| `init <DIR> --name <NAME> [--format directory\|sharded-dir\|sqlite]` | 新建 `.aicad` 起步工程（默认为目录形态） |
| `inspect <PATH> [--metadata-only] [--json]` | 查看 SQLite / 目录 / 分片目录工程的元数据与节点数量 |
| `open-document <PATH>` | 打开工作区内的 `.aicad` 文档并返回编译结果与状态摘要 |
| `save-document <PATH> --name <NAME> [--kcl <FILE>] [--graph <FILE>] [--document-kind part\|assembly]` | 把 `.kcl` 源码或特征图 JSON 保存为 `.aicad` 并记录文档类型（保留原有撤销日志与分支） |
| `emit-kcl <PATH> [--out <FILE>]` | 从特征图导出 1:1 对应的 `.kcl 2.0` 文本脚本 |
| `pack <SRC_DIR> --out <FILE>` / `unpack <FILE> --out <DIR> [--sharded]` | 在目录形态与 SQLite 单文件之间转换**活动分支快照**（`unpack` 忽略非活动分支、`oplog` 与 `redo` 并提示告警；完整多分支与历史请保留 SQLite） |
| `pack-and-go` / `vacuum` | 把外部引用内联打包进单个工程（需 `--workspace-root`） / 清理废弃附件并压缩文件 |

### 分支、补丁与上下文切片
| 命令 | 说明 |
| :--- | :--- |
| `apply-patch <PATH> --patch <FILE> [--branch <NAME>]` | 以事务方式把 `GraphPatch` 补丁写入工程 |
| `branch <PATH> <list\|create\|checkout\|rollback>` | 管理 SQLite 工程内的轻量分支与回滚（`project checkout` 为兼容别名） |
| `slice-context <PATH> --focus <NODE_ID>...` | 提取焦点特征周围的最小闭合上下文片段 |

### 导出、转换与工程检查
| 命令 | 说明 |
| :--- | :--- |
| `export-3mf <PATH> --out <FILE> [--resolution <N>] [--deflection <MM>] [--allow-non-manifold-preview]` | 直接从 `.aicad` 工程导出 `3MF` 三角网格 |
| `import-step-xcaf` / `export-step-xcaf` | 带多组件与颜色属性的高级 STEP 交换（需 `--features occt-ffi`；导入支持 `--mount-geometry` / `--replace-outputs`） |
| `decompile <INPUT> [--out-project <PATH>] [--out-kcl <PATH>] [--hybrid]` | 从 B-Rep/STL 模型反编译生成可编辑参数特征树（`--hybrid` 允许对自由曲面保留混合 `ImportAsset` 回退及 blob；`status == "pass"` 时返回 `0`，`fail`/`unknown` 返回 `1` 且保留已写出产物，I/O 错误返回 `2`） |
| `import-profile <PATH> --input <FILE.dxf\|FILE.svg> [--extrude-mm <MM>]` | 导入 2D DXF / SVG 截面轮廓并自动识别内外环（可选直接拉伸成实体） |
| `unfold <PATH> [--mode auto\|history\|brep] [--k-factor <K>] [--out-dxf <FILE>] [--out-json <FILE>]` | 对钣金工程（`.aicad` / `.kcl` 历史或 `.step` / `.brep` 模型）按中性层 K 因子展开并导出分层 DXF（`CUT_OUTER` / `CUT_HOLES` / `BEND_UP` / `BEND_DOWN` / `BEND_NOTE`） |
| `stdlib` | 查询内置 7 类标准件与材料库（`cbore` / `csink` / `tap` / `bearing` / `material` / `profile` / `iso286`）；机电标准件（`electromech`）位于 `cad-stdlib` 与 Python 工具包目录中 |
| `dfm-check` / `slice` | 运行可制造性检查或生成增材层片轮廓（支持 `--beam-offset-mm`、`--hatch-spacing-mm`、`--hatch-angle-deg`、`--verify-contours`） |
| `render-drawing <PATH> --sheet <ID> --out-svg <FILE> [--out-dxf <FILE>] [--out-pdf <FILE>] [--pdf-font-mode embed-subset\|reference-only\|outline-paths] [--drawing-lang <TAG>]` | 按 ID 导出已保存的图纸。必须指定 SVG 输出，DXF、PDF、`--pdf-font-mode` 与 `--drawing-lang` 可选。 |
| `export-cadpack` / `cadpack-tree` / `cadpack-digest` | 生成并查询 `.cadpack` 大装配流式渲染包 |

---

## 4. 工程图、自动标注与 3D PMI

用 `drawing auto-draft` 从 `.kcl` 或 `.aicad` 模型生成可编辑工程图与语义关联尺寸，包括孔阵列折叠、PCD 分度圆、台阶高度、3D PMI 投影与无碰撞排版。修改 3D 模型后，用 `drawing refresh` 刷新尺寸并保留锁定的文本位置。用 `drawing render` 导出 SVG、DXF、PDF 或 STEP AP242。

```text
cad-cli drawing auto-draft MODEL --out FILE
    [--standard gbt|din-iso|din_iso|jis|asme] [--projection first-angle|third-angle]
    [--paper A0|A1|A2|A3|A4|ANSI-A|ANSI-B|ANSI-C|ANSI-D|ANSI-E]
    [--drawing-lang TAG] [--out-pdf FILE]
    [--pdf-font-mode embed-subset|reference-only|outline-paths]
    [--scale FLOAT] [--title STR] [--drawing-number STR] [--material STR]
    [--pmi FILE] [--dim-level envelope|essential|full]
    [--dim-style auto|baseline|chain] [--auto-section]
    [--allow-hidden-dims] [--no-group-patterns]
    [--flat-pattern auto|combined|flat-only|off] [--no-bend-table]
    [--no-balloons] [--no-bom] [--dim-report FILE] [--json]
cad-cli drawing refresh MODEL --out FILE [--drawing FILE] [--workspace-root DIR] [--json]
cad-cli drawing render MODEL [--drawing FILE] [--pmi FILE] [--workspace-root DIR]
    [--out-svg FILE] [--out-dxf FILE] [--out-pdf FILE] [--out-step-pmi FILE]
    [--drawing-lang TAG] [--pdf-font-mode embed-subset|reference-only|outline-paths]
    [--out-aicad FILE] [--json]
```

- `auto-draft --out` 写出 `GbtDrawingDocument` JSON，包含主视图、俯视图、右视图、等轴测图和关联标注。`--standard` 可选 GB/T（默认）、DIN/ISO（`din-iso` 或 `din_iso`）、JIS 或 ASME。GB/T 和 DIN/ISO 默认第一角投影，JIS 和 ASME 默认第三角投影。`--projection` 可覆盖默认投影，`--drawing-lang <TAG>` 可覆盖标准默认出图语言（优先于全局 `--lang`）。ASME 的默认图幅为 `ANSI-B`，其余标准为 `A3`。省略 `--scale` 时使用能容纳视图和标注的最大标准比例。
  - `--dim-level` 控制标注详细度。`envelope` 仅标注长宽高，`essential` 为默认详细度，`full` 为全量标注。
  - `--dim-style` 控制线性标注风格（`auto` / `baseline` / `chain`）。`--auto-section` 在内部特征被所有正投影视图遮挡时将主视图转为 `A-A` 全剖视图。`--no-group-patterns` 关闭 `N×⌀` / `N×R` 阵列折叠。`--dim-report <FILE>` 写出结构化质量报告，含重叠数、越界数、关联状态、折弯/BOM 球标指标和省略原因。
  - `--flat-pattern` 支持 `auto`（默认，自动展开钣金件）、`combined`（折弯视图和展开图同幅排版）、`flat-only`（独立展开下料图）与 `off`。展开图包含 `BEND_UP`/`BEND_DOWN` 折弯虚线、折弯线基准尺寸、折弯方向/角度/内 R 标注、折弯态孔标注与本地化折弯表，可用 `--no-bend-table` 省去表格。
  - 多组件装配体使用可见表面锚点生成顺时针编号的球标，归并相同紧固件的数量，并在标题栏上方生成本地化明细栏。可用 `--no-balloons` 或 `--no-bom` 分别关闭。
- `refresh` 针对改过的 3D 模型重新解析 `TopoRef` 锚点并更新名义尺寸与界线坐标。保留 `TextPositionLocked` / `UserLocked` 的排版位置，跳过 `Suppressed` 尺寸。失效标注标记为 `Dangling`，渲染到 SVG/DXF/PDF 时使用告警红图层 `DIM_DANGLING`。用 `--drawing` 指定现有图纸，或读取工程已保存的图纸。用 `--out` 写出刷新后的 JSON。
- `render --drawing` 接受 `GbtDrawingDocument` JSON 文件，也兼容旧版 `DrawingSheetExt` 或 `DrawingSheet` JSON 文件。省略时使用工程中唯一的工程图，或回退到唯一的旧版图纸。存在多张工程图时，请指定图纸 JSON，或用 `project render-drawing --sheet <ID>` 按 ID 选择。只导出 STEP 时不需要图纸。
- `--pmi` 接收 `PmiDocument` JSON 对象，必填 `part_name`，`annotations` 默认为空列表。`schema_version`、`material` 和 `general_tolerance` 可选。文件中的标注覆盖模型内 ID 相同的标注。省略时使用模型自身的标注与工程已保存的 `pmi:document`（如有）。
- `render` 至少需要一种输出。`--out-svg`、`--out-dxf`、`--out-pdf` 写出矢量工程图。`--out-step-pmi` 写出带 PMI 的 STEP AP242，需要原生 OCCT（`occt-ffi`）。[导出与往返交换边界](import-export-and-verification.md#4-导出格式与保留边界)
- **`--drawing-lang` / `--pdf-font-mode`**：在 `drawing render` 与 `project render-drawing` 中，`--drawing-lang <TAG>` 覆盖已保存图纸记录的语言，用于控制出图文本与 PDF 字体选择（环境变量 `AICAD_LOCALE` 不会覆盖已保存图纸自带的语言）。`--pdf-font-mode` 控制 `auto-draft`、`drawing render` 或 `project render-drawing` 通过 `--out-pdf` 写出的 PDF，默认 `embed-subset`；可用 `reference-only` 仅引用字体，或用 `outline-paths` 将可用字形转换为矢量轮廓。[PDF 字体模式](i18n-and-drawing-standards.md#pdf-字体包与导出模式)
- `--out-aicad` 将工程图和 PMI 随模型保存。以 `.aicad` 结尾的路径默认写为 SQLite 文件，已有目录除外。无扩展名的路径写为目录工程。`--workspace-root` 指定外部资产的解析根目录。`--json` 返回结构化命令报告。

```sh
cad-cli --lang zh-CN drawing auto-draft bracket.kcl --out bracket.drawing.json \
  --standard gbt --projection first-angle --paper A3 --title "支架"
cad-cli drawing refresh bracket.kcl --drawing bracket.drawing.json --out bracket.refreshed.json --json
cad-cli drawing render bracket.kcl --drawing bracket.refreshed.json \
  --out-svg bracket.svg --out-dxf bracket.dxf --out-pdf bracket.pdf \
  --pdf-font-mode outline-paths --out-aicad bracket.aicad
```

---

## 5. 故障诊断与隐私可控遥测（`doctor` 与 `telemetry`）

AI-Native CAD 将**故障诊断包**与**匿名使用习惯遥测**严格拆分为两条物理隔离通道。

### `cad-cli doctor`（硬件/OCCT 体检与故障诊断包）

```text
cad-cli doctor [--bundle [<OUT_ZIP>]] [--out <PATH>] [--log-dir <DIR>] [--telemetry-dir <DIR>] [--json]
```

- **不带 `--bundle`**：探测 OS/架构/CPU 核数分桶、OCCT 可用性、GPU 计算与渲染状态、本地日志/崩溃文件计数及当前隐私闸门状态，并返回待打包文件预览（`bundle_written: false`）。
- **带 `--bundle [<OUT_ZIP>]`**：先刷盘缓冲日志，再生成独立故障诊断 `.zip` 压缩包，内容**仅包含** `hardware_occt_report.json`、脱敏后的 `logs/*.jsonl`（及轮转文件 `.jsonl.<N>`）、脱敏后的 `crashes/crash-*.json` 与 `manifest.json`。
  - 仅传 `--bundle` 且未指定 `--out` 时，默认写入当前工作目录下的 `cad-diagnostic-bundle-<epoch_ms>.zip`。
  - 仅传 `--out` 而未传 `--bundle`，或同时传入两个不同路径时，返回退出码 `2`（`E400_INVALID_ARGUMENT`）。
  - **严格物理隔离**：`doctor --bundle` 绝不读取或混入 `usage-summary*`、`readme_privacy*`、`telemetry*`、`settings*`、`breaker*` 或 `spool*`。

### `cad-cli telemetry`（运行模式、Opt-in 开关与使用摘要导出）

```text
cad-cli telemetry [OPTIONS] [export-summary <OUT_PATH> | status | flush | reset-install-id | preview | submit-rollup]
```

- **动作子命令（及等价参数）**：
  - `status`（`--status`）：查看当前生效隐私闸门、`run_mode`、匿名 `install_id`、`network_allowed`、`updater_allowed`、`spool_allowed`、Spool 文件数/字节数及熔断器状态。
  - `preview [--rollup-file <PATH>]`（`--preview`）：预览符合 [`schemas/telemetry-envelope.schema.json`](../../schemas/telemetry-envelope.schema.json) 契约的已脱敏 `rollup_envelope` 与 `usage_summary` JSON 载荷。
  - `export-summary <OUT_PATH>`（`--export-summary [<OUT_PATH>] [--out <PATH>]`）：导出纯明文 `usage-summary.json` 与内网安全审计说明 `README_PRIVACY.txt`。路径以 `.zip` 结尾时写为 ZIP 压缩包，否则写为目录（省略路径与 `--out` 时默认输出至 `<telemetry_dir>/exports/usage-summary`）。绝不含运行日志、崩溃摘要、时间戳、路径或 Prompt。
  - `flush`（`--flush`）：在隐私闸门和 3 次失败熔断器（`900s` 冷却）允许的前提下，将短期 Spool（`4 MiB` 上限、`48h` TTL）中待发 OTLP/HTTP JSON 载荷发往配置的 Endpoint。
  - `submit-rollup --rollup-file <PATH>`（`--submit-rollup --rollup-file <PATH>`） / `--submit-sample`：校验并经由 `PrivacyGate` 提交匿名会话汇总载荷。
  - `reset-install-id`（`--reset-install-id`）：轮换并重置本地匿名 `install_id`。
- **持久化配置参数**（先保存设置再执行指定动作；单独传入时默认执行 `status`）：
  - `--set-mode <online|intranet-relay|airgapped>`：持久化显式运行模式。
  - `--endpoint <URL>` / `--clear-endpoint`：配置或清空显式 OTLP/HTTP 上报地址（校验为无认证凭据的 `http://` 或 `https://`；软件不硬编码任何公网地址）。
  - `--usage <true|false>`、`--crash-report <true|false>`、`--local-summary <true|false>`：分别控制三个独立 Opt-in 开关（默认全部关闭）。
  - `--telemetry-dir <DIR>`、`--log-dir <DIR>`、`--json`：覆盖默认存储目录并输出结构化 JSON。
- **编译期裁剪（`--no-default-features`）**：关闭 `telemetry` Cargo feature 编译时，`status` 仍正常返回退出码 `0`（`"status": "disabled"`、`"compiled": false`）；`flush` 与 `--submit-sample` 返回 `E_FEATURE_DISABLED`（退出码 `1`）；`submit-rollup` 返回 `"compiled": false, "skipped": true` 并继续按 `--local-summary` 更新本地纯明文摘要；`export-summary`、`preview`、`reset-install-id` 与设置修改均保持可用。

```sh
# 1. 切换为离线隔离模式并核验零网络状态
cad-cli telemetry --set-mode airgapped --json

# 2. 分别导出互不混杂的故障诊断包与纯明文使用习惯包
cad-cli doctor --bundle tmp_out/diagnostic-bundle.zip --json
cad-cli telemetry --export-summary tmp_out/usage-summary.zip --json
```

---

## 6. 关键环境变量与退出码

- **`CAD_CLI_BIN`**：指定自定义 `cad-cli` 可执行文件路径（供网页服务 `dev-server.mjs`、Python SDK 与 `cad-agent` 优先调用，例如指向 `target/occt-ffi/debug/cad-cli(.exe)`）。未设置时，`dev-server.mjs` 也会自动查找 `CARGO_TARGET_DIR` / `CARGO_BUILD_TARGET_DIR` 与 `target/{release,debug}`。
- **`CAD_CLI_PROGRESS`**：控制进度显示方式（等价于 `--progress auto|bar|plain|json|off`）。进度与 JSONL 事件只写往 `stderr`，不会混入 `--json` 的 `stdout` 输出。
- **`OCCT_BRIDGE_LIB_DIR`**：编译或运行 `--features occt-ffi` 时指向 `occt_bridge` 动态库目录；建议直接使用 `./scripts/run-cad-cli-occt.ps1` 或 `.sh` 启动。
- **`AICAD_MCP_TOKEN`**：`cad-cli mcp --transport http` 模式下的 Bearer 鉴权令牌。
- **`AICAD_OFFLINE`**：设为 `1` 时在 CLI、桌面端与网页服务中强制进入 `airgapped` 模式（物理零网络、不建 Spool，并抑制桌面端自动更新请求）。
- **`AICAD_TELEMETRY` / `DO_NOT_TRACK`**：设置 `AICAD_TELEMETRY=0` 或 `DO_NOT_TRACK=1` 触发环境变量熔断，强制关闭使用习惯统计、崩溃上报、本地摘要更新与一切网络上报。
- **`AICAD_TELEMETRY_ENDPOINT`**：显式配置 OTLP/HTTP 上报地址（`online` 或 `intranet-relay` 网络上报所需，未在环境变量或设置中配置时绝不上报）。
- **`AICAD_TELEMETRY_DIR` / `AICAD_LOG_DIR`**：覆盖用户级遥测状态目录（`settings.json`、`usage-summary.json`、`breaker-state.json`、`spool/`）与运行日志目录（`<component>-<pid>.jsonl`、`crash-*.json`）。
- **`AICAD_LOCALE`**：CLI 人类可读诊断、`cad-cli lsp --stdio` 与 `cad-agent` 的默认语言（`en`、`zh-CN`、`ja`、`de`；显式 `--lang` / `--drawing-lang` / `--locale` 优先；对已记录自身语言的图纸运行 `drawing render` 时不会被环境 `AICAD_LOCALE` 覆盖）。
- **`CAD_PDF_FONT_DIR`**：PDF 出图查找静态 TrueType 字体时的最高优先级目录（优先于随包 `fonts/` 与系统字体路径）。
- **`CAD_PDF_FONT_PATH` / `CAD_PDF_CJK_FONT`**：显式指定 PDF 渲染使用的 `.ttf` 字体文件路径（设为 `none` 或 `disabled` 可禁用自动字体发现）。
- **`AICAD_LOG` / `AICAD_TRACE_ID`**：控制运行日志级别过滤，并在 `cad-cli`、`cad-agent`、`aicad` Python SDK 与 `cad-geomd` 之间透传链路追踪 `trace_id`。
- **退出码说明**：
  - `0`：命令成功完成；其中 `cad-cli verify` 默认遵循三值语义，在 `overall_status` 为 `PASS` 或 `UNKNOWN` 时均返回 `0`（若发布门禁要求严格通过，请加 `--require-pass` 或检查 `report.overall_status == "PASS"`），`telemetry flush` / `submit-rollup` 被隐私闸门或熔断器正常拦截跳过以及无 `telemetry` feature 时的 `telemetry status` 也均返回 `0`。
  - `1`：模型编译、几何求值、封闭性检查或验证 `FAIL`；`verify --require-pass` 遇到 `UNKNOWN`；`decompile` 结果为 `fail` 或 `unknown`（已生成的输出仍保留）；会话/运行时错误；或遥测运行时/网络/特性未启用报错（未编译 `telemetry` 时执行 `flush` 或 `--submit-sample` 返回 `E_FEATURE_DISABLED`）。
  - `2`：CLI 参数解析错误（`clap`）或无效遥测模式/Endpoint（`E400_INVALID_ARGUMENT`）、文件读写错误（`E001_IO_ERROR` / `E_IO`）、沙箱路径拦截，以及 `build` / `project` / `decompile` 等命令错误（详细结构化报错见 `--json`）。导出多个格式时，单个格式失败会明确报错，已成功导出的其他格式会保留。

---

## 下一步

- 查看如何把命令行和 MCP 接给外部 AI：[AI 生态、MCP 与 Python SDK 指南](agent-and-mcp-guide.md)
- 查看导入导出边界与五级验证规则：[导入导出与五级验证](import-export-and-verification.md)
