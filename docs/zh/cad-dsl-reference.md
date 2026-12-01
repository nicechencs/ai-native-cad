# CAD-DSL (`.kcl`) 语言与算子参考

[English](../en/cad-dsl-reference.md) | **简体中文** | [文档索引](../README.md)

CAD-DSL（`.kcl` 文件）是一种专门用来写参数化机械零件和装配体的建模语言。它既可以直接手写和用 Git 管理，也能与 `.aicad` 工程里的特征图 1:1 无损互转。

---

## 1. 三条核心规则

1. **一定能算完**：没有死循环，也不能读写网络或任意外部文件；合法的 `.kcl` 文件每次求值结果完全确定。
2. **自带物理单位检查**：内置 `Length`（`mm`、`cm`、`m`、`in`）、`Angle`（`deg`、`rad`）、`Force`（`N`、`kN`）与 `Pressure`（`Pa`、`MPa`、`GPa`）；`.kcl 2.0` 视图还支持 `um`/`ft`、`Mass`（`g`/`kg`）和 `Density`（`kg_m3`）。把不同量纲直接相加（如 `10mm + 5deg`）会在编译时直接报错 `E102_UNIT_MISMATCH`。
3. **选面选边不能含糊**：当某个操作只允许选一个面或一条边，而条件同时匹配多个候选时，编译器会报 `E201_AMBIGUOUS_TOPOLOGY`，必须用 `.max_by(...)`、`.min_by(...)` 或 `.then_by(...)` 明确指定选哪一个。

---

## 2. 基本语法示例与坐标系

```kcl
@unit(length = "mm", angle = "deg", force = "N")
@material("Al-6061-T6")
@manufacturing(method = "CNC_3AXIS_MILLING", min_tool_radius = 2.0mm)

part Plate(
    width: Length = 80.0mm,
    depth: Length = 40.0mm,
    thickness: Length = 10.0mm,
    bore_d: Length = 16.0mm @pmi::tolerance("H7", roughness = "Ra1.6")
) -> Solid {
    let base = box(size = [width, depth, thickness], origin = [-width / 2.0, -depth / 2.0, 0.0mm])
        |> fillet(r = 4.0mm)
    let bore = cylinder(d = bore_d, h = thickness + 2.0mm, origin = [0.0mm, 0.0mm, -1.0mm], exact_brep = true)
        |> tag::cylindrical_faces("center_bore")
    let final_part = base |> boolean::subtract(tools = [bore], preserve_exact_interfaces = true)
    assert::bbox(target = final_part, max_size = [90.0mm, 50.0mm, 15.0mm])
    return final_part
}

assembly StackedPlates() -> Assembly {
    let base = component(part = Plate, origin = [0mm, 0mm, 0mm])
    let cap = component(part = Plate(width = 60mm), origin = [0mm, 0mm, 10mm], rotation = [0deg, 0deg, 0deg])
    mate::coaxial(a = base, b = cap, axis = Z_AXIS)
    mate::coincident(a = base, b = cap, offset = 0mm)
    return [base, cap]
}
```

### 坐标系与内置常量
- 采用**右手坐标系、Z 轴朝上**；内部统一按 `mm`（长度）和 `deg`（角度）计算。
- 方向常量：`+X`、`-X`、`+Y`、`-Y`、`+Z`、`-Z`；坐标轴：`X_AXIS`、`Y_AXIS`、`Z_AXIS`。
- 基准平面：`XY_PLANE`（`Z=0`）、`XZ_PLANE`（`Y=0`）、`YZ_PLANE`（`X=0`）。
- 管道符 `|>`：把左边的几何体作为第一个输入传给右边的操作。

---

## 3. 2D 草图与几何约束

用于拉伸、旋转和扫掠的截面必须完全闭合（未闭合或自交会报错 `E204_OPEN_SKETCH_REGION`）；扫掠路径使用 `region::path([...])`：

