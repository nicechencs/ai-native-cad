import type { SketchConstraint2D, SketchEntity2D, SketchPointRef, SketchProfileLoop, Vec2 } from "../../types/apiCommands.ts";
export { estimateSketchDof } from "../../core/modeling/featureDashboardModel.ts";

export type SketchTool = "select" | "point" | "line" | "rect" | "circle" | "arc";
export type SketchDrawTool = Exclude<SketchTool, "select">;
export type SketchCanvasConstraint = "horizontal" | "vertical" | "dimension" | "coincident";

export interface SketchCanvasData {
  readonly entities: readonly SketchEntity2D[];
  readonly constraints: readonly SketchConstraint2D[];
  readonly profiles?: readonly SketchProfileLoop[];
}

export interface SketchCanvasView {
  readonly width: number;
  readonly height: number;
  readonly pixelsPerMm: number;
}

export const SKETCH_DRAW_POINT_COUNT = { point: 1, line: 2, rect: 2, circle: 2, arc: 3 } as const;
export const DEFAULT_SKETCH_GRID_MM = 5;
const EPSILON_MM = 1e-6;
const TURN = 2 * Math.PI;

function distance(a: Vec2, b: Vec2): number {
  return Math.hypot(a[0] - b[0], a[1] - b[1]);
}

function angle(center: Vec2, point: Vec2): number {
  return Math.atan2(point[1] - center[1], point[0] - center[0]);
}

function polar(center: Vec2, radius: number, radians: number): Vec2 {
  return [center[0] + radius * Math.cos(radians), center[1] + radius * Math.sin(radians)];
}

function positiveSweep(radians: number): number {
  return (radians % TURN + TURN) % TURN;
}

export function sketchToScreen([x, y]: Vec2, view: SketchCanvasView): Vec2 {
  return [view.width / 2 + x * view.pixelsPerMm, view.height / 2 - y * view.pixelsPerMm];
}

export function screenToSketch([x, y]: Vec2, view: SketchCanvasView): Vec2 {
  return [(x - view.width / 2) / view.pixelsPerMm, (view.height / 2 - y) / view.pixelsPerMm];
}

type Rectangle = Extract<SketchEntity2D, { kind: "rectangle" }>;
type Arc = Extract<SketchEntity2D, { kind: "arc" }>;

function rectangleCorners(entity: Rectangle): readonly [Vec2, Vec2, Vec2, Vec2] {
  const { origin_mm: [x, y], width_mm: width, height_mm: height, centered } = entity;
  const left = centered ? x - width / 2 : x;
  const bottom = centered ? y - height / 2 : y;
  return [[left, bottom], [left + width, bottom], [left + width, bottom + height], [left, bottom + height]];
}

function arcThroughPoints(id: string, start: Vec2, through: Vec2, end: Vec2): Arc | null {
  // Work in coordinates relative to the start to keep the fit stable away from the origin.
  const ax = through[0] - start[0];
  const ay = through[1] - start[1];
  const bx = end[0] - start[0];
  const by = end[1] - start[1];
  const aSquared = ax * ax + ay * ay;
  const bSquared = bx * bx + by * by;
  const determinant = ax * by - ay * bx;
  if (distance(start, through) <= EPSILON_MM || distance(start, end) <= EPSILON_MM ||
      distance(through, end) <= EPSILON_MM || Math.abs(determinant) <= EPSILON_MM * Math.max(aSquared, bSquared)) {
    return null;
  }
  const center: Vec2 = [
    start[0] + (by * aSquared - ay * bSquared) / (2 * determinant),
    start[1] + (ax * bSquared - bx * aSquared) / (2 * determinant),
  ];
  return center.every(Number.isFinite)
    ? { kind: "arc", id, center_mm: center, start_mm: start, end_mm: end, ccw: determinant > 0 }
    : null;
}

