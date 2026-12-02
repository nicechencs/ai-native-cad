import { parseEngineeringNumber, type SupportedLocale } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../i18n/catalog.ts";
import terminologyData from "../../../../../locales/terminology.json" with { type: "json" };

export type ParsedCommandLine =
  | { readonly kind: "command"; readonly commandId: string; readonly args?: unknown }
  | { readonly kind: "ai"; readonly mode: "generate" | "edit"; readonly prompt: string }
  | { readonly kind: "error"; readonly message: string }
  | { readonly kind: "empty" };

const TERMINOLOGY_COMMANDS = {
  fillet: "fillet",
  chamfer: "chamfer",
  extrude: "extrude",
  revolve: "revolve",
  sweep: "sweep",
  loft: "loft",
  shell: "shell",
  draft: "draft",
  hole: "hole",
  through_hole: "hole",
  counterbore: "cbore",
  datum: "datum",
  datum_point: "datum_point",
  datum_frame: "datum_frame",
  datum_plane: "datum_plane",
  sketch: "sketch",
  mate: "mate",
} as const satisfies Partial<Record<keyof typeof terminologyData.concepts, string>>;

const terminologyAliases = new Map<string, string>();
let maxAliasWords = 1;
for (const concept of Object.keys(TERMINOLOGY_COMMANDS) as (keyof typeof TERMINOLOGY_COMMANDS)[]) {
  for (const { preferred, aliases } of Object.values(terminologyData.concepts[concept].terms)) {
    for (const term of [preferred, ...aliases]) {
      const words = term.normalize("NFKC").trim().toLowerCase().split(/\s+/);
      terminologyAliases.set(words.join(" "), TERMINOLOGY_COMMANDS[concept]);
      maxAliasWords = Math.max(maxAliasWords, words.length);
    }
  }
}

function resolveCommandTokens(input: string): readonly [head: string, arg1?: string, arg2?: string] {
  const words = input.split(/\s+/);
  for (let length = Math.min(words.length, maxAliasWords); length > 0; length--) {
    const command = terminologyAliases.get(words.slice(0, length).join(" ").toLowerCase());
    if (command) return [command, words[length], words[length + 1]];
  }
  return [words[0].toLowerCase(), words[1], words[2]];
}

function parsePositiveNumber(raw?: string): number | undefined {
  if (!raw) return undefined;
  const normalizedRaw = raw.replace(/(?:mm|deg)$/i, (unit) => unit.toLowerCase());
  const value = parseEngineeringNumber(normalizedRaw, {
    locale: "de",
    decimalSeparator: "locale",
    allowUnitSuffix: true,
    allowedUnits: ["mm", "deg"],
  });
  return value !== null && value > 0 ? value : undefined;
}

