import type { GdtCharacteristic, MaterialModifier, PmiAnnotation3D, PmiPayload, Vec3, WeldType } from "../../types/scene.ts";

export interface PmiLabelLines {
  readonly primaryText: string;
  readonly upperTol?: string;
  readonly lowerTol?: string;
  readonly boxSegments?: readonly string[];
  readonly category: "dim" | "datum" | "gdt" | "roughness" | "weld" | "balloon" | "note";
}

const GDT_SYMBOLS: Readonly<Record<GdtCharacteristic, string>> = {
  straightness: "⏤",
  flatness: "⏥",
  circularity: "○",
  cylindricity: "⌭",
  profile_of_line: "⌒",
  profile_of_surface: "⌓",
  parallelism: "∥",
  perpendicularity: "⟂",
  angularity: "∠",
  position: "⌖",
  concentricity: "◎",
  symmetry: "⌯",
  circular_runout: "↗",
  total_runout: "⌰",
};

const MODIFIER_SYMBOLS: Readonly<Record<MaterialModifier, string>> = { rfs: "Ⓢ", mmc: "Ⓜ", lmc: "Ⓛ" };
const WELD_SYMBOLS: Readonly<Record<WeldType, string>> = {
  fillet: "⊿",
  v_groove: "∨",
  bevel_groove: "|/",
  double_v_groove: "×",
  plug: "▱",
  spot: "○",
  seam: "═",
};

function signedTolerance(value: number): string {
  if (value === 0) return "0";
  return value > 0 ? `+${value}` : `−${Math.abs(value)}`;
}

function materialSymbol(modifier: MaterialModifier | null | undefined): string {
  return modifier == null ? "" : MODIFIER_SYMBOLS[modifier];
}

export function formatPmiLabelLines(payload: PmiPayload): PmiLabelLines | undefined {
  switch (payload?.kind) {
    case "dimension": {
      const { dim_kind, nominal, prefix, suffix, tolerance, unit } = payload;
      const mark = prefix ?? (dim_kind === "diameter" ? "⌀" : dim_kind === "radius" ? "R" : "");
      const nominalText = `${mark}${nominal}${unit === "°" ? unit : unit ? ` ${unit}` : ""}`;
      const fit = tolerance?.kind === "iso_fit" ? tolerance.code : "";
      const primaryText = payload.display_text || [nominalText, fit, suffix].filter(Boolean).join(" ");
      const label = { category: "dim", primaryText } as const;
      switch (tolerance?.kind) {
        case "reference":
          return { ...label, primaryText: /^\(.*\)$/.test(primaryText) ? primaryText : `(${primaryText})` };
        case "symmetric": {
          const magnitude = Math.abs(tolerance.plus_minus_mm);
          return { ...label, upperTol: signedTolerance(magnitude), lowerTol: signedTolerance(-magnitude) };
        }
        case "limits":
          return { ...label, upperTol: signedTolerance(tolerance.upper_mm), lowerTol: signedTolerance(tolerance.lower_mm) };
        case "iso_fit":
          return {
            ...label,
            ...(tolerance.upper_mm == null ? {} : { upperTol: signedTolerance(tolerance.upper_mm) }),
            ...(tolerance.lower_mm == null ? {} : { lowerTol: signedTolerance(tolerance.lower_mm) }),
          };
        default:
          return label;
      }
    }
    case "datum":
      return { category: "datum", primaryText: `[${payload.label}]`, boxSegments: [payload.label] };
    case "gdt": {
      const boxSegments = [
        GDT_SYMBOLS[payload.characteristic],
        `${payload.diameter_zone ? "⌀" : ""}${payload.tolerance_mm}${materialSymbol(payload.modifier)}`,
        ...(payload.datums ?? []).map(({ label, modifier }) => `${label}${materialSymbol(modifier)}`),
      ];
      return { category: "gdt", primaryText: boxSegments.join(" "), boxSegments };
    }
    case "roughness":
      return {
        category: "roughness",
        primaryText: [payload.parameter, payload.value_um, payload.extra_note].filter((part) => part != null && part !== "").join(" "),
      };
    case "weld":
      return {
        category: "weld",
        primaryText: [payload.leg_size_mm, WELD_SYMBOLS[payload.weld_type], payload.pitch_mm, payload.tail_note]
          .filter((part) => part != null && part !== "").join(" "),
      };
    case "balloon":
      return { category: "balloon", primaryText: String(payload.item_number) };
    case "note":
      return { category: "note", primaryText: payload.text };
    default:
      return undefined;
  }
}

type ScreenPoint = readonly [number, number];