export function createSketchEntity(tool: SketchDrawTool, id: string, points: readonly Vec2[]): SketchEntity2D | null {
  if (points.length !== SKETCH_DRAW_POINT_COUNT[tool] || !points.every((point) => point.every(Number.isFinite))) {
    return null;
  }
  const [first, second, third] = points;
  if (tool === "point") return { kind: "point", id, position_mm: first };
  if (tool === "arc") return arcThroughPoints(id, first, second, third);
  const length = distance(first, second);
  if (!Number.isFinite(length) || length <= EPSILON_MM) return null;
  if (tool === "line") return { kind: "line", id, start_mm: first, end_mm: second };
  if (tool === "circle") return { kind: "circle", id, center_mm: first, radius_mm: length };
  const width = Math.abs(second[0] - first[0]);
  const height = Math.abs(second[1] - first[1]);
  return width > EPSILON_MM && height > EPSILON_MM ? {
    kind: "rectangle", id, origin_mm: [Math.min(first[0], second[0]), Math.min(first[1], second[1])],
    width_mm: width, height_mm: height,
  } : null;
}

export function nextSketchEntityId(tool: SketchDrawTool, entities: readonly SketchEntity2D[]): string {
  const ids = new Set(entities.map((entity) => entity.id));
  let index = 1;
  while (ids.has(`canvas_${tool}_${index}`)) index += 1;
  return `canvas_${tool}_${index}`;
}

function sketchEndpoints(entity: SketchEntity2D): readonly Vec2[] {
  switch (entity.kind) {
    case "line":
    case "arc": return [entity.start_mm, entity.end_mm];
    case "rectangle": return rectangleCorners(entity);
    case "point": return [entity.position_mm];
    case "spline": {
      const points = entity.control_points_mm;
      return !entity.closed && points.length >= 2 ? [points[0], points[points.length - 1]] : [];
    }
    default: return [];
  }
}

export interface SketchSnapOptions {
  readonly gridStepMm?: number;
  readonly snapToGrid?: boolean;
  readonly snapToEndpoints?: boolean;
  readonly endpointToleranceMm?: number;
  readonly excludeEntityId?: string;
}

export interface SketchSnapResult {
  readonly point: Vec2;
  readonly kind: "endpoint" | "grid" | "none";
}

export function snapSketchPoint(
  point: Vec2,
  entities: readonly SketchEntity2D[],
  options: SketchSnapOptions = {},
): SketchSnapResult {
  if (options.snapToEndpoints !== false) {
    let nearest: Vec2 | undefined;
    let best = options.endpointToleranceMm ?? 2;
    for (const entity of entities) {
      if (entity.id === options.excludeEntityId) continue;
      for (const endpoint of sketchEndpoints(entity)) {
        const gap = distance(endpoint, point);
        if (gap > best || (nearest && gap === best)) continue;
        best = gap;
        nearest = endpoint;
      }
    }
    if (nearest) return { point: nearest, kind: "endpoint" };
  }
  const step = options.gridStepMm ?? DEFAULT_SKETCH_GRID_MM;
  if (options.snapToGrid !== false && Number.isFinite(step) && step > 0) {
    const round = (value: number) => Math.round(value / step) * step || 0;
    const result: Vec2 = [round(point[0]), round(point[1])];
    if (result.every(Number.isFinite)) return { point: result, kind: "grid" };
  }
  return { point, kind: "none" };
}

export type SketchShape =
  | { readonly kind: "point"; readonly point: Vec2 }
  | { readonly kind: "polyline"; readonly points: readonly Vec2[] }
  | { readonly kind: "curve"; readonly center: Vec2; readonly radius: number; readonly start: number; readonly sweep: number };

function evalCatmullRom(a: Vec2, b: Vec2, c: Vec2, d: Vec2, t: number): Vec2 {
  const coord = (axis: 0 | 1) => {
    const [p, q, r, s] = [a[axis], b[axis], c[axis], d[axis]];
    return q + 0.5 * t * ((r - p) + t * ((2 * p - 5 * q + 4 * r - s) + t * (-p + 3 * q - 3 * r + s)));
  };
  return [coord(0), coord(1)];
}