| 类别 | 常用写法 | 说明 |
| :--- | :--- | :--- |
| **草图块** | `sketch(plane = ...)` | 传入基准平面或唯一消歧后的平面查询 |
| **2D 图元** | `point`, `line`, `arc`, `circle`, `rectangle`, `ellipse`, `spline`, `parametric_curve` | 在草图局部平面上绘制（`ellipse` 支持旋转与弧段起止角；`spline`/`parametric_curve` 在 OCCT 侧直出精确 2D NURBS） |
| **草图阵列** | `sketch_pattern`（极轴 `polar` / 线性 `linear`） | 先仅对种子图元求解约束，再刚体复制精确 2D 曲线（上限 256 份，可闭环拼接） |
| **区域声明** | `region::closed([...])` / `region::path([...])` | 封闭成形截面 / 开放扫掠路径 |
| **约束** | `constraint::coincident`, `fixed`, `equal`, `horizontal`, `vertical`, `parallel`, `perpendicular`, `tangent`, `distance`, `radius` | 求解并报告剩余自由度（DOF） |

---

## 4. 3D 特征、孔、布尔与装配

| 类别 | 常用算子 | 说明 |
| :--- | :--- | :--- |
| **基础体素** | `box(size = [w, d, h], origin = [x, y, z])`<br>`cylinder(d = ..., h = ..., origin = [...], axis = Z_AXIS)`<br>`primitive_sphere(radius = ..., origin = [...])`<br>`primitive_torus(major_radius = ..., minor_radius = ..., origin = [...], axis = ...)` | `box` 的 `origin` 是最小角点；`cylinder` 的 `origin` 是底面圆心；支持原生球体与圆环体 |
| **草图成形** | `extrude(height = ..., depth_spec = ..., direction = +Z)`<br>`extrude_symmetric(thickness = ...)`<br>`revolve(axis = ..., angle = 360deg)` | `depth_spec` 支持 `blind`、`through_all`、`up_to_next`、`up_to_face`；自动拆分 `> 179°` 大圆弧并对共面 `Join` 启用厚度受限微米咬合护栏 |
| **扫掠与放样** | `sweep(profile = ..., path = ...)`<br>`loft(sections = [...], height = ...)` | 沿路径扫掠或连接多个截面生成实体 |
| **修饰特征与分割** | `fillet(r = ..., end_radius = ...)`、`chamfer(d = ..., d2 = ..., angle = ...)`<br>`draft(...)`、`shell(...)`、`mirror(...)`、`split_body(plane = ... \| tool_solid = ...)` | 支持变半径圆角（`end_radius`）、非对称倒角、按面拔模、抽壳及平面/工具体分割实体 |
| **机械标准件原语** | `spur_gear(...)`、`helical_gear(...)`<br>`keyway_bore(...)`、`helical_spring(...)` | 基于 ISO 53 / DIN 867（精确 NURBS 渐开线）、DIN 6885-A 键槽与 DIN 2095 螺旋弹簧生成，支持 `MateKindSpec::Gear` L2 啮合模数/中心距核验 |
| **标准孔** | `hole::simple(...)`、`hole::counterbore(...)`<br>`hole::tapped(spec = "M6x1.0-6H", depth = ..., ...)` | `hole::tapped` 按标准查表生成底孔并附带螺纹标注（不建真实螺旋牙）；`cad-stdlib::electromech` 还包含 ISO 4161 法兰螺母与 ISO 8820 车规熔断器 |
| **阵列与布尔** | `array::linear(...)`、`array::polar(...)`<br>`boolean::union(...)`、`boolean::subtract(tools = [...], preserve_exact_interfaces = true)` | 支持管道流组合并保留端面标签和内孔环 |
| **装配与配合** | `component(part = ..., origin = [...], rotation = [...])`<br>`component_instance { placeholder_envelope = true, placeholder_note = "..." }`<br>`mate::coaxial(...)`、`mate::coincident(...)` | 实例化子零件生成 BOM 并检查配合；对“未注尺寸按三维数据执行”的注塑件或外购件可标注 `placeholder_envelope` 占位说明 |

### 刚体变换（CAD-DSL v0.2）

