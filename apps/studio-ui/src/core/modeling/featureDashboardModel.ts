/**
 * Contextual Feature Dashboard state machine and Semantic CAD API / GraphPatch
 * execution builders (Creo Dashboard + NX Apply/OK).
 */
import {
  dimDeg,
  dimMm,
  type BooleanOpKind,
  type CadApiSemanticCommand,
  type Curve3DDef,
  type DatumFrameDef,
  type DatumPlane,
  type DatumPlaneDef,
  type DesignAssertionKind,
  type DirectFaceEditOp,
  type FastenerClearance,
  type FastenerHoleStandard,
  type FeatureBodyOp,
  type HoleDefinition,
  type MateKindSpec,
  type Point3Input,
  type SheetMetalBendPosition,
  type SheetMetalBendSide,
  type SheetMetalReliefKind,
  type SketchConstraint2D,
  type SketchDimValue,
  type SketchEntity2D,
  type SketchPlaneSpec,
  type SketchProfileLoop,
  type Vec3,
} from "../../types/apiCommands.ts";
import type { CanonicalGraph, GraphPatch, IrNode, IrValue, UnitNodeKind } from "../../types/graphIr.ts";
import type { ExtrudeDepthSpec, SketchPattern2D } from "../../types/apiCommands.ts";

export const ENGINEERING_FEATURE_TITLES = {
  primitive_sphere: "球体", primitive_torus: "圆环体", spur_gear: "直齿轮", helical_gear: "斜齿轮",
  keyway_bore: "键槽孔", helical_spring: "螺旋弹簧", split_body: "分割实体",
} as const;
export type EngineeringFeatureKind = keyof typeof ENGINEERING_FEATURE_TITLES;
export function isEngineeringFeatureKind(value: unknown): value is EngineeringFeatureKind {
  return typeof value === "string" && Object.hasOwn(ENGINEERING_FEATURE_TITLES, value);
}

export const EXTRUDE_DEPTH_LABELS: Readonly<Record<ExtrudeDepthSpec["mode"], string>> = {
  blind: "指定距离", through_all: "贯穿全部", up_to_next: "到下一面", up_to_face: "到指定面",
};

export const PARAMETRIC_CURVE_FIELDS = {
  t_param: "参数名", t_min: "参数起点", t_max: "参数终点",
  x_expr: "X 表达式", y_expr: "Y 表达式", z_expr: "Z 表达式",
} as const;
type Parametric3D = Extract<Curve3DDef, { kind: "parametric" }>;

export function parametricCurveValidationError(curve: Parametric3D): string | null {
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(curve.t_param ?? "t")) return "请输入有效的参数名";
  if (![curve.t_min, curve.t_max, curve.x_expr, curve.y_expr, curve.z_expr].every((expr) => expr.trim())) return "参数范围和坐标表达式不能为空";
  return null;
}

const GEAR_FIELDS = {
  module: ["模数", "mm", 2], teeth: ["齿数", "", 24], face_width: ["齿宽", "mm", 10],
  pressure_angle: ["压力角", "deg", 20], bore_diameter: ["轴孔直径（0 为无）", "mm", 0],
} as const;

export const ENGINEERING_NUMBER_FIELDS = {
  primitive_sphere: { radius: ["球半径", "mm", 15] },
  primitive_torus: { major_radius: ["主半径", "mm", 20], minor_radius: ["管半径", "mm", 5] },
  spur_gear: GEAR_FIELDS,
  helical_gear: { ...GEAR_FIELDS, helix_angle: ["螺旋角", "deg", 25] },
  keyway_bore: { shaft_diameter: ["轴径", "mm", 8], custom_width: ["自定义宽", "mm", 4], custom_depth: ["自定义槽深", "mm", 2] },
  helical_spring: { wire_diameter: ["线径", "mm", 2], mean_diameter: ["中径", "mm", 16], active_coils: ["有效圈数", "", 5], free_length: ["自由长度", "mm", 35] },
  split_body: {},
} as const;

export type FeatureDashboardKind =
  | "hole"
  | "fillet"
  | "chamfer"
  | "primitive_box"
  | "primitive_cylinder"
  | "extrude"
  | "revolve"
  | "sweep"
  | "loft"
  | "datum_point"
  | "datum_frame"
  | "datum_plane"
  | "curve_3d"
  | "transform_solid"
  | "shell"
  | "draft"
  | "pattern"
  | "mirror"
  | "boolean"
  | "direct_edit"
  | "mate"
  | "tag_topology"
  | "design_assertion"
  | "sketch"
  | "sheet_metal_base_flange"
  | "sheet_metal_edge_flange"
  | "sheet_metal_curl";

export interface FeatureDashboardMeta {
  readonly kind: FeatureDashboardKind;
  readonly title: string;
  readonly collectorLabel: string;
  readonly collectorTarget: "face" | "edge" | "body" | "any" | "none";
  readonly allowsMultipleRefs: boolean;
  readonly supportsApplyContinuous: boolean;
  readonly graphOnly?: boolean;
  readonly cueEmpty: string;
  readonly cueReady: string;
}

export function featureDashboardMeta(draft: FeatureDashboardDraft): FeatureDashboardMeta {
  const base = FEATURE_DASHBOARD_META[draft.kind];
  if (!draft.engineeringKind) return base;
  const title = ENGINEERING_FEATURE_TITLES[draft.engineeringKind];
  return { ...base, title, graphOnly: true, supportsApplyContinuous: false, cueEmpty: `配置${title}参数`, cueReady: `核对后创建${title}` };
}

export const FEATURE_DASHBOARD_META: Readonly<Record<FeatureDashboardKind, FeatureDashboardMeta>> = {
  hole: {
    kind: "hole",
    title: "打孔",
    collectorLabel: "选择要打孔的面",
    collectorTarget: "face",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "第 1 步：点击模型上要打孔的平面",
    cueReady: "第 2 步：设置孔径和深度，点击确定完成",
  },
  fillet: {
    kind: "fillet",
    title: "圆角",
    collectorLabel: "选择要倒圆的边",
    collectorTarget: "edge",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "第 1 步：点击一条或多条边（按住 Ctrl 多选）",
    cueReady: "第 2 步：设置圆角半径，点击确定完成",
  },
  chamfer: {
    kind: "chamfer",
    title: "倒角",
    collectorLabel: "选择要倒角的边",
    collectorTarget: "edge",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "第 1 步：点击一条或多条边（按住 Ctrl 多选）",
    cueReady: "第 2 步：设置倒角距离，点击确定完成",
  },
  primitive_box: {
    kind: "primitive_box",
    title: "长方体",
    collectorLabel: "放置位置",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "输入长、宽、高尺寸，点击确定创建",
    cueReady: "核对尺寸后点击确定创建长方体",
  },
  primitive_cylinder: {
    kind: "primitive_cylinder",
    title: "圆柱体",
    collectorLabel: "放置位置",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "输入直径与高度，点击确定创建",
    cueReady: "核对尺寸后点击确定创建圆柱体",
  },
  extrude: {
    kind: "extrude",
    title: "拉伸",
    collectorLabel: "选择轮廓面",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "请选择已有的闭合截面草图",
    cueReady: "第 2 步：设置拉伸高度和合并方式，点击确定",
  },
  revolve: {
    kind: "revolve",
    title: "旋转",
    collectorLabel: "选择旋转轮廓",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "请选择已有的闭合截面草图",
    cueReady: "第 2 步：设置旋转角度和合并方式，点击确定",
  },
  sweep: {
    kind: "sweep",
    title: "扫掠",
    collectorLabel: "截面与路径",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "选择闭合截面草图和路径，或输入路径坐标",
    cueReady: "核对扫掠截面与路径，点击确定",
  },
  loft: {
    kind: "loft",
    title: "放样",
    collectorLabel: "有序截面",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "按放样顺序选择至少两个不同的闭合截面草图",
    cueReady: "核对截面顺序，点击确定",
  },
  datum_point: {
    kind: "datum_point",
    title: "基准点",
    collectorLabel: "父坐标系",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "输入基准点坐标（默认相对于全局坐标系）",
    cueReady: "核对基准点坐标，点击确定",
  },
  datum_frame: {
    kind: "datum_frame",
    title: "基准坐标系",
    collectorLabel: "父坐标系",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "输入坐标系原点与旋转角度",
    cueReady: "核对坐标系原点与绕轴旋转角度，点击确定",
  },
  datum_plane: {
    kind: "datum_plane",
    title: "基准参考面",
    collectorLabel: "参考定义",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "选择坐标系平面偏移、三点定面或曲线法向面",
    cueReady: "核对参考面几何定义，点击确定",
  },
  curve_3d: {
    kind: "curve_3d",
    title: "3D 曲线",
    collectorLabel: "控制点序列",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "依次选择至少两个基准点以插值生成 3D 样条曲线",
    cueReady: "核对控制点序列与闭合选项，点击确定",
  },
  transform_solid: {
    kind: "transform_solid",
    title: "移动实体",
    collectorLabel: "目标实体",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "选择实体，再设置平移与旋转或指定目标坐标系",
    cueReady: "核对实体与变换参数，点击确定",
  },
  shell: {
    kind: "shell",
    title: "抽壳",
    collectorLabel: "选择开口面",
    collectorTarget: "face",
    allowsMultipleRefs: true,
    supportsApplyContinuous: false,
    cueEmpty: "第 1 步：点击要掏空开口的表面",
    cueReady: "第 2 步：设置外壳壁厚，点击确定完成",
  },
  draft: {
    kind: "draft",
    title: "拔模",
    collectorLabel: "选择倾斜侧面",
    collectorTarget: "face",
    allowsMultipleRefs: true,
    supportsApplyContinuous: false,
    cueEmpty: "第 1 步：点击需要倾斜脱模的侧面",
    cueReady: "第 2 步：设置拔模角度和基准面，点击确定",
  },
  pattern: {
    kind: "pattern",
    title: "阵列",
    collectorLabel: "选择阵列对象",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "设置排列方式（环形或直线）、数量和间距",
    cueReady: "核对阵列数量与方向后点击确定",
  },
  mirror: {
    kind: "mirror",
    title: "镜像",
    collectorLabel: "选择镜像对象",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "选择对称平面（XY / XZ / YZ）",
    cueReady: "确认对称平面后点击确定生成镜像",
  },
  boolean: {
    kind: "boolean",
    title: "布尔运算",
    collectorLabel: "选择参与运算的零件",
    collectorTarget: "none",
    allowsMultipleRefs: true,
    supportsApplyContinuous: false,
    cueEmpty: "选择合并、切除或求交方式并点选零件",
    cueReady: "核对运算方式后点击确定",
  },
  direct_edit: {
    kind: "direct_edit",
    title: "调整面",
    collectorLabel: "选择要调整的面",
    collectorTarget: "face",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "第 1 步：点击模型上要推拉或移动的表面",
    cueReady: "第 2 步：输入推拉或移动距离，点击确定",
  },
  mate: {
    kind: "mate",
    title: "装配配合",
    collectorLabel: "选择配合面或轴",
    collectorTarget: "any",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "第 1 步：依次点击两个零件的配合表面",
    cueReady: "第 2 步：选择对齐或贴合方式，点击确定",
  },
  tag_topology: {
    kind: "tag_topology",
    title: "标记关键面",
    collectorLabel: "选择要标记的面",
    collectorTarget: "face",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "第 1 步：点击需要命名的表面",
    cueReady: "第 2 步：输入用途名称（如 bearing_seat），点击确定",
  },
  design_assertion: {
    kind: "design_assertion",
    title: "添加设计规则",
    collectorLabel: "规则范围",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "选择最小壁厚或体积范围等自动检查规则",
    cueReady: "确认规则阈值后点击确定",
  },
  sketch: {
    kind: "sketch",
    title: "2D 草图",
    collectorLabel: "草图所在平面",
    collectorTarget: "face",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "选择绘图平面，在上方工具栏添加图形并点击「完成草图」",
    cueReady: "绘制图形并添加尺寸约束后，点击「完成草图」",
  },
  sheet_metal_base_flange: {
    kind: "sheet_metal_base_flange",
    title: "钣金基体法兰 (Base Flange)",
    collectorLabel: "选择草图轮廓 (Sketch)",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "请选择已有的闭合截面草图",
    cueReady: "第 2 步：设置板厚、折弯半径与 K 因子，点击确定 (Set thickness, radius & K-factor)",
  },
  sheet_metal_edge_flange: {
    kind: "sheet_metal_edge_flange",
    title: "钣金折弯法兰 (Edge Flange)",
    collectorLabel: "选择折弯边线 (Bend Edge)",
    collectorTarget: "edge",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "可在视口选一条参考边；请在更多选项中核对折弯边线的坐标与方向",
    cueReady: "请在更多选项中核对折弯边线的坐标与方向，然后确认角度和法兰长度",
  },
  sheet_metal_curl: {
    kind: "sheet_metal_curl",
    title: "钣金卷边 (Curl / Crimp)",
    collectorLabel: "选择卷边边线 (Curl Edge)",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "选择钣金实体，再在更多选项中填写卷边边线的坐标与方向",
    cueReady: "请在更多选项中核对卷边边线的坐标与方向，然后确认内半径和包角",
  },
};