function deduplicateSplinePoints(controlPoints: readonly Vec2[], closed: boolean): Vec2[] {
  const points: Vec2[] = [];
  for (const point of controlPoints) {
    const previous = points.at(-1);
    if (!previous || distance(previous, point) > EPSILON_MM) points.push(point);
  }
  const last = points.at(-1);
  if (closed && last && points.length >= 2 && distance(points[0], last) <= EPSILON_MM) points.pop();
  return points;
}

function sampleClosedSpline(entity: Extract<SketchEntity2D, { kind: "spline" }>): readonly Vec2[] {
  // The Rust evaluator uses a periodic Catmull–Rom spline for closed inline splines.
  const points = deduplicateSplinePoints(entity.control_points_mm, true);
  const count = points.length;
  if (count < 3) return [];
  const segments = Math.min(64, Math.max(4, entity.segments_per_span || 12));
  const sampled: Vec2[] = [];
  for (let i = 0; i < count; i += 1) {
    const a = points[(i + count - 1) % count];
    const b = points[i];
    const c = points[(i + 1) % count];
    const d = points[(i + 2) % count];
    for (let step = 0; step < segments; step += 1) {
      sampled.push(evalCatmullRom(a, b, c, d, step / segments));
    }
  }
  return [...sampled, sampled[0]];
}

function sampleOpenSpline(entity: Extract<SketchEntity2D, { kind: "spline" }>): readonly Vec2[] {
  const points = deduplicateSplinePoints(entity.control_points_mm, false);
  const count = points.length;
  if (count < 2) return [];
  if (count === 2) return points;
  const segments = Math.min(64, Math.max(4, entity.segments_per_span || 12));
  const reflectedStart: Vec2 = [2 * points[0][0] - points[1][0], 2 * points[0][1] - points[1][1]];
  const reflectedEnd: Vec2 = [
    2 * points[count - 1][0] - points[count - 2][0],
    2 * points[count - 1][1] - points[count - 2][1],
  ];
  const sampled: Vec2[] = [];
  for (let i = 0; i < count - 1; i += 1) {
    const a = i === 0 ? reflectedStart : points[i - 1];
    const b = points[i];
    const c = points[i + 1];
    const d = i + 2 < count ? points[i + 2] : reflectedEnd;
    for (let step = 0; step < segments; step += 1) {
      sampled.push(evalCatmullRom(a, b, c, d, step / segments));
    }
  }
  sampled.push(points[count - 1]);
  return sampled;
}

export function sketchShape(entity: SketchEntity2D): SketchShape | null {
  switch (entity.kind) {
    case "point": return { kind: "point", point: entity.position_mm };
    case "line": return { kind: "polyline", points: [entity.start_mm, entity.end_mm] };
    case "rectangle": {
      const corners = rectangleCorners(entity);
      return { kind: "polyline", points: [...corners, corners[0]] };
    }
    case "circle": return { kind: "curve", center: entity.center_mm, radius: entity.radius_mm, start: 0, sweep: TURN };
    case "arc": {
      const center = entity.center_mm;
      const start = angle(center, entity.start_mm);
      const end = angle(center, entity.end_mm);
      const sweep = entity.ccw === false ? -positiveSweep(start - end) : positiveSweep(end - start);
      return { kind: "curve", center, radius: distance(center, entity.start_mm), start, sweep };
    }
    case "ellipse": {
      const { center_mm: [x, y], rx_mm: rx, ry_mm: ry } = entity;
      if (![x, y, rx, ry].every(Number.isFinite) || rx <= 0 || ry <= 0) return null;
      const requested = entity.segments ?? 0;
      const segments = Number.isFinite(requested) && requested > 0 ? Math.min(512, Math.max(12, Math.round(requested))) : 48;
      const points = Array.from({ length: segments }, (_, i): Vec2 => {
        const theta = TURN * i / segments;
        return [x + rx * Math.cos(theta), y + ry * Math.sin(theta)];
      });
      return { kind: "polyline", points: [...points, points[0]] };
    }
    case "spline": {
      if (entity.control_points_mm.some((point) => !point.every(Number.isFinite))) return null;
      const points = entity.closed ? sampleClosedSpline(entity) : sampleOpenSpline(entity);
      return points.length >= 2 ? { kind: "polyline", points } : null;
    }
    case "spline_blob": return null;
  }
}