- `body |> translate(offset = [10mm, 0mm, 0mm])` 按三维长度向量平移实体。
- `body |> rotate(axis = Z_AXIS, angle = 90deg, origin = [10mm, 0mm, 0mm])` 绕非零、无量纲的轴旋转。省略 `origin` 时，旋转轴经过 `[0mm, 0mm, 0mm]`。
- `body |> transform(translation = [10mm, 0mm, 0mm], rotation = [0deg, 0deg, 90deg])` 组合平移和欧拉角旋转（`R = Rz Ry Rx`）。也可用 `transform(matrix = ...)` 传入 4×4 齐次矩阵，其中平移量以毫米表示。

这三个算子也可通过 `solid = body` 指定输入实体。编译时，它们直接转换成由 `GraphEvaluator` 求值的 `NodeKind::Transform` 节点。

### 钣金特征（`.kcl 2.0` 规范图语法）

以下钣金节点用于 `@ir_schema(1)` 的 `.kcl 2.0` 图视图（不用于 CAD-DSL v0.2 的 `part { ... }` 表达式）：
- `sheet_metal_base_flange { ... }`：建立钣金基板。
- `sheet_metal_edge_flange { bend_position = material_inside, profile_2d = [...], ... }`：支持 `bend_outside` / `material_inside` / `material_outside` 折弯基准、自定义异形/悬臂轮廓（`profile_2d`）、连续二次折弯、折弯释放槽（`rectangular` / `obround`）与法兰孔，折弯处生成精确同心圆弧（`R_in` 与 `R_in + T`）。
- `sheet_metal_curl { ... }`：生成对称压接卷边。
- **K 因子展开**：可用 `cad-cli project unfold --mode <auto|history|brep> [--k-factor <f>]` 基于历史或直接识别 `.step`/`.brep` 导出展开图 DXF。

### 空间特征（`.kcl 2.0` 规范图语法）

- `datum_point { position = [x, y, z], parent_frame = fixture } -> Point3`：在父坐标系中定义基准点（省略 `parent_frame` 时用世界坐标系）。
- `datum_frame { definition = ..., parent_frame = fixture } -> Frame`：定义可嵌套的右手坐标系。
- `datum_plane { definition = ... } -> Plane`：定义空间参考平面，供 `plane(node_id)` 引用。
- `curve_3d { definition = ..., parent_frame = fixture } -> Curve3D`：定义空间 3D 曲线（样条、折线或螺旋线）。
- `transform { solid = body, transform = ..., copy = true } -> Solid`：对实体做刚体平移/旋转（`copy` 默认为 `false`）。
- `sweep { profile = sk, path = curve(pipe_axis), keep_normal = false, twist_angle = 45deg, end_scale = 0.5 } -> Solid`：沿草图、`curve(node_id)` 或三维折线扫掠：
  - `keep_normal` 语义：`false`（默认）使用**最小旋转标架（RMF）**，截面沿脊线始终垂直于局部曲线切向；`true` 使用**固定平行朝向**（在 OCCT 上对应 `BRepOffsetAPI_MakePipeShell::SetMode(gp_Ax2)`），使起始截面朝向沿不反向的开放路径或折线保持平行（几何上要求路径切向不发生 ≥ 90° 反向折返）。
  - `twist_angle`（可选角度，默认 `0deg`，支持 `param(...)`）与 `end_scale`（可选正标量，默认 `1.0`）用于开放扫掠路径，控制截面沿路径的线性扭转与末端缩放。
- `loft_guided { sections = [sk1, sk2], guides = [guide_curve], closed = false, as_surface = false } -> Solid`：多截面放样；`guides` 列表接受 `curve_3d` 或 `sketch` 节点：传入 1 条中心引导线时沿引导线平移并重定各截面朝向；传入 2 条及以上导轨（rail）时同时调制截面位置与截面缩放比例。
- `revolve { sketch = sk, origin = [0, 0, 0], axis = [0, 0, 1], angle = 180deg, axis_frame = frame_a, axis_point = pt_a } -> Solid`：可选 `axis_frame`（`datum_frame`）将局部 `origin`/`axis` 变换到该坐标系空间，可选 `axis_point`（`datum_point`）将旋转轴原点对齐到基准点。
- `pattern_linear { solid = body, direction = [1, 0, 0], count = 3, spacing = 15mm, second = { direction = [0, 1, 0], count = 2, spacing = 10mm }, frame = frame_a } -> Solid`：可选 `frame`（`datum_frame`）将 `direction` 与 `second.direction` 变换到指定坐标系空间。
- `pattern_polar { solid = body, axis_origin = [0, 0, 0], axis = [0, 0, 1], count = 6, angle = 360deg, frame = frame_a, axis_point = pt_a } -> Solid`：可选 `frame`（`datum_frame`）与 `axis_point`（`datum_point`），用于将旋转轴原点和方向绑定到基准坐标系或基准点。

