import { translateStudio } from "../i18n/catalog.ts";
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

type StudioLocale = Parameters<typeof translateStudio>[2];

function translateLabels<Key extends string>(keys: Record<Key, string>, locale: StudioLocale): Record<Key, string> {
  return Object.fromEntries((Object.keys(keys) as Key[]).map((key) => [
    key, keys[key] ? translateStudio(keys[key], undefined, locale) : "",
  ])) as Record<Key, string>;
}

const ENGINEERING_FEATURE_TITLE_KEYS = {
  primitive_sphere: "modeling.feature.sphere", primitive_torus: "modeling.feature.torus", spur_gear: "modeling.feature.spurGear", helical_gear: "modeling.feature.helicalGear",
  keyway_bore: "modeling.feature.keywayBore", helical_spring: "modeling.feature.helicalSpring", split_body: "modeling.feature.splitBody",
} as const;

export function engineeringFeatureTitles(locale?: StudioLocale) {
  return translateLabels(ENGINEERING_FEATURE_TITLE_KEYS, locale);
}

export const ENGINEERING_FEATURE_TITLES = engineeringFeatureTitles("zh-CN");
export type EngineeringFeatureKind = keyof typeof ENGINEERING_FEATURE_TITLE_KEYS;
export function isEngineeringFeatureKind(value: unknown): value is EngineeringFeatureKind {
  return typeof value === "string" && Object.hasOwn(ENGINEERING_FEATURE_TITLE_KEYS, value);
}

const EXTRUDE_DEPTH_LABEL_KEYS: Readonly<Record<ExtrudeDepthSpec["mode"], string>> = {
  blind: "modeling.extrudeDepth.blind", through_all: "modeling.extrudeDepth.throughAll", up_to_next: "modeling.extrudeDepth.upToNext", up_to_face: "modeling.extrudeDepth.upToFace",
};

export function extrudeDepthLabels(locale?: StudioLocale) {
  return translateLabels(EXTRUDE_DEPTH_LABEL_KEYS, locale);
}

const PARAMETRIC_CURVE_FIELD_KEYS = {
  t_param: "modeling.curve.parameterName", t_min: "modeling.curve.parameterStart", t_max: "modeling.curve.parameterEnd",
  x_expr: "modeling.curve.xExpression", y_expr: "modeling.curve.yExpression", z_expr: "modeling.curve.zExpression",
} as const;

export function parametricCurveFields(locale?: StudioLocale) {
  return translateLabels(PARAMETRIC_CURVE_FIELD_KEYS, locale);
}
type Parametric3D = Extract<Curve3DDef, { kind: "parametric" }>;

export function parametricCurveValidationError(curve: Parametric3D, locale?: StudioLocale): string | null {
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(curve.t_param ?? "t")) return translateStudio("modeling.validation.invalidParameterName", undefined, locale);
  if (![curve.t_min, curve.t_max, curve.x_expr, curve.y_expr, curve.z_expr].every((expr) => expr.trim())) return translateStudio("modeling.validation.missingCurveExpressions", undefined, locale);
  return null;
}

const GEAR_FIELDS = {
  module: ["modeling.field.gearModule", "mm", 2], teeth: ["modeling.field.toothCount", "", 24], face_width: ["modeling.field.faceWidth", "mm", 10],
  pressure_angle: ["modeling.field.pressureAngle", "deg", 20], bore_diameter: ["modeling.field.optionalBoreDiameter", "mm", 0],
} as const;

