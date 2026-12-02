# 多语言、制图标准与 PDF 字体

[English](../en/i18n-and-drawing-standards.md) | **简体中文** | [文档索引](../README.md)

## 界面语言与数字格式

按 `Ctrl + ,` 打开 **设置 → 外观与字体 → 语言与区域格式**，可将界面语言设为简体中文（`zh-CN`）、英语（`en`）、日语（`ja`）、德语（`de`）或**跟随系统语言**。跟随系统时，Studio 按浏览器或桌面内嵌浏览器提供的语言偏好顺序匹配，均不匹配时回退到英语。

语言使用 BCP 47 标签，例如 `zh-CN` 和 `de-DE`。地区标签可匹配到同语言的可用目录，例如 `en-US` → `en`、`ja-JP` → `ja`、`de-DE` → `de`、`zh` → `zh-CN`。匹配时兼容大小写差异和 `de_DE` 这样的下划线写法。当前不支持的语言（例如 `fr`）回退到英语。

所有语言默认选择 **点（12.5）**。选择 **使用区域格式** 后，德语界面会显示 `12,5`。使用工程数值解析的 Studio 输入框可接收 `12.5`、`12,5` 和 `１２．５`，解析前通过 Unicode NFKC 归一化全角数字和标点。在 `.kcl`、特征图 IR、STEP、DXF、JSON、`cad-cli` 参数和 MCP 工具输入中，十进制数统一使用 ASCII 数字和小数点 `.`。显示设置仅作用于界面。

## 工程图制图标准

在 **设置 → 外观与字体** 中可选择**默认制图标准**。选择**使用当前语言的默认标准**时，Studio 按界面语言选择。在 **2D 工程图**面板中，可先用**制图标准**下拉框为本次草稿选标准，再点**自动标注生成**。

| 制图标准 | Studio 自动选择 | 默认投影 | CLI 默认图幅 |
| :--- | :--- | :--- | :--- |
| GB/T | 简体中文（`zh-CN`） | 第一角 | `A3` |
| DIN/ISO | 德语（`de`） | 第一角 | `A3` |
| JIS | 日语（`ja`） | 第三角 | `A3` |
| ASME | 英语（`en`） | 第三角 | `ANSI-B` |

四视图布局中，俯视图与主视图上下对齐，右视图与主视图左右对齐。第一角投影把俯视图放在主视图下方，右视图放在主视图左侧，等轴测图放在左下。第三角投影把俯视图放在主视图上方，右视图放在主视图右侧，等轴测图放在右上。钣金组合图可在等轴测图的位置放置展开图。

CLI 支持 ISO `A0`、`A1`、`A2`、`A3`、`A4` 和 `ANSI-A`、`ANSI-B`、`ANSI-C`、`ANSI-D`、`ANSI-E`。制图标准决定图框等排版规则，出图语言决定标题栏、明细栏（BOM）与折弯表中的自动生成标签。已保存的图纸保留自身的制图配置。工程图 DXF 使用 UTF-8，并在文字样式中引用字体。拉丁文字使用 Arial 样式，日文 CJK 样式引用 Meiryo，默认 CJK 样式引用微软雅黑。接收方的 CAD 软件需要有对应字体或可用的替代字体。

## PDF 字体包与导出模式

Web 与桌面端 Studio 均可在 **设置 → 外观与字体** 中设置 **PDF 字体模式**。在**桌面端应用**（Tauri 运行时）中，**导出交付件**弹窗还会显示 **导出 2D 工程图 PDF** 按钮与同步更新同一偏好的 **PDF 字体模式** 下拉框；Web Studio 则通过 **2D 工程图**面板按设置中的模式直接导出 PDF。`assets/fonts/manifest.json` 定义的可选随包字体包含 3 款 SIL 开放字体许可证 1.1（`OFL-1.1`）纯 TrueType（`glyf` 表）字体：`NotoSans-Regular.ttf`（`en`、`de`）、`BIZUDGothic-Regular.ttf`（`ja`）与 `ZCOOLXiaoWei-Regular.ttf`（`zh-CN`）。清单锁定了字体文件、上游版本、许可证和 SHA-256 校验值。[字体清单](../../assets/fonts/manifest.json) · [第三方许可声明](../../THIRD_PARTY_NOTICES.md)

从源码构建时，运行 `python scripts/fetch-pdf-fonts.py`，字体包默认下载到 `runtime/pdf-fonts`。将 `CAD_PDF_FONT_DIR` 指向该目录或 `--out-dir` 指定的目录，出图时会先于随包目录和系统字体路径查找。运行 `python scripts/fetch-pdf-fonts.py --verify-only` 可离线验证本地字体包。[字体下载脚本](../../scripts/fetch-pdf-fonts.py)

| 模式 | 文件体积 | 复制与搜索 | 跨设备显示 |
| :--- | :--- | :--- | :--- |
| **嵌入字形子集**（`embed_subset`，默认） | 文件随嵌入的中日韩字形与工程符号数量增长。常见拉丁文字使用 PDF 标准字体。 | 嵌入字形保留 Unicode 映射，可复制和搜索。 | 嵌入字形随文件分发，缺失字形的显示仍可能依赖阅读器的替代字体。 |
| **仅引用字体**（`reference_only`） | 省去嵌入的字体子集，通常最小。 | 保留文本，提取效果取决于阅读器和字体映射。 | 适合阅读器字体已知的受控环境，替代字体可能影响字形和间距。 |
| **将文字转换为路径**（`outline_paths`） | 字形以矢量路径绘制，文字密集的图纸可能更大。 | 转为轮廓的文字无法复制或搜索。 | 已转轮廓的字形在不同阅读器中保持形状。无法取得轮廓的字形可能回退为文本。 |