interface HitBox {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface ProjectedPmiItem {
  readonly id: string;
  readonly anchorScreen: ScreenPoint;
  /** Center of the label after viewport fitting and overlap adjustment. */
  readonly labelScreen: ScreenPoint;
  readonly formatted: PmiLabelLines;
  /** Uniform downscale for labels larger than the viewport. */
  readonly labelScale: number;
  readonly hitBox: HitBox;
}

interface PmiLayoutOptions {
  readonly width: number;
  readonly height: number;
  readonly project3D: (x: number, y: number, z: number, componentId?: string) => readonly [number, number, number];
  readonly measureText?: (text: string, fontSize: number) => number;
}

export const PMI_LABEL_FONT_SIZE = 13;
export const PMI_TOL_FONT_SIZE = 10;
export const PMI_LABEL_LINE_HEIGHT = 16;
export const PMI_LABEL_PADDING = 6;
export const PMI_ROUGHNESS_MARK_WIDTH = 16;

const ORIGIN: Vec3 = [0, 0, 0];
const MARGIN = 4;
const LABEL_GAP = 4;
const LABEL_NUDGES = [0, 1, -1, 2, -2, 3, -3];

function overlaps(a: HitBox, b: HitBox): boolean {
  return a.x < b.x + b.width + LABEL_GAP && b.x < a.x + a.width + LABEL_GAP
    && a.y < b.y + b.height + LABEL_GAP && b.y < a.y + a.height + LABEL_GAP;
}

export function layoutProjectedPmi(
  annotations: readonly PmiAnnotation3D[],
  { width, height, project3D, measureText = (text, size) => Array.from(text).length * size }: PmiLayoutOptions,
): readonly ProjectedPmiItem[] {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 2 * MARGIN || height <= 2 * MARGIN) return [];

  const items: ProjectedPmiItem[] = [];
  for (const { id, anchor, payload } of annotations) {
    const formatted = formatPmiLabelLines(payload);
    if (!formatted) continue;
    const componentId = anchor?.component_id ?? undefined;
    const [x, y, z] = anchor?.point_mm ?? ORIGIN;
    const [ax, ay, depth] = project3D(x, y, z, componentId);
    if (![ax, ay, depth].every(Number.isFinite) || ax < 0 || ax > width || ay < 0 || ay > height) continue;

    const [dx, dy, dz] = anchor?.text_offset_mm ?? ORIGIN;
    const [lx, ly, labelDepth] = project3D(x + dx, y + dy, z + dz, componentId);
    if (![lx, ly, labelDepth].every(Number.isFinite)) continue;

    const { primaryText, boxSegments, upperTol, lowerTol, category } = formatted;
    const lines = primaryText.split(/\r?\n/);
    const primaryWidth = lines.reduce((max, line) => Math.max(max, measureText(line, PMI_LABEL_FONT_SIZE)), 0);
    let boxWidth = primaryWidth + 2 * PMI_LABEL_PADDING;
    let boxHeight = lines.length * PMI_LABEL_LINE_HEIGHT + 6;
    if (boxSegments) {
      boxWidth = boxSegments.reduce((sum, text) => sum + measureText(text, PMI_LABEL_FONT_SIZE) + 2 * PMI_LABEL_PADDING, 0);
    } else if (upperTol !== undefined || lowerTol !== undefined) {
      boxWidth += LABEL_GAP + Math.max(measureText(upperTol ?? "", PMI_TOL_FONT_SIZE), measureText(lowerTol ?? "", PMI_TOL_FONT_SIZE));
      boxHeight = Math.max(boxHeight, 2 * PMI_TOL_FONT_SIZE + 6);
    } else if (category === "balloon") {
      boxWidth = boxHeight = Math.max(boxWidth, boxHeight);
    } else if (category === "roughness") {
      boxWidth += PMI_ROUGHNESS_MARK_WIDTH;
    }
    if (!Number.isFinite(boxWidth) || boxWidth <= 0) continue;
    const labelScale = Math.min(1, (width - 2 * MARGIN) / boxWidth, (height - 2 * MARGIN) / boxHeight);
    boxWidth *= labelScale;
    boxHeight *= labelScale;

    // Supply a short leader when the offset projects onto the anchor itself.
    const coincident = Math.hypot(lx - ax, ly - ay) < 2;
    const preferredX = coincident ? ax + (ax < width / 2 ? 1 : -1) * (boxWidth / 2 + 14) : lx;
    const preferredY = coincident ? ay - 14 : ly;
    const left = Math.min(width - MARGIN - boxWidth, Math.max(MARGIN, preferredX - boxWidth / 2));
    const top = Math.min(height - MARGIN - boxHeight, Math.max(MARGIN, preferredY - boxHeight / 2));

    // Fill the preferred column first, then try nearby columns on both sides.
    placeLabel: for (const column of LABEL_NUDGES) {
      const candidateX = left + column * (boxWidth + LABEL_GAP);
      if (candidateX < MARGIN || candidateX + boxWidth > width - MARGIN) continue;
      for (const row of LABEL_NUDGES) {
        const candidateY = top + row * (boxHeight + LABEL_GAP);
        if (candidateY < MARGIN || candidateY + boxHeight > height - MARGIN) continue;
        const hitBox = { x: candidateX, y: candidateY, width: boxWidth, height: boxHeight };
        if (items.some((item) => overlaps(hitBox, item.hitBox))) continue;
        items.push({
          id,
          anchorScreen: [ax, ay],
          labelScreen: [candidateX + boxWidth / 2, candidateY + boxHeight / 2],
          formatted,
          labelScale,
          hitBox,
        });
        break placeLabel;
      }
    }
  }
  return items;
}

export function hitTestPmiOverlay(items: readonly ProjectedPmiItem[], x: number, y: number): ProjectedPmiItem | undefined {
  return items.findLast(({ hitBox }) => x >= hitBox.x && x <= hitBox.x + hitBox.width
    && y >= hitBox.y && y <= hitBox.y + hitBox.height);
}