export const ISO_METRIC_DESIGNATIONS = ["M3", "M4", "M5", "M6", "M8", "M10", "M12", "M16"] as const;

export const ISO_METRIC_CLEARANCE_MM: Readonly<Record<string, { readonly through: number; readonly cbore: number; readonly cboreDepth: number }>> = {
  M3: { through: 3.4, cbore: 6.0, cboreDepth: 3.2 },
  M4: { through: 4.5, cbore: 7.6, cboreDepth: 4.2 },
  M5: { through: 5.5, cbore: 9.2, cboreDepth: 5.2 },
  M6: { through: 6.6, cbore: 11.0, cboreDepth: 6.2 },
  M8: { through: 9.0, cbore: 14.5, cboreDepth: 8.2 },
  M10: { through: 11.0, cbore: 17.5, cboreDepth: 10.2 },
  M12: { through: 13.5, cbore: 20.0, cboreDepth: 12.2 },
  M16: { through: 17.5, cbore: 26.0, cboreDepth: 16.2 },
};

type DashboardReferenceType = "sketch" | "frame" | "plane" | "point3" | "curve_3d" | "solid" | "sheet_metal" | "component";

export interface DashboardReferenceOption {
  readonly id: string;
  readonly name: string;
  readonly type: DashboardReferenceType;
}

export interface FeatureDashboardDraft {
  readonly kind: FeatureDashboardKind;
  readonly featureName: string;
  readonly references: readonly string[];
  readonly advancedOpen: boolean;
  // Hole fields
  readonly holeMode: "simple" | "counterbore" | "countersink" | "standard";
  readonly holeStandard: FastenerHoleStandard;
  readonly holeDesignation: string;
  readonly holeClearance: FastenerClearance;
  readonly holeOriginMm: Vec3;
  readonly holeAxis: Vec3;
  readonly holeDepthKind: "through_all" | "blind";
  readonly diameterMm: number;
  readonly depthMm: number;
  readonly cboreDiameterMm: number;
  readonly cboreDepthMm: number;
  // Fillet / Chamfer
  readonly radiusMm: number;
  readonly chamferDistanceMm: number;
  readonly chamferDistance2Mm: number;
  readonly chamferSymmetric: boolean;
  // Box / Cylinder / Extrude / Revolve
  readonly widthMm: number;
  readonly lengthMm: number;
  readonly heightMm: number;
  readonly angleDeg: number;
  readonly symmetric: boolean;
  readonly bodyOp: FeatureBodyOp;
  readonly revolveAxis: "x" | "y" | "z";
  readonly revolveAxisFrameId: string;
  readonly revolveAxisPointId: string;
  // Graph node collectors and spatial feature parameters
  readonly graphAvailable: boolean;
  readonly sketchNodeId: string;
  readonly targetSolidNodeId: string;
  readonly booleanToolNodeId: string;
  readonly mateLeftNodeId: string;
  readonly mateRightNodeId: string;
  readonly graphReferences: readonly DashboardReferenceOption[];
  readonly sweepProfileId: string;
  readonly sweepPathMode: "sketch" | "polyline" | "curve_3d";
  readonly sweepPathSketchId: string;
  readonly sweepPathCurveId: string;
  readonly sweepPathText: string;
  readonly sweepKeepNormal: boolean;
  readonly sweepTwistDeg: number;
  readonly sweepEndScale: number;
  readonly loftSectionIds: readonly string[];
  readonly loftGuideIds: readonly string[];
  readonly parentFrameId: string;
  readonly positionMm: Vec3;
  readonly rotationDeg: Vec3;
  readonly datumFrameMode: "pose" | "three_point_refs" | "on_curve";
  readonly datumFramePointIds: readonly [string, string, string];
  readonly datumFrameCurveId: string;
  readonly datumFrameCurveParam: number;
  readonly datumFrameUpHintEnabled: boolean;
  readonly datumFrameUpHint: Vec3;
  readonly datumPlaneMode: "from_frame" | "offset_datum" | "through_three_points" | "normal_to_curve";
  readonly datumPlaneSourceFrameId: string;
  readonly datumPlaneAxis: DatumPlane;
  readonly datumPlaneOffsetMm: number;
  readonly datumPlanePointIds: readonly [string, string, string];
  readonly datumPlaneCurveId: string;
  readonly datumPlaneCurveParam: number;
  readonly curveKind: Curve3DDef["kind"];
  readonly parametricCurve?: Parametric3D;
  readonly extrudeDepthMode?: ExtrudeDepthSpec["mode"];
  readonly extrudeEndFace?: string;
  readonly filletEndRadiusMm?: number;
  /** Engineering presets share the existing primitive toolbar dashboard. */
  readonly engineeringKind?: EngineeringFeatureKind;
  readonly engineeringValues?: Readonly<Record<string, number>>;
  readonly engineeringKeyway?: boolean;
  readonly engineeringCustomKeyway?: boolean;
  readonly springEndStyle?: "open" | "closed" | "closed_ground";
  readonly springLeftHanded?: boolean;
  readonly splitToolMode?: "plane" | "solid";
  readonly splitKeepPositive?: boolean;
  readonly curvePointIds: readonly string[];
  readonly curveClosed: boolean;
  readonly curveStartTangentEnabled: boolean;
  readonly curveStartTangent: Vec3;
  readonly curveEndTangentEnabled: boolean;
  readonly curveEndTangent: Vec3;
  readonly curveHelixRadiusMm: number;
  readonly curveHelixPitchMm: number;
  readonly curveHelixTurns: number;
  readonly curveHelixOriginMm: Vec3;
  readonly curveHelixLeftHanded: boolean;
  readonly planeSourceMode: "datum" | "frame_ref" | "plane_ref";
  readonly planeSourceFrameId: string;
  readonly planeSourcePlaneId: string;
  readonly planeOffsetMm: number;
  readonly transformSolidId: string;
  readonly transformMode: "translate_rotate" | "frame_to_frame";
  readonly transformFromFrameId: string;
  readonly transformToFrameId: string;
  readonly transformCopy: boolean;
  // Shell / Draft
  readonly thicknessMm: number;
  readonly inward: boolean;
  readonly datumPlane: DatumPlane;
  // Pattern
  readonly patternType: "linear" | "polar";
  readonly patternCount: number;
  readonly patternSpacingMm: number;
  readonly patternFrameId: string;
  readonly patternAxisPointId: string;
  // Mirror
  readonly keepOriginal: boolean;
  // Boolean
  readonly booleanOp: BooleanOpKind;
  // Direct face edit
  readonly directEditOp: "offset" | "move" | "delete_and_heal";
  readonly offsetMm: number;
  // Mate
  readonly mateKind: MateKindSpec["kind"];
  readonly mateValue: number;
  readonly mateFlip: boolean;
  // Tag & Assertion
  readonly semanticTag: string;
  readonly assertionRule: DesignAssertionKind["rule"];
  readonly assertionMin: number;
  readonly minVolumeMm3: number;
  readonly maxVolumeMm3: number;
  readonly assertionExpr: string;
  readonly assertionParams?: Readonly<Record<string, string>>;
  // Sketch context
  readonly sketchEntities: readonly SketchEntity2D[];
  readonly sketchConstraints: readonly SketchConstraint2D[];
  readonly sketchProfiles?: readonly SketchProfileLoop[];
  readonly sketchPatterns?: readonly SketchPattern2D[];
  // Sheet-metal fields
  readonly bendLineStartMm: Vec3;
  readonly bendLineEndMm: Vec3;
  readonly sheetNormal: Vec3;
  readonly outwardDirection: Vec3;
  readonly bendRadiusMm: number;
  readonly kFactor: number;
  readonly bendAngleDeg: number;
  readonly flangeLengthMm: number;
  readonly bendSide: SheetMetalBendSide;
  readonly bendPosition: SheetMetalBendPosition;
  readonly reliefKind: SheetMetalReliefKind;
  readonly curlSweepAngleDeg: number;
  readonly symmetricUCrimp: boolean;
}

