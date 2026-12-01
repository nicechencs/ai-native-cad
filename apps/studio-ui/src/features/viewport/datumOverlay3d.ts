import type {
  Curve3DDef,
  DatumFrameDef,
  DatumPlane,
  DatumPlaneDef,
  DimInput,
  Point3Input,
  SketchDimValue,
} from "../../types/apiCommands.ts";
import type { CanonicalGraph, IrNode, IrValue, LengthUnit } from "../../types/graphIr.ts";
import { sampleParametricCurvePreview } from "../sketch/sketchCanvasModel.ts";
import type {
  Curve3DOverlay,
  DatumFrameOverlay,
  DatumOverlay3D,
  DatumPlaneOverlay,
  DatumPointOverlay,
  SceneMeshPayload,
  Vec3,
} from "../../types/scene.ts";

export type ScreenPoint2D = readonly [number, number];
export type DatumOverlayKind = "point" | "frame" | "plane" | "curve";

export interface ProjectedDatumPlane {
  readonly nodeId: string;
  readonly name: string;
  readonly corners: readonly [ScreenPoint2D, ScreenPoint2D, ScreenPoint2D, ScreenPoint2D];
  readonly center: ScreenPoint2D;
  readonly normalStart: ScreenPoint2D;
  readonly normalEnd: ScreenPoint2D;
  readonly labelPos: ScreenPoint2D;
  readonly depth: number;
}

export interface ProjectedDatumFrame {
  readonly nodeId: string;
  readonly name: string;
  readonly origin: ScreenPoint2D;
  readonly xEnd: ScreenPoint2D;
  readonly yEnd: ScreenPoint2D;
  readonly zEnd: ScreenPoint2D;
  readonly depth: number;
}

export interface ProjectedDatumPoint {
  readonly nodeId: string;
  readonly name: string;
  readonly screen: ScreenPoint2D;
  readonly depth: number;
}

export interface ProjectedCurve3D {
  readonly nodeId: string;
  readonly name: string;
  readonly closed: boolean;
  readonly points: readonly ScreenPoint2D[];
  readonly tangentStart: ScreenPoint2D;
  readonly tangentEnd: ScreenPoint2D;
  readonly labelPos: ScreenPoint2D;
  readonly arcLengthMm: number;
  readonly depth: number;
}

export type DatumHitRegion =
  | {
      readonly shape: "point";
      readonly nodeId: string;
      readonly kind: DatumOverlayKind;
      readonly name: string;
      readonly center: ScreenPoint2D;
      readonly depth: number;
    }
  | {
      readonly shape: "segment";
      readonly nodeId: string;
      readonly kind: DatumOverlayKind;
      readonly name: string;
      readonly a: ScreenPoint2D;
      readonly b: ScreenPoint2D;
      readonly depth: number;
    }
  | {
      readonly shape: "quad";
      readonly nodeId: string;
      readonly kind: "plane";
      readonly name: string;
      readonly corners: readonly [ScreenPoint2D, ScreenPoint2D, ScreenPoint2D, ScreenPoint2D];
      readonly depth: number;
    };

export interface ProjectedDatumOverlay {
  readonly planes: readonly ProjectedDatumPlane[];
  readonly frames: readonly ProjectedDatumFrame[];
  readonly points: readonly ProjectedDatumPoint[];
  readonly curves: readonly ProjectedCurve3D[];
  readonly hitRegions: readonly DatumHitRegion[];
}

export interface DatumOverlayHit {
  readonly nodeId: string;
  readonly kind: DatumOverlayKind;
  readonly name: string;
  readonly depth: number;
}

export interface ProjectDatumOverlayOptions {
  readonly width: number;
  readonly height: number;
  readonly project3D: (x: number, y: number, z: number) => readonly [number, number, number];
  readonly frameAxisLengthMm?: number;
  readonly tangentLengthMm?: number;
}

export interface DrawDatumOverlayOptions {
  readonly isLightStage: boolean;
  readonly hoveredNodeId?: string | null;
  readonly selectedNodeId?: string | null;
}

interface CoordFrame3D {
  readonly origin: Vec3;
  readonly xAxis: Vec3;
  readonly yAxis: Vec3;
  readonly zAxis: Vec3;
}

interface EvaluatedCurve3D {
  readonly closed: boolean;
  readonly pointsMm: readonly Vec3[];
  readonly startTangent: Vec3;
  readonly arcLengthMm: number;
}

const WORLD_FRAME: CoordFrame3D = {
  origin: [0, 0, 0],
  xAxis: [1, 0, 0],
  yAxis: [0, 1, 0],
  zAxis: [0, 0, 1],
};

const DEFAULT_PLANE_HALF_EXTENT_MM = 25;
const DEFAULT_FRAME_AXIS_LENGTH_MM = 18;
const DEFAULT_TANGENT_LENGTH_MM = 14;

const EMPTY_OVERLAY: DatumOverlay3D = {
  frames: [],
  planes: [],
  points: [],
  curves: [],
};

const EMPTY_PROJECTED: ProjectedDatumOverlay = {
  planes: [],
  frames: [],
  points: [],
  curves: [],
  hitRegions: [],
};

function isFiniteVec3(v: unknown): v is Vec3 {
  return (
    Array.isArray(v) &&
    v.length === 3 &&
    typeof v[0] === "number" &&
    typeof v[1] === "number" &&
    typeof v[2] === "number" &&
    Number.isFinite(v[0]) &&
    Number.isFinite(v[1]) &&
    Number.isFinite(v[2])
  );
}

function add3(a: Vec3, b: Vec3): Vec3 {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}

function sub3(a: Vec3, b: Vec3): Vec3 {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}

function scale3(v: Vec3, s: number): Vec3 {
  return [v[0] * s, v[1] * s, v[2] * s];
}

