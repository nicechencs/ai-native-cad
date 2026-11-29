# Sample Models & Examples / 示例模型库

**English** | **简体中文** | [Docs Index / 文档总览](../docs/README.md)

This folder holds ready-to-run mechanical parts, import test files, `.aicad` project folders, and Python SDK scripts. All examples work out of the box with `cad-cli`.

这里提供可直接运行的参数化机械零件、外部导入测试文件、`.aicad` 工程示例和 Python 脚本，均可通过 `cad-cli` 或 Studio 工作台直接打开和检查。

---

## Directory Guide / 目录分类

| Directory / 目录 | Format / 格式 | Count | What Is Inside / 包含内容 |
| :--- | :---: | :---: | :--- |
| [`aicad-projects/`](aicad-projects/README.md) | `.aicad` 目录 | 2 | 参数化安装底板（含 M6 沉头孔与设计契约）、阶梯法兰轴套；附确定性生成脚本 `generate_samples.py` |
| `mvp-tier1-plates/` | `.kcl` 零件 | 5 | `01_mounting_plate`、`02_circular_flange`、`03_sensor_spacer`、`04_slotted_rail_plate`、`05_bearing_end_cap`（板件、法兰、孔阵列与标注；`05_bearing_end_cap` 的布尔倒角需 `--features occt-ffi`） |
| `mvp-tier2-brackets/` | `.kcl` 零件 | 5 | `06_l_sensor_bracket`、`07_u_clevis_mount`、`08_nema17_motor_mount`、`09_ribbed_shaft_support`、`10_gripper_link_arm`（草图约束、加强筋与多步布尔） |
| `mvp-tier3-advanced/` | `.kcl` 零件与装配 | 4 | `11_shelled_control_box`（抽壳 + M4 孔）、`12_swept_manifold_pipe`（扫掠与放样）、`13_bearing_housing_assembly`（两件轴承座装配）、`14_datum_spline_pipe`（基准坐标系层级、3D 样条曲线、曲线法向参考面与沿曲线扫掠） |
| [`mvp-tier4-import/`](mvp-tier4-import/README.md) | `.kcl` + STEP/3MF/STL | 6 | 3MF 关系解析、开放 STL 拦截与预览分流、英寸制 STEP、装配偏移 STEP 与 NEMA17 电机 STEP；附 `generate_fixtures.py --check` |
| [`developer-platform/`](developer-platform/README.md) | Python (`aicad` SDK) | 3 | 查询测量、带版本锁的参数提交、预览分支对比与确认合入 |

---

## Quick Try Commands / 快速体验命令

First build `cad-cli` from the repository root (`cargo build -p cad-cli --locked`), then run:

先在仓库根目录运行 `cargo build -p cad-cli --locked` 编译命令行工具，然后试跑：

```sh
# 1. Check a Tier 1 mounting plate / 检查基础安装底板
cargo run -p cad-cli -- check examples/mvp-tier1-plates/01_mounting_plate.kcl --json

# 2. Export STEP, 3D mesh, DXF, and 2D drawing SVG from a two-part assembly / 导出两件装配体
cargo run -p cad-cli -- build examples/mvp-tier3-advanced/13_bearing_housing_assembly.kcl \
  --out-step tmp_out/bearing_asm.step \
  --out-mesh tmp_out/bearing_asm.mesh.json \
  --out-dxf tmp_out/bearing_asm.dxf \
  --out-drawing tmp_out/bearing_asm.drawing.svg \
  --json

# 3. Inspect an .aicad project and export its .kcl view / 查看 .aicad 工程并导出为 .kcl 代码
cargo run -p cad-cli -- project inspect examples/aicad-projects/01_mounting_plate.aicad --json
cargo run -p cad-cli -- project emit-kcl examples/aicad-projects/01_mounting_plate.aicad

# 4. Pack a directory .aicad to a single SQLite file and verify L0–L4 / 打包为单文件并运行五级检查
cargo run -p cad-cli -- project pack examples/aicad-projects/01_mounting_plate.aicad --out tmp_out/01_mounting_plate.aicad
cargo run -p cad-cli -- verify --workspace tmp_out --project tmp_out/01_mounting_plate.aicad --json

# 5. Inspect a pure-Rust 3MF fixture / 检查 3MF 外部网格样例
cargo run -p cad-cli -- inspect examples/mvp-tier4-import/assets/custom_rel.3mf --json

# 6. Run an end-to-end Python SDK example / 运行 Python SDK 示例
python -X utf8 examples/developer-platform/01_inspect_and_measure.py
```

For native OCCT STEP import examples (`nema17_mm.kcl`, `collar_inch.kcl`, `two_part_offset_asm.kcl`), enable `--features occt-ffi` as described in [Getting Started](../docs/en/getting-started.md) / [快速开始与构建指南](../docs/zh/getting-started.md).