export function createFeatureDashboardDraft(
  kind: FeatureDashboardKind | EngineeringFeatureKind,
  initialRefs: readonly string[] = [],
  options?: {
    readonly holeMode?: FeatureDashboardDraft["holeMode"];
    readonly sizeMm?: number;
    readonly datumPlane?: DatumPlane;
    readonly graph?: CanonicalGraph | null;
  },
): FeatureDashboardDraft {
  const size = options?.sizeMm && Number.isFinite(options.sizeMm) && options.sizeMm > 0
    ? options.sizeMm
    : undefined;
  const graph = options?.graph;
  const graphReferences = collectGraphReferences(graph);
  const defaultSolidId = defaultGraphReference(graph, "solid");
  const targetType = kind === "sheet_metal_edge_flange" || kind === "sheet_metal_curl" ? "sheet_metal" : "solid";
  const selectedNode = (type: DashboardReferenceType) => initialRefs.find((id) =>
    graphReferences.some((ref) => ref.id === id && ref.type === type));
  return {
    ...(isEngineeringFeatureKind(kind) ? { kind: "primitive_box" as const, engineeringKind: kind } : { kind }),
    featureName: defaultFeatureName(kind, options?.holeMode),
    references: [...new Set(initialRefs.filter(Boolean))],
    advancedOpen: false,
    holeMode: options?.holeMode ?? "simple",
    holeStandard: "iso4762_counterbore",
    holeDesignation: "M6",
    holeClearance: "normal",
    holeOriginMm: [0, 0, 0],
    holeAxis: [0, 0, -1],
    holeDepthKind: "through_all",
    diameterMm: size ?? 6.6,
    depthMm: 15.0,
    cboreDiameterMm: size ? Number((size * 1.65).toFixed(1)) : 11.0,
    cboreDepthMm: size ? Number(Math.max(2.5, size * 0.92).toFixed(1)) : 6.2,
    radiusMm: size ?? 2.0,
    chamferDistanceMm: size ?? 1.5,
    chamferDistance2Mm: size ?? 1.5,
    chamferSymmetric: true,
    widthMm: 80,
    lengthMm: 60,
    heightMm: size ?? 20,
    angleDeg: kind === "draft" ? 2.5 : 360,
    symmetric: false,
    bodyOp: "new_body",
    revolveAxis: "z",
    revolveAxisFrameId: "",
    revolveAxisPointId: "",
    graphAvailable: Boolean(graph),
    graphReferences,
    sketchNodeId: selectedNode("sketch") ?? defaultGraphReference(graph, "sketch"),
    targetSolidNodeId: selectedNode(targetType) ?? defaultGraphReference(graph, targetType),
    booleanToolNodeId: "",
    mateLeftNodeId: "",
    mateRightNodeId: "",
    sweepProfileId: "",
    sweepPathMode: "sketch",
    sweepPathSketchId: "",
    sweepPathCurveId: "",
    sweepPathText: "",
    sweepKeepNormal: false,
    sweepTwistDeg: 0,
    sweepEndScale: 1,
    loftSectionIds: [],
    loftGuideIds: [],
    parentFrameId: "",
    positionMm: [0, 0, 0],
    rotationDeg: [0, 0, 0],
    datumFrameMode: "pose",
    datumFramePointIds: ["", "", ""],
    datumFrameCurveId: "",
    datumFrameCurveParam: 0.5,
    datumFrameUpHintEnabled: false,
    datumFrameUpHint: [0, 0, 1],
    datumPlaneMode: "from_frame",
    datumPlaneSourceFrameId: "",
    datumPlaneAxis: "xy",
    datumPlaneOffsetMm: 0,
    datumPlanePointIds: ["", "", ""],
    datumPlaneCurveId: "",
    datumPlaneCurveParam: 0.5,
    curveKind: "spline_interpolate",
    curvePointIds: [],
    curveClosed: false,
    curveStartTangentEnabled: false,
    curveStartTangent: [1, 0, 0],
    curveEndTangentEnabled: false,
    curveEndTangent: [1, 0, 0],
    curveHelixRadiusMm: 12,
    curveHelixPitchMm: 8,
    curveHelixTurns: 3,
    curveHelixOriginMm: [0, 0, 0],
    curveHelixLeftHanded: false,
    planeSourceMode: "datum",
    planeSourceFrameId: "",
    planeSourcePlaneId: "",
    planeOffsetMm: 0,
    transformSolidId: defaultSolidId,
    transformMode: "translate_rotate",
    transformFromFrameId: "",
    transformToFrameId: "",
    transformCopy: false,
    thicknessMm: size ?? (kind === "sheet_metal_base_flange" ? 1.5 : 2.5),
    inward: true,
    datumPlane: options?.datumPlane ?? "xy",
    patternType: "polar",
    patternCount: 4,
    patternSpacingMm: 24,
    patternFrameId: "",
    patternAxisPointId: "",
    keepOriginal: true,
    booleanOp: "union",
    directEditOp: "offset",
    offsetMm: size ?? 2.0,
    mateKind: "coincident",
    mateValue: 0,
    mateFlip: false,
    semanticTag: "mounting_interface",
    assertionRule: "min_wall_thickness",
    assertionMin: 2.0,
    minVolumeMm3: 0,
    maxVolumeMm3: 500000,
    assertionExpr: "wall_thickness >= 2.0mm",
    sketchEntities: kind === "sketch"
      ? [{ kind: "rectangle", id: "rect_1", origin_mm: [0, 0], width_mm: 60, height_mm: 40, centered: true }]
      : [],
    sketchConstraints: [],
    bendLineStartMm: [0, 0, 0],
    bendLineEndMm: [50, 0, 0],
    sheetNormal: [0, 0, 1],
    outwardDirection: [0, 1, 0],
    bendRadiusMm: size ?? 1.5,
    kFactor: 0.42,
    bendAngleDeg: 90,
    flangeLengthMm: size ?? 20,
    bendSide: "up",
    bendPosition: "bend_outside",
    reliefKind: "rectangular",
    curlSweepAngleDeg: 270,
    symmetricUCrimp: false,
  };
}

/**
 * Hydrates an open FeatureDashboard draft when an asynchronous `/api/verify`
 * or graph update delivers `graphIr` after the dashboard was already opened.
 */
export function syncFeatureDashboardGraph(
  draft: FeatureDashboardDraft,
  graph: CanonicalGraph | null | undefined,
): FeatureDashboardDraft {
  const graphAvailable = Boolean(graph);
  const graphReferences = collectGraphReferences(graph);
  const targetType: DashboardReferenceType =
    draft.kind === "sheet_metal_edge_flange" || draft.kind === "sheet_metal_curl"
      ? "sheet_metal"
      : "solid";
  const hasRef = (id: string, type: DashboardReferenceType) =>
    Boolean(id) && graphReferences.some((ref) => ref.id === id && ref.type === type);
  const targetSolidNodeId = hasRef(draft.targetSolidNodeId, targetType)
    ? draft.targetSolidNodeId
    : defaultGraphReference(graph, targetType);
  const sketchNodeId = hasRef(draft.sketchNodeId, "sketch")
    ? draft.sketchNodeId
    : defaultGraphReference(graph, "sketch");
  const sameRefs =
    draft.graphReferences.length === graphReferences.length &&
    draft.graphReferences.every((ref, i) => {
      const next = graphReferences[i];
      return next && ref.id === next.id && ref.name === next.name && ref.type === next.type;
    });
  if (
    draft.graphAvailable === graphAvailable &&
    draft.targetSolidNodeId === targetSolidNodeId &&
    draft.sketchNodeId === sketchNodeId &&
    sameRefs
  ) {
    return draft;
  }
  return {
    ...draft,
    graphAvailable,
    graphReferences,
    targetSolidNodeId,
    sketchNodeId,
  };
}

function defaultFeatureName(kind: FeatureDashboardKind | EngineeringFeatureKind, holeMode?: FeatureDashboardDraft["holeMode"]): string {
  if (isEngineeringFeatureKind(kind)) return ENGINEERING_FEATURE_TITLES[kind];
  switch (kind) {
    case "hole":
      return holeMode === "counterbore" ? "沉头孔" : holeMode === "standard" ? "ISO 标准孔" : "通孔";
    case "fillet":
      return "边缘圆角";
    case "chamfer":
      return "边缘倒角";
    case "primitive_box":
      return "长方体基体";
    case "primitive_cylinder":
      return "圆柱基体";
    case "extrude":
      return "拉伸特征";
    case "revolve":
      return "旋转特征";
    case "sweep":
    case "loft":
    case "datum_point":
    case "datum_frame":
    case "datum_plane":
    case "curve_3d":
    case "transform_solid":
      return FEATURE_DASHBOARD_META[kind].title;
    case "shell":
      return "薄壁抽壳";
    case "draft":
      return "拔模特征";
    case "pattern":
      return "特征阵列";
    case "mirror":
      return "对称镜像";
    case "boolean":
      return "布尔运算";
    case "direct_edit":
      return "同步面编辑";
    case "mate":
      return "装配配合";
    case "tag_topology":
      return "语义拓扑标签";
    case "design_assertion":
      return "工程断言门禁";
    case "sketch":
      return "草图_1";
    case "sheet_metal_base_flange":
      return "钣金基体法兰";
    case "sheet_metal_edge_flange":
      return "钣金折弯法兰";
    case "sheet_metal_curl":
      return "钣金卷边";
  }
}

function isUsableGraphReference(node: IrNode): boolean {
  return node.state.status !== "suppressed" && node.state.status !== "failed_with_rollback";
}

function matchesGraphReference(node: IrNode | undefined, type: DashboardReferenceType): boolean {
  if (!node || !isUsableGraphReference(node)) return false;
  if (type === "sheet_metal") return node.output_type === "solid" && (
    node.kind.kind === "sheet_metal_base_flange" || node.kind.kind === "sheet_metal_edge_flange" || node.kind.kind === "sheet_metal_curl"
  );
  if (type === "sketch") return node.output_type === "sketch" && node.kind.kind === "sketch_2d";
  return node.output_type === type;
}

function collectGraphReferences(graph: CanonicalGraph | null | undefined): DashboardReferenceOption[] {
  const types = ["sketch", "frame", "plane", "point3", "curve_3d", "solid", "sheet_metal", "component"] as const;
  return Object.values(graph?.nodes ?? {}).flatMap((node) => types.flatMap((type) =>
    matchesGraphReference(node, type) ? [{ id: node.id, name: node.name, type }] : []));
}

function defaultGraphReference(graph: CanonicalGraph | null | undefined, type: DashboardReferenceType): string {
  if (!graph) return "";
  return [...graph.outputs].reverse().find((id) => matchesGraphReference(graph.nodes[id], type))
    ?? Object.values(graph.nodes).reverse().find((node) => matchesGraphReference(node, type))?.id
    ?? "";
}

const SOLID_TARGET_DASHBOARDS: ReadonlySet<FeatureDashboardKind> = new Set([
  "hole", "fillet", "chamfer", "shell", "draft", "pattern", "mirror", "boolean", "direct_edit", "tag_topology",
]);

export function featureDashboardTargetType(draft: FeatureDashboardDraft): "solid" | "sheet_metal" | null {
  if (draft.engineeringKind === "keyway_bore" || draft.engineeringKind === "split_body") return "solid";
  if (draft.kind === "sheet_metal_edge_flange" || draft.kind === "sheet_metal_curl") return "sheet_metal";
  if (SOLID_TARGET_DASHBOARDS.has(draft.kind)
      || ((draft.kind === "extrude" || draft.kind === "revolve") && draft.bodyOp !== "new_body")
      || draft.kind === "design_assertion"
      || (draft.kind === "sketch" && draft.references.length > 0)) return "solid";
  return null;
}

function targetSolidId(draft: FeatureDashboardDraft, graph?: CanonicalGraph | null): string {
  const type = featureDashboardTargetType(draft);
  return type ? draft.targetSolidNodeId || defaultGraphReference(graph, type) : "";
}

function booleanToolIds(draft: FeatureDashboardDraft, hasSolid: (id: string) => boolean): string[] {
  return draft.booleanToolNodeId ? [draft.booleanToolNodeId] : [...new Set(draft.references.filter(hasSolid))];
}

function sweepPolyline(text: string): Vec3[] | null {
  const rows = text.trim().split(/\s*[;；\r\n]+\s*/);
  if (rows.length < 2) return null;
  const points: Vec3[] = [];
  for (const row of rows) {
    const cells = row.trim().split(/\s*[,，]\s*|\s+/);
    if (cells.length !== 3 || cells.some((cell) => !/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(cell))) return null;
    const point: Vec3 = [Number(cells[0]), Number(cells[1]), Number(cells[2])];
    if (!point.every(Number.isFinite) || points.at(-1)?.every((coord, i) => coord === point[i])) return null;
    points.push(point);
  }
  return points;
}