## 命令行、编辑器与 AI 助手

全局选项 `--lang` 优先于 `AICAD_LOCALE`。CLI 面向用户的诊断和编辑器帮助默认使用英语。`drawing auto-draft` 省略 `--standard` 时默认使用 GB/T。用 `--lang` 显式选择出图语言，用 `--projection` 覆盖标准的默认投影。起稿时加 `--out-pdf` 即可应用 `--pdf-font-mode`，也可以在 `drawing render --out-pdf` 时为已保存的草稿指定模式。[命令行参考](cli-reference.md)

```sh
cad-cli --lang en drawing auto-draft bracket.kcl --out bracket.drawing.json \
  --standard asme --projection third-angle --paper ANSI-B \
  --out-pdf bracket.pdf --pdf-font-mode embed-subset
cad-cli --lang ja lsp --stdio
```

stdio 语言服务器以 CLI 语言为初始语言。编辑器可在 LSP `initialize` 请求中指定语言，用于本地化诊断与悬停帮助。CLI 机器输出保持稳定的字段和诊断码。

内置助手可用 `cad-agent --locale de-DE` 选择德语进度提示与消息，显式选项优先于 `AICAD_LOCALE`。助手可把 `Verrundung`、`フィレット` 和「圆角」等术语归一到同一个圆角概念。规划器系统提示词统一使用英语，语义命令、参数名、单位与 ID 沿用稳定的机器可读形式。[AI 生态、MCP 与 Python SDK](agent-and-mcp-guide.md)

## 如何添加新语言

以下以法语 `fr` 为例。韩语 `ko`、西班牙语 `es` 或阿拉伯语 `ar` 等从右到左书写的语言也可按此流程添加。

1. 在 `locales/manifest.json` 的 `supported_locales` 中登记 BCP 47 标签、语言自称、英文名、`dir`、默认制图标准、数字分隔符与字体栈提示。例如 `fr` 可设 `dir: "ltr"`、`default_drawing_standard: "din_iso"`、`default_decimal_separator: "dot"`、`locale_decimal_separator: ","`。阿拉伯语使用 `dir: "rtl"`。[语言清单](../../locales/manifest.json)
2. 以 `locales/en/` 为模板创建 `locales/fr/`，翻译 `common`、`workbench`、`commands`、`modeling`、`drawing`、`diagnostics`、`desktop` 和 `ai`。保留 JSON 键和 ICU 占位符名称，包括复数与选择分支中的占位符。翻译显示标签，保留诊断码与命令 ID。
3. 在 `locales/terminology.json` 的现有概念中补充 `fr` 首选词和别名，在 `schemas/materials.json` 的 `display_names` 中补充法语材料名称。保留概念与材料 ID、数值属性和单位。[术语表](../../locales/terminology.json) · [材料库](../../schemas/materials.json)
4. 在包含本地化工具的源码工作区根目录运行 `python scripts/codegen/sync_i18n_catalog.py --write`。`locales/manifest.json` 作为单一事实源会生成 `packages/workbench-shared/src/i18n/generatedKeys.ts` 中的 `SUPPORTED_LOCALE_CODES` 与 `LOCALE_MANIFEST_META`，直接驱动 `packages/workbench-shared/src/i18n/locale.ts`、`packages/workbench-shared/src/i18n/format.ts` 与 `apps/studio-ui/src/core/layout/fontPrefs.ts`，并由 `scripts/ci/check_i18n.py` 校验一致性。此外只需在 `apps/studio-ui/src/core/i18n/catalog.ts` 导入新语言的 8 个命名空间 JSON 并在 `workbenchPrefsStore.ts` 中允许该语言；若新语言暂未补充提示词错误文案，`apps/studio-ui/src/utils/promptSupport.ts` 与 `services/cad-agent/src/cad_agent/prompt_support.py` 会平滑回退至 `en`。
5. 增加新文字系统或需要完整的渲染器与 LSP 支持时，在 `assets/fonts/manifest.json` 登记覆盖相应字形的 OFL-1.1 TrueType 字体（记录固定来源、许可证、文件名、语言和 SHA-256），并同步更新 `crates/cad-render/src/drawing_sheet/pdf_ttf.rs`（PDF 字体发现）、`crates/cad-render/src/drawing_sheet/dxf_sheet.rs`（DXF 文字样式）与 `crates/cad-lsp/src/builtins.rs`（LSP 悬停与补全本地化）。对于从右到左书写的语言，检查 Studio 界面方向，并验证工程图和 PDF 的文字塑形与混排。
6. 运行 `python scripts/ci/check_i18n.py` 核对翻译键、占位符和生成文件。在浏览器用 `/?pseudo=1` 打开 Studio，使用扩展并加重音的英文伪翻译检查窄窗口下的菜单、面板和弹窗是否有裁切。去掉查询参数后重新打开 Studio，选中新增语言，检查设置是否记住，并用一次实际出图核对诊断、数字输入与图纸标签。
