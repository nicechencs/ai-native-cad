# 导入导出与五级验证

[English](../en/import-export-and-verification.md) | **简体中文** | [文档索引](../README.md)

工程设计最怕“没检查却说通过，或者悄悄降精度”。AI-Native CAD 对内核能力、文件格式边界与 L0–L4 五级检查全部坚持**明明白白、如实汇报**的原则。

---

## 1. 两种计算内核有什么区别

| 对比项 | 默认纯 Rust 轻量内核 | 可选高精度 OCCT 内核（`--features occt-ffi`） |
| :--- | :--- | :--- |
| **需要装什么** | 不用装 C++，拉下代码就能编译 | 需要 CMake + C++20 + OpenCASCADE 7.9+ 动态库（动态链接隔离） |
| **常见板件/孔/阵列/简单布尔** | 支持（适合快速试用与入门零件） | **精确实体造型**（复杂布尔、局部圆角/倒角、抽壳与通孔直编） |
| **三角网格导入（3MF / STL / OBJ / glTF / GLB）** | 原生支持（含封闭性检查） | 支持 |
| **精确实体导入（STEP / IGES / BREP）** | 不支持（会明确提示开启 `occt-ffi`） | **原生支持**（自动识别源单位、多零件装配、可选缝合修复） |
| **2D 消隐工程图与 STEP 导出** | 简化投影 / 基础写出（不保证第三方兼容） | **精确消隐投影与标准 STEP AP242 导出** |
| **L4 STEP 往返检查结论** | 如实输出 **`UNKNOWN`**（无法确认） | 导出后再重新读回核对体积与拓扑，达标输出 **`PASS`** |

---

## 2. 支持导入哪些格式

### 导入格式与默认单位

| 格式 | 所需内核 | 单位与读取规则 |
| :--- | :---: | :--- |
| **3MF** | 默认 Rust | 按包内关系定位主模型，并自动换算为 `mm` |
| **STL / OBJ** | 默认 Rust | 默认按 `mm` 读取；非封闭开放网格报 `E505_IMPORT_NON_MANIFOLD_OR_OPEN`，加 `allow_open_shell = true` 可仅用于预览测量 |
| **glTF（内嵌缓冲）/ GLB** | 默认 Rust | 默认按 `m` 读取并换算为 `mm` |
| **STEP / IGES / BREP** | `occt-ffi` | 自动识别源单位（如英寸 `in` 转为 `25.4 mm`），保留多零件世界坐标、IGES 子图装配与中文名称；自动识别平面/圆柱/圆锥/球面/环面等解析曲面；默认不自动修复（可设 `heal = true` 与 `sewing_tol`，或用 `cad-cli repair` 修复） |
| **Parasolid（`.x_t` / `.x_b`）** | 外部商业适配器 | 开源 OCCT 无法直接读取专有格式；系统会解析头部来源软件与版本信息，返回 `E504_UNSUPPORTED_IMPORT_FORMAT` 并建议先转成 STEP AP242 或 IGES |
| **DXF / SVG（2D 截面）** | 默认 Rust | 用 `cad-cli project import-profile` 导入闭合线段/圆弧/圆与 SVG 路径到 2D 草图并自动分辨内外环；配合 `occt-ffi` 拉伸保留精确圆柱面 |
| **Excel 样册与截图（`.xlsx` / PNG）** | Python SDK / 工作台 | 支持提取表格附图与 WPS 嵌入图，自动分图、拟合圆/圆弧/轮廓并核对米重；工作台「导入截面」向导支持交互拟合 |

**工作区大文件与安全限制**：
- 网页工作台通过浏览器直接上传上限为 **32 MiB**。
- 已放在本地工作区里的文件（最大 **128 MiB** 三角网格，或最大 **2 GiB** `STEP / IGES / BREP` 与 `.cadpack`），可直接通过工作区相对路径句柄流式读取，不经过浏览器内存拷贝。
- 文件名支持多点号、括号、空格和中文，但严格拦截跨目录路径、控制字符和 Windows 保留设备名。
- 三角网格（`import::mesh`）和开放壳只能预览测量，不能与实体做布尔加减。

---

## 3. 检查、修复与拆分外部模型