| 字段 | 可选写法 |
| :--- | :--- |
| `datum_frame.definition` | `origin_normal_x(origin = ..., normal = ..., x_axis = ...)`（`x_axis` 可省）<br>`origin_xy(origin = ..., x_axis = ..., y_hint = ...)`<br>`three_points(origin = ..., x_point = ..., xy_point = ...)`<br>`three_point_refs(origin = ..., x_point = ..., xy_point = ...)`（支持 `point_ref(id)`）<br>`on_curve(curve = ..., parameter = 0.0, up_hint = ...)`（`parameter` 与 `up_hint` 可省）<br>`pose(translation = ..., rotation = ...)`<br>`from_matrix(rows = ...)` |
| `datum_plane.definition` | `from_frame(frame = ..., plane = "xy"\|"xz"\|"yz", offset = ...)`<br>`offset_datum(plane = "xy"\|"xz"\|"yz", offset = ...)`<br>`through_three_points(origin = ..., x_point = ..., xy_point = ...)`（支持 `point_ref(id)`）<br>`normal_to_curve(curve = ..., parameter = 0.0, up_hint = ...)` |
| `curve_3d.definition` | `spline_interpolate(points = [...], closed = false, start_tangent = ..., end_tangent = ..., samples_per_span = ...)`<br>`polyline(points = [...], closed = false)`<br>`helix(radius = ..., pitch = ..., turns = ..., origin = ..., left_handed = false, samples_per_turn = ...)`<br>`parametric(t_min = ..., t_max = ..., x_expr = ..., y_expr = ..., z_expr = ..., closed = false)` |
| `transform.transform` | `translate_rotate(translation = ..., rotation = ...)`<br>`rotate_axis(origin = ..., axis = ..., angle = ...)`<br>`matrix(rows = ...)`<br>`frame_to_frame(from = ..., to = ...)`（省略 `from` 默认从世界坐标系出发） |

- `three_point_refs`、`through_three_points`、`spline_interpolate` 与 `polyline` 中的三维点均支持 `[x, y, z]` 字面量或 `point_ref(datum_point_id)` 引用；坐标与平移单位为毫米，`rotation = [rx, ry, rz]` 为度数欧拉角（`R = Rz(rz) Ry(ry) Rx(rx)`），`rows` 为 4×4 齐次矩阵。`rotate_axis` 角度与 `helix` 的 `radius`/`pitch` 可写长度/角度字面量或 `param(...)`。
- 在 `sketch_2d`、`mirror` 的 `plane` 或 `draft` 的 `neutral_plane` 中可写 `frame(fixture, offset = 2mm)` 或 `plane(ref_plane, offset = 2mm)`（均支持 `offset = param(gap)`），表示沿该坐标系局部 +Z 或参考平面法向偏移后的草图平面；在 `sweep` 中可写 `path = curve(pipe_axis)` 沿 `curve_3d` 扫掠。

### 表达式内置函数与空间参数公式

这些函数可以直接用于 CAD-DSL v0.2 表达式，例如 `let rise = 10mm * sin(30deg)`，也可以用于 `@formula("...")`。