/** With a live graph, recheck IDs at commit in case inputs changed after the dashboard opened. */
export const DEFAULT_PARAMETRIC_CURVE: Parametric3D = {
  kind: "parametric", t_param: "t", t_min: "0", t_max: "2*pi",
  x_expr: "10mm*cos(t)", y_expr: "10mm*sin(t)", z_expr: "2mm*t", closed: false,
};

type EngineeringNumberField = {
  [K in EngineeringFeatureKind]: keyof (typeof ENGINEERING_NUMBER_FIELDS)[K];
}[EngineeringFeatureKind];

type EngineeringField = readonly [label: string, unit: string, defaultValue: number];

export function engineeringNumberFields(kind: EngineeringFeatureKind): readonly [EngineeringNumberField, EngineeringField][] {
  return Object.entries(ENGINEERING_NUMBER_FIELDS[kind]) as [EngineeringNumberField, EngineeringField][];
}

function engineeringValidationError(draft: FeatureDashboardDraft, kind: EngineeringFeatureKind): string | null {
  const values = Object.fromEntries(engineeringNumberFields(kind).map(([field, [label, , fallback]]) => [field, {
    label, value: draft.engineeringValues?.[field] ?? fallback,
  }]));
  for (const [field, { label, value }] of Object.entries(values)) {
    if (kind === "keyway_bore" && field.startsWith("custom_") && !draft.engineeringCustomKeyway) continue;
    const valid = Number.isFinite(value) && (field === "bore_diameter" ? value >= 0
      : field === "helix_angle" ? Math.abs(value) > 0 && Math.abs(value) < 90
      : field === "teeth" ? Number.isInteger(value) && value >= 3 : value > 0);
    if (!valid) return `${label}超出有效范围`;
  }
  if (kind === "primitive_torus" && values.major_radius.value <= values.minor_radius.value) return "主半径必须大于管半径";
  if (kind === "helical_spring" && values.mean_diameter.value <= values.wire_diameter.value) return "中径必须大于线径";
  if (kind === "keyway_bore" && draft.holeDepthKind === "blind" && !(Number.isFinite(draft.depthMm) && draft.depthMm > 0)) return "孔深必须为正数";
  if ((kind === "spur_gear" || kind === "helical_gear") && draft.engineeringKeyway && !values.bore_diameter.value) return "带键槽的齿轮需要轴孔";
  return draft.positionMm.every(Number.isFinite) ? null : "原点坐标必须为有限数值";
}

export function featureDashboardValidationError(
  draft: FeatureDashboardDraft,
  graph?: CanonicalGraph | null,
): string | null {
  if (draft.kind === "design_assertion" && (draft.assertionRule === "custom" || draft.assertionRule === "boolean_condition") && !draft.assertionExpr.trim()) {
    return "请输入自定义断言表达式";
  }
  const customAssertion = draft.kind === "design_assertion"
    && (draft.assertionRule === "custom" || draft.assertionRule === "boolean_condition");
  const usesPlaneSource = (draft.kind === "sketch" && draft.references.length === 0)
    || draft.kind === "mirror" || draft.kind === "draft" || (draft.engineeringKind === "split_body" && draft.splitToolMode !== "solid");
  if (draft.engineeringKind) {
    const error = engineeringValidationError(draft, draft.engineeringKind);
    if (error) return error;
  }
  if (usesPlaneSource && !Number.isFinite(draft.planeOffsetMm)) return "平面偏移量必须为有限数值";
  // Standalone plan builders can serialize geometry or a rule before a document exists.
  if (graph === null) {
    if ((draft.kind === "sketch" && (!usesPlaneSource || draft.planeSourceMode === "datum"))
        || (draft.kind === "primitive_box" && !featureDashboardTargetType(draft))
        || draft.kind === "primitive_cylinder" || customAssertion) return null;
    return "当前文档没有会话特征图";
  }
  if (graph === undefined && !draft.graphAvailable) return "当前文档没有会话特征图";
  const hasRef = (id: string, type: DashboardReferenceType): boolean => {
    if (!id) return false;
    if (graph === undefined) return draft.graphReferences.some((ref) => ref.id === id && ref.type === type);
    return matchesGraphReference(graph.nodes[id], type);
  };
  const targetType = featureDashboardTargetType(draft);
  const target = targetSolidId(draft, graph);
  if (targetType && (!customAssertion || target) && !hasRef(target, targetType)) {
    return targetType === "sheet_metal" ? "请选择有效的钣金实体" : "请选择有效的目标实体";
  }
  if (usesPlaneSource) {
    if (draft.planeSourceMode === "frame_ref" && !hasRef(draft.planeSourceFrameId, "frame")) {
      return "请选择有效的参考坐标系";
    }
    if (draft.planeSourceMode === "plane_ref" && !hasRef(draft.planeSourcePlaneId, "plane")) {
      return "请选择有效的基准参考面";
    }
  }
  if (draft.engineeringKind === "split_body" && draft.splitToolMode === "solid"
      && (!hasRef(draft.booleanToolNodeId, "solid") || draft.booleanToolNodeId === target)) {
    return "请选择与目标不同的工具实体";
  }
  switch (draft.kind) {
    case "hole":
      return draft.holeOriginMm.every(Number.isFinite) && draft.holeAxis.every(Number.isFinite) && Math.hypot(...draft.holeAxis) > 0
        ? null : "孔中心坐标必须为有限数值，钻孔方向不能为零";
    case "draft":
    case "direct_edit":
    case "tag_topology":
      return draft.references.length ? null : "请在视口选择目标面";
    case "fillet":
      if (draft.filletEndRadiusMm !== undefined && !(Number.isFinite(draft.filletEndRadiusMm) && draft.filletEndRadiusMm > 0)) {
        return "末端圆角半径必须为正数";
      }
      return draft.references.length ? null : "请在视口选择至少一条边";
    case "chamfer":
      return draft.references.length ? null : "请在视口选择至少一条边";
    case "extrude":
      if (!hasRef(draft.sketchNodeId, "sketch")) return "请选择有效的二维草图";
      if (!draft.extrudeDepthMode || draft.extrudeDepthMode === "blind") {
        return Number.isFinite(draft.heightMm) && draft.heightMm > 0 ? null : "拉伸距离必须为正数";
      }
      if (draft.bodyOp === "new_body") return "此深度方式需要目标实体，请选择合并、切除或求交";
      return draft.extrudeDepthMode === "up_to_face" && !draft.extrudeEndFace?.trim() ? "请输入终止面引用" : null;
    case "sheet_metal_base_flange":
      return hasRef(draft.sketchNodeId, "sketch") ? null : "请选择有效的二维草图";
    case "revolve":
      if (!hasRef(draft.sketchNodeId, "sketch")) return "请选择有效的二维草图";
      if (draft.revolveAxisFrameId && !hasRef(draft.revolveAxisFrameId, "frame")) {
        return "请选择有效的旋转轴参考坐标系";
      }
      if (draft.revolveAxisPointId && !hasRef(draft.revolveAxisPointId, "point3")) {
        return "请选择有效的旋转轴基准点";
      }
      return null;
    case "boolean": {
      const tools = booleanToolIds(draft, (id) => hasRef(id, "solid"));
      return tools.length > 0 && tools.every((id) => id !== target && hasRef(id, "solid"))
        ? null : "请选择与目标实体不同的工具实体";
    }
    case "mate":
      if (!hasRef(draft.mateLeftNodeId, "component") || !hasRef(draft.mateRightNodeId, "component")
          || draft.mateLeftNodeId === draft.mateRightNodeId) return "请选择两个不同的装配零件";
      return draft.references.length === 2 ? null : "请依次选择两个零件的配合面或轴";
    case "sheet_metal_edge_flange":
    case "sheet_metal_curl":
      if (![draft.bendLineStartMm, draft.bendLineEndMm, draft.sheetNormal, draft.outwardDirection]
          .every((vector) => vector.every(Number.isFinite))) return "边线坐标与方向必须为有限数值";
      if (draft.bendLineStartMm.every((coord, i) => coord === draft.bendLineEndMm[i])
          || Math.hypot(...draft.sheetNormal) === 0 || Math.hypot(...draft.outwardDirection) === 0) {
        return "边线起点与终点不能重合，方向不能为零";
      }
      return null;
    case "design_assertion":
      if (draft.assertionRule === "volume_bounds" && !(
        Number.isFinite(draft.minVolumeMm3) && Number.isFinite(draft.maxVolumeMm3)
        && draft.minVolumeMm3 >= 0 && draft.minVolumeMm3 <= draft.maxVolumeMm3
      )) return "请输入非负的体积上下限，且下限不能大于上限";
      return null;
    case "sweep":
      if (!hasRef(draft.sweepProfileId, "sketch")) return "请选择有效的扫掠截面草图";
      if (!Number.isFinite(draft.sweepTwistDeg)) return "扭转角度必须为有限数值";
      if (!Number.isFinite(draft.sweepEndScale) || draft.sweepEndScale <= 0) return "末端缩放比例必须大于 0";
      if (draft.sweepPathMode === "polyline") {
        return sweepPolyline(draft.sweepPathText) ? null : "请输入至少两个路径点，格式为 X,Y,Z；相邻点不能重合";
      }
      if (draft.sweepPathMode === "curve_3d") {
        return hasRef(draft.sweepPathCurveId, "curve_3d") ? null : "请选择有效的 3D 曲线路径";
      }
      return hasRef(draft.sweepPathSketchId, "sketch") && draft.sweepPathSketchId !== draft.sweepProfileId
        ? null : "请选择与截面不同的路径草图";
    case "loft": {
      if (draft.loftSectionIds.length < 2
          || new Set(draft.loftSectionIds).size !== draft.loftSectionIds.length
          || !draft.loftSectionIds.every((id) => hasRef(id, "sketch"))) {
        return "请按顺序选择至少两个不同的有效截面草图";
      }
      if (new Set(draft.loftGuideIds).size !== draft.loftGuideIds.length
          || !draft.loftGuideIds.every((id) => hasRef(id, "curve_3d") || hasRef(id, "sketch"))) {
        return "请选择有效且不重复的放样引导线";
      }
      const sectionSet = new Set(draft.loftSectionIds);
      if (draft.loftGuideIds.some((id) => sectionSet.has(id))) {
        return "放样引导线不能与截面草图重复";
      }
      return null;
    }
    case "pattern":
      if (draft.patternFrameId && !hasRef(draft.patternFrameId, "frame")) {
        return "请选择有效的阵列参考坐标系";
      }
      if (draft.patternType === "polar" && draft.patternAxisPointId && !hasRef(draft.patternAxisPointId, "point3")) {
        return "请选择有效的阵列轴基准点";
      }
      return null;
    case "datum_point":
      if (draft.parentFrameId && !hasRef(draft.parentFrameId, "frame")) return "请选择有效的父坐标系";
      return draft.positionMm.every(Number.isFinite) ? null : "坐标必须为有限数值";
    case "datum_frame":
      if (draft.parentFrameId && !hasRef(draft.parentFrameId, "frame")) return "请选择有效的父坐标系";
      if (draft.datumFrameMode === "three_point_refs") {
        return draft.datumFramePointIds.length === 3
          && new Set(draft.datumFramePointIds).size === 3
          && draft.datumFramePointIds.every((id) => hasRef(id, "point3"))
          ? null : "请选择三个不同的有效基准点";
      }
      if (draft.datumFrameMode === "on_curve") {
        if (!hasRef(draft.datumFrameCurveId, "curve_3d")) return "请选择有效的 3D 曲线";
        if (!Number.isFinite(draft.datumFrameCurveParam) || draft.datumFrameCurveParam < 0 || draft.datumFrameCurveParam > 1) {
          return "曲线参数必须在 0 到 1 之间";
        }
        if (draft.datumFrameUpHintEnabled) {
          const [ux, uy, uz] = draft.datumFrameUpHint;
          if (![ux, uy, uz].every(Number.isFinite) || Math.hypot(ux, uy, uz) <= 1e-6) {
            return "向上参考方向必须为非零有限向量";
          }
        }
        return null;
      }
      if (!draft.positionMm.every(Number.isFinite)) return "坐标必须为有限数值";
      return draft.rotationDeg.every(Number.isFinite) ? null : "旋转角必须为有限数值";
    case "datum_plane":
      if (draft.datumPlaneMode === "from_frame") {
        if (!hasRef(draft.datumPlaneSourceFrameId, "frame")) return "请选择有效的参考坐标系";
        return Number.isFinite(draft.datumPlaneOffsetMm) ? null : "平面偏移量必须为有限数值";
      }
      if (draft.datumPlaneMode === "offset_datum") {
        return Number.isFinite(draft.datumPlaneOffsetMm) ? null : "平面偏移量必须为有限数值";
      }
      if (draft.datumPlaneMode === "through_three_points") {
        return draft.datumPlanePointIds.length === 3
          && new Set(draft.datumPlanePointIds).size === 3
          && draft.datumPlanePointIds.every((id) => hasRef(id, "point3"))
          ? null : "请选择三个不同的有效基准点";
      }
      if (!hasRef(draft.datumPlaneCurveId, "curve_3d")) return "请选择有效的 3D 曲线";
      return Number.isFinite(draft.datumPlaneCurveParam) && draft.datumPlaneCurveParam >= 0 && draft.datumPlaneCurveParam <= 1
        ? null : "曲线参数必须在 0 到 1 之间";
    case "curve_3d": {
      if (draft.parentFrameId && !hasRef(draft.parentFrameId, "frame")) return "请选择有效的父坐标系";
      if (draft.curveKind === "helix") {
        if (!Number.isFinite(draft.curveHelixRadiusMm) || draft.curveHelixRadiusMm <= 0) return "螺旋半径必须大于 0";
        if (!Number.isFinite(draft.curveHelixPitchMm) || draft.curveHelixPitchMm <= 0) return "螺距必须大于 0";
        if (!Number.isFinite(draft.curveHelixTurns) || draft.curveHelixTurns <= 0) return "圈数必须大于 0";
        return draft.curveHelixOriginMm.every(Number.isFinite) ? null : "螺旋原点坐标必须为有限数值";
      }
      if (draft.curveKind === "parametric") return parametricCurveValidationError(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE);
      const minPoints = draft.curveClosed ? 3 : 2;
      if (draft.curvePointIds.length < minPoints || !draft.curvePointIds.every((id) => hasRef(id, "point3"))) {
        return `请至少选择 ${minPoints} 个有效基准点`;
      }
      if (draft.curveKind === "spline_interpolate") {
        if (draft.curveStartTangentEnabled) {
          const [sx, sy, sz] = draft.curveStartTangent;
          if (![sx, sy, sz].every(Number.isFinite) || Math.hypot(sx, sy, sz) <= 1e-6) {
            return "起点切向必须为非零有限向量";
          }
        }
        if (draft.curveEndTangentEnabled) {
          const [ex, ey, ez] = draft.curveEndTangent;
          if (![ex, ey, ez].every(Number.isFinite) || Math.hypot(ex, ey, ez) <= 1e-6) {
            return "终点切向必须为非零有限向量";
          }
        }
      }
      return null;
    }
    case "transform_solid":
      if (!hasRef(draft.transformSolidId, "solid")) return "请选择有效的目标实体";
      if (draft.transformMode === "frame_to_frame") {
        if (draft.transformFromFrameId && !hasRef(draft.transformFromFrameId, "frame")) return "请选择有效的源坐标系";
        return hasRef(draft.transformToFrameId, "frame") && draft.transformToFrameId !== draft.transformFromFrameId
          ? null : "请选择与源坐标系不同的有效目标坐标系";
      }
      return draft.positionMm.every(Number.isFinite) && draft.rotationDeg.every(Number.isFinite)
        ? null : "平移量和旋转角必须为有限数值";
    default:
      return null;
  }
}