- **进度显示（`--progress` / `CAD_CLI_PROGRESS`）**：`inspect`、`repair`、`split`、`project`、`check`、`build` 支持 `auto|bar|plain|json|off`。在交互终端显示进度条与预计剩余时间；所有进度信息都写往 `stderr`，不会污染 `--json` 的输出。
- 用 `cad-cli inspect <file> --detailed --json` **逐体检查**闭合实体（`closed_solid`）、开放壳体（`open_shell`）和自由面组（`free_face_group`），查看封闭性、体积、表面积、包围盒、自由边与非流形边数量，以及各类曲面的数量。支持精确 B-Rep 检查的 CLI 版本还会为原生 OCCT 几何附上 `brep_diagnostics`，与逐体拓扑一同报告精确 `BRepCheck` 结果、闭合壳体实测体积（mm³）、自相交配对数和实体是否重叠。`inspect --json` 仍输出标准 12 字段摘要。
- 用 `cad-cli inspect assembly.step --check-interference --min-clearance 0.5 --json` 检查实体是否重叠，或间隙是否小于 0.5 mm。省略 `--min-clearance <MM>` 时只查重叠。检查完成后，JSON 返回 `interferences`，无问题时为 `[]`。每组结果包含从 0 开始的实体索引（`body_a`、`body_b`）、名称（`name_a`、`name_b`）、类型 `kind`（`overlap` 或 `clearance_violation`），以及重叠体积 `overlap_volume_mm3` 和间隙 `clearance_mm`。发现干涉时退出码为 `1`，文本模式报告 `E411_ASSEMBLY_INTERFERENCE`。原生 OCCT 后端不可用时报告 `E412_EXACT_INTERFERENCE_UNAVAILABLE`。
- **破损实体自动修复（`cad-cli repair`）**：
  用法：`cad-cli repair <file> [--sewing-tol 0.01] [--max-tol 0.05] [--watertight-only] [--out-step repaired.step --verify-roundtrip]`
  1. 先保留已经封闭的实体，只缝合开放曲面，避免弄坏原本完好的零件；
  2. 对多体共享面导致的非流形（≥3 面共边）区域做拆分复制并重建独立实体；
  3. 对仍有封闭孔洞/缺面的开放壳，优先匹配邻近参考面自动补面（只补缺失面，不误填通孔），再重新缝合；
  4. 把可转换的非解析面安全升级为精确解析曲面（带超时保护），可选 `--watertight-only` 过滤掉无法修补的残余开放壳；也支持 `--verify-roundtrip`、`--out-split-dir` 和 `--out-aicad`。
- **多体拆分与 3MF 导出（`cad-cli split` / `project export-3mf`）**：
  - `cad-cli split <file> --out-dir <dir> [--repair] [--verify-split] [--out-aicad model.aicad]` 把装配体按世界坐标拆成独立的 AP242 `.stp` 零件并生成清单；`--verify-split` 会逐个重读校验体积和包围盒，`--out-aicad` 可直接打包为 `.aicad` 工程。
  - `cad-cli project export-3mf` 支持多对象与实例化 3MF 导出（超出单部件限制时自动切分），提供 `--deflection` 与 `--allow-non-manifold-preview`。

---

## 4. 导出格式与保留边界