- `sin(angle)`、`cos(angle)` 和 `tan(angle)` 返回无量纲值；反三角函数 `asin(s)`、`acos(s)`、`atan(s)` 与 `atan2(y, x)` 返回 `Angle`；常量支持 `pi`/`PI` 与 `tau`/`TAU`。
- `pow(a, b)`、`exp(x)`、`ln(x)`、`floor(x)`、`ceil(x)` 要求无量纲标量；`clamp(x, lo, hi)` 要求三参同物理量纲并保持原量纲输出；参数曲线求值内置无堆分配 `CompiledScalarExpr` 双数求导栈机。
- `dot(a, b)` 和 `cross(a, b)` 分别计算点积与叉积，至少一个输入必须是无量纲向量。
- `norm(v)` 求向量的模，`normalize(v)` 将非零向量转为单位向量，`dist(a, b)` 求分量数和量纲相同的向量之间的距离。
- `rotate_vec(v, axis, angle)` 将向量绕非零、无量纲的三维轴旋转给定角度。例如，`rotate_vec([1, 0, 0], Z_AXIS, 90deg)` 把 `+X` 转到 `+Y`。

在 `@formula("...")` 中，`+` 和 `-` 用于同类型向量（无量纲向量 `Vec3Dir` 或长度向量 `Vec3Length`），`*` 和 `/` 用标量缩放向量。无量纲向量乘以长度得到长度向量，长度向量除以长度得到无量纲向量。

---

## 5. 选面选边、受控导入与工程断言

### 拓扑筛选与打标
- 过滤：`.faces()`、`.edges()`、`.planar()`、`.cylindrical()`、`.filter(normal = +Z, angle_tol = 1deg)`、`.tagged("...")`
- 唯一消歧：`.max_by(coord = Z)`、`.min_by(coord = Z)`、`.max_by(radius)`、`.min_by(radius)`、`.then_by(coord = X)`
- 打标与公差：`tag::faces(...)`、`tag::cylindrical_faces(...)`、`pmi::datum("A", flatness = 0.02mm)`、`pmi::perpendicularity(...)`

### 3D 产品制造信息（PMI）

用 `|>` 把标注关联到选中的模型几何。通用说明可直接调用 `pmi::note`，不用选面或选边。这些函数用来声明制造要求，不会测量成品或验证公差是否达标。

带 `?` 的参数可省略。签名中，分号 `;` 前的参数可按顺序传入；也可以用 `名称 = 值` 指定参数。

| 签名 | 含义和默认值 |
| :--- | :--- |
| `pmi::datum(label, flatness?)` | 把单个面标为基准 `label`，例如 `"A"`。可选 `flatness` 为平面度公差（长度）。选择器必须只选中一个面。 |
| `pmi::flatness(tol)` | 平面度公差。`tol` 为长度。 |
| `pmi::perpendicularity(datum, tol; datums?, diameter_zone?, modifier?)` | 垂直度公差。传入基准 `datum` 和公差 `tol`（长度）；也可以用命名参数 `datums` 列表代替 `datum`。 |
| `pmi::tolerance(label, roughness?)` | ISO 配合公差代号，例如 `"H7"`。可选 `roughness` 会增加表面粗糙度标注，例如 `"Ra1.6"`（单位 µm）。 |
| `pmi::thread(spec)` | 螺纹标注字符串，例如 `"M6x1"`；不会生成螺纹几何。 |
| `pmi::concentricity(tol, datum?; datums?, diameter_zone?, modifier?)` | 同心度公差；通用公差选项见下文。 |
| `pmi::parallelism(tol, datum?; datums?, diameter_zone?, modifier?)` | 平行度公差；通用公差选项见下文。 |
| `pmi::symmetry(tol, datum?; datums?, diameter_zone?, modifier?)` | 对称度公差；通用公差选项见下文。 |
| `pmi::position(tol, datum?; datums?, diameter_zone?, modifier?)` | 位置度公差；通用公差选项见下文。 |
| `pmi::cylindricity(tol)` | 圆柱度公差，不需要基准。 |
| `pmi::circularity(tol)` | 圆度公差，不需要基准。 |
| `pmi::runout(tol, datum?; kind?, datums?, diameter_zone?, modifier?)` | `kind` 为 `"circular"`（圆跳动，默认）或 `"total"`（全跳动）。 |
| `pmi::profile(tol, datum?; kind?, datums?, diameter_zone?, modifier?)` | `kind` 为 `"surface"`（面轮廓度，默认）或 `"line"`（线轮廓度）。 |
| `pmi::roughness(value?, parameter?; process?, extra_note?)` | `value` 可写成带单位的长度，裸数字按 µm 解释。`parameter` 默认 `"Ra"`。`process` 默认 `"machined"`，也可填 `"any"` 或 `"unmachined"`。`extra_note` 为补充说明。 |
| `pmi::weld(weld_type, leg_size?; pitch?, angle?, root_gap?, arrow_side?, both_sides?, all_around?, field_weld?, tail_note?)` | `weld_type` 为 `"fillet"`、`"v_groove"`、`"bevel_groove"`、`"double_v_groove"`、`"plug"`、`"spot"` 或 `"seam"`。`leg_size`、`pitch`、`root_gap` 均为长度。`arrow_side` 默认 `true`；`both_sides`、`all_around`、`field_weld` 默认 `false`。 |
| `pmi::note(text)` | 自由文本说明，不用选择几何。 |