function segmentDistance(point: Vec2, a: Vec2, b: Vec2): number {
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const lengthSquared = dx * dx + dy * dy;
  if (lengthSquared === 0) return distance(a, point);
  const t = ((point[0] - a[0]) * dx + (point[1] - a[1]) * dy) / lengthSquared;
  const clamped = Math.max(0, Math.min(1, t));
  return distance(point, [a[0] + dx * clamped, a[1] + dy * clamped]);
}

function shapeDistance(shape: SketchShape, point: Vec2): number {
  if (shape.kind === "point") return distance(point, shape.point);
  if (shape.kind === "polyline") {
    let closest = Infinity;
    for (let i = 1; i < shape.points.length; i += 1) {
      closest = Math.min(closest, segmentDistance(point, shape.points[i - 1], shape.points[i]));
    }
    return closest;
  }
  const { center, radius, start, sweep } = shape;
  const offset = angle(center, point) - start;
  if (positiveSweep(sweep < 0 ? -offset : offset) <= Math.abs(sweep)) {
    return Math.abs(distance(center, point) - radius);
  }
  return Math.min(distance(point, polar(center, radius, start)), distance(point, polar(center, radius, start + sweep)));
}

export function hitTestSketchEntity(
  point: Vec2,
  entities: readonly SketchEntity2D[],
  toleranceMm: number,
): SketchEntity2D | null {
  let best = toleranceMm;
  let hit: SketchEntity2D | null = null;
  for (const entity of entities) {
    const shape = sketchShape(entity);
    if (!shape) continue;
    const gap = shapeDistance(shape, point);
    if (gap <= best) {
      hit = entity;
      best = gap;
    }
  }
  return hit;
}

export interface SketchControl {
  readonly id: "point" | "start" | "end" | "center" | "radius" | "through" | "opposite";
  readonly label: string;
  readonly point: Vec2;
}

export function getSketchControls(entity: SketchEntity2D): readonly SketchControl[] {
  switch (entity.kind) {
    case "point": return entity.fixed ? [] : [{ id: "point", label: "位置", point: entity.position_mm }];
    case "line": return [
      { id: "start", label: "起点", point: entity.start_mm },
      { id: "end", label: "终点", point: entity.end_mm },
    ];
    case "rectangle": return [
      { id: "start", label: entity.centered ? "中心" : "原点", point: entity.origin_mm },
      { id: "opposite", label: "对角点", point: rectangleCorners(entity)[2] },
    ];
    case "circle": return [
      { id: "center", label: "圆心", point: entity.center_mm },
      { id: "radius", label: "半径控制点", point: polar(entity.center_mm, entity.radius_mm, 0) },
    ];
    case "arc": {
      const shape = sketchShape(entity);
      if (shape?.kind !== "curve") return [];
      return [
        { id: "start", label: "起点", point: entity.start_mm },
        { id: "end", label: "终点", point: entity.end_mm },
        { id: "through", label: "弧中点", point: polar(shape.center, shape.radius, shape.start + shape.sweep / 2) },
        { id: "center", label: "圆心", point: shape.center },
      ];
    }
    case "ellipse":
    case "spline":
    case "spline_blob": return [];
  }
}

export function getSketchConstraintKinds(entity: SketchEntity2D): readonly SketchCanvasConstraint[] {
  switch (entity.kind) {
    case "line": return ["horizontal", "vertical", "dimension", "coincident"];
    case "arc": return ["dimension", "coincident"];
    case "circle": return ["dimension"];
    case "point":
    case "rectangle": return ["coincident"];
    case "ellipse":
    case "spline":
    case "spline_blob": return [];
  }
}