export function parseCommandLine(input: string, locale: SupportedLocale = "zh-CN"): ParsedCommandLine {
  const trimmed = input.normalize("NFKC").trim();
  if (!trimmed) {
    return { kind: "empty" };
  }

  if (/^(?:\/ai(?:\s|$)|ai\s+)/i.test(trimmed)) {
    const rest = trimmed.replace(/^(?:\/ai|ai)\s*/i, "").trim();
    if (!rest) {
      return { kind: "command", commandId: "ai.openEdit" };
    }
    const newMatch = /^(?:new|新建|neu|新規)(?:\s+(.*))?$/i.exec(rest);
    if (newMatch) {
      const prompt = (newMatch[1] ?? "").trim();
      if (!prompt) {
        return { kind: "command", commandId: "ai.openGenerate" };
      }
      return { kind: "ai", mode: "generate", prompt };
    }
    return { kind: "ai", mode: "edit", prompt: rest };
  }

  const [head, arg1, arg2] = resolveCommandTokens(trimmed);

  switch (head) {
    case "h":
    case "hole":
      return {
        kind: "command",
        commandId: "model.throughHole",
        args: { sizeMm: parsePositiveNumber(arg1) },
      };

    case "ch":
    case "cbore":
      return {
        kind: "command",
        commandId: "model.counterboreHole",
        args: { sizeMm: parsePositiveNumber(arg1) },
      };

    case "f":
    case "fillet":
      return {
        kind: "command",
        commandId: "model.filletEdges",
        args: { sizeMm: parsePositiveNumber(arg1) },
      };

    case "c":
    case "chamfer":
      return {
        kind: "command",
        commandId: "model.chamferEdges",
        args: { sizeMm: parsePositiveNumber(arg1) },
      };

    case "s":
    case "sketch": {
      const plane = arg1?.toLowerCase();
      if (plane === "xy") return { kind: "command", commandId: "model.sketch.xy" };
      if (plane === "xz") return { kind: "command", commandId: "model.sketch.xz" };
      return { kind: "command", commandId: "model.sketch" };
    }

    case "e":
    case "ext":
    case "extrude":
      return {
        kind: "command",
        commandId: "model.extrude",
        args: { sizeMm: parsePositiveNumber(arg1) },
      };

    case "r":
    case "rev":
    case "revolve":
      return { kind: "command", commandId: "model.revolve" };

    case "sweep":
      return { kind: "command", commandId: "model.sweep" };

    case "loft":
      return { kind: "command", commandId: "model.loft" };

    case "datum":
      return { kind: "error", message: translateStudio("commands.line.error.datum", undefined, locale) };

    case "datum_point":
      return { kind: "command", commandId: "model.datumPoint" };

    case "datum_frame":
      return { kind: "command", commandId: "model.datumFrame" };

    case "datum_plane":
      return { kind: "command", commandId: "model.datumPlane" };

    case "curve_3d":
    case "spline_3d":
    case "spline3d":
    case "空间样条":
    case "3d曲線":
    case "3d-kurve":
      return { kind: "command", commandId: "model.curve3d" };

    case "transform":
    case "transform_solid":
    case "移动实体":
    case "移動":
    case "verschieben":
      return { kind: "command", commandId: "model.transformSolid" };

    case "shell":
      return {
        kind: "command",
        commandId: "model.shell",
        args: { sizeMm: parsePositiveNumber(arg1) },
      };

    case "draft":
      return { kind: "command", commandId: "model.draft" };

    case "pattern":
    case "阵列":
    case "パターン":
    case "muster":
      return { kind: "command", commandId: "model.pattern" };

    case "mirror":
    case "镜像":
    case "ミラー":
    case "spiegeln":
      return { kind: "command", commandId: "model.mirror" };

    case "bool":
    case "boolean":
    case "布尔":
    case "ブーリアン":
    case "boolesch":
      return { kind: "command", commandId: "model.boolean" };

    case "box":
    case "长方体":
    case "直方体":
    case "quader":
      return { kind: "command", commandId: "model.primitiveBox" };

    case "cyl":
    case "cylinder":
    case "圆柱":
    case "円柱":
    case "zylinder":
      return { kind: "command", commandId: "model.primitiveCylinder" };

    case "direct":
    case "offset":
    case "偏移面":
    case "面オフセット":
    case "versetzen":
      return {
        kind: "command",
        commandId: "model.directEdit",
        args: { sizeMm: parsePositiveNumber(arg1) },
      };

    case "mate":
      return { kind: "command", commandId: "assembly.addMate" };

    case "tag":
    case "标注":
    case "タグ":
    case "markierung":
      return { kind: "command", commandId: "annotate.tagTopology" };

    case "regen":
    case "rebuild":
    case "再生":
    case "再生成":
    case "regenerieren":
    case "aktualisieren":
      return { kind: "command", commandId: "model.regenerate" };

    case "nav":
    case "导航":
    case "ナビ":
    case "navigation": {
      const mode = arg1?.toLowerCase();
      if (mode === "sw" || mode === "solidworks") return { kind: "command", commandId: "nav.preset.solidworks" };
      if (mode === "web" || mode === "trackpad") return { kind: "command", commandId: "nav.preset.web" };
      return { kind: "command", commandId: "nav.preset.nxCreo" };
    }

    case "iso":
    case "等轴测":
    case "等角":
    case "isometrisch":
      return { kind: "command", commandId: "view.preset.iso" };
    case "top":
    case "俯视":
    case "上面":
    case "oben":
      return { kind: "command", commandId: "view.preset.top" };
    case "front":
    case "主视":
    case "正面":
    case "vorne":
      return { kind: "command", commandId: "view.preset.front" };
    case "right":
    case "右视":
    case "右側面":
    case "rechts":
      return { kind: "command", commandId: "view.preset.right" };
    case "left":
    case "左视":
    case "左側面":
    case "links":
      return { kind: "command", commandId: "view.preset.left" };
    case "back":
    case "后视":
    case "背面":
    case "hinten":
      return { kind: "command", commandId: "view.preset.back" };
    case "bottom":
    case "仰视":
    case "下面":
    case "unten":
      return { kind: "command", commandId: "view.preset.bottom" };
    case "fit":
    case "zoomfit":
    case "适配":
    case "全体表示":
    case "einpassen":
      return { kind: "command", commandId: "view.fit" };
    case "ortho":
    case "正交":
    case "平行投影":
    case "orthografisch":
      return { kind: "command", commandId: "display.projection.ortho" };
    case "persp":
    case "perspective":
    case "透视":
    case "透視投影":
    case "perspektive":
      return { kind: "command", commandId: "display.projection.perspective" };
    case "wireframe":
    case "线框":
    case "ワイヤーフレーム":
    case "drahtgitter":
      return { kind: "command", commandId: "display.style.wireframe" };
    case "shaded":
    case "着色":
    case "シェーディング":
    case "schattiert":
      return { kind: "command", commandId: "display.style.shaded" };
    case "translucent":
    case "xray":
    case "半透明":
    case "durchsichtig":
      return { kind: "command", commandId: "display.style.translucent" };
    case "hlr":
    case "线稿":
    case "隠線消去":
    case "verdeckt":
      return { kind: "command", commandId: "display.style.hlr" };
    case "showall":
    case "显示全部":
    case "すべて表示":
      return { kind: "command", commandId: "display.showAll" };

    case "3d":
      return { kind: "command", commandId: "view.mode3d" };
    case "2d":
    case "drawing":
    case "工程图":
    case "図面":
    case "zeichnung":
      return { kind: "command", commandId: "view.modeDrawing" };

    case "bbox":
    case "boxenv":
    case "包络":
    case "包絡":
    case "hüllkörper":
      return { kind: "command", commandId: "view.toggleKeepInBox" };

    case "section":
    case "sec":
    case "剖切":
    case "断面":
    case "schnitt": {
      if (!arg1) {
        return { kind: "command", commandId: "view.toggleSectionCut" };
      }
      const lowerArg = arg1.toLowerCase();
      if (lowerArg === "off" || lowerArg === "关闭" || lowerArg === "オフ" || lowerArg === "aus") {
        return { kind: "command", commandId: "view.setSectionCut", args: { enabled: false } };
      }
      if (lowerArg === "flip" || lowerArg === "翻转" || lowerArg === "反転" || lowerArg === "umkehren") {
        return { kind: "command", commandId: "view.flipSectionCut" };
      }
      const axis = lowerArg === "x" ? "X" : lowerArg === "y" ? "Y" : lowerArg === "z" ? "Z" : undefined;
      const ratioRaw = axis ? arg2 : arg1;
      const ratio = ratioRaw
        ? (parseEngineeringNumber(ratioRaw, { locale: "de", decimalSeparator: "locale", allowUnitSuffix: false }) ?? undefined)
        : undefined;
      return {
        kind: "command",
        commandId: "view.setSectionCut",
        args: {
          enabled: true,
          ...(axis ? { axis } : {}),
          ...(ratio !== undefined && Number.isFinite(ratio)
            ? { ratio: Math.min(0.95, Math.max(0.05, ratio)) }
            : {}),
        },
      };
    }

    case "measure":
    case "m":
    case "测量":
    case "測定":
    case "messen": {
      const sub = arg1?.toLowerCase();
      if (sub === "face" || sub === "f" || sub === "面" || sub === "fläche") {
        return { kind: "command", commandId: "inspect.measureFace" };
      }
      if (sub === "clear" || sub === "off" || sub === "清除" || sub === "クリア" || sub === "löschen") {
        return { kind: "command", commandId: "inspect.clearMeasurement" };
      }
      return { kind: "command", commandId: "inspect.measureCircle" };
    }

    case "export":
    case "导出":
    case "エクスポート":
    case "exportieren": {
      const fmt = arg1?.toLowerCase();
      if (fmt === "step" || fmt === "stp") return { kind: "command", commandId: "export.step" };
      if (fmt === "dxf") return { kind: "command", commandId: "export.dxf" };
      if (fmt === "svg" || fmt === "drawing") return { kind: "command", commandId: "export.drawing" };
      if (fmt === "3mf") return { kind: "command", commandId: "export.3mf" };
      if (fmt === "mesh" || fmt === "json") return { kind: "command", commandId: "export.mesh" };
      // Web-only formats (IGES, URDF, USDA) are selected in the export dialog.
      return { kind: "command", commandId: "panel.openExport" };
    }

    case "undo":
    case "撤销":
    case "元に戻す":
    case "rückgängig":
      return { kind: "command", commandId: "edit.undo" };
    case "redo":
    case "重做":
    case "やり直し":
    case "wiederholen":
      return { kind: "command", commandId: "edit.redo" };
    case "theme":
    case "主题":
    case "テーマ":
    case "thema":
      return { kind: "command", commandId: "theme.toggle" };
    case "zen":
      return { kind: "command", commandId: "layout.toggleZen" };
    case "clear":
    case "esc":
    case "選択解除":
      return { kind: "command", commandId: "selection.clear" };
    case "help":
    case "?":
    case "ヘルプ":
    case "hilfe":
      return { kind: "command", commandId: "help.shortcuts" };
    case "settings":
    case "prefs":
    case "设置":
    case "設定":
    case "einstellungen":
      return { kind: "command", commandId: "prefs.openSettings" };
    case "privacy":
    case "隐私":
    case "诊断":
    case "プライバシー":
    case "datenschutz":
      return { kind: "command", commandId: "prefs.openPrivacy" };

    default:
      return {
        kind: "error",
        message: translateStudio("commands.line.error.unknown", { command: head }, locale),
      };
  }
}