| 格式 | 几何类型 | 会保留什么 | 不保证或不会保留什么 |
| :--- | :---: | :--- | :--- |
| **STEP AP242** | 精确实体（OCCT）/ 基础写出 | 实体边界、孔环、组件关系与基础描述 | 第三方商业软件专有语义 PMI、完整材质与装配运动副 |
| **IGES**（`--out-iges`） | 精确实体（需 `occt-ffi`） | 毫米制精确 B-Rep 实体与 NURBS 曲面 | 纯 Rust 解析内核不支持；商业软件专有装配约束 |
| **URDF**（`--out-urdf-zip`） | SI 刚体链 + 二进制 `.stl` | 连杆质量、质心、正定惯性张量、树状关节轴向与限位 | 闭环并联机构需外层处理；精确 B-Rep 曲面不进 `.stl` |
| **OpenUSD（`.usda`）**（`--out-usda`） | SI 刚体 + 凸包碰撞 + 物理关节 | `PhysicsArticulationRootAPI`、`PhysicsMassAPI`（主惯量与主轴）与关节限位 | 仅写 ASCII `.usda`（不依赖外部 USD SDK），不含贴图渲染材质 |
| **3MF** | 三角网格 | 三角面片与毫米坐标 | 精确解析曲面、建模步骤历史与配合约束 |
| **DXF**（`--out-dxf` / `--out-dxf-view`） | `APPROXIMATE`（`0.05 mm` 弦高折线离散投影） | 1:1 毫米切割轮廓（`--out-dxf-view` 含实/虚线工程视图） | 精确 B-Rep / 解析圆弧曲线、任意 3D 展平或机床刀路（钣金 2D 展开请用 `cad-cli project unfold --mode auto\|history\|brep --out-dxf`，输出标准分层 DXF） |
| **SVG 工程图**（`build --out-drawing` / `--out-views`） | 原生 OCCT HLR 成功时为 `EXACT`，回退路径为 `APPROXIMATE` | 正投影和等轴测投影 | 不替代国标或 ISO 出图合规认证 |
| **工程图**（`drawing auto-draft`、`drawing refresh`、`drawing render --out-svg` / `--out-dxf` / `--out-pdf`） | 按设定图幅和视图比例输出二维矢量图。原生 OCCT HLR 精确输出解析圆与圆弧（DXF `AcDbCircle` / `AcDbArc`、SVG `<circle>` / `<path>`）。 | GB/T、DIN/ISO、JIS、ASME 图纸布局、多视图、本地化表格标签和可刷新、可锁定的关联标注 | 加工下料轮廓和机床刀路请使用对应的切割或 CAM 流程。 |
| **带 PMI 的 STEP AP242**（`drawing render --out-step-pmi`） | 原生 OCCT（`occt-ffi`） | 模型几何和支持的 PMI 标注 | 不保证所有标注及其几何关联都能作为语义 PMI 被第三方 CAD 读回 |
| **SceneMesh JSON / CMS2** | 三角网格 | 视口渲染三角网格、拓扑槽位与编辑手柄 | 仅用于界面显示和拾取，不作加工交付 |

启用原生 OCCT 后可生成精确消隐和剖切几何。解析内核生成的是预览几何，即使导出为矢量图也是如此。正式出图合规性仍需独立审查。

### 制图标准与 PDF 导出

在 Studio 的 **2D 工程图**面板中选择**制图标准**后再生成标注。GB/T 和 DIN/ISO 默认使用第一角投影，JIS 和 ASME 默认使用第三角投影。Web 与桌面端均可在**设置 → 外观与字体**中配置 **PDF 字体模式**；在**桌面端应用**（Tauri 运行时）中，**导出交付件**弹窗还会显示 PDF 导出按钮与同步修改同一偏好的 **PDF 字体模式** 下拉框，而 Web Studio 直接从 **2D 工程图**面板导出 PDF。如果 **2D 工程图**面板回退到从 SVG 转换 PDF，生成的 PDF 使用阅读器字体引用。

- **嵌入字形子集**（`embed_subset`，默认）将可用字形及 Unicode 映射写入 PDF，便于跨设备显示、复制与搜索。
- **仅引用字体**（`reference_only`）通常可减小 PDF 体积，显示和文本提取取决于接收方的阅读器和字体。
- **将文字转换为路径**（`outline_paths`）以矢量路径保留已转换字形的形状。转为轮廓的文字无法复制或搜索，文件也可能更大。

Studio 的**诊断**面板用当前界面语言显示支持本地化的消息，并保留诊断码。检查导出弹窗中的文字是否被裁切时，可用 `/?pseudo=1` 打开 Web Studio。[多语言、制图标准与 PDF 字体](i18n-and-drawing-standards.md)

### STEP AP242 的 PMI 往返交换

使用启用原生 OCCT 的 CLI，把模型的 PMI 导出到 STEP，再导入已有的 `.aicad` 工程：

```sh
cad-cli drawing render bracket.kcl --pmi bracket.pmi.json --out-step-pmi bracket.step
cad-cli project import-step-xcaf target.aicad --step bracket.step --json
```

`--pmi` 指定 PMI JSON 文件；省略时使用模型自身的标注和已保存的 PMI。XCAF 导入会把从 STEP 读到的 PMI 合并到目标工程的制造信息中。无效或无法关联到几何的形位公差（GD&T）会降级为仅供显示的 STEP 注释，不会作为与模型几何关联的语义公差导出。没有原生 OCCT 时，STEP PMI 导出会报错，不会改为写出预览 STEP。如需把 STEP 几何也挂到目标工程，在导入命令中加上 `--mount-geometry`。