type CoincidentConstraint = Extract<SketchConstraint2D, { kind: "coincident" }>;

function coincidenceAnchors(entity: SketchEntity2D): readonly { readonly point: Vec2; readonly ref: SketchPointRef }[] {
  const anchor = (point: Vec2, name: SketchPointRef["anchor"]) => ({ point, ref: { entity_id: entity.id, anchor: name } });
  switch (entity.kind) {
    case "point": return [anchor(entity.position_mm, "point")];
    case "line":
    case "arc": return [anchor(entity.start_mm, "start"), anchor(entity.end_mm, "end")];
    case "rectangle": {
      const [start, , end] = rectangleCorners(entity);
      return [anchor(start, "start"), anchor(end, "end")];
    }
    default: return [];
  }
}

export function findNearestSketchCoincidence(
  entity: SketchEntity2D,
  entities: readonly SketchEntity2D[],
): CoincidentConstraint | null {
  let best = Infinity;
  let nearest: CoincidentConstraint | null = null;
  const anchors = coincidenceAnchors(entity);
  for (const other of entities) {
    if (other.id === entity.id) continue;
    for (const b of coincidenceAnchors(other)) {
      for (const a of anchors) {
        const gap = distance(a.point, b.point);
        if (gap >= best) continue;
        if (entity.kind === "point" && entity.fixed && other.kind === "point" && other.fixed && gap > EPSILON_MM) continue;
        best = gap;
        nearest = { kind: "coincident", a: a.ref, b: b.ref };
      }
    }
  }
  return nearest;
}

function findCoincident(entityId: string, constraints: readonly SketchConstraint2D[]): CoincidentConstraint | undefined {
  return constraints.find((constraint): constraint is CoincidentConstraint => constraint.kind === "coincident" &&
    (constraint.a.entity_id === entityId || constraint.b.entity_id === entityId));
}

type DimensionConstraint = Extract<SketchConstraint2D, { kind: "distance" | "radius" | "diameter" }>;

export function findSketchDimension(
  entity: SketchEntity2D,
  constraints: readonly SketchConstraint2D[],
): DimensionConstraint | undefined {
  return constraints.find((constraint): constraint is DimensionConstraint => {
    if (entity.kind === "line" && constraint.kind === "distance") {
      return constraint.a.entity_id === entity.id && constraint.b.entity_id === entity.id &&
        ((constraint.a.anchor === "start" && constraint.b.anchor === "end") ||
          (constraint.a.anchor === "end" && constraint.b.anchor === "start"));
    }
    return (entity.kind === "circle" || entity.kind === "arc") &&
      (constraint.kind === "diameter" || constraint.kind === "radius") && constraint.entity === entity.id;
  });
}

export function hasSketchConstraint(
  entity: SketchEntity2D,
  constraints: readonly SketchConstraint2D[],
  kind: SketchCanvasConstraint,
): boolean {
  if (kind === "dimension") return findSketchDimension(entity, constraints) !== undefined;
  if (kind === "coincident") return findCoincident(entity.id, constraints) !== undefined;
  return constraints.some((constraint) => constraint.kind === kind && constraint.entity === entity.id);
}

function sizeOf(entity: SketchEntity2D): number {
  if (entity.kind === "line") return distance(entity.start_mm, entity.end_mm);
  if (entity.kind === "arc") return distance(entity.center_mm, entity.start_mm);
  return entity.kind === "circle" ? entity.radius_mm : 0;
}