function dot3(a: Vec3, b: Vec3): number {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function cross3(a: Vec3, b: Vec3): Vec3 {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}

function norm3(v: Vec3): number {
  return Math.hypot(v[0], v[1], v[2]);
}

function dist3(a: Vec3, b: Vec3): number {
  return Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
}

function normalize3(v: Vec3): Vec3 | null {
  const len = norm3(v);
  if (!Number.isFinite(len) || len <= 1e-12) return null;
  return [v[0] / len, v[1] / len, v[2] / len];
}

function orthonormalBasis(zAxis: Vec3): { readonly xAxis: Vec3; readonly yAxis: Vec3 } | null {
  const z = normalize3(zAxis);
  if (!z) return null;
  const seed: Vec3 = Math.abs(z[0]) < 0.9 ? [1, 0, 0] : [0, 1, 0];
  const y = normalize3(cross3(z, seed));
  if (!y) return null;
  const x = normalize3(cross3(y, z));
  if (!x) return null;
  return { xAxis: x, yAxis: y };
}

function frameFromOriginZX(origin: Vec3, zHint: Vec3, xHint?: Vec3 | null): CoordFrame3D | null {
  if (!isFiniteVec3(origin)) return null;
  const zAxis = normalize3(zHint);
  if (!zAxis) return null;
  if (xHint && isFiniteVec3(xHint)) {
    const xNorm = normalize3(xHint);
    if (xNorm) {
      const yAxis = normalize3(cross3(zAxis, xNorm));
      if (yAxis) {
        const xAxis = normalize3(cross3(yAxis, zAxis));
        if (xAxis) return { origin, xAxis, yAxis, zAxis };
      }
    }
  }
  const basis = orthonormalBasis(zAxis);
  if (!basis) return null;
  return { origin, xAxis: basis.xAxis, yAxis: basis.yAxis, zAxis };
}

function frameFromOriginXY(origin: Vec3, xHint: Vec3, yHint: Vec3): CoordFrame3D | null {
  if (!isFiniteVec3(origin) || !isFiniteVec3(xHint) || !isFiniteVec3(yHint)) return null;
  const xAxis = normalize3(xHint);
  if (!xAxis) return null;
  const proj = dot3(yHint, xAxis);
  const yOrth = sub3(yHint, scale3(xAxis, proj));
  const yAxis = normalize3(yOrth);
  if (!yAxis) return null;
  const zAxis = normalize3(cross3(xAxis, yAxis));
  if (!zAxis) return null;
  return { origin, xAxis, yAxis, zAxis };
}

function frameFromThreePoints(origin: Vec3, xPoint: Vec3, xyPoint: Vec3): CoordFrame3D | null {
  return frameFromOriginXY(origin, sub3(xPoint, origin), sub3(xyPoint, origin));
}

function frameFromPose(translationMm: Vec3, rotationDeg: Vec3): CoordFrame3D {
  const rx = (rotationDeg[0] * Math.PI) / 180;
  const ry = (rotationDeg[1] * Math.PI) / 180;
  const rz = (rotationDeg[2] * Math.PI) / 180;
  const sx = Math.sin(rx);
  const cx = Math.cos(rx);
  const sy = Math.sin(ry);
  const cy = Math.cos(ry);
  const sz = Math.sin(rz);
  const cz = Math.cos(rz);
  return {
    origin: translationMm,
    xAxis: [cz * cy, sz * cy, -sy],
    yAxis: [cz * sy * sx - sz * cx, sz * sy * sx + cz * cx, cy * sx],
    zAxis: [cz * sy * cx + sz * sx, sz * sy * cx - cz * sx, cy * cx],
  };
}

function frameFromMat4(matrix: readonly (readonly [number, number, number, number])[]): CoordFrame3D | null {
  if (matrix.length !== 4) return null;
  const origin: Vec3 = [matrix[0][3], matrix[1][3], matrix[2][3]];
  const xHint: Vec3 = [matrix[0][0], matrix[1][0], matrix[2][0]];
  const yHint: Vec3 = [matrix[0][1], matrix[1][1], matrix[2][1]];
  return frameFromOriginXY(origin, xHint, yHint);
}

function localToWorldDir(frame: CoordFrame3D, dir: Vec3): Vec3 {
  return add3(
    add3(scale3(frame.xAxis, dir[0]), scale3(frame.yAxis, dir[1])),
    scale3(frame.zAxis, dir[2]),
  );
}

function localToWorldPoint(frame: CoordFrame3D, point: Vec3): Vec3 {
  return add3(localToWorldDir(frame, point), frame.origin);
}

function composeFrame(parent: CoordFrame3D, local: CoordFrame3D): CoordFrame3D {
  return {
    origin: localToWorldPoint(parent, local.origin),
    xAxis: localToWorldDir(parent, local.xAxis),
    yAxis: localToWorldDir(parent, local.yAxis),
    zAxis: localToWorldDir(parent, local.zAxis),
  };
}

function offsetFrameLocalZ(frame: CoordFrame3D, offsetMm: number): CoordFrame3D {
  if (!Number.isFinite(offsetMm) || offsetMm === 0) return frame;
  return {
    ...frame,
    origin: add3(frame.origin, scale3(frame.zAxis, offsetMm)),
  };
}

function planeBasisFromFrame(base: CoordFrame3D, plane: DatumPlane): CoordFrame3D | null {
  switch (plane) {
    case "xy":
      return base;
    case "xz":
      return frameFromOriginXY(base.origin, base.xAxis, base.zAxis);
    case "yz":
      return frameFromOriginXY(base.origin, base.yAxis, base.zAxis);
  }
}

function lengthToMm(value: number, unit: LengthUnit): number {
  switch (unit) {
    case "mm":
      return value;
    case "m":
      return value * 1000;
    case "cm":
      return value * 10;
    case "in":
      return value * 25.4;
    case "ft":
      return value * 304.8;
    case "um":
      return value * 0.001;
  }
}

function resolveIrValueMm(val: IrValue | undefined): number | null {
  if (!val) return null;
  if (val.type === "quantity" && val.value.dimension === "length") {
    return lengthToMm(val.value.value, val.value.unit);
  }
  if (val.type === "scalar" || val.type === "int") {
    return Number.isFinite(val.value) ? val.value : null;
  }
  return null;
}

function resolveDimMm(
  dim: DimInput | SketchDimValue | null | undefined,
  graph: CanonicalGraph,
): number {
  if (!dim) return 0;
  if ("source" in dim) {
    if (dim.source === "literal" && dim.dimension === "length") {
      return lengthToMm(dim.value, dim.unit);
    }
    if (dim.source === "param") {
      const param = graph.parameters[dim.param_id];
      return resolveIrValueMm(param?.value) ?? 0;
    }
    return 0;
  }
  if ("binding" in dim) {
    if (dim.binding === "literal" && dim.dimension === "length") {
      return lengthToMm(dim.value, dim.unit);
    }
    if (dim.binding === "param") {
      const param = graph.parameters[dim.param_id];
      return resolveIrValueMm(param?.value) ?? 0;
    }
  }
  return 0;
}

function isUsableNode(node: IrNode | undefined): node is IrNode {
  return Boolean(
    node &&
    node.state.status !== "suppressed" &&
    node.state.status !== "failed_with_rollback",
  );
}

function parseFeatureSpec(node: IrNode): Record<string, unknown> | null {
  const raw = node.inputs.feature_spec;
  if (!raw || raw.type !== "string") return null;
  try {
    const parsed = JSON.parse(raw.value) as unknown;
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

function computePolylineArcLength(points: readonly Vec3[]): number {
  let total = 0;
  for (let i = 1; i < points.length; i += 1) {
    total += dist3(points[i - 1], points[i]);
  }
  return total;
}

function computeStartTangent(points: readonly Vec3[]): Vec3 {
  for (let i = 1; i < points.length; i += 1) {
    const dir = normalize3(sub3(points[i], points[i - 1]));
    if (dir) return dir;
  }
  return [1, 0, 0];
}

function catmullRomPoint(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: number): Vec3 {
  const t2 = t * t;
  const t3 = t2 * t;
  const evalAxis = (a0: number, a1: number, a2: number, a3: number) =>
    0.5 * (
      2 * a1 +
      (-a0 + a2) * t +
      (2 * a0 - 5 * a1 + 4 * a2 - a3) * t2 +
      (-a0 + 3 * a1 - 3 * a2 + a3) * t3
    );
  return [
    evalAxis(p0[0], p1[0], p2[0], p3[0]),
    evalAxis(p0[1], p1[1], p2[1], p3[1]),
    evalAxis(p0[2], p1[2], p2[2], p3[2]),
  ];
}

function sampleSpline3D(
  worldPts: readonly Vec3[],
  closed: boolean,
  startTangentOpt?: Vec3 | null,
  endTangentOpt?: Vec3 | null,
  samplesPerSpan = 12,
): EvaluatedCurve3D | null {
  const minPts = closed ? 3 : 2;
  if (worldPts.length < minPts) return null;
  const segs = Math.max(4, Math.min(64, Math.round(samplesPerSpan)));

  if (!closed && worldPts.length === 2) {
    const [a, b] = worldPts;
    const pts: Vec3[] = [];
    for (let i = 0; i <= segs; i += 1) {
      const t = i / segs;
      pts.push([
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
      ]);
    }
    const tan = computeStartTangent(pts);
    return {
      closed: false,
      pointsMm: pts,
      startTangent: (startTangentOpt && normalize3(startTangentOpt)) || tan,
      arcLengthMm: computePolylineArcLength(pts),
    };
  }

  const pts: Vec3[] = [];
  const n = worldPts.length;
  const spanCount = closed ? n : n - 1;

  for (let i = 0; i < spanCount; i += 1) {
    const p1 = worldPts[i];
    const p2 = worldPts[(i + 1) % n];
    let p0: Vec3;
    if (closed) {
      p0 = worldPts[(i - 1 + n) % n];
    } else if (i === 0) {
      const spanLen = dist3(p1, p2);
      const st = startTangentOpt ? normalize3(startTangentOpt) : null;
      p0 = st ? sub3(p2, scale3(st, spanLen * 2)) : sub3(scale3(p1, 2), p2);
    } else {
      p0 = worldPts[i - 1];
    }

    let p3: Vec3;
    if (closed) {
      p3 = worldPts[(i + 2) % n];
    } else if (i === n - 2) {
      const spanLen = dist3(p1, p2);
      const et = endTangentOpt ? normalize3(endTangentOpt) : null;
      p3 = et ? add3(p1, scale3(et, spanLen * 2)) : sub3(scale3(p2, 2), p1);
    } else {
      p3 = worldPts[i + 2];
    }

    for (let step = 0; step < segs; step += 1) {
      pts.push(catmullRomPoint(p0, p1, p2, p3, step / segs));
    }
  }
  pts.push(closed ? worldPts[0] : worldPts[n - 1]);

  if (pts.length < 2) return null;
  return {
    closed,
    pointsMm: pts,
    startTangent: (startTangentOpt && normalize3(startTangentOpt)) || computeStartTangent(pts),
    arcLengthMm: computePolylineArcLength(pts),
  };
}

function sampleHelix3D(
  radiusMm: number,
  pitchMm: number,
  turns: number,
  originMm: Vec3,
  leftHanded: boolean,
  samplesPerTurn: number,
  parent: CoordFrame3D | null,
): EvaluatedCurve3D | null {
  if (
    !Number.isFinite(radiusMm) || radiusMm <= 0 ||
    !Number.isFinite(pitchMm) || pitchMm <= 0 ||
    !Number.isFinite(turns) || turns <= 0 ||
    !isFiniteVec3(originMm)
  ) {
    return null;
  }
  const segsPerTurn = Math.max(8, Math.min(96, Math.round(samplesPerTurn)));
  const totalSegs = Math.max(8, Math.min(2048, Math.ceil(turns * segsPerTurn)));
  const sign = leftHanded ? -1 : 1;
  const totalTheta = turns * Math.PI * 2;
  const [ox, oy, oz] = originMm;
  const pts: Vec3[] = [];
  for (let i = 0; i <= totalSegs; i += 1) {
    const theta = (i / totalSegs) * totalTheta;
    const localPt: Vec3 = [
      ox + radiusMm * Math.cos(sign * theta),
      oy + radiusMm * Math.sin(sign * theta),
      oz + pitchMm * (theta / (Math.PI * 2)),
    ];
    pts.push(parent ? localToWorldPoint(parent, localPt) : localPt);
  }
  return {
    closed: false,
    pointsMm: pts,
    startTangent: computeStartTangent(pts),
    arcLengthMm: computePolylineArcLength(pts),
  };
}

function evalCurveAt(
  curve: EvaluatedCurve3D,
  parameter: number,
): { readonly point: Vec3; readonly tangent: Vec3 } | null {
  if (curve.pointsMm.length < 2 || !Number.isFinite(parameter)) return null;
  const u = curve.closed
    ? (((parameter % 1) + 1) % 1)
    : Math.max(0, Math.min(1, parameter));
  const total = curve.arcLengthMm;
  if (!Number.isFinite(total) || total <= 1e-12) return null;
  const target = u * total;
  let accum = 0;
  const lastIdx = curve.pointsMm.length - 2;
  for (let i = 0; i <= lastIdx; i += 1) {
    const a = curve.pointsMm[i];
    const b = curve.pointsMm[i + 1];
    const segLen = dist3(a, b);
    if (i === lastIdx || accum + segLen >= target) {
      const alpha = segLen > 0 ? Math.max(0, Math.min(1, (target - accum) / segLen)) : 0;
      const delta = sub3(b, a);
      const point = add3(a, scale3(delta, alpha));
      const tangent = normalize3(delta) ?? curve.startTangent;
      return { point, tangent };
    }
    accum += segLen;
  }
  return null;
}

function deriveDatumOverlayFromGraph(graph: CanonicalGraph): DatumOverlay3D {
  const pointCache = new Map<string, Vec3 | null>();
  const frameCache = new Map<string, CoordFrame3D | null>();
  const planeCache = new Map<string, CoordFrame3D | null>();
  const curveCache = new Map<string, EvaluatedCurve3D | null>();
  const visiting = new Set<string>();

  const resolvePointInput = (input: Point3Input, parent: CoordFrame3D | null): Vec3 | null => {
    if (input.source === "literal") {
      if (!isFiniteVec3(input.position_mm)) return null;
      return parent ? localToWorldPoint(parent, input.position_mm) : input.position_mm;
    }
    if (input.source === "datum_point") {
      return evalPoint(input.node_id);
    }
    return null;
  };

  const evalPoint = (nodeId: string): Vec3 | null => {
    if (pointCache.has(nodeId)) return pointCache.get(nodeId) ?? null;
    const node = graph.nodes[nodeId];
    if (!isUsableNode(node) || node.kind.kind !== "datum_point" || visiting.has(nodeId)) {
      return null;
    }
    visiting.add(nodeId);
    let result: Vec3 | null = null;
    try {
      const spec = parseFeatureSpec(node);
      const posRaw = spec?.position_mm ?? (node.inputs.position_mm?.type === "vec3" ? node.inputs.position_mm.value : [0, 0, 0]);
      const parentId =
        typeof spec?.parent_frame === "string"
          ? spec.parent_frame
          : node.inputs.parent_frame?.type === "node_ref"
            ? node.inputs.parent_frame.value.node_id
            : null;
      if (isFiniteVec3(posRaw)) {
        if (parentId) {
          const parent = evalFrame(parentId);
          result = parent ? localToWorldPoint(parent, posRaw) : null;
        } else {
          result = posRaw;
        }
      }
    } finally {
      visiting.delete(nodeId);
    }
    pointCache.set(nodeId, result);
    return result;
  };

  const evalFrame = (nodeId: string): CoordFrame3D | null => {
    if (frameCache.has(nodeId)) return frameCache.get(nodeId) ?? null;
    const node = graph.nodes[nodeId];
    if (!isUsableNode(node) || node.kind.kind !== "datum_frame" || visiting.has(nodeId)) {
      return null;
    }
    visiting.add(nodeId);
    let result: CoordFrame3D | null = null;
    try {
      const spec = parseFeatureSpec(node);
      const parentId =
        typeof spec?.parent_frame === "string"
          ? spec.parent_frame
          : node.inputs.parent_frame?.type === "node_ref"
            ? node.inputs.parent_frame.value.node_id
            : null;
      const parent = parentId ? evalFrame(parentId) : null;
      if (parentId && !parent) {
        result = null;
      } else {
        const def = spec?.definition as DatumFrameDef | undefined;
        if (!def) {
          result = parent ?? WORLD_FRAME;
        } else if (def.mode === "three_point_refs") {
          const p0 = resolvePointInput(def.origin, parent);
          const p1 = resolvePointInput(def.x_point, parent);
          const p2 = resolvePointInput(def.xy_point, parent);
          result = p0 && p1 && p2 ? frameFromThreePoints(p0, p1, p2) : null;
        } else if (def.mode === "on_curve") {
          const curve = evalCurve(def.curve);
          const param = typeof def.parameter === "number" ? def.parameter : 0.5;
          const sampled = curve ? evalCurveAt(curve, param) : null;
          if (sampled) {
            const worldUp = def.up_hint && isFiniteVec3(def.up_hint)
              ? (parent ? localToWorldDir(parent, def.up_hint) : def.up_hint)
              : null;
            result = frameFromOriginZX(sampled.point, sampled.tangent, worldUp);
          }
        } else {
          let local: CoordFrame3D | null = null;
          if (def.mode === "pose") {
            const trans = isFiniteVec3(def.translation_mm) ? def.translation_mm : ([0, 0, 0] as const);
            const rot = isFiniteVec3(def.rotation_deg) ? def.rotation_deg : ([0, 0, 0] as const);
            local = frameFromPose(trans, rot);
          } else if (def.mode === "origin_normal_x") {
            local = frameFromOriginZX(def.origin_mm, def.normal, def.x_axis);
          } else if (def.mode === "origin_xy") {
            local = frameFromOriginXY(def.origin_mm, def.x_axis, def.y_hint);
          } else if (def.mode === "three_points") {
            local = frameFromThreePoints(def.origin_mm, def.x_point_mm, def.xy_point_mm);
          } else if (def.mode === "from_matrix") {
            local = frameFromMat4(def.matrix);
          }
          result = local ? (parent ? composeFrame(parent, local) : local) : null;
        }
      }
    } finally {
      visiting.delete(nodeId);
    }
    frameCache.set(nodeId, result);
    return result;
  };

  const evalPlane = (nodeId: string): CoordFrame3D | null => {
    if (planeCache.has(nodeId)) return planeCache.get(nodeId) ?? null;
    const node = graph.nodes[nodeId];
    if (!isUsableNode(node) || node.kind.kind !== "datum_plane" || visiting.has(nodeId)) {
      return null;
    }
    visiting.add(nodeId);
    let result: CoordFrame3D | null = null;
    try {
      const spec = parseFeatureSpec(node);
      const def = spec?.definition as DatumPlaneDef | undefined;
      if (def?.mode === "from_frame") {
        const base = evalFrame(def.frame);
        const basis = base ? planeBasisFromFrame(base, def.plane ?? "xy") : null;
        if (basis) {
          const shift = resolveDimMm(def.offset, graph);
          result = offsetFrameLocalZ(basis, shift);
        }
      } else if (def?.mode === "offset_datum") {
        const basis = planeBasisFromFrame(WORLD_FRAME, def.plane);
        if (basis) {
          const shift = resolveDimMm(def.offset, graph);
          result = offsetFrameLocalZ(basis, shift);
        }
      } else if (def?.mode === "through_three_points") {
        const p0 = resolvePointInput(def.origin, null);
        const p1 = resolvePointInput(def.x_point, null);
        const p2 = resolvePointInput(def.xy_point, null);
        result = p0 && p1 && p2 ? frameFromThreePoints(p0, p1, p2) : null;
      } else if (def?.mode === "normal_to_curve") {
        const curve = evalCurve(def.curve);
        const param = typeof def.parameter === "number" ? def.parameter : 0.5;
        const sampled = curve ? evalCurveAt(curve, param) : null;
        if (sampled) {
          result = frameFromOriginZX(sampled.point, sampled.tangent, def.up_hint);
        }
      }
    } finally {
      visiting.delete(nodeId);
    }
    planeCache.set(nodeId, result);
    return result;
  };

  const evalCurve = (nodeId: string): EvaluatedCurve3D | null => {
    if (curveCache.has(nodeId)) return curveCache.get(nodeId) ?? null;
    const node = graph.nodes[nodeId];
    if (!isUsableNode(node) || node.kind.kind !== "curve_3d" || visiting.has(nodeId)) {
      return null;
    }
    visiting.add(nodeId);
    let result: EvaluatedCurve3D | null = null;
    try {
      const spec = parseFeatureSpec(node);
      const parentId =
        typeof spec?.parent_frame === "string"
          ? spec.parent_frame
          : node.inputs.parent_frame?.type === "node_ref"
            ? node.inputs.parent_frame.value.node_id
            : null;
      const parent = parentId ? evalFrame(parentId) : null;
      if (parentId && !parent) {
        result = null;
      } else {
        const def = spec?.definition as Curve3DDef | undefined;
        if (def?.kind === "spline_interpolate") {
          const worldPts: Vec3[] = [];
          let ok = true;
          for (const ptInput of def.points) {
            const p = resolvePointInput(ptInput, parent);
            if (!p) {
              ok = false;
              break;
            }
            worldPts.push(p);
          }
          if (ok) {
            const transformDir = (dir: Vec3 | null | undefined): Vec3 | null => {
              if (!dir || !isFiniteVec3(dir)) return null;
              return parent ? localToWorldDir(parent, dir) : dir;
            };
            result = sampleSpline3D(
              worldPts,
              Boolean(def.closed),
              transformDir(def.start_tangent),
              transformDir(def.end_tangent),
              def.samples_per_span ?? 12,
            );
          }
        } else if (def?.kind === "polyline") {
          const worldPts: Vec3[] = [];
          let ok = true;
          for (const ptInput of def.points) {
            const p = resolvePointInput(ptInput, parent);
            if (!p) {
              ok = false;
              break;
            }
            worldPts.push(p);
          }
          const closed = Boolean(def.closed);
          const minPts = closed ? 3 : 2;
          if (ok && worldPts.length >= minPts) {
            const sampled = closed && dist3(worldPts[worldPts.length - 1], worldPts[0]) > 1e-6
              ? [...worldPts, worldPts[0]]
              : worldPts;
            result = {
              closed,
              pointsMm: sampled,
              startTangent: computeStartTangent(sampled),
              arcLengthMm: computePolylineArcLength(sampled),
            };
          }
        } else if (def?.kind === "parametric") {
          const samples = sampleParametricCurvePreview(def, [def.x_expr, def.y_expr, def.z_expr], graph.parameters);
          if (samples) {
            const pointsMm = parent ? samples.map((point) => localToWorldPoint(parent, point)) : samples;
            result = {
              closed: Boolean(def.closed), pointsMm,
              startTangent: computeStartTangent(pointsMm), arcLengthMm: computePolylineArcLength(pointsMm),
            };
          }
        } else if (def?.kind === "helix") {
          const r = resolveDimMm(def.radius, graph);
          const p = resolveDimMm(def.pitch, graph);
          const originMm = isFiniteVec3(def.origin_mm) ? def.origin_mm : ([0, 0, 0] as const);
          result = sampleHelix3D(
            r,
            p,
            def.turns,
            originMm,
            Boolean(def.left_handed),
            def.samples_per_turn ?? 24,
            parent,
          );
        }
      }
    } finally {
      visiting.delete(nodeId);
    }
    curveCache.set(nodeId, result);
    return result;
  };

  const frames: DatumFrameOverlay[] = [];
  const planes: DatumPlaneOverlay[] = [];
  const points: DatumPointOverlay[] = [];
  const curves: Curve3DOverlay[] = [];

  for (const node of Object.values(graph.nodes)) {
    if (!isUsableNode(node)) continue;
    const name = node.name || node.id;
    switch (node.kind.kind) {
      case "datum_point": {
        const pos = evalPoint(node.id);
        if (pos) {
          points.push({ node_id: node.id, name, position_mm: pos });
        }
        break;
      }
      case "datum_frame": {
        const frame = evalFrame(node.id);
        if (frame) {
          frames.push({
            node_id: node.id,
            name,
            origin_mm: frame.origin,
            x_axis: frame.xAxis,
            y_axis: frame.yAxis,
            z_axis: frame.zAxis,
          });
        }
        break;
      }
      case "datum_plane": {
        const plane = evalPlane(node.id);
        if (plane) {
          planes.push({
            node_id: node.id,
            name,
            origin_mm: plane.origin,
            x_axis: plane.xAxis,
            y_axis: plane.yAxis,
            normal: plane.zAxis,
            half_extent_mm: DEFAULT_PLANE_HALF_EXTENT_MM,
          });
        }
        break;
      }
      case "curve_3d": {
        const curve = evalCurve(node.id);
        if (curve && curve.pointsMm.length >= 2) {
          curves.push({
            node_id: node.id,
            name,
            closed: curve.closed,
            points_mm: curve.pointsMm,
            start_tangent: curve.startTangent,
            arc_length_mm: curve.arcLengthMm,
          });
        }
        break;
      }
      default:
        break;
    }
  }

  return { frames, planes, points, curves };
}

function normalizeOverlay(overlay: DatumOverlay3D | undefined): DatumOverlay3D | null {
  if (!overlay) return null;
  const frames = Array.isArray(overlay.frames) ? overlay.frames : [];
  const planes = Array.isArray(overlay.planes) ? overlay.planes : [];
  const points = Array.isArray(overlay.points) ? overlay.points : [];
  const curves = Array.isArray(overlay.curves) ? overlay.curves : [];
  if (frames.length === 0 && planes.length === 0 && points.length === 0 && curves.length === 0) {
    return null;
  }
  return { frames, planes, points, curves };
}

/**
 * Resolve the 3D datum and curve overlay to render.
 * Prefers server-authoritative `sceneMesh.datum_overlay` when present and non-empty,
 * and falls back to evaluating non-suppressed `datum_*` / `curve_3d` nodes in `graphIr`.
 */
export function resolveDatumOverlay(
  sceneMesh: Pick<SceneMeshPayload, "datum_overlay"> | null | undefined,
  graphIr?: CanonicalGraph | null,
): DatumOverlay3D {
  const normalized = normalizeOverlay(sceneMesh?.datum_overlay);
  if (normalized) {
    return normalized;
  }
  if (graphIr) {
    return deriveDatumOverlayFromGraph(graphIr);
  }
  return EMPTY_OVERLAY;
}

function isPointNearViewport(pt: ScreenPoint2D, width: number, height: number, margin = 48): boolean {
  return pt[0] >= -margin && pt[0] <= width + margin && pt[1] >= -margin && pt[1] <= height + margin;
}

function projectSafe(
  project3D: ProjectDatumOverlayOptions["project3D"],
  point: Vec3,
): { readonly screen: ScreenPoint2D; readonly depth: number } | null {
  const [sx, sy, depth] = project3D(point[0], point[1], point[2]);
  if (!Number.isFinite(sx) || !Number.isFinite(sy) || !Number.isFinite(depth)) return null;
  return { screen: [sx, sy], depth };
}

export function projectDatumOverlay(
  overlay: DatumOverlay3D,
  options: ProjectDatumOverlayOptions,
): ProjectedDatumOverlay {
  const { width, height, project3D } = options;
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return EMPTY_PROJECTED;
  }

  const axisLen = options.frameAxisLengthMm ?? DEFAULT_FRAME_AXIS_LENGTH_MM;
  const tanLen = options.tangentLengthMm ?? DEFAULT_TANGENT_LENGTH_MM;

  const planes: ProjectedDatumPlane[] = [];
  const frames: ProjectedDatumFrame[] = [];
  const points: ProjectedDatumPoint[] = [];
  const curves: ProjectedCurve3D[] = [];
  const pointHits: DatumHitRegion[] = [];
  const lineHits: DatumHitRegion[] = [];
  const planeBorderHits: DatumHitRegion[] = [];
  const planeQuadHits: DatumHitRegion[] = [];

  for (const plane of overlay.planes) {
    const ext = Number.isFinite(plane.half_extent_mm) && plane.half_extent_mm > 0
      ? plane.half_extent_mm
      : DEFAULT_PLANE_HALF_EXTENT_MM;
    const dx = scale3(plane.x_axis, ext);
    const dy = scale3(plane.y_axis, ext);
    const worldCorners: readonly [Vec3, Vec3, Vec3, Vec3] = [
      sub3(sub3(plane.origin_mm, dx), dy),
      sub3(add3(plane.origin_mm, dx), dy),
      add3(add3(plane.origin_mm, dx), dy),
      add3(sub3(plane.origin_mm, dx), dy),
    ];
    const projCorners = worldCorners.map((c) => projectSafe(project3D, c));
    const projCenter = projectSafe(project3D, plane.origin_mm);
    const projNormalEnd = projectSafe(project3D, add3(plane.origin_mm, scale3(plane.normal, ext * 0.45)));
    if (projCorners.some((c) => c === null) || !projCenter || !projNormalEnd) continue;

    const corners = projCorners.map((c) => c!.screen) as [
      ScreenPoint2D,
      ScreenPoint2D,
      ScreenPoint2D,
      ScreenPoint2D,
    ];
    if (!corners.some((c) => isPointNearViewport(c, width, height)) && !isPointNearViewport(projCenter.screen, width, height)) {
      continue;
    }
    const labelPos: ScreenPoint2D = [corners[2][0] + 4, corners[2][1] - 4];
    planes.push({
      nodeId: plane.node_id,
      name: plane.name,
      corners,
      center: projCenter.screen,
      normalStart: projCenter.screen,
      normalEnd: projNormalEnd.screen,
      labelPos,
      depth: projCenter.depth,
    });
    for (let i = 0; i < 4; i += 1) {
      planeBorderHits.push({
        shape: "segment",
        nodeId: plane.node_id,
        kind: "plane",
        name: plane.name,
        a: corners[i],
        b: corners[(i + 1) % 4],
        depth: (projCorners[i]!.depth + projCorners[(i + 1) % 4]!.depth) / 2,
      });
    }
    planeQuadHits.push({
      shape: "quad",
      nodeId: plane.node_id,
      kind: "plane",
      name: plane.name,
      corners,
      depth: projCenter.depth,
    });
  }

  for (const frame of overlay.frames) {
    const o = projectSafe(project3D, frame.origin_mm);
    const xEnd = projectSafe(project3D, add3(frame.origin_mm, scale3(frame.x_axis, axisLen)));
    const yEnd = projectSafe(project3D, add3(frame.origin_mm, scale3(frame.y_axis, axisLen)));
    const zEnd = projectSafe(project3D, add3(frame.origin_mm, scale3(frame.z_axis, axisLen)));
    if (!o || !xEnd || !yEnd || !zEnd) continue;
    if (
      !isPointNearViewport(o.screen, width, height) &&
      !isPointNearViewport(xEnd.screen, width, height) &&
      !isPointNearViewport(yEnd.screen, width, height) &&
      !isPointNearViewport(zEnd.screen, width, height)
    ) {
      continue;
    }
    frames.push({
      nodeId: frame.node_id,
      name: frame.name,
      origin: o.screen,
      xEnd: xEnd.screen,
      yEnd: yEnd.screen,
      zEnd: zEnd.screen,
      depth: o.depth,
    });
    lineHits.push(
      { shape: "segment", nodeId: frame.node_id, kind: "frame", name: frame.name, a: o.screen, b: xEnd.screen, depth: (o.depth + xEnd.depth) / 2 },
      { shape: "segment", nodeId: frame.node_id, kind: "frame", name: frame.name, a: o.screen, b: yEnd.screen, depth: (o.depth + yEnd.depth) / 2 },
      { shape: "segment", nodeId: frame.node_id, kind: "frame", name: frame.name, a: o.screen, b: zEnd.screen, depth: (o.depth + zEnd.depth) / 2 },
    );
    pointHits.push({
      shape: "point",
      nodeId: frame.node_id,
      kind: "frame",
      name: frame.name,
      center: o.screen,
      depth: o.depth,
    });
  }

  for (const curve of overlay.curves) {
    if (curve.points_mm.length < 2) continue;
    const projectedPts: { readonly screen: ScreenPoint2D; readonly depth: number }[] = [];
    for (const pt of curve.points_mm) {
      const p = projectSafe(project3D, pt);
      if (p) projectedPts.push(p);
    }
    if (projectedPts.length < 2) continue;
    if (!projectedPts.some((p) => isPointNearViewport(p.screen, width, height))) continue;

    const startWorld = curve.points_mm[0];
    const tanStartProj = projectSafe(project3D, startWorld) ?? projectedPts[0];
    const tanEndProj = projectSafe(
      project3D,
      add3(startWorld, scale3(curve.start_tangent, tanLen)),
    ) ?? tanStartProj;

    const midIdx = Math.floor(projectedPts.length / 2);
    const avgDepth = projectedPts.reduce((sum, p) => sum + p.depth, 0) / projectedPts.length;
    const screenPts = projectedPts.map((p) => p.screen);

    curves.push({
      nodeId: curve.node_id,
      name: curve.name,
      closed: curve.closed,
      points: screenPts,
      tangentStart: tanStartProj.screen,
      tangentEnd: tanEndProj.screen,
      labelPos: [screenPts[midIdx][0] + 6, screenPts[midIdx][1] - 6],
      arcLengthMm: curve.arc_length_mm,
      depth: avgDepth,
    });
    for (let i = 1; i < projectedPts.length; i += 1) {
      lineHits.push({
        shape: "segment",
        nodeId: curve.node_id,
        kind: "curve",
        name: curve.name,
        a: projectedPts[i - 1].screen,
        b: projectedPts[i].screen,
        depth: (projectedPts[i - 1].depth + projectedPts[i].depth) / 2,
      });
    }
  }

  for (const pt of overlay.points) {
    const p = projectSafe(project3D, pt.position_mm);
    if (!p || !isPointNearViewport(p.screen, width, height)) continue;
    points.push({
      nodeId: pt.node_id,
      name: pt.name,
      screen: p.screen,
      depth: p.depth,
    });
    pointHits.push({
      shape: "point",
      nodeId: pt.node_id,
      kind: "point",
      name: pt.name,
      center: p.screen,
      depth: p.depth,
    });
  }

  return {
    planes,
    frames,
    points,
    curves,
    hitRegions: [...pointHits, ...lineHits, ...planeBorderHits, ...planeQuadHits],
  };
}

function pointToSegmentDistance(p: ScreenPoint2D, a: ScreenPoint2D, b: ScreenPoint2D): number {
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const lenSq = dx * dx + dy * dy;
  if (lenSq <= 1e-9) return Math.hypot(p[0] - a[0], p[1] - a[1]);
  const t = Math.max(0, Math.min(1, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / lenSq));
  return Math.hypot(p[0] - (a[0] + t * dx), p[1] - (a[1] + t * dy));
}

function pointInPolygon(x: number, y: number, corners: readonly ScreenPoint2D[]): boolean {
  let inside = false;
  for (let i = 0, j = corners.length - 1; i < corners.length; j = i++) {
    const xi = corners[i][0];
    const yi = corners[i][1];
    const xj = corners[j][0];
    const yj = corners[j][1];
    const intersects = (yi > y) !== (yj > y) && x < ((xj - xi) * (y - yi)) / (yj - yi || 1e-9) + xi;
    if (intersects) inside = !inside;
  }
  return inside;
}

/**
 * Hit-test projected datum & curve primitives.
 * Priority: point markers > frame axes & curve segments > plane borders > plane quad interiors.
 */
export function hitTestDatumOverlay(
  projected: ProjectedDatumOverlay,
  x: number,
  y: number,
  tolerancePx = 8,
): DatumOverlayHit | null {
  if (!Number.isFinite(x) || !Number.isFinite(y) || tolerancePx < 0) return null;

  let bestPoint: { hit: DatumOverlayHit; dist: number } | null = null;
  let bestLine: { hit: DatumOverlayHit; dist: number } | null = null;
  let bestPlaneBorder: { hit: DatumOverlayHit; dist: number } | null = null;
  let bestPlaneFill: DatumOverlayHit | null = null;

  for (const region of projected.hitRegions) {
    if (region.shape === "point") {
      const dist = Math.hypot(x - region.center[0], y - region.center[1]);
      if (dist <= tolerancePx) {
        if (
          !bestPoint ||
          dist < bestPoint.dist - 0.5 ||
          (Math.abs(dist - bestPoint.dist) <= 0.5 && region.depth > bestPoint.hit.depth)
        ) {
          bestPoint = {
            hit: { nodeId: region.nodeId, kind: region.kind, name: region.name, depth: region.depth },
            dist,
          };
        }
      }
    } else if (region.shape === "segment") {
      const dist = pointToSegmentDistance([x, y], region.a, region.b);
      if (dist <= tolerancePx) {
        const candidate: DatumOverlayHit = {
          nodeId: region.nodeId,
          kind: region.kind,
          name: region.name,
          depth: region.depth,
        };
        if (region.kind === "plane") {
          if (
            !bestPlaneBorder ||
            dist < bestPlaneBorder.dist - 0.5 ||
            (Math.abs(dist - bestPlaneBorder.dist) <= 0.5 && region.depth > bestPlaneBorder.hit.depth)
          ) {
            bestPlaneBorder = { hit: candidate, dist };
          }
        } else if (
          !bestLine ||
          dist < bestLine.dist - 0.5 ||
          (Math.abs(dist - bestLine.dist) <= 0.5 && region.depth > bestLine.hit.depth)
        ) {
          bestLine = { hit: candidate, dist };
        }
      }
    } else if (region.shape === "quad") {
      if (pointInPolygon(x, y, region.corners)) {
        if (!bestPlaneFill || region.depth > bestPlaneFill.depth) {
          bestPlaneFill = {
            nodeId: region.nodeId,
            kind: "plane",
            name: region.name,
            depth: region.depth,
          };
        }
      }
    }
  }

  return bestPoint?.hit ?? bestLine?.hit ?? bestPlaneBorder?.hit ?? bestPlaneFill;
}

function drawArrowHead(
  ctx: CanvasRenderingContext2D,
  from: ScreenPoint2D,
  to: ScreenPoint2D,
  size = 6,
): void {
  const dx = to[0] - from[0];
  const dy = to[1] - from[1];
  const len = Math.hypot(dx, dy);
  if (len < 2) return;
  const ux = dx / len;
  const uy = dy / len;
  const px = -uy;
  const py = ux;
  ctx.beginPath();
  ctx.moveTo(to[0], to[1]);
  ctx.lineTo(to[0] - ux * size + px * (size * 0.45), to[1] - uy * size + py * (size * 0.45));
  ctx.lineTo(to[0] - ux * size - px * (size * 0.45), to[1] - uy * size - py * (size * 0.45));
  ctx.closePath();
  ctx.fill();
}

function drawDatumLabel(
  ctx: CanvasRenderingContext2D,
  text: string,
  x: number,
  y: number,
  color: string,
  bgColor: string,
  bold: boolean,
): void {
  ctx.font = `${bold ? "600" : "500"} 11px 'JetBrains Mono', 'Cascadia Code', Consolas, system-ui, sans-serif`;
  const metrics = ctx.measureText(text);
  const padX = 4;
  const w = metrics.width + padX * 2;
  const h = 15;
  ctx.fillStyle = bgColor;
  ctx.fillRect(x, y - h / 2, w, h);
  ctx.fillStyle = color;
  ctx.textBaseline = "middle";
  ctx.textAlign = "left";
  ctx.fillText(text, x + padX, y);
}

export function drawDatumOverlay(
  ctx: CanvasRenderingContext2D,
  projected: ProjectedDatumOverlay,
  options: DrawDatumOverlayOptions,
): void {
  const { isLightStage, hoveredNodeId = null, selectedNodeId = null } = options;
  const labelBg = isLightStage ? "rgba(241, 245, 249, 0.86)" : "rgba(15, 23, 42, 0.82)";

  ctx.save();

  // 1. Datum Planes (translucent quad + dashed outline + normal tick + label)
  for (const plane of projected.planes) {
    const isSelected = selectedNodeId === plane.nodeId;
    const isHovered = hoveredNodeId === plane.nodeId;
    const stroke = isSelected
      ? (isLightStage ? "#2563eb" : "#60a5fa")
      : isHovered
        ? (isLightStage ? "#0284c7" : "#7dd3fc")
        : (isLightStage ? "rgba(2, 132, 199, 0.72)" : "rgba(56, 189, 248, 0.72)");
    const fill = isSelected
      ? "rgba(59, 130, 246, 0.18)"
      : isHovered
        ? "rgba(56, 189, 248, 0.16)"
        : (isLightStage ? "rgba(14, 165, 233, 0.08)" : "rgba(56, 189, 248, 0.1)");

    ctx.save();
    ctx.beginPath();
    plane.corners.forEach(([cx, cy], idx) => {
      if (idx === 0) ctx.moveTo(cx, cy);
      else ctx.lineTo(cx, cy);
    });
    ctx.closePath();
    ctx.fillStyle = fill;
    ctx.fill();
    ctx.strokeStyle = stroke;
    ctx.lineWidth = isSelected ? 1.8 : isHovered ? 1.5 : 1.1;
    ctx.setLineDash([5, 4]);
    ctx.stroke();

    // Normal direction tick
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(plane.normalStart[0], plane.normalStart[1]);
    ctx.lineTo(plane.normalEnd[0], plane.normalEnd[1]);
    ctx.stroke();
    ctx.fillStyle = stroke;
    drawArrowHead(ctx, plane.normalStart, plane.normalEnd, 5.5);

    drawDatumLabel(
      ctx,
      plane.name,
      plane.labelPos[0],
      plane.labelPos[1],
      isLightStage ? "#0369a1" : "#bae6fd",
      labelBg,
      isSelected || isHovered,
    );
    ctx.restore();
  }

  // 2. 3D Curves (projected polyline + start tangent arrow + label)
  for (const curve of projected.curves) {
    const isSelected = selectedNodeId === curve.nodeId;
    const isHovered = hoveredNodeId === curve.nodeId;
    const stroke = isSelected
      ? (isLightStage ? "#2563eb" : "#60a5fa")
      : isHovered
        ? (isLightStage ? "#0891b2" : "#67e8f9")
        : (isLightStage ? "#0e7490" : "#22d3ee");

    ctx.save();
    ctx.beginPath();
    curve.points.forEach(([cx, cy], idx) => {
      if (idx === 0) ctx.moveTo(cx, cy);
      else ctx.lineTo(cx, cy);
    });
    ctx.strokeStyle = stroke;
    ctx.lineWidth = isSelected ? 2.8 : isHovered ? 2.4 : 1.8;
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    ctx.stroke();

    // Start tangent arrow
    const tanStroke = isLightStage ? "#d97706" : "#fbbf24";
    ctx.strokeStyle = tanStroke;
    ctx.fillStyle = tanStroke;
    ctx.lineWidth = 1.4;
    ctx.beginPath();
    ctx.moveTo(curve.tangentStart[0], curve.tangentStart[1]);
    ctx.lineTo(curve.tangentEnd[0], curve.tangentEnd[1]);
    ctx.stroke();
    drawArrowHead(ctx, curve.tangentStart, curve.tangentEnd, 5.5);

    drawDatumLabel(
      ctx,
      curve.name,
      curve.labelPos[0],
      curve.labelPos[1],
      stroke,
      labelBg,
      isSelected || isHovered,
    );
    ctx.restore();
  }

  // 3. Datum Frames (RGB X/Y/Z axis triad + origin marker + label)
  for (const frame of projected.frames) {
    const isSelected = selectedNodeId === frame.nodeId;
    const isHovered = hoveredNodeId === frame.nodeId;
    const axisWidth = isSelected ? 2.4 : isHovered ? 2.1 : 1.65;
    const axes: readonly { readonly end: ScreenPoint2D; readonly color: string; readonly tag: string }[] = [
      { end: frame.xEnd, color: isLightStage ? "#dc2626" : "#f87171", tag: "X" },
      { end: frame.yEnd, color: isLightStage ? "#15803d" : "#4ade80", tag: "Y" },
      { end: frame.zEnd, color: isLightStage ? "#2563eb" : "#60a5fa", tag: "Z" },
    ];

    ctx.save();
    for (const axis of axes) {
      ctx.strokeStyle = axis.color;
      ctx.fillStyle = axis.color;
      ctx.lineWidth = axisWidth;
      ctx.lineCap = "round";
      ctx.beginPath();
      ctx.moveTo(frame.origin[0], frame.origin[1]);
      ctx.lineTo(axis.end[0], axis.end[1]);
      ctx.stroke();
      drawArrowHead(ctx, frame.origin, axis.end, 5);
      ctx.font = "600 10px 'JetBrains Mono', Consolas, monospace";
      ctx.textBaseline = "middle";
      ctx.textAlign = "left";
      ctx.fillText(axis.tag, axis.end[0] + 4, axis.end[1]);
    }

    if (isSelected || isHovered) {
      ctx.beginPath();
      ctx.arc(frame.origin[0], frame.origin[1], 6, 0, Math.PI * 2);
      ctx.strokeStyle = isSelected ? "#2563eb" : "#38bdf8";
      ctx.lineWidth = 1.6;
      ctx.stroke();
    }

    ctx.beginPath();
    ctx.arc(frame.origin[0], frame.origin[1], 3, 0, Math.PI * 2);
    ctx.fillStyle = isLightStage ? "#0f172a" : "#f8fafc";
    ctx.fill();

    drawDatumLabel(
      ctx,
      frame.name,
      frame.origin[0] + 7,
      frame.origin[1] + 9,
      isLightStage ? "#334155" : "#e2e8f0",
      labelBg,
      isSelected || isHovered,
    );
    ctx.restore();
  }

  // 4. Datum Points (diamond + crosshair marker + label)
  for (const pt of projected.points) {
    const isSelected = selectedNodeId === pt.nodeId;
    const isHovered = hoveredNodeId === pt.nodeId;
    const color = isSelected
      ? (isLightStage ? "#2563eb" : "#60a5fa")
      : isHovered
        ? (isLightStage ? "#ea580c" : "#fb923c")
        : (isLightStage ? "#d97706" : "#fbbf24");
    const [px, py] = pt.screen;
    const r = isSelected || isHovered ? 5.5 : 4.5;

    ctx.save();
    if (isSelected || isHovered) {
      ctx.beginPath();
      ctx.arc(px, py, r + 3.5, 0, Math.PI * 2);
      ctx.strokeStyle = color;
      ctx.lineWidth = 1.4;
      ctx.stroke();
    }

    ctx.beginPath();
    ctx.moveTo(px, py - r);
    ctx.lineTo(px + r, py);
    ctx.lineTo(px, py + r);
    ctx.lineTo(px - r, py);
    ctx.closePath();
    ctx.fillStyle = isLightStage ? "#fffbeb" : "#1e293b";
    ctx.fill();
    ctx.strokeStyle = color;
    ctx.lineWidth = 1.6;
    ctx.stroke();

    // Small crosshair
    ctx.beginPath();
    ctx.moveTo(px - r - 2.5, py);
    ctx.lineTo(px + r + 2.5, py);
    ctx.moveTo(px, py - r - 2.5);
    ctx.lineTo(px, py + r + 2.5);
    ctx.lineWidth = 1;
    ctx.stroke();

    drawDatumLabel(ctx, pt.name, px + r + 5, py - 2, color, labelBg, isSelected || isHovered);
    ctx.restore();
  }

  ctx.restore();
}