**通用公差选项：** `tol` 为长度。`datum = "A"` 指定一个基准，`datums = ["A", "B"]` 按顺序指定多个基准，两者不可同时使用。`diameter_zone`（直径公差带）默认 `false`；`modifier` 可选 `"rfs"`、`"mmc"` 或 `"lmc"`。

在装配中，零件上的标注（包括未关联几何的零件说明）会随每个零件实例放置。未关联几何的装配说明仍保留在装配层级。导出 STEP AP242 时，不同零件可以各自定义基准 `A`。若公差引用复合基准 `A--B`，请在该公差所属的零件上定义 `A` 和 `B`。

例如，已有实体 `body` 时：

```kcl
let face = body.faces().planar().max_by(coord = Z)
let rough = face |> pmi::roughness(1.6um, process = "machined")
let position = face |> pmi::position(0.02mm, datums = ["A", "B"], diameter_zone = true, modifier = "mmc")
let weld = body.edges() |> pmi::weld("fillet", 3mm, pitch = 10mm, all_around = true)
let note = pmi::note("去除所有边缘毛刺")
```

### 受控导入外部文件（沙箱限制）
```kcl
let motor = import::step(
    path = "assets/nema17_mm.step",
    sha256 = "3627a7a9af6fa13d5a20f9e69271c8843d260089052489eb3f20942dabc45e59",
    heal = false
)
let scan = import::mesh(path = "assets/open_shell.stl", allow_open_shell = true)
```
- 路径必须位于 `--workspace-root` 内，越界或符号链接逃逸会报 `E502_UNSAFE_ASSET_PATH`。
- 校验 `sha256` 不匹配会报 `E503_ASSET_HASH_MISMATCH`；非封闭开放壳默认报 `E505_IMPORT_NON_MANIFOLD_OR_OPEN`（加 `allow_open_shell = true` 后仅供预览测量）。
- 无历史实体的通孔直编支持 `face::offset`、`face::move` 和 `face::delete`（每次编辑都会产生新实体，下一步需重新选面）。

### 工程断言
- `assert::bbox(target = ..., max_size = [x, y, z])`
- `assert::dfm_accessible(target = ..., axes = [+Z, -Z], min_wall_thickness = ...)`
- `assert::no_interference(...)`、`assert::physics(...)`

---

## 6. 制造性检查、彩色 STEP 与工程图对比

- **注塑与钣金可制造性检查**：自动检查最小拔模角、薄壁/柱壁厚、不可达倒扣（undercut）、折弯内半径/释放槽及孔边距，输出 `info` / `warning` / `error` 分级结果。
- **带颜色的 STEP 导出**：`cad-cli project export-step-xcaf` 可导出保留零件/面级 RGBA 颜色、材料与 PMI 的 STEP AP242 装配体。
- **多视图工程图对比**：自动识别参考工程图中的主/俯/左/等轴测视图，与 3D 投影对比几何轮廓误差、尺寸审计与 DFM 提示，并在工作台工程图面板直接显示。

更多可运行 `.kcl` 模型请看 [examples/README.md](../../examples/README.md)。