export function editSketchControl(
  entity: SketchEntity2D,
  controlId: SketchControl["id"],
  point: Vec2,
  constraints: readonly SketchConstraint2D[] = [],
): SketchEntity2D {
  if (!point.every(Number.isFinite)) return entity;
  const controls = getSketchControls(entity);
  const existing = controls.find((control) => control.id === controlId);
  if (!existing || distance(existing.point, point) <= EPSILON_MM) return entity;
  const dimensioned = hasSketchConstraint(entity, constraints, "dimension");
  switch (entity.kind) {
    case "point": return { ...entity, position_mm: point };
    case "line": {
      const movingStart = controlId === "start";
      const fixed = movingStart ? entity.end_mm : entity.start_mm;
      let next = point;
      if (hasSketchConstraint(entity, constraints, "horizontal")) next = [next[0], fixed[1]];
      if (hasSketchConstraint(entity, constraints, "vertical")) next = [fixed[0], next[1]];
      if (distance(fixed, next) <= EPSILON_MM) return entity;
      if (dimensioned) next = polar(fixed, sizeOf(entity), angle(fixed, next));
      return movingStart ? { ...entity, start_mm: next } : { ...entity, end_mm: next };
    }
    case "rectangle": {
      if (controlId === "start") return { ...entity, origin_mm: point };
      const opposite = createSketchEntity("rect", entity.id, [entity.origin_mm, point]);
      if (opposite?.kind !== "rectangle") return entity;
      return entity.centered ? {
        ...entity, width_mm: opposite.width_mm * 2, height_mm: opposite.height_mm * 2,
      } : { ...entity, ...opposite };
    }
    case "circle": {
      if (controlId === "center") return { ...entity, center_mm: point };
      const radius = distance(entity.center_mm, point);
      return dimensioned || radius <= EPSILON_MM || !Number.isFinite(radius) ? entity : { ...entity, radius_mm: radius };
    }
    case "arc": {
      if (controlId === "center") {
        const translate = ([x, y]: Vec2): Vec2 => [x + point[0] - existing.point[0], y + point[1] - existing.point[1]];
        return { ...entity, center_mm: point, start_mm: translate(entity.start_mm), end_mm: translate(entity.end_mm) };
      }
      const through = controls.find((control) => control.id === "through")?.point;
      if (!through) return entity;
      const arc = arcThroughPoints(entity.id, controlId === "start" ? point : entity.start_mm,
        controlId === "through" ? point : through, controlId === "end" ? point : entity.end_mm);
      if (!arc) return entity;
      const next = { ...entity, ...arc };
      return dimensioned ? resizeSketchEntity(next, sizeOf(entity)) : next;
    }
    case "ellipse":
    case "spline":
    case "spline_blob": return entity;
  }
}

function resizeSketchEntity(entity: SketchEntity2D, size: number): SketchEntity2D {
  if (entity.kind === "line") {
    return { ...entity, end_mm: polar(entity.start_mm, size, angle(entity.start_mm, entity.end_mm)) };
  }
  if (entity.kind === "circle") return { ...entity, radius_mm: size };
  if (entity.kind === "arc") {
    const center = entity.center_mm;
    return { ...entity, start_mm: polar(center, size, angle(center, entity.start_mm)),
      end_mm: polar(center, size, angle(center, entity.end_mm)) };
  }
  return entity;
}

function literalMm(value: number) {
  return { binding: "literal", dimension: "length", value, unit: "mm" } as const;
}

export function updateSketchDimension(data: SketchCanvasData, entityId: string, valueMm: number): SketchCanvasData {
  const entity = data.entities.find((item) => item.id === entityId);
  if (!entity || !Number.isFinite(valueMm) || valueMm <= EPSILON_MM) return data;
  const dimension = findSketchDimension(entity, data.constraints);
  if (dimension?.value.binding !== "literal" || dimension.value.dimension !== "length" || dimension.value.unit !== "mm" ||
      dimension.value.value === valueMm) return data;
  const size = dimension.kind === "diameter" ? valueMm / 2 : valueMm;
  if (size <= EPSILON_MM) return data;
  return {
    ...data,
    entities: data.entities.map((item) => item === entity ? resizeSketchEntity(entity, size) : item),
    constraints: data.constraints.map((item) => item === dimension ? { ...dimension, value: literalMm(valueMm) } : item),
  };
}

