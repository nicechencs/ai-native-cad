# `.aicad` 混合工程容器与特征图

[English](../en/aicad-container-and-ir.md) | **简体中文** | [文档索引](../README.md)

`.aicad` 是 AI-Native CAD 的主工程格式，用来把模型参数、特征步骤、外部附件、工程图和修改历史集中保存在一起，同时能 1:1 导出和读回可读的 `.kcl` 建模脚本。

---

## 1. 为什么不只用纯文本 `.kcl`？

对于常规安装板和支架，纯文本 `.kcl` 清晰又方便用 Git 对比。但工程做大之后，只靠文本会遇到三个瓶颈：

1. **大体积数据不适合塞进代码**：复杂自由曲面控制网、导入的外部模型和物理场数据写进文本文件后，人看不了，AI 的上下文窗口也装不下。
2. **附加工艺信息会越来越多**：公差标注（GD&T）、材料、设计约束清单和关联 2D 工程图，更适合作为独立结构挂在具体的面或边上。
3. **撤销重做与 AI 多方案对比**：在界面里频繁拖动改尺寸、保存撤销记录，或让 AI 同时试跑多个候选方案时，需要按步骤增量保存和缓存。

因此系统用 `.aicad` 工程容器存放完整数据，再随时投影成一份 `.kcl` 文本视图供阅读和代码编辑。

---

## 2. 两种工程形态与缓存渲染包

底层模块 `crates/cad-container` 会自动识别文件头或目录结构，上层命令无需区分：

| 形态 | 文件特征 | 适合什么时候用 |
| :--- | :--- | :--- |
| **SQLite 单文件工程**（保存与打包默认） | 文件头 `SQLite format 3\0`，应用标识 `0x41494344` (`AICD`) | 日常桌面/网页端建模、`project save-document` 与 `project pack` 默认格式；按分支跨进程持久化操作日志 `oplog` 与 `redo` 栈（同分支有新前向修改时清空 `redo`）、秒级创建预览分支、按需存储大附件与步骤缓存；在网络共享盘上会自动切换兼容日志模式 |
| **Git 友好目录 / 分片目录**（`project init` 默认） | 普通文件夹，内含 `manifest.json` 和 `graph.ir.json`（分片模式下为 `graphs/*.ir.json`） | Git 版本控制、代码评审 Diff、团队协作与仓库示例工程（如 `examples/aicad-projects/`）；仅保存单分支静态快照（不含多分支、`oplog` 与 `redo` 栈） |
| **流式渲染包（`.cadpack`）** | 文件头 4 字节 `CPK1` | 大装配体分级简化网格、精准拾取索引、虚拟装配树与接口摘要 |

### 目录态 `.aicad/` 内部结构

```text
01_mounting_plate.aicad/
├── manifest.json              # 版本号、文档类型（part | assembly）、内核标记与 KCL 投影设置
├── graph.ir.json              # 规范排序的特征图（分片模式下为 graphs/*.ir.json）
├── engineering.json           # 挂在面/边上的设计契约、材料、公差标注与 BOM 信息
├── drawings/                  # （可选）关联 3D 面/边的 2D 工程图定义
├── blobs/                     # （可选）按 SHA-256 去重的外部附件、样条或场数据
└── cache/                     # 可安全清理或压缩回收的计算加速缓存
```

---

## 3. 工程特征图里保存了什么

完整 JSON 格式定义见 [graph-ir.schema.json](../../schemas/graph-ir.schema.json) 和 [graph-patch.schema.json](../../schemas/graph-patch.schema.json)，主要包含 5 部分：

1. **带单位的参数与公式**：支持长度（`mm`/`m`/`in`/`um`/`cm`/`ft`）、角度（`deg`/`rad`）、力（`N`/`kN`）、压强（`MPa`/`Pa`）、质量（`kg`/`g`）、密度（`kg/m³`）和无量纲数。公式按依赖顺序自动计算，直接拦截循环引用和单位混用。
2. **2D 草图与约束**：记录基准面、图元（点、线、圆弧、圆、矩形、椭圆、样条）和几何约束，保存求解是否收敛及剩余自由度（DOF）。样条数据同时支持 JSON 点列和与 Python SDK 共用的二进制 `SPLN` v1 格式。
3. **强类型 3D 特征节点**：包含基础体素、草图成形、孔/沉头孔/底孔、圆角/倒角/抽壳/拔模、原生钣金（`SheetMetalBaseFlange` / `SheetMetalEdgeFlange` / `SheetMetalCurl`）、直接面编辑、曲面/细分/隐式场、阵列/镜像、布尔、外部导入、装配配合，以及节点抑制（`Suppressed`）和报错回退状态。
4. **稳定的面/边引用（`TopoRef`）**：
   - **血缘追踪（`LineageTopoRef`）**：记录面或边由哪一步创建、分裂/合并过程与几何指纹；
   - **条件查询（`QueryTopoRef`）**：按面类型、朝向、包围盒、半径或标签精准筛选，不绑定特定几何内核内部编号。
5. **步骤级增量缓存**：每个节点结合输入参数、上游校验和与内核标识计算缓存键；只改下游倒圆角或切换预览分支时，上游未受影响的实体直接复用。

### 空间基准、参考面与 3D 曲线

