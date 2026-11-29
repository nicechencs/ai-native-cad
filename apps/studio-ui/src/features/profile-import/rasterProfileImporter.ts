/**
 * Client-side 2D cross-section raster vectorizer and `@ir_schema(1)` KCL emitter.
 * Supports Style A (dark material on light background), Style B (light material on
 * dark background), and alpha-masked PNG/SVG images.
 */

export interface RasterImageInput {
  readonly width: number;
  readonly height: number;
  /** RGBA pixel buffer (length >= width * height * 4) */
  readonly data: Uint8ClampedArray | Uint8Array | readonly number[];
}

export type CropBoxNormalized = readonly [number, number, number, number];

export interface RasterProfileImportOptions {
  readonly cropBox?: CropBoxNormalized;
  readonly widthMm: number;
  readonly heightMm: number;
  readonly extrudeMm: number;
  readonly partName?: string;
  readonly material?: string;
  readonly simplifyToleranceMm?: number;
  readonly circleFitToleranceMm?: number;
}

export type Point2D = readonly [number, number];

export interface FittedCircleHole {
  readonly kind: "circle";
  readonly id: string;
  readonly centerMm: Point2D;
  readonly radiusMm: number;
  readonly rmsErrorMm: number;
  readonly maxErrorMm: number;
}

export interface PolygonProfileLoop {
  readonly kind: "polygon";
  readonly id: string;
  readonly isOuter: boolean;
  readonly pointsMm: readonly Point2D[];
  readonly areaMm2: number;
}

export type VectorizedProfileLoop = PolygonProfileLoop | FittedCircleHole;

export interface RasterProfileImportResult {
  readonly kcl: string;
  readonly partName: string;
  readonly style: "style_a_dark_on_light" | "style_b_light_on_dark" | "alpha_mask";
  readonly cropRectPx: { readonly x: number; readonly y: number; readonly width: number; readonly height: number };
  readonly outerLoops: readonly PolygonProfileLoop[];
  readonly circleHoles: readonly FittedCircleHole[];
  readonly polygonHoles: readonly PolygonProfileLoop[];
  readonly loops: readonly VectorizedProfileLoop[];
  readonly widthMm: number;
  readonly heightMm: number;
  readonly extrudeMm: number;
}