如需保留完整 PMI JSON 和可编辑的工程图，请用 `drawing render --out-aicad`。工程将完整 PMI 文档保存为 `pmi:document` 数据块，并为旧版元数据能够表示的标注生成兼容记录。STEP 往返交换不能替代完整 PMI 文档的保存。工程图的输入、输出和自动起稿选项见[命令行参考](cli-reference.md)。

---

## 5. 五级检查结果怎么看（L0–L4）

`cad-cli verify` 与 MCP `cad_verify_and_render` 输出结构化验证报告（格式定义见 [verification-report.schema.json](../../schemas/verification-report.schema.json)）：

| 检查层级 | 检查什么 | 通过 / 失败 / 未确认规则 |
| :--- | :--- | :--- |
| **`L0_structure_units`** | 工程结构、语法、物理单位与公式依赖 | 任何单位混用或公式循环依赖直接 `FAIL` |
| **`L1_geometry_topology`** | 实体是否封闭、无开放边、体积正常且无出错回退节点 | SubD / TPMS / 隐式场等实验轨道保持 `UNKNOWN` |
| **`L2_interfaces_constraints`** | 设计断言、2D 草图约束自由度（DOF）与装配配合 | 违反条件直接 `FAIL`；无法自动判定的自定义断言为 `UNKNOWN` |
| **`L3_manufacturability_physics`** | 可制造性（壁厚/拔模/可达性）与可选有限元载荷检查 | 声明了载荷但无求解器时保持 `UNKNOWN` |
| **`L4_interop_roundtrip`** | 导出 STEP AP242 后再重新读回比对体积与拓扑 | 仅在开启原生 OCCT 时可能 `PASS`；纯 Rust 模式下恒为 `UNKNOWN` |

**总结论判定规则**：
1. 只要**任意一层**为 `FAIL` → 总结论就是 **`FAIL`**；
2. 没有 `FAIL`，但有**任意一层**为 `UNKNOWN`（或缺失）→ 总结论就是 **`UNKNOWN`**；
3. **只有 L0–L4 全部为 `PASS`**，总结论才是 **`PASS`**。
4. 多视角渲染图片的 `render.status` 永远是 `UNKNOWN`——截图只用来辅助看外观，不能当成尺寸合格的凭证。
5. **`cad-cli verify` 退出码与发布门禁区分**：默认 `verify` 在 `overall_status` 为 `PASS` 或 `UNKNOWN` 时均返回 `0`（仅 `FAIL` 或会话错误返回 `1`）；在要求全量精确通过的 CI / 发布门禁中，请传入 `--require-pass`（`UNKNOWN` 也返回 `1`）或直接校验 `report.overall_status == "PASS"`。

---

## 6. 常见报错码速查

| 报错码 | 意思与怎么处理 |
| :--- | :--- |
| `E102_UNIT_MISMATCH` | 物理单位不兼容（例如把长度和角度相加）；统一单位后再试 |
| `E201_AMBIGUOUS_TOPOLOGY` | 选面/选边条件匹配到多个目标；看 `recovery_hints`，补充法向、半径或 `.max_by()`/`.then_by()` 唯一定位 |
| `E204_OPEN_SKETCH_REGION` | 2D 草图未闭合或线段自交；把轮廓封口并去掉自交 |
| `E205_INVALID_FILLET_CHAMFER` / `E206_INVALID_SHELL_THICKNESS` | 圆角/倒角半径或抽壳壁厚超出几何允许范围；调小数值再试 |
| `E409_REVISION_CONFLICT` / `E409_PREVIEW_DIVERGED` | 当前版本号已过期或正式分支已有新保存；重新读取会话上下文后再提交 |
| `E502_UNSAFE_ASSET_PATH` / `E_PATH_ESCAPE` | 路径试图访问工作区目录之外（或通过符号链接越界），被安全限制拦截 |
| `E505_IMPORT_NON_MANIFOLD_OR_OPEN` | 导入的网格有破洞或非流形边；先修复源文件，或加 `allow_open_shell = true` 仅作预览 |