- `datum_point` 输出三维点（`point3`），`datum_frame` 输出右手坐标系（`frame`），两者都可通过 `parent_frame` 挂在另一个坐标系下形成层级；`DatumFrameDef` 还支持 `three_point_refs`（通过 `Point3Input` 引用 `datum_point` 或字面量坐标）与 `on_curve`（沿曲线归一化参数 `parameter ∈ [0, 1]` 与可选 `up_hint` 构造切向标架）。
- `DatumPlane`（`datum_plane`）输出参考平面（`plane` IR 类型），支持 `from_frame`、`offset_datum`、`through_three_points`（`Point3Input`）和 `normal_to_curve` 四种模式。`SketchPlaneSpec::plane_ref`（与 `frame_ref` 并列）可让草图、镜像或拔模绑定到 `datum_plane` 节点并可选法向 `offset`。
- `Curve3D`（`curve_3d`）输出空间参数曲线（`curve_3d` IR 类型），支持 `spline_interpolate`（可通过 `Point3Input::DatumPoint` 引用基准点）、`polyline` 和 `helix`，并可选挂接 `parent_frame`。`SweepPathSpec::curve_3d` 允许 `Sweep` 沿 `curve_3d` 路径扫掠；`keep_normal` 默认 `false`（最小旋转标架 RMF，截面始终垂直于局部切向），设为 `true` 时在 OCCT 上对应 `BRepOffsetAPI_MakePipeShell::SetMode(gp_Ax2)`，沿切向不发生 ≥ 90° 反向的开放/折线路径保持起始截面平行朝向；开放路径还支持可选 `twist_angle`（默认 `0deg`）与 `end_scale`（正标量，默认 `1.0`）。
- `transform` 对实体做刚体平移/旋转，上述所有空间节点引用都会自动记录为图依赖（语法见 [CAD-DSL 参考](cad-dsl-reference.md#空间特征kcl-20-规范图语法)）。
- **扩展 `FeatureSpec` 字段与端口类型契约**（`crates/cad-ir/src/ports.rs`）：

| `NodeKind` / `FeatureSpec` | 端口 / 字段 | IR 端口类型 / Rust 类型 | 用途说明 |
| :--- | :--- | :--- | :--- |
| `Sweep` (`FeatureSpec::Sweep`) | `twist_angle` / `end_scale` | `Angle` (`Option<DimInput>`) / `Option<f64>` | 开放扫掠路径的线性扭转角与末端正标量缩放 |
| `LoftGuided` (`FeatureSpec::Loft`) | `guides` | `List(&[Sketch, Curve3D])` (`Vec<NodeId>`) | 1 条中心引导线或 ≥2 条导轨控制放样截面位姿与缩放 |
| `Revolve` (`FeatureSpec::Revolve`) | `axis_frame` / `axis_point` | `Frame` / `Point3` (`Option<NodeId>`) | 从参考坐标系变换旋转轴并将轴原点对齐到基准点 |
| `PatternLinear` (`FeatureSpec::LinearPattern`) | `frame` | `Frame` (`Option<NodeId>`) | 将主方向 `direction` 与 `second.direction` 变换到指定坐标系 |
| `PatternPolar` (`FeatureSpec::PolarPattern`) | `frame` / `axis_point` | `Frame` / `Point3` (`Option<NodeId>`) | 绑定极轴阵列参考坐标系与基准旋转中心点 |

- Python 工具包的 `aicad.spatial` 提供 `CoordFrame3D`、`Mat4`、`Quat`、`Plane3D`、`Line3D`，以及 `align_point_sets_rigid(src, dst)` 和 `frame_plane(...)`；调用 MCP `cad_query_geometry(query="datum")` 可列出 `datum_points`、`datum_frames`、`datum_planes`、`curves_3d`，并按 `curve_id` + `parameter` 采样 `curve_sample`。

---

## 4. 常用命令行操作

```sh
# 1. 新建目录工程或 SQLite 单文件工程
cad-cli project init work/plate.aicad --name "Mounting Plate" --format directory
cad-cli project init work/plate_sql.aicad --name "Mounting Plate" --format sqlite

# 2. 查看工程元数据与节点概览（加 --metadata-only 可跳过扫描大附件）
cad-cli project inspect examples/aicad-projects/01_mounting_plate.aicad --json

# 3. 导出为 1:1 对应的 .kcl 2.0 代码
cad-cli project emit-kcl examples/aicad-projects/01_mounting_plate.aicad

# 4. 活动分支快照打包与解包（仅导出活动分支快照；如需保留多分支、oplog 与 redo 栈，请直接保留 SQLite `.aicad`）
cad-cli project pack examples/aicad-projects/01_mounting_plate.aicad --out tmp_out/plate.aicad
cad-cli project unpack tmp_out/plate.aicad --out tmp_out/plate_unpacked.aicad

# 5. 内联外部附件打包分发（需指定 --workspace-root）与清理缓存回收空间
cad-cli project pack-and-go tmp_out/plate.aicad --workspace-root . --out tmp_out/plate_bundle.aicad
cad-cli project vacuum tmp_out/plate.aicad
```

---

## 5. 在网页工作台里同步修改

在网页工作台的「模型树 → 特征图 Graph IR」中展开「工作区 .aicad 工程同步」并初始化工程。修改特征后点击 **「同步补丁」**，就会把最近一次编辑写入工作区 `.aicad` 容器。如果本地开发服务暂时断开，修改会保留在页面中，服务恢复后可点重试；之后用 `cad-cli project emit-kcl <工程路径>` 即可核对写入结果。

---

## 下一步

- 学习 `.kcl` 文本建模语法：[CAD-DSL (`.kcl`) 语言参考](cad-dsl-reference.md)
- 查看所有命令行子命令：[`cad-cli` 命令行参考](cli-reference.md)