interface PixelLoop {
  readonly points: readonly Point2D[];
  readonly absAreaPx: number;
  readonly minX: number;
  readonly minY: number;
  readonly maxX: number;
  readonly maxY: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

function roundMm(value: number): number {
  const rounded = Number(value.toFixed(3));
  return Object.is(rounded, -0) ? 0 : rounded;
}

function formatNum(value: number): string {
  const rounded = roundMm(value);
  return Number.isInteger(rounded) ? String(rounded) : String(rounded);
}

export function sanitizePartIdentifier(rawName: string | undefined): string {
  const trimmed = (rawName ?? "").trim();
  if (!trimmed) return "ImportedProfile";
  const ascii = trimmed.replace(/[^A-Za-z0-9_]+/g, "_").replace(/^_+|_+$/g, "");
  if (!ascii) return "ImportedProfile";
  return /^[A-Za-z]/.test(ascii) ? ascii : `Profile_${ascii}`;
}

function normalizeCropRect(
  width: number,
  height: number,
  cropBox?: CropBoxNormalized,
): { readonly x: number; readonly y: number; readonly width: number; readonly height: number } {
  const [rawX0, rawY0, rawX1, rawY1] = cropBox ?? [0, 0, 1, 1];
  if (![rawX0, rawY0, rawX1, rawY1].every(Number.isFinite)) {
    throw new Error("裁剪区域参数无效。");
  }
  const nx0 = clamp(Math.min(rawX0, rawX1), 0, 1);
  const nx1 = clamp(Math.max(rawX0, rawX1), 0, 1);
  const ny0 = clamp(Math.min(rawY0, rawY1), 0, 1);
  const ny1 = clamp(Math.max(rawY0, rawY1), 0, 1);

  const x0 = clamp(Math.floor(nx0 * width), 0, Math.max(0, width - 1));
  const y0 = clamp(Math.floor(ny0 * height), 0, Math.max(0, height - 1));
  const x1 = clamp(Math.ceil(nx1 * width), x0 + 1, width);
  const y1 = clamp(Math.ceil(ny1 * height), y0 + 1, height);

  const cropW = x1 - x0;
  const cropH = y1 - y0;
  if (cropW < 3 || cropH < 3) {
    throw new Error("裁剪区域过小，请扩大 ROI 选区。");
  }
  return { x: x0, y: y0, width: cropW, height: cropH };
}

function computeOtsuThreshold(histogram: Uint32Array, totalCount: number): number {
  let sumAll = 0;
  for (let i = 0; i < 256; i += 1) sumAll += i * histogram[i];

  let sumBg = 0;
  let weightBg = 0;
  let bestVar = -1;
  let bestThreshold = 127.5;

  for (let t = 0; t < 256; t += 1) {
    weightBg += histogram[t];
    if (weightBg === 0) continue;
    const weightFg = totalCount - weightBg;
    if (weightFg === 0) break;

    sumBg += t * histogram[t];
    const meanBg = sumBg / weightBg;
    const meanFg = (sumAll - sumBg) / weightFg;
    const diff = meanBg - meanFg;
    const betweenVar = weightBg * weightFg * diff * diff;
    if (betweenVar > bestVar) {
      bestVar = betweenVar;
      bestThreshold = t + 0.5;
    }
  }
  return bestThreshold;
}

function medianOfSorted(values: number[]): number {
  if (values.length === 0) return 255;
  values.sort((a, b) => a - b);
  const mid = Math.floor(values.length / 2);
  return values.length % 2 === 1 ? values[mid] : 0.5 * (values[mid - 1] + values[mid]);
}

function extractScalarForegroundField(
  image: RasterImageInput,
  crop: { readonly x: number; readonly y: number; readonly width: number; readonly height: number },
): {
  readonly field: Float32Array;
  readonly style: RasterProfileImportResult["style"];
} {
  const { width: srcW, data } = image;
  const { x: x0, y: y0, width: w, height: h } = crop;
  const total = w * h;
  const lum = new Float32Array(total);
  const alpha = new Float32Array(total);
  const hist = new Uint32Array(256);

  let minLum = 255;
  let maxLum = 0;
  let transparentCount = 0;
  let opaqueCount = 0;
  const borderLums: number[] = [];
  const borderAlphas: number[] = [];

  for (let cy = 0; cy < h; cy += 1) {
    const sy = y0 + cy;
    for (let cx = 0; cx < w; cx += 1) {
      const sx = x0 + cx;
      const idx = (sy * srcW + sx) * 4;
      const r = data[idx] ?? 0;
      const g = data[idx + 1] ?? 0;
      const b = data[idx + 2] ?? 0;
      const a = data[idx + 3] ?? 255;
      const l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
      const outIdx = cy * w + cx;
      lum[outIdx] = l;
      alpha[outIdx] = a;

      if (a < 64) transparentCount += 1;
      if (a >= 192) opaqueCount += 1;

      if (l < minLum) minLum = l;
      if (l > maxLum) maxLum = l;
      hist[clamp(Math.round(l), 0, 255)] += 1;

      if (cy === 0 || cy === h - 1 || cx === 0 || cx === w - 1) {
        borderLums.push(l);
        borderAlphas.push(a);
      }
    }
  }

  const borderAlphaMedian = medianOfSorted(borderAlphas);
  const field = new Float32Array(total);

  // Alpha mask mode: transparent background with opaque cross-section
  if (transparentCount > total * 0.02 && opaqueCount > total * 0.01 && borderAlphaMedian < 128) {
    for (let i = 0; i < total; i += 1) {
      field[i] = alpha[i] / 255;
    }
    return { field, style: "alpha_mask" };
  }

  if (maxLum - minLum < 12) {
    throw new Error("未检测到有效的前景截面轮廓，请调整裁剪区域或更换高对比度图像。");
  }

  const threshold = computeOtsuThreshold(hist, total);
  const bgLum = medianOfSorted(borderLums);
  const isStyleB = bgLum < threshold;
  const span = Math.max(12, maxLum - minLum);

  if (isStyleB) {
    // Style B: light material on dark background
    for (let i = 0; i < total; i += 1) {
      const normalized = 0.5 + (lum[i] - threshold) / (span * 0.65);
      field[i] = clamp(normalized, 0, 1);
    }
    return { field, style: "style_b_light_on_dark" };
  }

  // Style A: dark material on light background
  for (let i = 0; i < total; i += 1) {
    const normalized = 0.5 + (threshold - lum[i]) / (span * 0.65);
    field[i] = clamp(normalized, 0, 1);
  }
  return { field, style: "style_a_dark_on_light" };
}

function interpCrossing(v0: number, v1: number): number {
  const denom = v1 - v0;
  if (Math.abs(denom) < 1e-6) return 0.5;
  return clamp((0.5 - v0) / denom, 0.02, 0.98);
}

/**
 * Trace closed contours on a scalar [0, 1] field using Marching Squares at level 0.5
 * with 1-pixel zero-padding so shapes touching the crop border still form closed loops.
 */
function traceMarchingSquaresLoops(field: Float32Array, w: number, h: number): PixelLoop[] {
  const pw = w + 2;
  const ph = h + 2;
  const padded = new Float32Array(pw * ph);
  for (let y = 0; y < h; y += 1) {
    for (let x = 0; x < w; x += 1) {
      padded[(y + 1) * pw + (x + 1)] = field[y * w + x];
    }
  }

  interface DirectedEdge {
    readonly endKey: string;
    readonly startPt: Point2D;
    readonly endPt: Point2D;
  }

  const edgesByStart = new Map<string, DirectedEdge[]>();
  const addSegment = (startKey: string, endKey: string, startPt: Point2D, endPt: Point2D) => {
    const list = edgesByStart.get(startKey);
    const entry: DirectedEdge = { endKey, startPt, endPt };
    if (list) list.push(entry);
    else edgesByStart.set(startKey, [entry]);
  };

  const topKey = (cx: number, cy: number) => `H:${cx},${cy}`;
  const bottomKey = (cx: number, cy: number) => `H:${cx},${cy + 1}`;
  const leftKey = (cx: number, cy: number) => `V:${cx},${cy}`;
  const rightKey = (cx: number, cy: number) => `V:${cx + 1},${cy}`;

  for (let cy = 0; cy < ph - 1; cy += 1) {
    for (let cx = 0; cx < pw - 1; cx += 1) {
      const tl = padded[cy * pw + cx];
      const tr = padded[cy * pw + cx + 1];
      const br = padded[(cy + 1) * pw + cx + 1];
      const bl = padded[(cy + 1) * pw + cx];

      const mask =
        (tl >= 0.5 ? 8 : 0) |
        (tr >= 0.5 ? 4 : 0) |
        (br >= 0.5 ? 2 : 0) |
        (bl >= 0.5 ? 1 : 0);

      if (mask === 0 || mask === 15) continue;

      // Coordinates mapped back to unpadded crop pixel space (center of padded cell (0,0) -> (-0.5,-0.5))
      const topPt = (): Point2D => [cx - 1 + interpCrossing(tl, tr), cy - 1];
      const rightPt = (): Point2D => [cx, cy - 1 + interpCrossing(tr, br)];
      const bottomPt = (): Point2D => [cx - 1 + interpCrossing(bl, br), cy];
      const leftPt = (): Point2D => [cx - 1, cy - 1 + interpCrossing(tl, bl)];

      const emit = (from: "T" | "R" | "B" | "L", to: "T" | "R" | "B" | "L") => {
        const keyOf = (side: "T" | "R" | "B" | "L") =>
          side === "T"
            ? topKey(cx, cy)
            : side === "R"
              ? rightKey(cx, cy)
              : side === "B"
                ? bottomKey(cx, cy)
                : leftKey(cx, cy);
        const ptOf = (side: "T" | "R" | "B" | "L") =>
          side === "T" ? topPt() : side === "R" ? rightPt() : side === "B" ? bottomPt() : leftPt();
        addSegment(keyOf(from), keyOf(to), ptOf(from), ptOf(to));
      };

      switch (mask) {
        case 1:
          emit("L", "B");
          break;
        case 2:
          emit("B", "R");
          break;
        case 3:
          emit("L", "R");
          break;
        case 4:
          emit("R", "T");
          break;
        case 5: {
          const center = 0.25 * (tl + tr + br + bl);
          if (center >= 0.5) {
            emit("T", "R");
            emit("B", "L");
          } else {
            emit("T", "L");
            emit("B", "R");
          }
          break;
        }
        case 6:
          emit("B", "T");
          break;
        case 7:
          emit("L", "T");
          break;
        case 8:
          emit("T", "L");
          break;
        case 9:
          emit("T", "B");
          break;
        case 10: {
          const center = 0.25 * (tl + tr + br + bl);
          if (center >= 0.5) {
            emit("L", "T");
            emit("R", "B");
          } else {
            emit("L", "B");
            emit("R", "T");
          }
          break;
        }
        case 11:
          emit("T", "R");
          break;
        case 12:
          emit("R", "L");
          break;
        case 13:
          emit("R", "B");
          break;
        case 14:
          emit("B", "L");
          break;
      }
    }
  }

  const loops: PixelLoop[] = [];
  const minNoiseArea = Math.max(4, w * h * 0.0004);

  while (edgesByStart.size > 0) {
    const firstIter = edgesByStart.entries().next();
    if (firstIter.done) break;
    const [startKey, list] = firstIter.value;
    const first = list.pop();
    if (!first) {
      edgesByStart.delete(startKey);
      continue;
    }
    if (list.length === 0) edgesByStart.delete(startKey);

    const pts: Point2D[] = [first.startPt];
    let curKey = first.endKey;
    let guard = pw * ph * 4;
    while (curKey !== startKey && guard > 0) {
      guard -= 1;
      const nextList = edgesByStart.get(curKey);
      if (!nextList || nextList.length === 0) break;
      const next = nextList.pop()!;
      if (nextList.length === 0) edgesByStart.delete(curKey);
      pts.push(next.startPt);
      curKey = next.endKey;
    }

    if (curKey !== startKey || pts.length < 3) continue;

    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const [px, py] of pts) {
      if (px < minX) minX = px;
      if (py < minY) minY = py;
      if (px > maxX) maxX = px;
      if (py > maxY) maxY = py;
    }
    const absAreaPx = Math.abs(signedPolygonArea(pts));
    if (absAreaPx < minNoiseArea) continue;

    loops.push({ points: pts, absAreaPx, minX, minY, maxX, maxY });
  }