export const COMMAND_LINE_SUGGESTIONS: readonly {
  readonly syntax: string;
  readonly description: string;
}[] = [
  { syntax: "sketch", description: "新建 2D 参数化草图并进入草图上下文（简写 s）" },
  { syntax: "ext 20", description: "打开拉伸仪表板并预设 20mm（简写 e）" },
  { syntax: "sweep", description: "选择截面及扫掠路径" },
  { syntax: "loft", description: "按顺序选择放样截面" },
  { syntax: "datum point", description: "通过坐标创建基准点" },
  { syntax: "datum frame", description: "通过原点和旋转创建基准坐标系" },
  { syntax: "datum plane", description: "基于坐标系、三点或曲线法向创建参考面" },
  { syntax: "curve_3d", description: "通过 3D 基准点序列创建空间样条曲线" },
  { syntax: "transform", description: "平移、旋转或按坐标系移动实体" },
  { syntax: "hole 8", description: "在选中面打开 Ø8mm 通孔仪表板（简写 h）" },
  { syntax: "cbore 10", description: "打开沉头孔/ISO 标准孔仪表板（简写 ch）" },
  { syntax: "fillet 2", description: "打开边缘圆角仪表板 R2mm（简写 f）" },
  { syntax: "chamfer 1.5", description: "打开边缘倒角仪表板 1.5mm（简写 c）" },
  { syntax: "shell 2.5", description: "打开等壁厚抽壳仪表板 2.5mm" },
  { syntax: "iso / top / front / right", description: "切换 3D 标准视角" },
  { syntax: "section z 0.5", description: "沿 Z/Y/X 轴开启剖切（section off 关闭）" },
  { syntax: "nav nx / sw / web", description: "切换鼠标导航预设（NX/Creo · SW · Web）" },
  { syntax: "regen", description: "重新编译并运行 L0-L4 工程验证（Ctrl+G）" },
  { syntax: "export step / dxf / svg", description: "导出当前模型工程文件" },
  { syntax: "export iges / urdf / usda", description: "打开导出交付件弹窗，在网页工作台选择 IGES、URDF 或 OpenUSD" },
  { syntax: "settings", description: "打开设置中心（外观、鼠标习惯、AI 与高级选项）" },
  { syntax: "/ai 加 4 个 M4 螺纹孔", description: "直接向 AI 助手发送增量修改指令" },
  { syntax: "/ai new 铝合金传感器支架", description: "使用 AI 从零生成新零件" },
];