/** Build live NX-style Cue Line guidance text for the active Feature Dashboard. */
export function buildFeatureCueText(draft: FeatureDashboardDraft): string {
  const meta = featureDashboardMeta(draft);
  if (draft.kind === "sketch") {
    const dof = estimateSketchDof(draft.sketchEntities, draft.sketchConstraints);
    const planeLabel = draft.references[0]
      ? `面 ${draft.references[0]}`
      : draft.planeSourceMode === "frame_ref"
        ? `坐标系 ${draft.planeSourceFrameId || "未选择"}`
        : draft.planeSourceMode === "plane_ref"
          ? `参考面 ${draft.planeSourcePlaneId || "未选择"}`
          : `${draft.datumPlane.toUpperCase()} 基准面`;
    return `草图 (${planeLabel}) · ${draft.sketchEntities.length} 图元 · ${draft.sketchConstraints.length} 约束 · ${dof.label}`;
  }
  const validationError = featureDashboardValidationError(draft);
  if (validationError) return validationError;
  if (meta.collectorTarget === "none") {
    return meta.cueReady;
  }
  if (draft.references.length === 0) {
    return meta.cueEmpty;
  }
  const refSummary = draft.references.length === 1
    ? draft.references[0]
    : `${draft.references[0]} 等 ${draft.references.length} 项`;
  return `${meta.title} · 已收集 ${refSummary} · ${meta.cueReady}`;
}

export interface SketchDofSummary {
  readonly degreesOfFreedom: number;
  readonly status: "under" | "fully" | "over";
  readonly label: string;
}

export function estimateSketchDof(
  entities: readonly SketchEntity2D[],
  constraints: readonly SketchConstraint2D[],
): SketchDofSummary {
  let rawDof = 0;
  for (const entity of entities) {
    switch (entity.kind) {
      case "point":
        rawDof += entity.fixed ? 0 : 2;
        break;
      case "line":
        rawDof += 4;
        break;
      case "circle":
        rawDof += 3;
        break;
      case "arc":
        rawDof += 5;
        break;
      case "rectangle":
        rawDof += 4;
        break;
      case "ellipse":
      case "spline_blob":
        rawDof += 4;
        break;
      case "spline":
        rawDof += 2 * entity.control_points_mm.length;
        break;
    }
  }
  const constrained = constraints.reduce((sum, item) => {
    if (item.kind === "coincident" || item.kind === "symmetric") return sum + 2;
    return sum + 1;
  }, 0);
  const dof = rawDof - constrained;
  if (entities.length === 0) {
    return { degreesOfFreedom: 0, status: "under", label: "空草图（请添加图元）" };
  }
  if (dof > 0) {
    return { degreesOfFreedom: dof, status: "under", label: `欠约束 (DOF=${dof})` };
  }
  if (dof === 0) {
    return { degreesOfFreedom: 0, status: "fully", label: "完全约束 (DOF=0)" };
  }
  return { degreesOfFreedom: dof, status: "over", label: `过约束 (DOF=${dof})` };
}

export interface FeatureExecutionPlan {
  readonly summary: string;
  readonly semanticCommand: CadApiSemanticCommand;
  readonly graphPatch: GraphPatch;
  /** Legacy callers may use this when a feature can be projected losslessly to KCL. */
  readonly nextKclSource: string | null;
}

function uniqueNodeId(graph: CanonicalGraph | null, prefix: string): string {
  const existing = new Set(graph ? Object.keys(graph.nodes) : []);
  let idx = existing.size + 1;
  while (existing.has(`${prefix}_${idx}`)) idx += 1;
  return `${prefix}_${idx}`;
}

function nodeRefValue(nodeId: string): IrValue {
  return { type: "node_ref", value: { node_id: nodeId, port: "out" } };
}

function quantityMm(value: number): IrValue {
  return { type: "quantity", value: { dimension: "length", value, unit: "mm" } };
}

function quantityDeg(value: number): IrValue {
  return { type: "quantity", value: { dimension: "angle", value, unit: "deg" } };
}

function vec3Value(value: Vec3): IrValue {
  return { type: "vec3", value };
}

function topologyRef(value: string): IrValue {
  return { type: "topo_ref_expr", value };
}

function topologyRefs(values: readonly string[]): IrValue {
  return { type: "list", value: values.map(topologyRef) };
}

function literalSketchMm(value: number): SketchDimValue | undefined {
  return Number.isFinite(value) && value !== 0
    ? { binding: "literal", dimension: "length", value, unit: "mm" }
    : undefined;
}

function resolveFeaturePlane(
  draft: FeatureDashboardDraft,
  allowFaceRef: boolean,
): {
  readonly plane: SketchPlaneSpec;
  readonly inputs: Readonly<Record<string, IrValue>>;
  readonly label: string;
} {
  if (allowFaceRef && draft.references[0]) {
    return {
      plane: { kind: "face_ref", face: draft.references[0] },
      inputs: {},
      label: `面 ${draft.references[0]}`,
    };
  }
  const offset = literalSketchMm(draft.planeOffsetMm);
  if (draft.planeSourceMode === "frame_ref") {
    return {
      plane: { kind: "frame_ref", frame: draft.planeSourceFrameId, ...(offset ? { offset } : {}) },
      inputs: { plane_frame: nodeRefValue(draft.planeSourceFrameId) },
      label: `坐标系 ${draft.planeSourceFrameId}`,
    };
  }
  if (draft.planeSourceMode === "plane_ref") {
    return {
      plane: { kind: "plane_ref", plane: draft.planeSourcePlaneId, ...(offset ? { offset } : {}) },
      inputs: { plane_ref: nodeRefValue(draft.planeSourcePlaneId) },
      label: `参考面 ${draft.planeSourcePlaneId}`,
    };
  }
  return {
    plane: { kind: "datum", plane: draft.datumPlane, ...(offset ? { offset } : {}) },
    inputs: {},
    label: `${draft.datumPlane.toUpperCase()} 平面`,
  };
}

/**
 * Compile a FeatureDashboardDraft into a strongly typed `CadApiSemanticCommand`,
 * a local `GraphPatch` for immediate parametric tree update, and an optional KCL projection.
 */