export const ENGINEERING_NUMBER_FIELDS = {
  primitive_sphere: { radius: ["modeling.field.sphereRadius", "mm", 15] },
  primitive_torus: { major_radius: ["modeling.field.majorRadius", "mm", 20], minor_radius: ["modeling.field.minorRadius", "mm", 5] },
  spur_gear: GEAR_FIELDS,
  helical_gear: { ...GEAR_FIELDS, helix_angle: ["modeling.field.helixAngle", "deg", 25] },
  keyway_bore: { shaft_diameter: ["modeling.field.shaftDiameter", "mm", 8], custom_width: ["modeling.field.customWidth", "mm", 4], custom_depth: ["modeling.field.customKeywayDepth", "mm", 2] },
  helical_spring: { wire_diameter: ["modeling.field.wireDiameter", "mm", 2], mean_diameter: ["modeling.field.meanDiameter", "mm", 16], active_coils: ["modeling.field.activeCoils", "", 5], free_length: ["modeling.field.freeLength", "mm", 35] },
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

export function featureDashboardMeta(draft: FeatureDashboardDraft, locale?: StudioLocale): FeatureDashboardMeta {
  const base = localizeDashboardMeta(draft.kind, locale);
  if (!draft.engineeringKind) return base;
  const title = translateStudio(ENGINEERING_FEATURE_TITLE_KEYS[draft.engineeringKind], undefined, locale);
  return { ...base, title, graphOnly: true, supportsApplyContinuous: false, cueEmpty: translateStudio("modeling.dashboard.cue.configure", { title }, locale), cueReady: translateStudio("modeling.dashboard.cue.review", { title }, locale) };
}

const DASHBOARD_META_KEYS: Readonly<Record<FeatureDashboardKind, FeatureDashboardMeta>> = {
  hole: {
    kind: "hole",
    title: "modeling.feature.drill",
    collectorLabel: "modeling.dashboard.collect.holeFace",
    collectorTarget: "face",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.pickHoleFace",
    cueReady: "modeling.dashboard.cue.setHoleDimensions",
  },
  fillet: {
    kind: "fillet",
    title: "modeling.feature.fillet",
    collectorLabel: "modeling.dashboard.collect.filletEdges",
    collectorTarget: "edge",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.pickEdges",
    cueReady: "modeling.dashboard.cue.setFilletRadius",
  },
  chamfer: {
    kind: "chamfer",
    title: "modeling.feature.chamfer",
    collectorLabel: "modeling.dashboard.collect.chamferEdges",
    collectorTarget: "edge",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.pickEdges",
    cueReady: "modeling.dashboard.cue.setChamferDistance",
  },
  primitive_box: {
    kind: "primitive_box",
    title: "modeling.feature.box",
    collectorLabel: "modeling.dashboard.collect.placement",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.enterBoxDimensions",
    cueReady: "modeling.dashboard.cue.confirmBox",
  },
  primitive_cylinder: {
    kind: "primitive_cylinder",
    title: "modeling.feature.cylinder",
    collectorLabel: "modeling.dashboard.collect.placement",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.enterCylinderDimensions",
    cueReady: "modeling.dashboard.cue.confirmCylinder",
  },
  extrude: {
    kind: "extrude",
    title: "modeling.feature.extrude",
    collectorLabel: "modeling.dashboard.collect.extrudeProfile",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.selectClosedSketch",
    cueReady: "modeling.dashboard.cue.setExtrude",
  },
  revolve: {
    kind: "revolve",
    title: "modeling.feature.rotation",
    collectorLabel: "modeling.dashboard.collect.revolveProfile",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.selectClosedSketch",
    cueReady: "modeling.dashboard.cue.setRevolve",
  },
  sweep: {
    kind: "sweep",
    title: "modeling.feature.sweep",
    collectorLabel: "modeling.dashboard.collect.sweepProfileAndPath",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "modeling.dashboard.cue.selectSweep",
    cueReady: "modeling.dashboard.cue.confirmSweep",
  },
  loft: {
    kind: "loft",
    title: "modeling.feature.loft",
    collectorLabel: "modeling.dashboard.collect.orderedSections",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "modeling.dashboard.cue.selectLoftSections",
    cueReady: "modeling.dashboard.cue.confirmLoft",
  },
  datum_point: {
    kind: "datum_point",
    title: "modeling.feature.datumPoint",
    collectorLabel: "modeling.field.parentFrame",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "modeling.dashboard.cue.enterDatumPoint",
    cueReady: "modeling.dashboard.cue.confirmDatumPoint",
  },
  datum_frame: {
    kind: "datum_frame",
    title: "modeling.feature.datumFrame",
    collectorLabel: "modeling.field.parentFrame",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "modeling.dashboard.cue.enterDatumFrame",
    cueReady: "modeling.dashboard.cue.confirmDatumFrame",
  },
  datum_plane: {
    kind: "datum_plane",
    title: "modeling.feature.referencePlane",
    collectorLabel: "modeling.dashboard.collect.planeDefinition",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "modeling.dashboard.cue.selectPlaneDefinition",
    cueReady: "modeling.dashboard.cue.confirmPlaneDefinition",
  },
  curve_3d: {
    kind: "curve_3d",
    title: "modeling.feature.curve3d",
    collectorLabel: "modeling.dashboard.collect.controlPoints",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "modeling.dashboard.cue.selectCurvePoints",
    cueReady: "modeling.dashboard.cue.confirmCurve",
  },
  transform_solid: {
    kind: "transform_solid",
    title: "modeling.feature.moveBody",
    collectorLabel: "modeling.dashboard.collect.targetBody",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    graphOnly: true,
    cueEmpty: "modeling.dashboard.cue.selectTransform",
    cueReady: "modeling.dashboard.cue.confirmTransform",
  },
  shell: {
    kind: "shell",
    title: "modeling.feature.shell",
    collectorLabel: "modeling.dashboard.collect.shellOpening",
    collectorTarget: "face",
    allowsMultipleRefs: true,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.pickShellFace",
    cueReady: "modeling.dashboard.cue.setShellThickness",
  },
  draft: {
    kind: "draft",
    title: "modeling.feature.draft",
    collectorLabel: "modeling.dashboard.collect.draftFaces",
    collectorTarget: "face",
    allowsMultipleRefs: true,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.pickDraftFaces",
    cueReady: "modeling.dashboard.cue.setDraft",
  },
  pattern: {
    kind: "pattern",
    title: "modeling.feature.pattern",
    collectorLabel: "modeling.dashboard.collect.patternObjects",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.setPattern",
    cueReady: "modeling.dashboard.cue.confirmPattern",
  },
  mirror: {
    kind: "mirror",
    title: "modeling.feature.mirror",
    collectorLabel: "modeling.dashboard.collect.mirrorObjects",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.selectMirrorPlane",
    cueReady: "modeling.dashboard.cue.confirmMirror",
  },
  boolean: {
    kind: "boolean",
    title: "modeling.feature.boolean",
    collectorLabel: "modeling.dashboard.collect.booleanParts",
    collectorTarget: "none",
    allowsMultipleRefs: true,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.selectBoolean",
    cueReady: "modeling.dashboard.cue.confirmBoolean",
  },
  direct_edit: {
    kind: "direct_edit",
    title: "modeling.feature.adjustFace",
    collectorLabel: "modeling.dashboard.collect.adjustFace",
    collectorTarget: "face",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.pickEditableFace",
    cueReady: "modeling.dashboard.cue.setFaceDistance",
  },
  mate: {
    kind: "mate",
    title: "modeling.feature.assemblyMate",
    collectorLabel: "modeling.dashboard.collect.mateReferences",
    collectorTarget: "any",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.pickMateFaces",
    cueReady: "modeling.dashboard.cue.setMate",
  },
  tag_topology: {
    kind: "tag_topology",
    title: "modeling.feature.tagFace",
    collectorLabel: "modeling.dashboard.collect.tagFace",
    collectorTarget: "face",
    allowsMultipleRefs: true,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.pickTagFace",
    cueReady: "modeling.dashboard.cue.enterFaceTag",
  },
  design_assertion: {
    kind: "design_assertion",
    title: "modeling.feature.addDesignRule",
    collectorLabel: "modeling.dashboard.collect.ruleScope",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.selectAssertion",
    cueReady: "modeling.dashboard.cue.confirmAssertion",
  },
  sketch: {
    kind: "sketch",
    title: "modeling.feature.sketch2d",
    collectorLabel: "modeling.dashboard.collect.sketchPlane",
    collectorTarget: "face",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.startSketch",
    cueReady: "modeling.dashboard.cue.finishSketch",
  },
  sheet_metal_base_flange: {
    kind: "sheet_metal_base_flange",
    title: "modeling.feature.baseFlange",
    collectorLabel: "modeling.dashboard.collect.flangeProfile",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: false,
    cueEmpty: "modeling.dashboard.cue.selectClosedSketch",
    cueReady: "modeling.dashboard.cue.setBaseFlange",
  },
  sheet_metal_edge_flange: {
    kind: "sheet_metal_edge_flange",
    title: "modeling.feature.edgeFlange",
    collectorLabel: "modeling.dashboard.collect.bendEdge",
    collectorTarget: "edge",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.pickFlangeEdge",
    cueReady: "modeling.dashboard.cue.confirmEdgeFlange",
  },
  sheet_metal_curl: {
    kind: "sheet_metal_curl",
    title: "modeling.feature.curl",
    collectorLabel: "modeling.dashboard.collect.curlEdge",
    collectorTarget: "none",
    allowsMultipleRefs: false,
    supportsApplyContinuous: true,
    cueEmpty: "modeling.dashboard.cue.selectCurlBody",
    cueReady: "modeling.dashboard.cue.confirmCurl",
  },
};

function localizeDashboardMeta(kind: FeatureDashboardKind, locale?: StudioLocale): FeatureDashboardMeta {
  const { title, collectorLabel, cueEmpty, cueReady, ...meta } = DASHBOARD_META_KEYS[kind];
  return { ...meta, ...translateLabels({ title, collectorLabel, cueEmpty, cueReady }, locale) };
}

export const FEATURE_DASHBOARD_META = Object.defineProperties(
  {} as Readonly<Record<FeatureDashboardKind, FeatureDashboardMeta>>,
  Object.fromEntries((Object.keys(DASHBOARD_META_KEYS) as FeatureDashboardKind[]).map((kind) => [
    kind, { enumerable: true, get: () => localizeDashboardMeta(kind) },
  ])),
);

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
    readonly locale?: StudioLocale;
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
    featureName: defaultFeatureName(kind, options?.holeMode, options?.locale),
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

function defaultFeatureName(kind: FeatureDashboardKind | EngineeringFeatureKind, holeMode?: FeatureDashboardDraft["holeMode"], locale?: StudioLocale): string {
  if (isEngineeringFeatureKind(kind)) return translateStudio(ENGINEERING_FEATURE_TITLE_KEYS[kind], undefined, locale);
  switch (kind) {
    case "hole":
      return holeMode === "counterbore" ? translateStudio("modeling.featureName.counterbore", undefined, locale) : holeMode === "standard" ? translateStudio("modeling.featureName.isoHole", undefined, locale) : translateStudio("modeling.feature.throughHole", undefined, locale);
    case "fillet":
      return translateStudio("modeling.featureName.edgeFillet", undefined, locale);
    case "chamfer":
      return translateStudio("modeling.featureName.edgeChamfer", undefined, locale);
    case "primitive_box":
      return translateStudio("modeling.featureName.baseBox", undefined, locale);
    case "primitive_cylinder":
      return translateStudio("modeling.featureName.baseCylinder", undefined, locale);
    case "extrude":
      return translateStudio("modeling.featureName.extrude", undefined, locale);
    case "revolve":
      return translateStudio("modeling.featureName.revolve", undefined, locale);
    case "sweep":
    case "loft":
    case "datum_point":
    case "datum_frame":
    case "datum_plane":
    case "curve_3d":
    case "transform_solid":
      return translateStudio(DASHBOARD_META_KEYS[kind].title, undefined, locale);
    case "shell":
      return translateStudio("modeling.featureName.shell", undefined, locale);
    case "draft":
      return translateStudio("modeling.featureName.draft", undefined, locale);
    case "pattern":
      return translateStudio("modeling.featureName.pattern", undefined, locale);
    case "mirror":
      return translateStudio("modeling.featureName.mirror", undefined, locale);
    case "boolean":
      return translateStudio("modeling.feature.boolean", undefined, locale);
    case "direct_edit":
      return translateStudio("modeling.featureName.faceEdit", undefined, locale);
    case "mate":
      return translateStudio("modeling.feature.assemblyMate", undefined, locale);
    case "tag_topology":
      return translateStudio("modeling.featureName.topologyTag", undefined, locale);
    case "design_assertion":
      return translateStudio("modeling.featureName.designAssertion", undefined, locale);
    case "sketch":
      return translateStudio("modeling.featureName.sketch", undefined, locale);
    case "sheet_metal_base_flange":
      return translateStudio("modeling.featureName.baseFlange", undefined, locale);
    case "sheet_metal_edge_flange":
      return translateStudio("modeling.featureName.edgeFlange", undefined, locale);
    case "sheet_metal_curl":
      return translateStudio("modeling.featureName.curl", undefined, locale);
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

export function engineeringNumberFields(kind: EngineeringFeatureKind, locale?: StudioLocale): readonly [EngineeringNumberField, EngineeringField][] {
  return (Object.entries(ENGINEERING_NUMBER_FIELDS[kind]) as [EngineeringNumberField, EngineeringField][])
    .map(([field, [key, unit, defaultValue]]) => [field, [translateStudio(key, undefined, locale), unit, defaultValue]]);
}

function engineeringValidationError(draft: FeatureDashboardDraft, kind: EngineeringFeatureKind, locale?: StudioLocale): string | null {
  const values = Object.fromEntries(engineeringNumberFields(kind, locale).map(([field, [label, , fallback]]) => [field, {
    label, value: draft.engineeringValues?.[field] ?? fallback,
  }]));
  for (const [field, { label, value }] of Object.entries(values)) {
    if (kind === "keyway_bore" && field.startsWith("custom_") && !draft.engineeringCustomKeyway) continue;
    const valid = Number.isFinite(value) && (field === "bore_diameter" ? value >= 0
      : field === "helix_angle" ? Math.abs(value) > 0 && Math.abs(value) < 90
      : field === "teeth" ? Number.isInteger(value) && value >= 3 : value > 0);
    if (!valid) return translateStudio("modeling.validation.outOfRange", { label }, locale);
  }
  if (kind === "primitive_torus" && values.major_radius.value <= values.minor_radius.value) return translateStudio("modeling.validation.torusRadii", undefined, locale);
  if (kind === "helical_spring" && values.mean_diameter.value <= values.wire_diameter.value) return translateStudio("modeling.validation.springDiameters", undefined, locale);
  if (kind === "keyway_bore" && draft.holeDepthKind === "blind" && !(Number.isFinite(draft.depthMm) && draft.depthMm > 0)) return translateStudio("modeling.validation.positiveHoleDepth", undefined, locale);
  if ((kind === "spur_gear" || kind === "helical_gear") && draft.engineeringKeyway && !values.bore_diameter.value) return translateStudio("modeling.validation.gearKeywayNeedsBore", undefined, locale);
  return draft.positionMm.every(Number.isFinite) ? null : translateStudio("modeling.validation.finiteOrigin", undefined, locale);
}

export function featureDashboardValidationError(
  draft: FeatureDashboardDraft,
  graph?: CanonicalGraph | null,
  locale?: StudioLocale,
): string | null {
  if (draft.kind === "design_assertion" && (draft.assertionRule === "custom" || draft.assertionRule === "boolean_condition") && !draft.assertionExpr.trim()) {
    return translateStudio("modeling.validation.missingAssertion", undefined, locale);
  }
  const customAssertion = draft.kind === "design_assertion"
    && (draft.assertionRule === "custom" || draft.assertionRule === "boolean_condition");
  const usesPlaneSource = (draft.kind === "sketch" && draft.references.length === 0)
    || draft.kind === "mirror" || draft.kind === "draft" || (draft.engineeringKind === "split_body" && draft.splitToolMode !== "solid");
  if (draft.engineeringKind) {
    const error = engineeringValidationError(draft, draft.engineeringKind, locale);
    if (error) return error;
  }
  if (usesPlaneSource && !Number.isFinite(draft.planeOffsetMm)) return translateStudio("modeling.validation.finitePlaneOffset", undefined, locale);
  // Standalone plan builders can serialize geometry or a rule before a document exists.
  if (graph === null) {
    if ((draft.kind === "sketch" && (!usesPlaneSource || draft.planeSourceMode === "datum"))
        || (draft.kind === "primitive_box" && !featureDashboardTargetType(draft))
        || draft.kind === "primitive_cylinder" || customAssertion) return null;
    return translateStudio("modeling.validation.noSessionGraph", undefined, locale);
  }
  if (graph === undefined && !draft.graphAvailable) return translateStudio("modeling.validation.noSessionGraph", undefined, locale);
  const hasRef = (id: string, type: DashboardReferenceType): boolean => {
    if (!id) return false;
    if (graph === undefined) return draft.graphReferences.some((ref) => ref.id === id && ref.type === type);
    return matchesGraphReference(graph.nodes[id], type);
  };
  const targetType = featureDashboardTargetType(draft);
  const target = targetSolidId(draft, graph);
  if (targetType && (!customAssertion || target) && !hasRef(target, targetType)) {
    return targetType === "sheet_metal" ? translateStudio("modeling.validation.sheetMetalBody", undefined, locale) : translateStudio("modeling.validation.targetBody", undefined, locale);
  }
  if (usesPlaneSource) {
    if (draft.planeSourceMode === "frame_ref" && !hasRef(draft.planeSourceFrameId, "frame")) {
      return translateStudio("modeling.validation.referenceFrame", undefined, locale);
    }
    if (draft.planeSourceMode === "plane_ref" && !hasRef(draft.planeSourcePlaneId, "plane")) {
      return translateStudio("modeling.validation.referencePlane", undefined, locale);
    }
  }
  if (draft.engineeringKind === "split_body" && draft.splitToolMode === "solid"
      && (!hasRef(draft.booleanToolNodeId, "solid") || draft.booleanToolNodeId === target)) {
    return translateStudio("modeling.validation.differentTool", undefined, locale);
  }
  switch (draft.kind) {
    case "hole":
      return draft.holeOriginMm.every(Number.isFinite) && draft.holeAxis.every(Number.isFinite) && Math.hypot(...draft.holeAxis) > 0
        ? null : translateStudio("modeling.validation.holeOriginAndAxis", undefined, locale);
    case "draft":
    case "direct_edit":
    case "tag_topology":
      return draft.references.length ? null : translateStudio("modeling.validation.pickTargetFace", undefined, locale);
    case "fillet":
      if (draft.filletEndRadiusMm !== undefined && !(Number.isFinite(draft.filletEndRadiusMm) && draft.filletEndRadiusMm > 0)) {
        return translateStudio("modeling.validation.positiveEndRadius", undefined, locale);
      }
      return draft.references.length ? null : translateStudio("modeling.validation.pickEdge", undefined, locale);
    case "chamfer":
      return draft.references.length ? null : translateStudio("modeling.validation.pickEdge", undefined, locale);
    case "extrude":
      if (!hasRef(draft.sketchNodeId, "sketch")) return translateStudio("modeling.validation.sketch2d", undefined, locale);
      if (!draft.extrudeDepthMode || draft.extrudeDepthMode === "blind") {
        return Number.isFinite(draft.heightMm) && draft.heightMm > 0 ? null : translateStudio("modeling.validation.positiveExtrudeDistance", undefined, locale);
      }
      if (draft.bodyOp === "new_body") return translateStudio("modeling.validation.extrudeNeedsTarget", undefined, locale);
      return draft.extrudeDepthMode === "up_to_face" && !draft.extrudeEndFace?.trim() ? translateStudio("modeling.validation.missingEndFace", undefined, locale) : null;
    case "sheet_metal_base_flange":
      return hasRef(draft.sketchNodeId, "sketch") ? null : translateStudio("modeling.validation.sketch2d", undefined, locale);
    case "revolve":
      if (!hasRef(draft.sketchNodeId, "sketch")) return translateStudio("modeling.validation.sketch2d", undefined, locale);
      if (draft.revolveAxisFrameId && !hasRef(draft.revolveAxisFrameId, "frame")) {
        return translateStudio("modeling.validation.revolveFrame", undefined, locale);
      }
      if (draft.revolveAxisPointId && !hasRef(draft.revolveAxisPointId, "point3")) {
        return translateStudio("modeling.validation.revolvePoint", undefined, locale);
      }
      return null;
    case "boolean": {
      const tools = booleanToolIds(draft, (id) => hasRef(id, "solid"));
      return tools.length > 0 && tools.every((id) => id !== target && hasRef(id, "solid"))
        ? null : translateStudio("modeling.validation.differentBooleanTool", undefined, locale);
    }
    case "mate":
      if (!hasRef(draft.mateLeftNodeId, "component") || !hasRef(draft.mateRightNodeId, "component")
          || draft.mateLeftNodeId === draft.mateRightNodeId) return translateStudio("modeling.validation.differentMateParts", undefined, locale);
      return draft.references.length === 2 ? null : translateStudio("modeling.validation.pickMateReferences", undefined, locale);
    case "sheet_metal_edge_flange":
    case "sheet_metal_curl":
      if (![draft.bendLineStartMm, draft.bendLineEndMm, draft.sheetNormal, draft.outwardDirection]
          .every((vector) => vector.every(Number.isFinite))) return translateStudio("modeling.validation.finiteBendEdge", undefined, locale);
      if (draft.bendLineStartMm.every((coord, i) => coord === draft.bendLineEndMm[i])
          || Math.hypot(...draft.sheetNormal) === 0 || Math.hypot(...draft.outwardDirection) === 0) {
        return translateStudio("modeling.validation.nonzeroBendEdge", undefined, locale);
      }
      return null;
    case "design_assertion":
      if (draft.assertionRule === "volume_bounds" && !(
        Number.isFinite(draft.minVolumeMm3) && Number.isFinite(draft.maxVolumeMm3)
        && draft.minVolumeMm3 >= 0 && draft.minVolumeMm3 <= draft.maxVolumeMm3
      )) return translateStudio("modeling.validation.volumeBounds", undefined, locale);
      return null;
    case "sweep":
      if (!hasRef(draft.sweepProfileId, "sketch")) return translateStudio("modeling.validation.sweepProfile", undefined, locale);
      if (!Number.isFinite(draft.sweepTwistDeg)) return translateStudio("modeling.validation.finiteTwist", undefined, locale);
      if (!Number.isFinite(draft.sweepEndScale) || draft.sweepEndScale <= 0) return translateStudio("modeling.validation.positiveEndScale", undefined, locale);
      if (draft.sweepPathMode === "polyline") {
        return sweepPolyline(draft.sweepPathText) ? null : translateStudio("modeling.validation.sweepPathPoints", undefined, locale);
      }
      if (draft.sweepPathMode === "curve_3d") {
        return hasRef(draft.sweepPathCurveId, "curve_3d") ? null : translateStudio("modeling.validation.sweepPathCurve", undefined, locale);
      }
      return hasRef(draft.sweepPathSketchId, "sketch") && draft.sweepPathSketchId !== draft.sweepProfileId
        ? null : translateStudio("modeling.validation.sweepPathSketch", undefined, locale);
    case "loft": {
      if (draft.loftSectionIds.length < 2
          || new Set(draft.loftSectionIds).size !== draft.loftSectionIds.length
          || !draft.loftSectionIds.every((id) => hasRef(id, "sketch"))) {
        return translateStudio("modeling.validation.loftSections", undefined, locale);
      }
      if (new Set(draft.loftGuideIds).size !== draft.loftGuideIds.length
          || !draft.loftGuideIds.every((id) => hasRef(id, "curve_3d") || hasRef(id, "sketch"))) {
        return translateStudio("modeling.validation.distinctLoftGuides", undefined, locale);
      }
      const sectionSet = new Set(draft.loftSectionIds);
      if (draft.loftGuideIds.some((id) => sectionSet.has(id))) {
        return translateStudio("modeling.validation.loftGuideNotSection", undefined, locale);
      }
      return null;
    }
    case "pattern":
      if (draft.patternFrameId && !hasRef(draft.patternFrameId, "frame")) {
        return translateStudio("modeling.validation.patternFrame", undefined, locale);
      }
      if (draft.patternType === "polar" && draft.patternAxisPointId && !hasRef(draft.patternAxisPointId, "point3")) {
        return translateStudio("modeling.validation.patternPoint", undefined, locale);
      }
      return null;
    case "datum_point":
      if (draft.parentFrameId && !hasRef(draft.parentFrameId, "frame")) return translateStudio("modeling.validation.parentFrame", undefined, locale);
      return draft.positionMm.every(Number.isFinite) ? null : translateStudio("modeling.validation.finiteCoordinates", undefined, locale);
    case "datum_frame":
      if (draft.parentFrameId && !hasRef(draft.parentFrameId, "frame")) return translateStudio("modeling.validation.parentFrame", undefined, locale);
      if (draft.datumFrameMode === "three_point_refs") {
        return draft.datumFramePointIds.length === 3
          && new Set(draft.datumFramePointIds).size === 3
          && draft.datumFramePointIds.every((id) => hasRef(id, "point3"))
          ? null : translateStudio("modeling.validation.threeDatumPoints", undefined, locale);
      }
      if (draft.datumFrameMode === "on_curve") {
        if (!hasRef(draft.datumFrameCurveId, "curve_3d")) return translateStudio("modeling.validation.curve3d", undefined, locale);
        if (!Number.isFinite(draft.datumFrameCurveParam) || draft.datumFrameCurveParam < 0 || draft.datumFrameCurveParam > 1) {
          return translateStudio("modeling.validation.curveParameterRange", undefined, locale);
        }
        if (draft.datumFrameUpHintEnabled) {
          const [ux, uy, uz] = draft.datumFrameUpHint;
          if (![ux, uy, uz].every(Number.isFinite) || Math.hypot(ux, uy, uz) <= 1e-6) {
            return translateStudio("modeling.validation.upDirection", undefined, locale);
          }
        }
        return null;
      }
      if (!draft.positionMm.every(Number.isFinite)) return translateStudio("modeling.validation.finiteCoordinates", undefined, locale);
      return draft.rotationDeg.every(Number.isFinite) ? null : translateStudio("modeling.validation.finiteRotation", undefined, locale);
    case "datum_plane":
      if (draft.datumPlaneMode === "from_frame") {
        if (!hasRef(draft.datumPlaneSourceFrameId, "frame")) return translateStudio("modeling.validation.referenceFrame", undefined, locale);
        return Number.isFinite(draft.datumPlaneOffsetMm) ? null : translateStudio("modeling.validation.finitePlaneOffset", undefined, locale);
      }
      if (draft.datumPlaneMode === "offset_datum") {
        return Number.isFinite(draft.datumPlaneOffsetMm) ? null : translateStudio("modeling.validation.finitePlaneOffset", undefined, locale);
      }
      if (draft.datumPlaneMode === "through_three_points") {
        return draft.datumPlanePointIds.length === 3
          && new Set(draft.datumPlanePointIds).size === 3
          && draft.datumPlanePointIds.every((id) => hasRef(id, "point3"))
          ? null : translateStudio("modeling.validation.threeDatumPoints", undefined, locale);
      }
      if (!hasRef(draft.datumPlaneCurveId, "curve_3d")) return translateStudio("modeling.validation.curve3d", undefined, locale);
      return Number.isFinite(draft.datumPlaneCurveParam) && draft.datumPlaneCurveParam >= 0 && draft.datumPlaneCurveParam <= 1
        ? null : translateStudio("modeling.validation.curveParameterRange", undefined, locale);
    case "curve_3d": {
      if (draft.parentFrameId && !hasRef(draft.parentFrameId, "frame")) return translateStudio("modeling.validation.parentFrame", undefined, locale);
      if (draft.curveKind === "helix") {
        if (!Number.isFinite(draft.curveHelixRadiusMm) || draft.curveHelixRadiusMm <= 0) return translateStudio("modeling.validation.positiveHelixRadius", undefined, locale);
        if (!Number.isFinite(draft.curveHelixPitchMm) || draft.curveHelixPitchMm <= 0) return translateStudio("modeling.validation.positivePitch", undefined, locale);
        if (!Number.isFinite(draft.curveHelixTurns) || draft.curveHelixTurns <= 0) return translateStudio("modeling.validation.positiveTurns", undefined, locale);
        return draft.curveHelixOriginMm.every(Number.isFinite) ? null : translateStudio("modeling.validation.finiteHelixOrigin", undefined, locale);
      }
      if (draft.curveKind === "parametric") return parametricCurveValidationError(draft.parametricCurve ?? DEFAULT_PARAMETRIC_CURVE, locale);
      const minPoints = draft.curveClosed ? 3 : 2;
      if (draft.curvePointIds.length < minPoints || !draft.curvePointIds.every((id) => hasRef(id, "point3"))) {
        return translateStudio("modeling.validation.minimumDatumPoints", { count: minPoints }, locale);
      }
      if (draft.curveKind === "spline_interpolate") {
        if (draft.curveStartTangentEnabled) {
          const [sx, sy, sz] = draft.curveStartTangent;
          if (![sx, sy, sz].every(Number.isFinite) || Math.hypot(sx, sy, sz) <= 1e-6) {
            return translateStudio("modeling.validation.startTangent", undefined, locale);
          }
        }
        if (draft.curveEndTangentEnabled) {
          const [ex, ey, ez] = draft.curveEndTangent;
          if (![ex, ey, ez].every(Number.isFinite) || Math.hypot(ex, ey, ez) <= 1e-6) {
            return translateStudio("modeling.validation.endTangent", undefined, locale);
          }
        }
      }
      return null;
    }
    case "transform_solid":
      if (!hasRef(draft.transformSolidId, "solid")) return translateStudio("modeling.validation.targetBody", undefined, locale);
      if (draft.transformMode === "frame_to_frame") {
        if (draft.transformFromFrameId && !hasRef(draft.transformFromFrameId, "frame")) return translateStudio("modeling.validation.sourceFrame", undefined, locale);
        return hasRef(draft.transformToFrameId, "frame") && draft.transformToFrameId !== draft.transformFromFrameId
          ? null : translateStudio("modeling.validation.distinctTargetFrame", undefined, locale);
      }
      return draft.positionMm.every(Number.isFinite) && draft.rotationDeg.every(Number.isFinite)
        ? null : translateStudio("modeling.validation.finiteTransform", undefined, locale);
    default:
      return null;
  }
}

/** Build live NX-style Cue Line guidance text for the active Feature Dashboard. */
export function buildFeatureCueText(draft: FeatureDashboardDraft, locale?: StudioLocale): string {
  const meta = featureDashboardMeta(draft, locale);
  if (draft.kind === "sketch") {
    const dof = estimateSketchDof(draft.sketchEntities, draft.sketchConstraints, locale);
    const planeLabel = draft.references[0]
      ? translateStudio("modeling.reference.face", { id: draft.references[0] }, locale)
      : draft.planeSourceMode === "frame_ref"
        ? translateStudio("modeling.reference.frame", { id: draft.planeSourceFrameId || translateStudio("modeling.reference.unselected", undefined, locale) }, locale)
        : draft.planeSourceMode === "plane_ref"
          ? translateStudio("modeling.reference.plane", { id: draft.planeSourcePlaneId || translateStudio("modeling.reference.unselected", undefined, locale) }, locale)
          : translateStudio("modeling.reference.datumPlane", { plane: draft.datumPlane.toUpperCase() }, locale);
    return translateStudio("modeling.dashboard.cue.sketch", { plane: planeLabel, entities: draft.sketchEntities.length, constraints: draft.sketchConstraints.length, dof: dof.label }, locale);
  }
  const validationError = featureDashboardValidationError(draft, undefined, locale);
  if (validationError) return validationError;
  if (meta.collectorTarget === "none") {
    return meta.cueReady;
  }
  if (draft.references.length === 0) {
    return meta.cueEmpty;
  }
  const refSummary = draft.references.length === 1
    ? draft.references[0]
    : translateStudio("modeling.dashboard.cue.references", { first: draft.references[0], count: draft.references.length }, locale);
  return translateStudio("modeling.dashboard.cue.collected", { title: meta.title, references: refSummary, cue: meta.cueReady }, locale);
}

export interface SketchDofSummary {
  readonly degreesOfFreedom: number;
  readonly status: "under" | "fully" | "over";
  readonly label: string;
}

export function estimateSketchDof(
  entities: readonly SketchEntity2D[],
  constraints: readonly SketchConstraint2D[],
  locale?: StudioLocale,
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
    return { degreesOfFreedom: 0, status: "under", label: translateStudio("modeling.sketch.dof.empty", undefined, locale) };
  }
  if (dof > 0) {
    return { degreesOfFreedom: dof, status: "under", label: translateStudio("modeling.sketch.dof.under", { dof }, locale) };
  }
  if (dof === 0) {
    return { degreesOfFreedom: 0, status: "fully", label: translateStudio("modeling.sketch.dof.fully", undefined, locale) };
  }
  return { degreesOfFreedom: dof, status: "over", label: translateStudio("modeling.sketch.dof.over", { dof }, locale) };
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
  locale?: StudioLocale,
): {
  readonly plane: SketchPlaneSpec;
  readonly inputs: Readonly<Record<string, IrValue>>;
  readonly label: string;
} {
  if (allowFaceRef && draft.references[0]) {
    return {
      plane: { kind: "face_ref", face: draft.references[0] },
      inputs: {},
      label: translateStudio("modeling.reference.face", { id: draft.references[0] }, locale),
    };
  }
  const offset = literalSketchMm(draft.planeOffsetMm);
  if (draft.planeSourceMode === "frame_ref") {
    return {
      plane: { kind: "frame_ref", frame: draft.planeSourceFrameId, ...(offset ? { offset } : {}) },
      inputs: { plane_frame: nodeRefValue(draft.planeSourceFrameId) },
      label: translateStudio("modeling.reference.frame", { id: draft.planeSourceFrameId }, locale),
    };
  }
  if (draft.planeSourceMode === "plane_ref") {
    return {
      plane: { kind: "plane_ref", plane: draft.planeSourcePlaneId, ...(offset ? { offset } : {}) },
      inputs: { plane_ref: nodeRefValue(draft.planeSourcePlaneId) },
      label: translateStudio("modeling.reference.plane", { id: draft.planeSourcePlaneId }, locale),
    };
  }
  return {
    plane: { kind: "datum", plane: draft.datumPlane, ...(offset ? { offset } : {}) },
    inputs: {},
    label: translateStudio("modeling.reference.axisPlane", { plane: draft.datumPlane.toUpperCase() }, locale),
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
  locale?: StudioLocale,
): FeatureExecutionPlan {
  const validationError = featureDashboardValidationError(draft, graphIr, locale);
  if (validationError) throw new Error(validationError);
  const solidId = targetSolidId(draft, graphIr);
  const primaryRef = draft.references[0];
  const featureKind = draft.engineeringKind ?? draft.kind;
  const nodeId = uniqueNodeId(graphIr, featureKind);
  const name = draft.featureName.trim() || defaultFeatureName(featureKind, draft.holeMode, locale);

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
      { feature: kind, ...args }, inputs, translateStudio("modeling.summary.createNamed", { feature: translateStudio(ENGINEERING_FEATURE_TITLE_KEYS[kind], undefined, locale), name }, locale));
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
        const { plane, inputs } = resolveFeaturePlane(draft, false, locale);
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
      }, translateStudio("modeling.summary.createSweep", { name }, locale));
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
      }, translateStudio("modeling.summary.createLoft", { name }, locale));
    }
    case "datum_point": {
      const point = { position_mm: draft.positionMm, ...parentFrame };
      return structuredPlan("datum_point", "point3", {
        command: "create_datum_point",
        args: { node_id: nodeId, name, ...point },
      }, { feature: "datum_point", ...point }, parentInputs, translateStudio("modeling.summary.createDatumPoint", { name }, locale));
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
      }, { feature: "datum_frame", ...frame }, inputs, translateStudio("modeling.summary.createDatumFrame", { name }, locale));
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
      }, { feature: "datum_plane", definition }, inputs, translateStudio("modeling.summary.createReferencePlane", { name }, locale));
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
      }, { feature: "curve_3d", definition, ...parentFrame }, inputs, translateStudio("modeling.summary.createCurve3d", { name }, locale));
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
      }, translateStudio("modeling.summary.moveBody", { name }, locale));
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
      }, translateStudio("modeling.summary.createNamed", { feature: hole === "standard" ? translateStudio("modeling.summary.standardHole", { designation: draft.holeDesignation }, locale) : translateStudio("modeling.feature.hole", undefined, locale), name }, locale));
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
      }, translateStudio("modeling.summary.createFillet", { name }, locale));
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
      }, translateStudio("modeling.summary.createChamfer", { name }, locale));
    }
    case "shell": {
      const args = { solid: solidId, open_faces: draft.references, thickness: dimMm(draft.thicknessMm), inward: draft.inward };
      return structuredPlan("shell", "solid", {
        command: "shell_solid", args: { ...commandNode, ...args },
      }, { feature: "shell", ...args }, {
        ...solidInputs, open_faces: topologyRefs(args.open_faces), thickness: quantityMm(draft.thicknessMm),
      }, translateStudio("modeling.summary.createShell", { name }, locale));
    }
    case "mirror": {
      const { plane, inputs: planeInputs } = resolveFeaturePlane(draft, false, locale);
      const args = { solid: solidId, plane, keep_original: draft.keepOriginal };
      return structuredPlan("mirror", "solid", {
        command: "mirror_feature", args: { ...commandNode, ...args },
      }, { feature: "mirror", ...args }, { ...solidInputs, ...planeInputs }, translateStudio("modeling.summary.createMirror", { name }, locale));
    }
    case "primitive_box": {
      const args = { width: dimMm(draft.widthMm), depth: dimMm(draft.lengthMm), height: dimMm(draft.heightMm) };
      return structuredPlan("primitive_box", "solid", {
        command: "create_primitive_box", args: { ...commandNode, ...args },
      }, { feature: "primitive_box", ...args }, {
        width: quantityMm(draft.widthMm), depth: quantityMm(draft.lengthMm), height: quantityMm(draft.heightMm),
      }, translateStudio("modeling.summary.createBox", { width: draft.widthMm, length: draft.lengthMm, height: draft.heightMm }, locale));
    }
    case "primitive_cylinder": {
      // The graph port accepts diameter; this Rust FeatureSpec and command require radius.
      const args = { radius: dimMm(draft.diameterMm / 2), height: dimMm(draft.heightMm) };
      return structuredPlan("primitive_cylinder", "solid", {
        command: "create_primitive_cylinder", args: { ...commandNode, ...args },
      }, { feature: "primitive_cylinder", ...args }, {
        diameter: quantityMm(draft.diameterMm), height: quantityMm(draft.heightMm),
      }, translateStudio("modeling.summary.createCylinder", { diameter: draft.diameterMm, height: draft.heightMm }, locale));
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
        }, translateStudio("modeling.summary.extrude", { depth: mode && mode !== "blind" ? translateStudio(EXTRUDE_DEPTH_LABEL_KEYS[mode], undefined, locale) : `${draft.heightMm}mm`, operation: draft.bodyOp }, locale));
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
      }, translateStudio("modeling.summary.revolve", { angle: draft.angleDeg, operation: draft.bodyOp }, locale));
    }
    case "draft": {
      const { plane, inputs: planeInputs } = resolveFeaturePlane(draft, false, locale);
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
      }, translateStudio("modeling.summary.createDraft", { name }, locale));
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
      }, translateStudio("modeling.summary.createPattern", { type: pattern === "polar" ? translateStudio("modeling.summary.circular", undefined, locale) : translateStudio("modeling.summary.linear", undefined, locale), name }, locale));
    }
    case "boolean": {
      const tools = booleanToolIds(draft, (id) => matchesGraphReference(graphIr?.nodes[id], "solid"));
      const args = { op: draft.booleanOp, target: solidId, tools };
      return structuredPlan(`boolean_${draft.booleanOp}`, "solid", {
        command: "boolean_solids", args: { ...commandNode, ...args },
      }, { feature: "boolean", ...args }, {
        target: nodeRefValue(solidId), tools: nodeRefs(tools),
      }, translateStudio("modeling.summary.boolean", { operation: draft.booleanOp }, locale));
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
      }, translateStudio("modeling.summary.editFace", { id: primaryRef }, locale));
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
      }, translateStudio("modeling.summary.mate", { kind: draft.mateKind, left: args.left_ref, right: args.right_ref }, locale));
    }
    case "tag_topology": {
      const args = { solid: solidId, tag: draft.semanticTag.trim() || "interface_face", targets: draft.references };
      return structuredPlan("tag_faces", "solid", {
        command: "tag_topology", args: { ...commandNode, ...args },
      }, { feature: "tag_topology", ...args }, {
        // TagFaces names its geometry dependency `solid`; `target` is not a typed port.
        ...solidInputs, tag: { type: "string", value: args.tag }, faces: topologyRefs(args.targets),
      }, translateStudio("modeling.summary.tagTopology", { tag: args.tag }, locale));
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
      }, translateStudio("modeling.summary.addAssertion", { rule }, locale));
    }

    case "sketch": {
      const { plane, inputs: planeInputs, label: planeDesc } = resolveFeaturePlane(draft, true, locale);
      // An empty profile list delegates closed-entity detection and outer/hole classification to Rust.
      const sketch = {
        plane,
        entities: draft.sketchEntities,
        profiles: draft.sketchProfiles ?? [],
        constraints: draft.sketchConstraints,
        ...(draft.sketchPatterns?.length ? { patterns: draft.sketchPatterns } : {}),
      };
      const blobs = [...new Set(sketch.entities.flatMap((entity) => entity.kind === "spline_blob" ? [entity.blob] : []))].sort();
      const summary = translateStudio("modeling.summary.completeSketch", { name, plane: planeDesc, entities: sketch.entities.length, constraints: sketch.constraints.length }, locale);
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
      }, translateStudio("modeling.summary.createBaseFlange", { thickness: draft.thicknessMm, radius: draft.bendRadiusMm, factor: draft.kFactor }, locale));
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
        }, translateStudio("modeling.summary.addEdgeFlange", { angle: draft.bendAngleDeg, length: draft.flangeLengthMm, side: draft.bendSide }, locale));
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
      }, translateStudio("modeling.summary.addCurl", { radius: draft.bendRadiusMm, angle: draft.curlSweepAngleDeg, detail: draft.symmetricUCrimp ? translateStudio("modeling.summary.crimpSuffix", undefined, locale) : "" }, locale));
    }
    default:
      throw new Error(translateStudio("modeling.validation.unsupportedFeature", { kind: draft.kind }, locale));
  }
}