export function toggleSketchConstraint(data: SketchCanvasData, entityId: string, kind: SketchCanvasConstraint): SketchCanvasData {
  const entity = data.entities.find((item) => item.id === entityId);
  if (!entity || !getSketchConstraintKinds(entity).includes(kind)) return data;
  if (kind === "coincident") {
    const existing = findCoincident(entityId, data.constraints);
    if (existing) return { ...data, constraints: data.constraints.filter((item) => item !== existing) };
    const nearest = findNearestSketchCoincidence(entity, data.entities);
    return nearest ? { ...data, constraints: [...data.constraints, nearest] } : data;
  }
  if (kind === "dimension") {
    const dimension = findSketchDimension(entity, data.constraints);
    if (dimension) return { ...data, constraints: data.constraints.filter((item) => item !== dimension) };
    const size = sizeOf(entity);
    if (!Number.isFinite(size) || size <= EPSILON_MM) return data;
    const constraint: DimensionConstraint = entity.kind === "line" ? {
      kind: "distance", a: { entity_id: entityId, anchor: "start" }, b: { entity_id: entityId, anchor: "end" },
      value: literalMm(size),
    } : { kind: "diameter", entity: entityId, value: literalMm(size * 2) };
    return { ...data, constraints: [...data.constraints, constraint] };
  }
  const enabled = hasSketchConstraint(entity, data.constraints, kind);
  if (enabled) {
    return { ...data, constraints: data.constraints.filter((item) => item.kind !== kind || item.entity !== entityId) };
  }
  if (entity.kind !== "line") return data;
  const size = sizeOf(entity);
  if (!Number.isFinite(size) || size <= EPSILON_MM) return data;
  const [x, y] = entity.start_mm;
  const end: Vec2 = kind === "horizontal"
    ? [x + (entity.end_mm[0] < x ? -size : size), y]
    : [x, y + (entity.end_mm[1] < y ? -size : size)];
  return {
    ...data,
    entities: data.entities.map((item) => item === entity ? { ...entity, end_mm: end } : item),
    constraints: [
      ...data.constraints.filter((item) => (item.kind !== "horizontal" && item.kind !== "vertical") || item.entity !== entityId),
      { kind, entity: entityId },
    ],
  };
}

function constraintReferencesEntity(constraint: SketchConstraint2D, id: string): boolean {
  switch (constraint.kind) {
    case "horizontal":
    case "vertical":
    case "radius":
    case "diameter": return constraint.entity === id;
    case "point_on_line": return constraint.point.entity_id === id || constraint.line === id;
    case "point_on_circle": return constraint.point.entity_id === id || constraint.circle === id;
    case "symmetric":
    case "coincident":
    case "distance": return constraint.a.entity_id === id || constraint.b.entity_id === id ||
      (constraint.kind === "symmetric" && constraint.axis_line === id);
    case "parallel":
    case "collinear":
    case "perpendicular":
    case "tangent":
    case "concentric":
    case "equal":
    case "angle": return constraint.a === id || constraint.b === id;
  }
}

export function deleteSketchEntity(data: SketchCanvasData, entityId: string): SketchCanvasData {
  if (!data.entities.some((entity) => entity.id === entityId)) return data;
  return {
    entities: data.entities.filter((entity) => entity.id !== entityId),
    constraints: data.constraints.filter((constraint) => !constraintReferencesEntity(constraint, entityId)),
    ...(data.profiles && { profiles: data.profiles.filter((profile) => !profile.entity_ids.includes(entityId)) }),
  };
}

/** Ribbon actions add a constraint once. The canvas badges can also remove it. */
export function applyQuickSketchConstraint(
  data: SketchCanvasData,
  entityId: string | null | undefined,
  kind: "horizontal" | "dimension",
): SketchCanvasData {
  const entity = data.entities.find((item) => item.id === entityId);
  if (!entity || !getSketchConstraintKinds(entity).includes(kind) || hasSketchConstraint(entity, data.constraints, kind)) {
    return data;
  }
  if (kind === "horizontal" && hasSketchConstraint(entity, data.constraints, "vertical")) return data;
  return toggleSketchConstraint(data, entity.id, kind);
}