export function buildFeatureExecutionPlan(
  draft: FeatureDashboardDraft,
  _kclSource: string,
  graphIr: CanonicalGraph | null,
): FeatureExecutionPlan {
  const validationError = featureDashboardValidationError(draft, graphIr);
  if (validationError) throw new Error(validationError);
  const solidId = targetSolidId(draft, graphIr);
  const primaryRef = draft.references[0];
  const featureKind = draft.engineeringKind ?? draft.kind;
  const nodeId = uniqueNodeId(graphIr, featureKind);
  const name = draft.featureName.trim() || defaultFeatureName(featureKind, draft.holeMode);

  const makeAddPatch = (
    kind: UnitNodeKind,
    inputs: Readonly<Record<string, IrValue>>,
    summary: string,
    outputType: IrNode["output_type"],
  ): GraphPatch => ({
    patch_id: `dashboard:${nodeId}`,
    description: summary,
    ops: [
      {
        op: "add_node",
        value: {
          id: nodeId,
          name,
          kind: { kind },
          inputs,
          output_type: outputType,
          state: { status: "valid" },
          metadata: { source: "feature_dashboard" },
        },
      },
      // Mates are evaluated as assembly constraints, not rendered as an output body.
      ...(kind === "assembly_mate" ? [] : [{ op: "set_outputs" as const, value: [...(graphIr?.outputs ?? []), nodeId] }]),
    ],
  });

  // Match IrNode::from_feature_spec: graph execution needs the serialized spec,
  // and dependency traversal still needs the explicit node-reference ports.
  const structuredPlan = (
    kind: UnitNodeKind,
    outputType: IrNode["output_type"],
    semanticCommand: CadApiSemanticCommand,
    spec: Readonly<Record<string, unknown>>,
    inputs: Readonly<Record<string, IrValue>>,
    summary: string,
  ): FeatureExecutionPlan => ({
    summary,
    semanticCommand,
    graphPatch: makeAddPatch(kind, {
      ...inputs,
      feature_spec: { type: "string", value: JSON.stringify(spec) },
    }, summary, outputType),
    nextKclSource: null,
  });
  const commandNode = { node_id: nodeId, name };
  const solidInputs = { solid: nodeRefValue(solidId) };
  const nodeRefs = (ids: readonly string[]): IrValue => ({ type: "list", value: ids.map(nodeRefValue) });
  const parentFrame = draft.parentFrameId ? { parent_frame: draft.parentFrameId } : {};
  const parentInputs: Readonly<Record<string, IrValue>> = draft.parentFrameId
    ? { parent_frame: nodeRefValue(draft.parentFrameId) } : {};

  if (draft.engineeringKind) {
    const kind = draft.engineeringKind;
    const values = Object.fromEntries(engineeringNumberFields(kind).map(([field, [, , fallback]]) => [field, draft.engineeringValues?.[field] ?? fallback]));
    const length = (field: EngineeringNumberField) => dimMm(values[field]);
    const angle = (field: EngineeringNumberField) => dimDeg(values[field]);
    const origin = { origin_mm: draft.positionMm };
    const plan = <C extends CadApiSemanticCommand["command"]>(
      command: C, args: Omit<Extract<CadApiSemanticCommand, { command: C }>["args"], "name" | "node_id">,
      inputs: Readonly<Record<string, IrValue>> = {},
    ) => structuredPlan("std_lib_call", "solid", { command, args: { ...commandNode, ...args } } as CadApiSemanticCommand,
      { feature: kind, ...args }, inputs, `创建${ENGINEERING_FEATURE_TITLES[kind]}「${name}」`);
    switch (kind) {
      case "primitive_sphere":
        return plan("create_primitive_sphere", { ...origin, radius: length("radius") });
      case "primitive_torus":
        return plan("create_primitive_torus", { ...origin, major_radius: length("major_radius"), minor_radius: length("minor_radius") });
      case "spur_gear":
      case "helical_gear": {
        const gear = {
          ...origin, module: length("module"), teeth: { source: "literal" as const, value: values.teeth },
          face_width: length("face_width"), pressure_angle: angle("pressure_angle"),
          ...(values.bore_diameter > 0 ? { bore_diameter: length("bore_diameter"), keyway: Boolean(draft.engineeringKeyway) } : {}),
        };
        return kind === "spur_gear" ? plan("create_spur_gear", gear)
          : plan("create_helical_gear", { ...gear, helix_angle: angle("helix_angle") });
      }
      case "keyway_bore":
        return plan("create_keyway_bore", {
          ...origin, solid: solidId, shaft_diameter: length("shaft_diameter"),
          depth: draft.holeDepthKind === "blind" ? { kind: "blind", depth: dimMm(draft.depthMm) } : { kind: "through_all" },
          standard_din6885: !draft.engineeringCustomKeyway,
          ...(draft.engineeringCustomKeyway ? { custom_width: length("custom_width"), custom_depth: length("custom_depth") } : {}),
        }, solidInputs);
      case "helical_spring":
        return plan("create_helical_spring", {
          ...origin, wire_diameter: length("wire_diameter"), mean_diameter: length("mean_diameter"),
          active_coils: values.active_coils, free_length: length("free_length"),
          end_style: draft.springEndStyle ?? "closed_ground", left_handed: Boolean(draft.springLeftHanded),
        });
      case "split_body": {
        const keep_positive = draft.splitKeepPositive ?? true;
        if (draft.splitToolMode === "solid") {
          const tool_solid = draft.booleanToolNodeId;
          return plan("split_body", { solid: solidId, tool_solid, keep_positive }, { ...solidInputs, tool_solid: nodeRefValue(tool_solid) });
        }
        const { plane, inputs } = resolveFeaturePlane(draft, false);
        return plan("split_body", { solid: solidId, plane, keep_positive }, { ...solidInputs, ...inputs });
      }
    }
  }

  switch (draft.kind) {
    case "sweep": {
      const profile = draft.sweepProfileId;
      const points = draft.sweepPathMode === "polyline" ? sweepPolyline(draft.sweepPathText) : null;
      const path = draft.sweepPathMode === "polyline" && points
        ? { path: "polyline" as const, points_mm: points }
        : draft.sweepPathMode === "curve_3d"
          ? { path: "curve_3d" as const, node_id: draft.sweepPathCurveId }
          : { path: "sketch" as const, node_id: draft.sweepPathSketchId };
      const specPath = path.path === "polyline"
        ? { kind: "polyline", points_mm: path.points_mm }
        : path.path === "curve_3d"
          ? { kind: "curve_3d", node_id: path.node_id }
          : { kind: "sketch", node_id: path.node_id };
      const hasTwist = Math.abs(draft.sweepTwistDeg) > 1e-9;
      const hasScale = Math.abs(draft.sweepEndScale - 1) > 1e-9;
      const sweepExtras = {
        ...(hasTwist ? { twist_angle: dimDeg(draft.sweepTwistDeg) } : {}),
        ...(hasScale ? { end_scale: draft.sweepEndScale } : {}),
      };
      return structuredPlan("sweep", "solid", {
        command: "sweep_profile",
        args: { node_id: nodeId, name, profile, path, keep_normal: draft.sweepKeepNormal, ...sweepExtras },
      }, { feature: "sweep", profile, path: specPath, keep_normal: draft.sweepKeepNormal, ...sweepExtras }, {
        profile: nodeRefValue(profile),
        path: path.path === "polyline"
          ? { type: "list", value: path.points_mm.map((point) => ({ type: "vec3", value: point })) }
          : nodeRefValue(path.node_id),
        ...(hasTwist ? { twist_angle: quantityDeg(draft.sweepTwistDeg) } : {}),
      }, `创建扫掠「${name}」`);
    }
    case "loft": {
      const sections = draft.loftSectionIds;
      const guides = draft.loftGuideIds;
      return structuredPlan("loft_guided", "solid", {
        command: "loft_sections",
        args: { node_id: nodeId, name, sections, ...(guides.length > 0 ? { guides } : {}) },
      }, { feature: "loft", sections, guides, closed: false, as_surface: false }, {
        sections: nodeRefs(sections),
        ...(guides.length > 0 ? { guides: nodeRefs(guides) } : {}),
      }, `创建放样「${name}」`);
    }
    case "datum_point": {
      const point = { position_mm: draft.positionMm, ...parentFrame };
      return structuredPlan("datum_point", "point3", {
        command: "create_datum_point",
        args: { node_id: nodeId, name, ...point },
      }, { feature: "datum_point", ...point }, parentInputs, `创建基准点「${name}」`);
    }
    case "datum_frame": {
      let definition: DatumFrameDef;
      let inputs: Readonly<Record<string, IrValue>> = parentInputs;
      if (draft.datumFrameMode === "three_point_refs") {
        const [p0, p1, p2] = draft.datumFramePointIds;
        definition = {
          mode: "three_point_refs",
          origin: { source: "datum_point", node_id: p0 },
          x_point: { source: "datum_point", node_id: p1 },
          xy_point: { source: "datum_point", node_id: p2 },
        };
        inputs = { ...parentInputs, points: nodeRefs([p0, p1, p2]) };
      } else if (draft.datumFrameMode === "on_curve") {
        definition = {
          mode: "on_curve",
          curve: draft.datumFrameCurveId,
          parameter: draft.datumFrameCurveParam,
          ...(draft.datumFrameUpHintEnabled ? { up_hint: draft.datumFrameUpHint } : {}),
        };
        inputs = { ...parentInputs, curve: nodeRefValue(draft.datumFrameCurveId) };
      } else {
        definition = {
          mode: "pose",
          translation_mm: draft.positionMm,
          rotation_deg: draft.rotationDeg,
        };
      }
      const frame = { definition, ...parentFrame };
      return structuredPlan("datum_frame", "frame", {
        command: "create_datum_frame",
        args: { node_id: nodeId, name, ...frame },
      }, { feature: "datum_frame", ...frame }, inputs, `创建基准坐标系「${name}」`);
    }
    case "datum_plane": {
      let definition: DatumPlaneDef;
      let inputs: Readonly<Record<string, IrValue>>;
      if (draft.datumPlaneMode === "from_frame") {
        const offset = literalSketchMm(draft.datumPlaneOffsetMm);
        definition = {
          mode: "from_frame",
          frame: draft.datumPlaneSourceFrameId,
          plane: draft.datumPlaneAxis,
          ...(offset ? { offset } : {}),
        };
        inputs = { frame: nodeRefValue(draft.datumPlaneSourceFrameId) };
      } else if (draft.datumPlaneMode === "offset_datum") {
        definition = {
          mode: "offset_datum",
          plane: draft.datumPlaneAxis,
          offset: { binding: "literal", dimension: "length", value: draft.datumPlaneOffsetMm, unit: "mm" },
        };
        inputs = {};
      } else if (draft.datumPlaneMode === "through_three_points") {
        const [p0, p1, p2] = draft.datumPlanePointIds;
        definition = {
          mode: "through_three_points",
          origin: { source: "datum_point", node_id: p0 },
          x_point: { source: "datum_point", node_id: p1 },
          xy_point: { source: "datum_point", node_id: p2 },
        };
        inputs = { points: nodeRefs([p0, p1, p2]) };
      } else {
        definition = {
          mode: "normal_to_curve",
          curve: draft.datumPlaneCurveId,
          parameter: draft.datumPlaneCurveParam,
        };
        inputs = { curve: nodeRefValue(draft.datumPlaneCurveId) };
      }
      return structuredPlan("datum_plane", "plane", {
        command: "create_datum_plane",
        args: { node_id: nodeId, name, definition },
      }, { feature: "datum_plane", definition }, inputs, `创建基准参考面「${name}」`);
    }
    case "curve_3d": {
      let definition: Curve3DDef;
      let inputs: Readonly<Record<string, IrValue>> = parentInputs;
      if (draft.curveKind === "helix") {
        definition = {
          kind: "helix",
          radius: dimMm(draft.curveHelixRadiusMm),
          pitch: dimMm(draft.curveHelixPitchMm),
          turns: draft.curveHelixTurns,
          origin_mm: draft.curveHelixOriginMm,
          left_handed: draft.curveHelixLeftHanded,
        };
      } else if (draft.curveKind === "parametric") {
        definition = draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE;
      } else if (draft.curveKind === "polyline") {
        const points: Point3Input[] = draft.curvePointIds.map((id) => ({ source: "datum_point", node_id: id }));
        definition = {
          kind: "polyline",
          points,
          closed: draft.curveClosed,
        };
        inputs = {
          ...parentInputs,
          ...(draft.curvePointIds.length > 0 ? { points: nodeRefs(draft.curvePointIds) } : {}),
        };
      } else {
        const points: Point3Input[] = draft.curvePointIds.map((id) => ({ source: "datum_point", node_id: id }));
        definition = {
          kind: "spline_interpolate",
          points,
          closed: draft.curveClosed,
          ...(draft.curveStartTangentEnabled ? { start_tangent: draft.curveStartTangent } : {}),
          ...(draft.curveEndTangentEnabled ? { end_tangent: draft.curveEndTangent } : {}),
        };
        inputs = {
          ...parentInputs,
          ...(draft.curvePointIds.length > 0 ? { points: nodeRefs(draft.curvePointIds) } : {}),
        };
      }
      return structuredPlan("curve_3d", "curve_3d", {
        command: "create_curve_3d",
        args: { node_id: nodeId, name, definition, ...parentFrame },
      }, { feature: "curve_3d", definition, ...parentFrame }, inputs, `创建 3D 曲线「${name}」`);
    }
    case "transform_solid": {
      const transform = draft.transformMode === "frame_to_frame"
        ? {
            mode: "frame_to_frame" as const,
            ...(draft.transformFromFrameId ? { from_frame: draft.transformFromFrameId } : {}),
            to_frame: draft.transformToFrameId,
          }
        : { mode: "translate_rotate" as const, translation_mm: draft.positionMm, rotation_deg: draft.rotationDeg };
      const placement = { solid: draft.transformSolidId, transform, copy: draft.transformCopy };
      return structuredPlan("transform", "solid", {
        command: "transform_solid",
        args: { node_id: nodeId, name, ...placement },
      }, { feature: "transform", ...placement }, {
        solid: nodeRefValue(placement.solid),
        ...(transform.mode === "frame_to_frame" ? {
          ...(transform.from_frame ? { from_frame: nodeRefValue(transform.from_frame) } : {}),
          to_frame: nodeRefValue(transform.to_frame),
        } : {}),
      }, `移动实体「${name}」`);
    }
    case "hole": {
      const depth = draft.holeDepthKind === "through_all"
        ? { kind: "through_all" as const }
        : { kind: "blind" as const, depth: dimMm(draft.depthMm) };
      const definition: HoleDefinition = draft.holeMode === "standard"
        ? {
            hole: "standard", standard: draft.holeStandard, designation: draft.holeDesignation,
            clearance_class: draft.holeClearance, depth,
          }
        : {
            hole: "generic", diameter: dimMm(draft.diameterMm), depth,
            profile: draft.holeMode === "counterbore"
              ? { kind: "counterbore", bore_diameter: dimMm(draft.cboreDiameterMm), bore_depth: dimMm(draft.cboreDepthMm) }
              : draft.holeMode === "countersink"
                ? { kind: "countersink", sink_diameter: dimMm(draft.cboreDiameterMm), sink_angle: dimDeg(90) }
                : { kind: "simple" },
          };
      const { hole, ...holeSpec } = definition;
      const placement = {
        solid: solidId, ...(primaryRef ? { target_face: primaryRef } : {}),
        origin_mm: draft.holeOriginMm, axis: draft.holeAxis,
      };
      return structuredPlan(hole === "standard" ? "std_lib_call" : "hole", "solid", {
        command: "create_hole", args: { ...commandNode, ...placement, definition },
      }, { feature: hole === "standard" ? "std_fastener_hole" : "hole", ...placement, ...holeSpec }, {
        ...solidInputs, origin: vec3Value([0, 0, 0]), axis: vec3Value([0, 0, -1]),
        ...(depth.kind === "blind" ? { depth: quantityMm(draft.depthMm) } : {}),
        ...(definition.hole === "generic" ? {
          diameter: quantityMm(draft.diameterMm),
          ...(definition.profile?.kind === "counterbore" ? {
            bore_diameter: quantityMm(draft.cboreDiameterMm), bore_depth: quantityMm(draft.cboreDepthMm),
          } : definition.profile?.kind === "countersink" ? {
            sink_diameter: quantityMm(draft.cboreDiameterMm), sink_angle: quantityDeg(90),
          } : {}),
        } : {}),
      }, `创建${hole === "standard" ? `标准孔 ${draft.holeDesignation}` : "孔"}「${name}」`);
    }
    case "fillet": {
      const endRadius = draft.filletEndRadiusMm;
      const args = {
        solid: solidId, edges: draft.references, radius: dimMm(draft.radiusMm),
        ...(endRadius === undefined ? {} : { end_radius: dimMm(endRadius) }),
      };
      return structuredPlan("fillet", "solid", {
        command: "fillet_edges", args: { ...commandNode, ...args },
      }, { feature: "fillet", ...args }, {
        ...solidInputs, edges: topologyRefs(args.edges), radius: quantityMm(draft.radiusMm),
        ...(endRadius === undefined ? {} : { end_radius: quantityMm(endRadius) }),
      }, `创建圆角「${name}」`);
    }
    case "chamfer": {
      const args = {
        solid: solidId, edges: draft.references, distance: dimMm(draft.chamferDistanceMm),
        ...(draft.chamferSymmetric ? {} : { distance2: dimMm(draft.chamferDistance2Mm) }),
      };
      return structuredPlan("chamfer", "solid", {
        command: "chamfer_edges", args: { ...commandNode, ...args },
      }, { feature: "chamfer", ...args }, {
        ...solidInputs, edges: topologyRefs(args.edges), distance: quantityMm(draft.chamferDistanceMm),
        ...(args.distance2 ? { distance2: quantityMm(draft.chamferDistance2Mm) } : {}),
      }, `创建倒角「${name}」`);
    }
    case "shell": {
      const args = { solid: solidId, open_faces: draft.references, thickness: dimMm(draft.thicknessMm), inward: draft.inward };
      return structuredPlan("shell", "solid", {
        command: "shell_solid", args: { ...commandNode, ...args },
      }, { feature: "shell", ...args }, {
        ...solidInputs, open_faces: topologyRefs(args.open_faces), thickness: quantityMm(draft.thicknessMm),
      }, `创建抽壳「${name}」`);
    }
    case "mirror": {
      const { plane, inputs: planeInputs } = resolveFeaturePlane(draft, false);
      const args = { solid: solidId, plane, keep_original: draft.keepOriginal };
      return structuredPlan("mirror", "solid", {
        command: "mirror_feature", args: { ...commandNode, ...args },
      }, { feature: "mirror", ...args }, { ...solidInputs, ...planeInputs }, `创建镜像「${name}」`);
    }
    case "primitive_box": {
      const args = { width: dimMm(draft.widthMm), depth: dimMm(draft.lengthMm), height: dimMm(draft.heightMm) };
      return structuredPlan("primitive_box", "solid", {
        command: "create_primitive_box", args: { ...commandNode, ...args },
      }, { feature: "primitive_box", ...args }, {
        width: quantityMm(draft.widthMm), depth: quantityMm(draft.lengthMm), height: quantityMm(draft.heightMm),
      }, `创建长方体 ${draft.widthMm}×${draft.lengthMm}×${draft.heightMm}mm`);
    }
    case "primitive_cylinder": {
      // The graph port accepts diameter; this Rust FeatureSpec and command require radius.
      const args = { radius: dimMm(draft.diameterMm / 2), height: dimMm(draft.heightMm) };
      return structuredPlan("primitive_cylinder", "solid", {
        command: "create_primitive_cylinder", args: { ...commandNode, ...args },
      }, { feature: "primitive_cylinder", ...args }, {
        diameter: quantityMm(draft.diameterMm), height: quantityMm(draft.heightMm),
      }, `创建圆柱体 Ø${draft.diameterMm}×${draft.heightMm}mm`);
    }
    case "extrude":
    case "revolve": {
      const args = {
        sketch: draft.sketchNodeId, operation: draft.bodyOp,
        ...(draft.bodyOp === "new_body" ? {} : { target: solidId }),
      };
      const inputs = {
        sketch: nodeRefValue(args.sketch),
        ...(args.target ? { target: nodeRefValue(args.target) } : {}),
      };
      if (draft.kind === "extrude") {
        const mode = draft.extrudeDepthMode;
        const distance = dimMm(draft.heightMm);
        const depthSpec: ExtrudeDepthSpec | undefined = mode === "blind" ? { mode, distance }
          : mode === "up_to_face" ? { mode, face: draft.extrudeEndFace!.trim() } : mode ? { mode } : undefined;
        const form = { ...args, distance, symmetric: (!mode || mode === "blind") && draft.symmetric,
          ...(depthSpec ? { depth_spec: depthSpec } : {}),
        };
        return structuredPlan("extrude", "solid", {
          command: "extrude_sketch", args: { ...commandNode, ...form },
        }, { feature: "extrude", ...form }, {
          ...inputs, distance: quantityMm(draft.heightMm),
        }, `拉伸成形 ${mode && mode !== "blind" ? EXTRUDE_DEPTH_LABELS[mode] : `${draft.heightMm}mm`} (${draft.bodyOp})`);
      }
      const axisDirection: Vec3 = draft.revolveAxis === "x" ? [1, 0, 0] : draft.revolveAxis === "y" ? [0, 1, 0] : [0, 0, 1];
      const axisRefs = {
        ...(draft.revolveAxisFrameId ? { axis_frame: draft.revolveAxisFrameId } : {}),
        ...(draft.revolveAxisPointId ? { axis_point: draft.revolveAxisPointId } : {}),
      };
      const form = { ...args, angle: dimDeg(draft.angleDeg), axis_direction: axisDirection, ...axisRefs };
      return structuredPlan("revolve", "solid", {
        command: "revolve_sketch", args: { ...commandNode, ...form },
      }, { feature: "revolve", ...form }, {
        ...inputs,
        angle: quantityDeg(draft.angleDeg),
        axis: vec3Value(axisDirection),
        ...(draft.revolveAxisFrameId ? { axis_frame: nodeRefValue(draft.revolveAxisFrameId) } : {}),
        ...(draft.revolveAxisPointId ? { axis_point: nodeRefValue(draft.revolveAxisPointId) } : {}),
      }, `旋转成形 ${draft.angleDeg}° (${draft.bodyOp})`);
    }
    case "draft": {
      const { plane, inputs: planeInputs } = resolveFeaturePlane(draft, false);
      const pullDirection: Vec3 = plane.kind !== "datum" || plane.plane === "xy"
        ? [0, 0, 1] : plane.plane === "xz" ? [0, 1, 0] : [1, 0, 0];
      const args = {
        solid: solidId, faces: draft.references,
        pull_direction: pullDirection, neutral_plane: plane,
        angle: dimDeg(draft.angleDeg),
      };
      return structuredPlan("draft", "solid", {
        command: "draft_faces", args: { ...commandNode, ...args },
      }, { feature: "draft", ...args }, {
        ...solidInputs, ...planeInputs, faces: topologyRefs(args.faces),
        pull_direction: vec3Value(pullDirection), angle: quantityDeg(draft.angleDeg),
      }, `创建拔模「${name}」`);
    }
    case "pattern": {
      const count = { source: "literal" as const, value: draft.patternCount };
      const direction: Vec3 = [1, 0, 0];
      const frameArg = draft.patternFrameId ? { frame: draft.patternFrameId } : {};
      const axisPointArg = draft.patternType === "polar" && draft.patternAxisPointId
        ? { axis_point: draft.patternAxisPointId }
        : {};
      const definition = draft.patternType === "polar"
        ? { pattern: "polar" as const, count, total_angle: dimDeg(draft.angleDeg), ...frameArg, ...axisPointArg }
        : { pattern: "linear" as const, count, direction, spacing: dimMm(draft.patternSpacingMm), ...frameArg };
      const { pattern, ...parameters } = definition;
      return structuredPlan(pattern === "polar" ? "pattern_polar" : "pattern_linear", "solid", {
        command: "pattern_feature", args: { ...commandNode, solid: solidId, definition },
      }, { feature: pattern === "polar" ? "polar_pattern" : "linear_pattern", solid: solidId, ...parameters }, {
        ...solidInputs, count: { type: "int", value: draft.patternCount },
        ...(pattern === "polar" ? { angle: quantityDeg(draft.angleDeg) }
          : { direction: vec3Value(direction), spacing: quantityMm(draft.patternSpacingMm) }),
        ...(draft.patternFrameId ? { frame: nodeRefValue(draft.patternFrameId) } : {}),
        ...(pattern === "polar" && draft.patternAxisPointId ? { axis_point: nodeRefValue(draft.patternAxisPointId) } : {}),
      }, `创建${pattern === "polar" ? "环形" : "线性"}阵列「${name}」`);
    }
    case "boolean": {
      const tools = booleanToolIds(draft, (id) => matchesGraphReference(graphIr?.nodes[id], "solid"));
      const args = { op: draft.booleanOp, target: solidId, tools };
      return structuredPlan(`boolean_${draft.booleanOp}`, "solid", {
        command: "boolean_solids", args: { ...commandNode, ...args },
      }, { feature: "boolean", ...args }, {
        target: nodeRefValue(solidId), tools: nodeRefs(tools),
      }, `布尔运算 ${draft.booleanOp}`);
    }
    case "direct_edit": {
      const edit: DirectFaceEditOp = draft.directEditOp === "offset"
        ? { op: "offset", distance: dimMm(draft.offsetMm) }
        : draft.directEditOp === "move"
          ? { op: "move", delta_mm: [0, 0, draft.offsetMm] }
          : { op: "delete_and_heal" };
      const args = { solid: solidId, face: primaryRef!, edit };
      return structuredPlan("direct_face_edit", "solid", {
        command: "direct_face_edit", args: { ...commandNode, ...args },
      }, { feature: "direct_face_edit", ...args }, {
        ...solidInputs, face: topologyRef(args.face),
        ...(edit.op === "offset" ? { offset: quantityMm(draft.offsetMm) } : {}),
      }, `同步编辑面 ${primaryRef}`);
    }
    case "mate": {
      const mateKind: MateKindSpec = draft.mateKind === "distance"
        ? { kind: "distance", value: dimMm(draft.mateValue) }
        : draft.mateKind === "angle"
          ? { kind: "angle", value: dimDeg(draft.mateValue) }
          : draft.mateKind === "gear" ? { kind: "gear", ratio: draft.mateValue || 1 } : { kind: draft.mateKind };
      const args = {
        left: draft.mateLeftNodeId, right: draft.mateRightNodeId,
        left_ref: draft.references[0]!, right_ref: draft.references[1]!, mate_kind: mateKind, flip: draft.mateFlip,
      };
      return structuredPlan("assembly_mate", "assembly", {
        command: "add_mate", args: { ...commandNode, ...args },
      }, { feature: "mate_constraint", ...args }, {
        left: nodeRefValue(args.left), right: nodeRefValue(args.right),
        ...(mateKind.kind === "distance" ? { distance: quantityMm(draft.mateValue) } : {}),
        ...(mateKind.kind === "angle" ? { angle: quantityDeg(draft.mateValue) } : {}),
      }, `装配配合 ${draft.mateKind} (${args.left_ref} ↔ ${args.right_ref})`);
    }
    case "tag_topology": {
      const args = { solid: solidId, tag: draft.semanticTag.trim() || "interface_face", targets: draft.references };
      return structuredPlan("tag_faces", "solid", {
        command: "tag_topology", args: { ...commandNode, ...args },
      }, { feature: "tag_topology", ...args }, {
        // TagFaces names its geometry dependency `solid`; `target` is not a typed port.
        ...solidInputs, tag: { type: "string", value: args.tag }, faces: topologyRefs(args.targets),
      }, `语义拓扑打标「${args.tag}」`);
    }
    case "design_assertion": {
      let kindSpec: DesignAssertionKind;
      // Older drafts used boolean_condition for the same free-text field.
      const rule = draft.assertionRule === "boolean_condition" ? "custom" : draft.assertionRule;
      switch (rule) {
        case "min_wall_thickness":
          kindSpec = { rule, min: dimMm(draft.assertionMin) };
          break;
        case "volume_bounds":
          kindSpec = { rule, min_mm3: draft.minVolumeMm3, max_mm3: draft.maxVolumeMm3 };
          break;
        case "custom":
          kindSpec = { rule, expression: draft.assertionExpr.trim(), params: draft.assertionParams ?? {} };
          break;
      }
      const target = solidId || undefined;
      const assertion = { assertion_id: nodeId, kind: kindSpec, ...(target ? { target } : {}) };
      return structuredPlan("assert_gate", "bool", {
        command: "add_design_assertion",
        args: { node_id: nodeId, name, ...assertion },
      }, { feature: "design_assertion", ...assertion }, {
        ...(target ? { target: nodeRefValue(target) } : {}),
        ...(kindSpec.rule === "min_wall_thickness" ? { min_wall_thickness: quantityMm(draft.assertionMin) } : {}),
      }, `添加工程断言门禁 (${rule})`);
    }

    case "sketch": {
      const { plane, inputs: planeInputs, label: planeDesc } = resolveFeaturePlane(draft, true);
      // An empty profile list delegates closed-entity detection and outer/hole classification to Rust.
      const sketch = {
        plane,
        entities: draft.sketchEntities,
        profiles: draft.sketchProfiles ?? [],
        constraints: draft.sketchConstraints,
        ...(draft.sketchPatterns?.length ? { patterns: draft.sketchPatterns } : {}),
      };
      const blobs = [...new Set(sketch.entities.flatMap((entity) => entity.kind === "spline_blob" ? [entity.blob] : []))].sort();
      const summary = `完成 2D 草图 ${name} (${planeDesc} · ${sketch.entities.length} 图元 / ${sketch.constraints.length} 约束)`;
      return structuredPlan("sketch_2d", "sketch", {
        command: "create_sketch",
        args: { node_id: nodeId, name, ...sketch },
      }, { feature: "sketch_2d", ...sketch }, {
        ...planeInputs,
        ...(plane.kind === "face_ref" && solidId ? { anchors: nodeRefs([solidId]) } : {}),
        ...(blobs.length ? { blobs: { type: "list", value: blobs.map((blob) => ({ type: "blob_ref", value: blob })) } } : {}),
      }, summary);
    }

    case "sheet_metal_base_flange": {
      const args = {
        sketch: draft.sketchNodeId, thickness: dimMm(draft.thicknessMm), default_bend_radius: dimMm(draft.bendRadiusMm),
        k_factor: draft.kFactor, relief: { kind: draft.reliefKind },
      };
      return structuredPlan("sheet_metal_base_flange", "solid", {
        command: "create_sheet_metal_base_flange", args: { ...commandNode, ...args },
      }, { feature: "sheet_metal_base_flange", ...args }, {
        sketch: nodeRefValue(args.sketch), thickness: quantityMm(draft.thicknessMm),
        default_bend_radius: quantityMm(draft.bendRadiusMm), k_factor: { type: "scalar", value: args.k_factor },
        relief_kind: { type: "string", value: args.relief.kind },
      }, `创建钣金基体法兰 T=${draft.thicknessMm}mm · R=${draft.bendRadiusMm}mm · K=${draft.kFactor}`);
    }
    case "sheet_metal_edge_flange":
    case "sheet_metal_curl": {
      const sheet = {
        solid: solidId, sheet_normal: draft.sheetNormal, outward_dir: draft.outwardDirection,
        bend_side: draft.bendSide, inner_radius: dimMm(draft.bendRadiusMm),
        k_factor: draft.kFactor, relief: { kind: draft.reliefKind },
      };
      const inputs = {
        ...solidInputs, sheet_normal: vec3Value(sheet.sheet_normal), outward_dir: vec3Value(sheet.outward_dir),
        bend_side: { type: "string", value: sheet.bend_side }, inner_radius: quantityMm(draft.bendRadiusMm),
        k_factor: { type: "scalar", value: sheet.k_factor }, relief_kind: { type: "string", value: sheet.relief.kind },
      } satisfies Readonly<Record<string, IrValue>>;
      if (draft.kind === "sheet_metal_edge_flange") {
        const args = {
          ...sheet, ...(draft.references[0] ? { edge_ref: draft.references[0] } : {}),
          bend_line_start_mm: draft.bendLineStartMm, bend_line_end_mm: draft.bendLineEndMm,
          bend_position: draft.bendPosition, angle: dimDeg(draft.bendAngleDeg), flange_length: dimMm(draft.flangeLengthMm),
        };
        return structuredPlan("sheet_metal_edge_flange", "solid", {
          command: "add_sheet_metal_flange", args: { ...commandNode, ...args },
        }, { feature: "sheet_metal_edge_flange", ...args }, {
          ...inputs, ...(args.edge_ref ? { edge_ref: topologyRef(args.edge_ref) } : {}),
          bend_line_start: vec3Value(args.bend_line_start_mm), bend_line_end: vec3Value(args.bend_line_end_mm),
          bend_position: { type: "string", value: args.bend_position },
          angle: quantityDeg(draft.bendAngleDeg), flange_length: quantityMm(draft.flangeLengthMm),
        }, `添加钣金折弯法兰 ${draft.bendAngleDeg}° · L=${draft.flangeLengthMm}mm (${draft.bendSide})`);
      }
      const args = {
        ...sheet, edge_start_mm: draft.bendLineStartMm, edge_end_mm: draft.bendLineEndMm,
        sweep_angle: dimDeg(draft.curlSweepAngleDeg), symmetric_u_crimp: draft.symmetricUCrimp,
      };
      return structuredPlan("sheet_metal_curl", "solid", {
        command: "add_sheet_metal_curl", args: { ...commandNode, ...args },
      }, { feature: "sheet_metal_curl", ...args }, {
        ...inputs, edge_start: vec3Value(args.edge_start_mm), edge_end: vec3Value(args.edge_end_mm),
        sweep_angle: quantityDeg(draft.curlSweepAngleDeg), symmetric_u_crimp: { type: "bool", value: args.symmetric_u_crimp },
      }, `添加钣金卷边 R=${draft.bendRadiusMm}mm · ${draft.curlSweepAngleDeg}°${draft.symmetricUCrimp ? " (U形压边)" : ""}`);
    }
    default:
      throw new Error(`不支持的特征: ${draft.kind}`);
  }
}