  return loops;
}

function signedPolygonArea(pts: readonly Point2D[]): number {
  let sum = 0;
  for (let i = 0; i < pts.length; i += 1) {
    const [x1, y1] = pts[i];
    const [x2, y2] = pts[(i + 1) % pts.length];
    sum += x1 * y2 - x2 * y1;
  }
  return 0.5 * sum;
}

function pointInPolygon(pt: Point2D, poly: readonly Point2D[]): boolean {
  const [px, py] = pt;
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i, i += 1) {
    const [xi, yi] = poly[i];
    const [xj, yj] = poly[j];
    const crosses = (yi > py) !== (yj > py) && px < ((xj - xi) * (py - yi)) / (yj - yi) + xi;
    if (crosses) inside = !inside;
  }
  return inside;
}

function interiorProbePoint(poly: readonly Point2D[]): Point2D {
  // Scanline midpoint at vertical center guarantees an interior probe even for concave polygons
  let minY = Infinity;
  let maxY = -Infinity;
  for (const [, y] of poly) {
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  const scanY = 0.5 * (minY + maxY);
  const xs: number[] = [];
  for (let i = 0; i < poly.length; i += 1) {
    const [x1, y1] = poly[i];
    const [x2, y2] = poly[(i + 1) % poly.length];
    if ((y1 <= scanY && y2 > scanY) || (y2 <= scanY && y1 > scanY)) {
      xs.push(x1 + ((scanY - y1) / (y2 - y1)) * (x2 - x1));
    }
  }
  xs.sort((a, b) => a - b);
  if (xs.length >= 2) {
    return [0.5 * (xs[0] + xs[1]), scanY];
  }
  return poly[0];
}

function pointToSegmentDistance(pt: Point2D, a: Point2D, b: Point2D): number {
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const lenSq = dx * dx + dy * dy;
  if (lenSq <= 1e-12) return Math.hypot(pt[0] - a[0], pt[1] - a[1]);
  const t = clamp(((pt[0] - a[0]) * dx + (pt[1] - a[1]) * dy) / lenSq, 0, 1);
  return Math.hypot(pt[0] - (a[0] + t * dx), pt[1] - (a[1] + t * dy));
}

function rdpOpenChain(points: readonly Point2D[], tolerance: number): Point2D[] {
  if (points.length <= 2) return [...points];
  const first = points[0];
  const last = points[points.length - 1];
  let maxDist = -1;
  let splitIdx = -1;
  for (let i = 1; i < points.length - 1; i += 1) {
    const d = pointToSegmentDistance(points[i], first, last);
    if (d > maxDist) {
      maxDist = d;
      splitIdx = i;
    }
  }
  if (maxDist <= tolerance || splitIdx <= 0) {
    return [first, last];
  }
  const left = rdpOpenChain(points.slice(0, splitIdx + 1), tolerance);
  const right = rdpOpenChain(points.slice(splitIdx), tolerance);
  return [...left.slice(0, -1), ...right];
}

function simplifyClosedPolygon(points: readonly Point2D[], tolerance: number): Point2D[] {
  if (points.length <= 4) return [...points];
  // Split at the two most distant vertices along X+Y / farthest from vertex 0
  let idxA = 0;
  let idxB = 0;
  let maxDistFrom0 = -1;
  for (let i = 1; i < points.length; i += 1) {
    const d = Math.hypot(points[i][0] - points[0][0], points[i][1] - points[0][1]);
    if (d > maxDistFrom0) {
      maxDistFrom0 = d;
      idxB = i;
    }
  }
  // Refine idxA as farthest from idxB
  let maxDistFromB = -1;
  for (let i = 0; i < points.length; i += 1) {
    const d = Math.hypot(points[i][0] - points[idxB][0], points[i][1] - points[idxB][1]);
    if (d > maxDistFromB) {
      maxDistFromB = d;
      idxA = i;
    }
  }
  if (idxA === idxB) return [...points];

  const firstChain: Point2D[] = [];
  for (let i = idxA; ; i = (i + 1) % points.length) {
    firstChain.push(points[i]);
    if (i === idxB) break;
  }
  const secondChain: Point2D[] = [];
  for (let i = idxB; ; i = (i + 1) % points.length) {
    secondChain.push(points[i]);
    if (i === idxA) break;
  }

  const simp1 = rdpOpenChain(firstChain, tolerance);
  const simp2 = rdpOpenChain(secondChain, tolerance);
  const merged = [...simp1.slice(0, -1), ...simp2.slice(0, -1)];

  // Remove near-duplicate consecutive vertices
  const deduped: Point2D[] = [];
  for (const pt of merged) {
    const prev = deduped[deduped.length - 1];
    if (!prev || Math.hypot(pt[0] - prev[0], pt[1] - prev[1]) > 1e-3) {
      deduped.push(pt);
    }
  }
  if (
    deduped.length > 2 &&
    Math.hypot(deduped[0][0] - deduped[deduped.length - 1][0], deduped[0][1] - deduped[deduped.length - 1][1]) <= 1e-3
  ) {
    deduped.pop();
  }
  return deduped.length >= 3 ? deduped : [...points];
}

/**
 * Algebraic Kasa circle fit (mean-centered for numerical conditioning).
 * Rejects squares, slots, and non-circular contours via aspect, area, and radial-error gates.
 */
function tryFitCircleHole(
  pointsMm: readonly Point2D[],
  id: string,
  tolMm: number,
): FittedCircleHole | null {
  if (pointsMm.length < 8) return null;

  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  let meanX = 0;
  let meanY = 0;
  for (const [x, y] of pointsMm) {
    meanX += x;
    meanY += y;
    if (x < minX) minX = x;
    if (y < minY) minY = y;
    if (x > maxX) maxX = x;
    if (y > maxY) maxY = y;
  }
  meanX /= pointsMm.length;
  meanY /= pointsMm.length;

  const spanX = maxX - minX;
  const spanY = maxY - minY;
  if (spanX <= 1e-4 || spanY <= 1e-4) return null;
  if (Math.min(spanX, spanY) / Math.max(spanX, spanY) < 0.85) return null;

  let suu = 0;
  let svv = 0;
  let suv = 0;
  let suuu = 0;
  let svvv = 0;
  let suvv = 0;
  let svuu = 0;

  for (const [x, y] of pointsMm) {
    const u = x - meanX;
    const v = y - meanY;
    const u2 = u * u;
    const v2 = v * v;
    suu += u2;
    svv += v2;
    suv += u * v;
    suuu += u2 * u;
    svvv += v2 * v;
    suvv += u * v2;
    svuu += v * u2;
  }

  const det = suu * svv - suv * suv;
  if (Math.abs(det) <= 1e-12) return null;

  const rhsU = 0.5 * (suuu + suvv);
  const rhsV = 0.5 * (svvv + svuu);
  const uc = (rhsU * svv - rhsV * suv) / det;
  const vc = (suu * rhsV - suv * rhsU) / det;
  const cx = meanX + uc;
  const cy = meanY + vc;

  let sumR = 0;
  const radii = new Float64Array(pointsMm.length);
  for (let i = 0; i < pointsMm.length; i += 1) {
    const r = Math.hypot(pointsMm[i][0] - cx, pointsMm[i][1] - cy);
    radii[i] = r;
    sumR += r;
  }
  const radius = sumR / pointsMm.length;
  if (!Number.isFinite(radius) || radius <= 0.1) return null;

  let sumErrSq = 0;
  let maxErr = 0;
  for (let i = 0; i < radii.length; i += 1) {
    const err = Math.abs(radii[i] - radius);
    sumErrSq += err * err;
    if (err > maxErr) maxErr = err;
  }
  const rmsErr = Math.sqrt(sumErrSq / radii.length);

  const areaRatio = Math.abs(signedPolygonArea(pointsMm)) / (Math.PI * radius * radius);
  if (areaRatio < 0.88 || areaRatio > 1.12) return null;

  const rmsGate = Math.max(tolMm, radius * 0.045);
  const maxGate = Math.max(tolMm * 2.2, radius * 0.1);
  if (rmsErr > rmsGate || maxErr > maxGate) return null;

  return {
    kind: "circle",
    id,
    centerMm: [roundMm(cx), roundMm(cy)],
    radiusMm: roundMm(radius),
    rmsErrorMm: roundMm(rmsErr),
    maxErrorMm: roundMm(maxErr),
  };
}

function orientLoop(points: readonly Point2D[], wantCcw: boolean): Point2D[] {
  const area = signedPolygonArea(points);
  if (wantCcw ? area < 0 : area > 0) {
    return [...points].reverse();
  }
  return [...points];
}

const HOLE_DIAMETER_GROUP_TOL_MM = 0.15;

interface HoleDiameterGroup {
  readonly indices: number[];
  sumDiameterMm: number;
}

function groupCircleHoleDiameters(circleHoles: readonly FittedCircleHole[]): {
  readonly paramLines: string[];
  readonly paramNameByHoleIndex: string[];
} {
  if (circleHoles.length === 0) {
    return { paramLines: [], paramNameByHoleIndex: [] };
  }

  const groups: HoleDiameterGroup[] = [];
  const groupIndexByHole = new Array<number>(circleHoles.length);

  circleHoles.forEach((circle, idx) => {
    const diameterMm = circle.radiusMm * 2;
    let bestGroupIdx = -1;
    let bestDelta = Infinity;
    for (let g = 0; g < groups.length; g += 1) {
      const group = groups[g];
      const avg = group.sumDiameterMm / group.indices.length;
      const delta = Math.abs(diameterMm - avg);
      if (delta <= HOLE_DIAMETER_GROUP_TOL_MM && delta < bestDelta) {
        bestDelta = delta;
        bestGroupIdx = g;
      }
    }
    if (bestGroupIdx >= 0) {
      groups[bestGroupIdx].indices.push(idx);
      groups[bestGroupIdx].sumDiameterMm += diameterMm;
      groupIndexByHole[idx] = bestGroupIdx;
    } else {
      const newGroupIdx = groups.length;
      groups.push({ indices: [idx], sumDiameterMm: diameterMm });
      groupIndexByHole[idx] = newGroupIdx;
    }
  });

  const paramLines: string[] = [];
  const groupParamNames: string[] = [];
  groups.forEach((group, g) => {
    const paramName = groups.length === 1 ? "hole_diameter" : `hole_diameter_${g + 1}`;
    const avgDiameterMm = group.sumDiameterMm / group.indices.length;
    groupParamNames.push(paramName);
    paramLines.push(`param ${paramName}: Length = ${formatNum(avgDiameterMm)}mm`);
  });

  const paramNameByHoleIndex = groupIndexByHole.map((g) => groupParamNames[g]);
  return { paramLines, paramNameByHoleIndex };
}

function emitIrSchemaKcl(params: {
  readonly partName: string;
  readonly rawDisplayName: string;
  readonly material: string;
  readonly widthMm: number;
  readonly heightMm: number;
  readonly extrudeMm: number;
  readonly outerLoops: readonly PolygonProfileLoop[];
  readonly circleHoles: readonly FittedCircleHole[];
  readonly polygonHoles: readonly PolygonProfileLoop[];
}): string {
  const {
    partName,
    rawDisplayName,
    material,
    widthMm,
    heightMm,
    extrudeMm,
    outerLoops,
    circleHoles,
    polygonHoles,
  } = params;

  const contractJson = JSON.stringify({
    part_name: partName,
    summary: `2D imported profile (${formatNum(widthMm)} x ${formatNum(heightMm)} x ${formatNum(extrudeMm)} mm)`,
    material,
    manufacturing_method: "EXTRUSION",
  });

  const entityLines: string[] = [];
  const profileLines: string[] = [];
  const constraintLines: string[] = [];
  const { paramLines: holeParamLines, paramNameByHoleIndex } =
    groupCircleHoleDiameters(circleHoles);

  outerLoops.forEach((loop, loopIdx) => {
    const edgeIds: string[] = [];
    for (let i = 0; i < loop.pointsMm.length; i += 1) {
      const a = loop.pointsMm[i];
      const b = loop.pointsMm[(i + 1) % loop.pointsMm.length];
      const edgeId = `outer_${loopIdx}_${i}`;
      edgeIds.push(edgeId);
      entityLines.push(
        `        line("${edgeId}", start = vec2(${formatNum(a[0])}, ${formatNum(a[1])}), end = vec2(${formatNum(b[0])}, ${formatNum(b[1])})),`,
      );
    }
    const quoted = edgeIds.map((id) => `"${id}"`).join(", ");
    profileLines.push(`        loop("${loop.id}", entities = [${quoted}], outer = true),`);
  });

  circleHoles.forEach((circle, idx) => {
    const entityId = `circle_hole_${idx}`;
    const pinId = `circle_pin_${idx}`;
    const cx = formatNum(circle.centerMm[0]);
    const cy = formatNum(circle.centerMm[1]);
    const diameterParam = paramNameByHoleIndex[idx];
    entityLines.push(
      `        circle("${entityId}", center = vec2(${cx}, ${cy}), radius = ${formatNum(circle.radiusMm)}),`,
    );
    entityLines.push(
      `        point("${pinId}", at = vec2(${cx}, ${cy}), fixed = true, construction = true),`,
    );
    profileLines.push(`        loop("${circle.id}", entities = ["${entityId}"]),`);
    constraintLines.push(
      `        coincident(a = anchor("${entityId}", "center"), b = anchor("${pinId}", "point")),`,
    );
    constraintLines.push(
      `        diameter(entity = "${entityId}", value = param(${diameterParam})),`,
    );
  });

  polygonHoles.forEach((loop, holeIdx) => {
    const edgeIds: string[] = [];
    for (let i = 0; i < loop.pointsMm.length; i += 1) {
      const a = loop.pointsMm[i];
      const b = loop.pointsMm[(i + 1) % loop.pointsMm.length];
      const edgeId = `poly_hole_${holeIdx}_${i}`;
      edgeIds.push(edgeId);
      entityLines.push(
        `        line("${edgeId}", start = vec2(${formatNum(a[0])}, ${formatNum(a[1])}), end = vec2(${formatNum(b[0])}, ${formatNum(b[1])})),`,
      );
    }
    const quoted = edgeIds.map((id) => `"${id}"`).join(", ");
    profileLines.push(`        loop("${loop.id}", entities = [${quoted}]),`);
  });

  const displayEscaped = JSON.stringify(rawDisplayName || partName);

  return [
    `@ir_schema(1)`,
    `@graph_id(${JSON.stringify(partName)})`,
    `@unit(length = mm, angle = deg, force = N, pressure = MPa, mass = kg)`,
    ``,
    `param extrude_length: Length = ${formatNum(extrudeMm)}mm`,
    ...holeParamLines,
    ``,
    `@name(${displayEscaped})`,
    `@meta(contract_json = ${JSON.stringify(contractJson)}, role = "design_contract")`,
    `let __design_contract = assert::gate {`,
    `    id = "design_contract",`,
    `    rule = custom(${JSON.stringify(contractJson)}, params = { role = "design_contract" }),`,
    `} -> Bool`,
    ``,
    `@name("截面草图")`,
    `let profile_sketch = sketch_2d {`,
    `    plane = datum(xy),`,
    `    entities = [`,
    ...entityLines,
    `    ],`,
    `    profiles = [`,
    ...profileLines,
    `    ],`,
    ...(constraintLines.length > 0
      ? [`    constraints = [`, ...constraintLines, `    ],`]
      : []),
    `} -> Sketch`,
    ``,
    `@name(${displayEscaped})`,
    `let profile_solid = extrude {`,
    `    sketch = profile_sketch,`,
    `    distance = param(extrude_length),`,
    `} -> Solid`,
    ``,
    `return [profile_solid]`,
    ``,
  ].join("\n");
}

export function vectorizeRasterProfile(
  image: RasterImageInput,
  options: RasterProfileImportOptions,
): RasterProfileImportResult {
  if (!Number.isInteger(image.width) || !Number.isInteger(image.height) || image.width < 3 || image.height < 3) {
    throw new Error("图像尺寸无效（至少需要 3×3 像素）。");
  }
  if (image.data.length < image.width * image.height * 4) {
    throw new Error("RGBA 像素缓冲区长度不足。");
  }
  const { widthMm, heightMm, extrudeMm } = options;
  if (!Number.isFinite(widthMm) || widthMm <= 0 || !Number.isFinite(heightMm) || heightMm <= 0) {
    throw new Error("截面宽度和高度必须大于 0 mm。");
  }
  if (!Number.isFinite(extrudeMm) || extrudeMm <= 0) {
    throw new Error("拉伸长度必须大于 0 mm。");
  }

  const cropRectPx = normalizeCropRect(image.width, image.height, options.cropBox);
  const { field, style } = extractScalarForegroundField(image, cropRectPx);
  const rawLoops = traceMarchingSquaresLoops(field, cropRectPx.width, cropRectPx.height);
  if (rawLoops.length === 0) {
    throw new Error("未能从图像中提取到闭合截面轮廓。");
  }

  // Global bounding box of all traced loops in crop pixel space
  let globalMinX = Infinity;
  let globalMinY = Infinity;
  let globalMaxX = -Infinity;
  let globalMaxY = -Infinity;
  for (const loop of rawLoops) {
    if (loop.minX < globalMinX) globalMinX = loop.minX;
    if (loop.minY < globalMinY) globalMinY = loop.minY;
    if (loop.maxX > globalMaxX) globalMaxX = loop.maxX;
    if (loop.maxY > globalMaxY) globalMaxY = loop.maxY;
  }

  const spanX = Math.max(1e-6, globalMaxX - globalMinX);
  const spanY = Math.max(1e-6, globalMaxY - globalMinY);

  const mapToMm = ([px, py]: Point2D): Point2D => [
    ((px - globalMinX) / spanX - 0.5) * widthMm,
    (0.5 - (py - globalMinY) / spanY) * heightMm,
  ];

  // Sort descending by pixel area so nesting depth check only inspects larger containing loops
  const sortedLoops = [...rawLoops].sort((a, b) => b.absAreaPx - a.absAreaPx);
  const simplifyTolMm = options.simplifyToleranceMm ?? Math.max(0.15, Math.min(widthMm, heightMm) * 0.008);
  const circleFitTolMm = options.circleFitToleranceMm ?? Math.max(0.25, Math.min(widthMm, heightMm) * 0.012);

  const outerLoops: PolygonProfileLoop[] = [];
  const circleHoles: FittedCircleHole[] = [];
  const polygonHoles: PolygonProfileLoop[] = [];
  const loops: VectorizedProfileLoop[] = [];

  for (let i = 0; i < sortedLoops.length; i += 1) {
    const candidate = sortedLoops[i];
    const probe = interiorProbePoint(candidate.points);
    let nestingDepth = 0;
    for (let j = 0; j < i; j += 1) {
      const parent = sortedLoops[j];
      if (
        probe[0] < parent.minX ||
        probe[0] > parent.maxX ||
        probe[1] < parent.minY ||
        probe[1] > parent.maxY
      ) {
        continue;
      }
      if (pointInPolygon(probe, parent.points)) {
        nestingDepth += 1;
      }
    }
    const isOuter = nestingDepth % 2 === 0;
    const denseMm = candidate.points.map(mapToMm);

    if (!isOuter) {
      const holeId = `hole_${circleHoles.length + polygonHoles.length}`;
      const fitted = tryFitCircleHole(denseMm, holeId, circleFitTolMm);
      if (fitted) {
        circleHoles.push(fitted);
        loops.push(fitted);
        continue;
      }
    }

    const simplified = simplifyClosedPolygon(denseMm, simplifyTolMm);
    const oriented = orientLoop(simplified, isOuter).map(([x, y]): Point2D => [roundMm(x), roundMm(y)]);
    const areaMm2 = Math.abs(signedPolygonArea(oriented));
    if (oriented.length < 3 || areaMm2 < 1e-2) continue;

    const polyLoop: PolygonProfileLoop = {
      kind: "polygon",
      id: isOuter ? `outer_${outerLoops.length}` : `hole_${circleHoles.length + polygonHoles.length}`,
      isOuter,
      pointsMm: oriented,
      areaMm2: roundMm(areaMm2),
    };
    if (isOuter) outerLoops.push(polyLoop);
    else polygonHoles.push(polyLoop);
    loops.push(polyLoop);
  }

  if (outerLoops.length === 0) {
    throw new Error("未找到有效的外轮廓，请检查图像对比度或裁剪边界。");
  }

  const partName = sanitizePartIdentifier(options.partName);
  const rawDisplayName = (options.partName ?? "").trim() || partName;
  const material = (options.material ?? "").trim() || "Al-6061-T6";

  const kcl = emitIrSchemaKcl({
    partName,
    rawDisplayName,
    material,
    widthMm,
    heightMm,
    extrudeMm,
    outerLoops,
    circleHoles,
    polygonHoles,
  });

  return {
    kcl,
    partName,
    style,
    cropRectPx,
    outerLoops,
    circleHoles,
    polygonHoles,
    loops,
    widthMm,
    heightMm,
    extrudeMm,
  };
}

export function importRasterProfileToKcl(
  image: RasterImageInput,
  options: RasterProfileImportOptions,
): string {
  return vectorizeRasterProfile(image, options).kcl;
}
