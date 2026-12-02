import { normalizeBcp47Locale } from "../../../../../packages/workbench-shared/src/i18n/index.ts";
import { translateStudio } from "../../core/i18n/catalog.ts";

// The Studio drawing renderers emit standalone SVG sheets. Interpret their SVG directly,
// so export works without a DOM, a canvas, or access to the preview's zoom and pan.
type Point = readonly [number, number];
type Matrix = readonly [number, number, number, number, number, number];
type Style = Record<string, string>;

interface SvgElement {
  readonly name: string;
  readonly attributes: Record<string, string>;
  readonly parent: SvgElement | null;
  readonly children: (SvgElement | string)[];
}

const NUMBER = "[+-]?(?:\\d*\\.\\d+|\\d+\\.?\\d*)(?:[eE][+-]?\\d+)?";
const SVG_NUMBERS = new RegExp(NUMBER, "g");
const LENGTH = new RegExp(`^(${NUMBER})(px|pt|pc|mm|cm|in|Q|%)?$`, "i");
const POINTS_PER_PX = 72 / 96;
const UNIT_IN_PX: Readonly<Record<string, number>> = {
  px: 1, pt: 1 / POINTS_PER_PX, pc: 16, mm: 96 / 25.4, cm: 96 / 2.54, in: 96, q: 96 / 101.6,
};
const DEFAULT_STYLE: Style = {
  color: "black", fill: "black", "fill-rule": "nonzero", stroke: "none", "stroke-width": "1",
  "stroke-linecap": "butt", "stroke-linejoin": "miter", "stroke-miterlimit": "4",
  "stroke-dasharray": "none", "stroke-dashoffset": "0", "stroke-opacity": "1", "fill-opacity": "1",
  "font-size": "16", "font-family": "sans-serif", "font-weight": "normal", "font-style": "normal", "text-anchor": "start",
  visibility: "visible", "marker-start": "none", "marker-end": "none",
};

function numbers(source: string): number[] {
  return (source.match(SVG_NUMBERS) ?? []).map(Number);
}

function length(value: string | undefined, basis = 0, fallback = 0): number {
  const parts = value?.trim().match(LENGTH);
  if (!parts) return fallback;
  const amount = Number(parts[1]);
  if (!Number.isFinite(amount)) return fallback;
  const unit = parts[2]?.toLowerCase() ?? "px";
  return unit === "%" ? amount / 100 * basis : amount * UNIT_IN_PX[unit];
}

function pdfNumber(value: number): string {
  if (!Number.isFinite(value) || Math.abs(value) >= 1e21) throw new Error("SVG coordinate is out of range");
  return value.toFixed(6).replace(/\.?0+$/, "").replace(/^-0$/, "0");
}

function operands(values: readonly number[]): string {
  return values.map(pdfNumber).join(" ");
}

const XML_ENTITIES: Readonly<Record<string, string>> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };

function xmlText(value: string): string {
  return value.replace(/&(#x[\da-f]+|#\d+|amp|lt|gt|quot|apos);/gi, (entity, name: string) => {
    if (!name.startsWith("#")) return XML_ENTITIES[name] ?? entity;
    const code = name[1].toLowerCase() === "x" ? parseInt(name.slice(2), 16) : Number(name.slice(1));
    return code <= 0x10ffff ? String.fromCodePoint(code) : "�";
  });
}

function parseSvg(markup: string): SvgElement {
  const tokens = /<!--[\s\S]*?-->|<!\[CDATA\[[\s\S]*?\]\]>|<\?[\s\S]*?\?>|<\/?[\w:-]+(?:"[^"]*"|'[^']*'|[^"'<>])*?>|[^<]+/g;
  const attributes = /([\w:.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
  const stack: SvgElement[] = [];
  let root: SvgElement | undefined;
  let offset = 0;
  for (const match of markup.matchAll(tokens)) {
    if (match.index !== offset) throw new Error("Invalid drawing SVG markup");
    const token = match[0];
    offset += token.length;
    if (token.startsWith("<!--") || token.startsWith("<?")) continue;
    const parent = stack[stack.length - 1] ?? null;
    if (token.startsWith("<![CDATA[")) {
      parent?.children.push(token.slice(9, -3));
    } else if (token.startsWith("</")) {
      if (parent?.name !== token.slice(2, -1).trim()) throw new Error("Invalid drawing SVG markup");
      stack.pop();
    } else if (token.startsWith("<")) {
      const name = token.match(/^<([\w:-]+)/)![1];
      const node: SvgElement = {
        name,
        attributes: Object.fromEntries(
          Array.from(token.slice(name.length + 1).matchAll(attributes), ([, key, double, single]) =>
            [key, xmlText(double ?? single)]),
        ),
        parent,
        children: [],
      };
      if (parent) parent.children.push(node);
      else if (root) throw new Error("Invalid drawing SVG markup");
      else root = node;
      if (!token.endsWith("/>")) stack.push(node);
    } else if (parent) {
      parent.children.push(xmlText(token));
    } else if (token.trim()) {
      throw new Error("Invalid drawing SVG markup");
    }
  }
  if (offset !== markup.length || stack.length || root?.name !== "svg") throw new Error("Expected a drawing SVG");
  return root;
}

function childElements(node: SvgElement): SvgElement[] {
  return node.children.filter((child): child is SvgElement => typeof child !== "string");
}

function textContent(node: SvgElement): string {
  return node.children.map((child) => typeof child === "string" ? child : textContent(child)).join("");
}

interface StyleRule {
  readonly selector: readonly string[];
  readonly specificity: number;
  readonly declarations: Style;
}

function declarations(style: string): Style {
  return Object.fromEntries(
    [...style.matchAll(/([\w-]+)\s*:\s*([^;]+)\s*;?/g)].map(([, key, value]) => [key, value.trim()]),
  );
}

function readRules(source: string): StyleRule[] {
  const rules: StyleRule[] = [];
  for (const [, selectors, style] of source.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const values = declarations(style);
    for (const selector of selectors.split(",")) {
      const parts = selector.trim().split(/\s+/);
      if (!parts.every((part) => /^(?:[\w-]+|\*)?(?:[.#][\w-]+)*$/.test(part))) continue;
      const specificity = parts.reduce((sum, part) => sum
        + (part.match(/#/g)?.length ?? 0) * 100
        + (part.match(/\./g)?.length ?? 0) * 10
        + Number(/^\w/.test(part)), 0);
      rules.push({ selector: parts, specificity, declarations: values });
    }
  }
  return rules;
}

function matchesElement(node: SvgElement, part: string): boolean {
  const tag = part.match(/^[\w-]+/)?.[0];
  if (tag && tag !== node.name) return false;
  const classes = (node.attributes.class ?? "").split(/\s+/);
  return [...part.matchAll(/([.#])([\w-]+)/g)].every(([, kind, name]) =>
    kind === "#" ? node.attributes.id === name : classes.includes(name));
}

function matchesRule(node: SvgElement, selector: readonly string[]): boolean {
  let index = selector.length - 1;
  if (!matchesElement(node, selector[index--])) return false;
  let ancestor = node.parent;
  while (index >= 0 && ancestor) {
    if (matchesElement(ancestor, selector[index])) index--;
    ancestor = ancestor.parent;
  }
  return index < 0;
}

function elementStyle(node: SvgElement, inherited: Style, rules: readonly StyleRule[]): Style {
  const style: Style = Object.create(null);
  const priority: Record<string, number> = Object.create(null);
  const apply = (key: string, value: string, specificity: number) => {
    const important = /\s*!important$/i;
    const rank = specificity + (important.test(value) ? 1e6 : 0);
    if (rank >= (priority[key] ?? -1)) {
      style[key] = value.replace(important, "");
      priority[key] = rank;
    }
  };
  for (const [key, value] of Object.entries(node.attributes)) apply(key, value, 0);
  for (const rule of rules) {
    if (matchesRule(node, rule.selector)) {
      for (const [key, value] of Object.entries(rule.declarations)) apply(key, value, rule.specificity);
    }
  }
  for (const [key, value] of Object.entries(declarations(node.attributes.style ?? ""))) apply(key, value, 1e5);
  for (const key of Object.keys(DEFAULT_STYLE)) {
    if (!style[key] || style[key] === "inherit") style[key] = inherited[key];
  }
  if (style["font-size"].endsWith("%")) {
    style["font-size"] = String(length(style["font-size"], length(inherited["font-size"])));
  }
  return style;
}

function rotation(degrees: number): Matrix {
  const angle = degrees * Math.PI / 180;
  return [Math.cos(angle), Math.sin(angle), -Math.sin(angle), Math.cos(angle), 0, 0];
}

function translation(x: number, y: number): Matrix {
  return [1, 0, 0, 1, x, y];
}

function transforms(source: string): Matrix[] {
  const matrices: Matrix[] = [];
  for (const [, kind, args] of source.matchAll(/([a-zA-Z]+)\s*\(([^)]*)\)/g)) {
    const values = numbers(args);
    const [x = 0, y = 0, z = 0, d, e, f] = values;
    switch (kind) {
      case "matrix":
        if (values.length === 6) matrices.push([x, y, z, d, e, f]);
        break;
      case "translate":
        matrices.push(translation(x, y));
        break;
      case "scale":
        matrices.push([x, 0, 0, values[1] ?? x, 0, 0]);
        break;
      case "rotate":
        if (values.length === 3) matrices.push(translation(y, z));
        matrices.push(rotation(x));
        if (values.length === 3) matrices.push(translation(-y, -z));
        break;
      case "skewX":
      case "skewY": {
        const skew = Math.tan(x * Math.PI / 180);
        matrices.push([1, kind === "skewY" ? skew : 0, kind === "skewX" ? skew : 0, 1, 0, 0]);
        break;
      }
    }
  }
  return matrices;
}

function matrixOperator(matrix: Matrix): string {
  return `${operands(matrix)} cm`;
}

function matrixScale([a, b, c, d]: Matrix): number {
  return Math.sqrt(Math.abs(a * d - b * c));
}

function cubic(control1: Point, control2: Point, end: Point): string {
  return `${operands([...control1, ...control2, ...end])} c`;
}

// Convert SVG's endpoint-parameterized arc into cubic Bézier segments of at most 90°.
function arc(start: Point, end: Point, [rx, ry, angle, large, sweep]: number[]): string[] {
  if (start[0] === end[0] && start[1] === end[1]) return [];
  if (!rx || !ry) return [`${operands(end)} l`];
  rx = Math.abs(rx);
  ry = Math.abs(ry);
  const [cos, sin] = rotation(angle);
  const dx = (start[0] - end[0]) / 2;
  const dy = (start[1] - end[1]) / 2;
  const x = cos * dx + sin * dy;
  const y = cos * dy - sin * dx;
  const scale = Math.hypot(x / rx, y / ry);
  rx *= Math.max(scale, 1);
  ry *= Math.max(scale, 1);
  const ratio = (x / rx) ** 2 + (y / ry) ** 2;
  const sign = Boolean(large) === Boolean(sweep) ? -1 : 1;
  const factor = sign * Math.sqrt(Math.max(0, 1 / ratio - 1));
  const cx = factor * rx * y / ry;
  const cy = -factor * ry * x / rx;
  const centerX = cos * cx - sin * cy + (start[0] + end[0]) / 2;
  const centerY = sin * cx + cos * cy + (start[1] + end[1]) / 2;
  let from = Math.atan2((y - cy) / ry, (x - cx) / rx);
  let delta = Math.atan2((-y - cy) / ry, (-x - cx) / rx) - from;
  if (sweep && delta < 0) delta += 2 * Math.PI;
  if (!sweep && delta > 0) delta -= 2 * Math.PI;
  const count = Math.ceil(Math.abs(delta) / (Math.PI / 2));
  const step = delta / count;
  const point = (t: number, tangent: number): Point => {
    const px = rx * (Math.cos(t) - tangent * Math.sin(t));
    const py = ry * (Math.sin(t) + tangent * Math.cos(t));
    return [centerX + cos * px - sin * py, centerY + sin * px + cos * py];
  };
  const operators: string[] = [];
  for (let index = 0; index < count; index++) {
    const to = from + step;
    const tangent = 4 / 3 * Math.tan(step / 4);
    operators.push(cubic(point(from, tangent), point(to, -tangent), index === count - 1 ? end : point(to, 0)));
    from = to;
  }
  return operators;
}

const PATH_ARITY: Readonly<Record<string, number>> = { M: 2, L: 2, H: 1, V: 1, C: 6, S: 4, Q: 4, T: 2, A: 7 };

function pathOperators(data: string): string[] {
  // Arc flags are single digits and may be followed immediately by the next flag or coordinate.
  const tokenPattern = new RegExp(`[\\s,]*(${NUMBER}|[a-zA-Z])`, "y");
  const flagPattern = /[\s,]*([01])/y;
  let cursor = 0;
  const read = (pattern: RegExp): string | undefined => {
    pattern.lastIndex = cursor;
    const token = pattern.exec(data);
    if (token) cursor = pattern.lastIndex;
    return token?.[1];
  };
  const operators: string[] = [];
  let current: Point = [0, 0];
  let subpath = current;
  let control = current;
  let previous = "";
  let command = "";
  while (cursor < data.length) {
    const offset = cursor;
    const token = read(tokenPattern);
    if (!token) break;
    if (/^[a-z]$/i.test(token)) command = token;
    else cursor = offset;
    const type = command.toUpperCase();
    if (!operators.length && type !== "M") break;
    if (type === "Z") {
      operators.push("h");
      current = subpath;
      previous = type;
      command = "";
      continue;
    }
    const count = PATH_ARITY[type];
    if (!count) break;
    const args: number[] = [];
    for (let index = 0; index < count; index++) {
      const value = Number(read(type === "A" && (index === 3 || index === 4) ? flagPattern : tokenPattern));
      if (!Number.isFinite(value)) break;
      args.push(value);
    }
    if (args.length !== count) break;
    const relative = command !== type;
    const x: number = relative ? current[0] : 0;
    const y: number = relative ? current[1] : 0;
    const point = (index: number): Point => [x + args[index], y + args[index + 1]];
    const reflection: Point = [2 * current[0] - control[0], 2 * current[1] - control[1]];
    let end = point(count - 2);
    switch (type) {
      case "M":
        subpath = end;
        operators.push(`${operands(end)} m`);
        command = relative ? "l" : "L";
        break;
      case "H":
        end = [x + args[0], current[1]];
        operators.push(`${operands(end)} l`);
        break;
      case "V":
        end = [current[0], y + args[0]];
        operators.push(`${operands(end)} l`);
        break;
      case "L":
        operators.push(`${operands(end)} l`);
        break;
      case "C":
      case "S": {
        const first = type === "C" ? point(0) : /[CS]/.test(previous) ? reflection : current;
        control = point(count - 4);
        operators.push(cubic(first, control, end));
        break;
      }
      case "Q":
      case "T": {
        control = type === "Q" ? point(0) : /[QT]/.test(previous) ? reflection : current;
        const towardControl = ([a, b]: Point): Point => [(a + 2 * control[0]) / 3, (b + 2 * control[1]) / 3];
        operators.push(cubic(towardControl(current), towardControl(end), end));
        break;
      }
      case "A":
        operators.push(...arc(current, end, args));
        break;
    }
    current = end;
    previous = type;
  }
  return operators;
}
interface Viewport {
  readonly width: number;
  readonly height: number;
}

function geometry(node: SvgElement, style: Style, viewport: Viewport): string[] {
  const { attributes } = node;
  const x = (key: string) => length(style[key], viewport.width);
  const y = (key: string) => length(style[key], viewport.height);
  switch (node.name) {
    case "line":
      return [`${operands([x("x1"), y("y1")])} m`, `${operands([x("x2"), y("y2")])} l`];
    case "rect": {
      const left = x("x");
      const top = y("y");
      const width = x("width");
      const height = y("height");
      if (width <= 0 || height <= 0) return [];
      const rx = Math.min(width / 2, style.rx ? x("rx") : y("ry"));
      const ry = Math.min(height / 2, style.ry ? y("ry") : x("rx"));
      if (rx <= 0 || ry <= 0) return [`${operands([left, top, width, height])} re`];
      const right = left + width;
      const bottom = top + height;
      const corner = [rx, ry, 0, 0, 1];
      return [
        `${operands([left + rx, top])} m`, `${operands([right - rx, top])} l`,
        ...arc([right - rx, top], [right, top + ry], corner), `${operands([right, bottom - ry])} l`,
        ...arc([right, bottom - ry], [right - rx, bottom], corner), `${operands([left + rx, bottom])} l`,
        ...arc([left + rx, bottom], [left, bottom - ry], corner), `${operands([left, top + ry])} l`,
        ...arc([left, top + ry], [left + rx, top], corner), "h",
      ];
    }
    case "circle":
    case "ellipse": {
      const cx = x("cx");
      const cy = y("cy");
      const r = length(style.r, Math.hypot(viewport.width, viewport.height) / Math.SQRT2);
      const rx = node.name === "circle" ? r : x("rx");
      const ry = node.name === "circle" ? r : y("ry");
      if (rx <= 0 || ry <= 0) return [];
      const left: Point = [cx - rx, cy];
      const right: Point = [cx + rx, cy];
      const half = [rx, ry, 0, 0, 1];
      return [`${operands(left)} m`, ...arc(left, right, half), ...arc(right, left, half), "h"];
    }
    case "polygon":
    case "polyline": {
      const points = numbers(attributes.points ?? "");
      const operators: string[] = [];
      for (let index = 0; index + 1 < points.length; index += 2) {
        operators.push(`${operands(points.slice(index, index + 2))} ${index === 0 ? "m" : "l"}`);
      }
      if (operators.length && node.name === "polygon") operators.push("h");
      return operators;
    }
    case "path":
      return pathOperators(attributes.d ?? "");
    default:
      return [];
  }
}

const NAMED_COLORS: Readonly<Record<string, string>> = {
  black: "#000", white: "#fff", red: "#f00", green: "#008000", blue: "#00f", gray: "#808080",
  grey: "#808080", silver: "#c0c0c0", yellow: "#ff0", orange: "#ffa500", purple: "#800080",
  lime: "#0f0", navy: "#000080", teal: "#008080", aqua: "#0ff", cyan: "#0ff", fuchsia: "#f0f",
  magenta: "#f0f", maroon: "#800000", olive: "#808000", rebeccapurple: "#663399",
};

function clamp(value: number): number {
  return Math.min(1, Math.max(0, value));
}

function opacity(value: string | undefined): number {
  return clamp(length(value, 1, 1));
}

function rgb(source: string, currentColor: string): number[] | null {
  const value = (source.toLowerCase() === "currentcolor" ? currentColor : source).toLowerCase();
  if (value === "none") return null;
  if (value === "transparent") return [0, 0, 0, 0];
  const hex = NAMED_COLORS[value] ?? value;
  if (/^#(?:[\da-f]{3,4}|[\da-f]{6}|[\da-f]{8})$/.test(hex)) {
    const channels = hex.slice(1).match(hex.length <= 5 ? /./g : /../g)!;
    return channels.map((channel) => parseInt(channel.length === 1 ? channel.repeat(2) : channel, 16) / 255);
  }
  const functional = value.match(/^rgba?\(([^)]+)\)$/);
  if (functional) {
    const channels = functional[1].trim().split(/[\s,/]+/);
    if (channels.length === 3 || channels.length === 4) {
      return channels.map((channel, index) => {
        const fraction = channel.endsWith("%") ? length(channel, 1) : Number(channel) / (index === 3 ? 1 : 255);
        return Number.isFinite(fraction) ? clamp(fraction) : 0;
      });
    }
  }
  return null;
}

function strokeOperators(style: Style, color: number[], width: number): string[] {
  const cap = Math.max(0, ["butt", "round", "square"].indexOf(style["stroke-linecap"]));
  const join = Math.max(0, ["miter", "round", "bevel"].indexOf(style["stroke-linejoin"]));
  const lengths = (style["stroke-dasharray"].match(new RegExp(`${NUMBER}(?:px|pt|pc|mm|cm|in|q)?`, "gi")) ?? [])
    .map((dash) => length(dash));
  let dashes = lengths.every((dash) => dash >= 0) && lengths.some((dash) => dash > 0) ? lengths : [];
  if (dashes.length % 2) dashes = dashes.concat(dashes);
  const period = dashes.reduce((sum, dash) => sum + dash, 0);
  const phase = period ? ((length(style["stroke-dashoffset"]) % period) + period) % period : 0;
  return [
    `${operands(color.slice(0, 3))} RG`, `${pdfNumber(width)} w`,
    `${cap} J`, `${join} j`,
    `${pdfNumber(Math.max(1, length(style["stroke-miterlimit"], 0, 4)))} M`,
    `[${operands(dashes)}] ${pdfNumber(phase)} d`,
  ];
}

// PDF's standard Helvetica and Courier faces use WinAnsi. Encode the text as
// hex so the PDF stream stays ASCII even when a drawing contains Unicode.
const WIN_ANSI_EXTENDED = "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\0‘’“”•–—˜™š›œ\0žŸ";
const HELVETICA_WIDTHS = [
  278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
  556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015,
  667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722,
  667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333,
  556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333,
  500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
const HELVETICA_BOLD_WIDTHS = [
  278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278,
  556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975,
  722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722,
  667, 611, 722, 667, 944, 667, 667, 611, 333, 278, 333, 584, 556, 333,
  556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611, 611, 611, 389,
  556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];
const LATIN_FONT_NAMES = [
  "Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique",
  "Courier", "Courier-Bold", "Courier-Oblique", "Courier-BoldOblique",
];
const CJK_FONT = LATIN_FONT_NAMES.length;
const JAPANESE_KANA = /[\u3040-\u30ff\u31f0-\u31ff\uff66-\uff9f]/;
const EXTRA_LATIN_WIDTHS: Readonly<Record<string, number>> = {
  "–": 556,
  "—": 1000,
  "…": 1000,
  "ß": 611,
  "°": 400,
  "Ø": 778,
  "Æ": 1000,
};
const ENGINEERING_SYMBOL_PATHS: Readonly<Record<string, readonly string[]>> = {
  "⌀": [
    "215 400 m",
    ...arc([215, 400], [785, 400], [285, 285, 0, 0, 1]),
    ...arc([785, 400], [215, 400], [285, 285, 0, 0, 1]),
    "250 80 m",
    "750 720 l",
  ],
  "⌴": ["160 650 m", "160 130 l", "840 130 l", "840 650 l"],
  "⌵": ["160 650 m", "500 130 l", "840 650 l"],
  "↧": ["250 730 m", "750 730 l", "500 730 m", "500 90 l", "290 310 m", "500 90 l", "710 310 l"],
  "↑": ["500 90 m", "500 750 l", "290 530 m", "500 750 l", "710 530 l"],
  "↓": ["500 750 m", "500 90 l", "290 310 m", "500 90 l", "710 310 l"],
  "−": ["220 400 m", "780 400 l"],
  "√": ["145 350 m", "245 390 l", "385 100 l", "570 780 l", "850 780 l"],
  "α": [
    "665 520 m",
    "620 385 585 105 385 105 c",
    "150 105 155 560 405 560 c",
    "570 560 610 360 665 210 c",
    "710 95 760 80 850 130 c",
  ],
  "β": [
    "280 5 m",
    "280 545 l",
    "280 700 365 790 510 790 c",
    "755 790 755 510 530 470 c",
    "790 460 835 100 557 100 c",
    "414 100 315 171 280 255 c",
  ],
  "μ": [
    "255 5 m",
    "255 560 l",
    "255 240 260 100 455 100 c",
    "650 100 700 280 700 560 c",
    "700 200 l",
    "700 128 747 100 820 100 c",
  ],
};
const CID_FONTS = {
  japanese: {
    name: "HeiseiKakuGo-W5",
    encoding: "UniJIS-UCS2-H",
    ordering: "Japan1",
    metrics: "/Flags 4 /FontBBox [-92 -250 1010 922] /Ascent 752 /Descent -221 /CapHeight 737 /StemV 114",
  },
  chinese: {
    name: "STSong-Light",
    encoding: "UniGB-UCS2-H",
    ordering: "GB1",
    metrics: "/Flags 6 /FontBBox [-25 -254 1000 880] /Ascent 880 /Descent -120 /CapHeight 880 /StemV 80",
  },
} as const;

function hasJapaneseText(node: SvgElement): boolean {
  if (node.name === "text") return JAPANESE_KANA.test(textContent(node));
  return childElements(node).some(hasJapaneseText);
}

type TextRun =
  | { readonly kind: "font"; readonly font: number; hex: string; width: number }
  | { readonly kind: "symbol"; readonly symbol: string; readonly width: number };

function textRuns(text: string, style: Style, unicode: Set<string>): TextRun[] {
  const bold = style["font-weight"] === "bold" || Number(style["font-weight"]) >= 600;
  const italic = /^(italic|oblique)/.test(style["font-style"]);
  const monospaced = /\b(?:monospace|Courier)\b/i.test(style["font-family"]);
  const latinFont = Number(bold) + Number(italic) * 2 + Number(monospaced) * 4;
  const widths = bold ? HELVETICA_BOLD_WIDTHS : HELVETICA_WIDTHS;
  const runs: TextRun[] = [];
  for (const char of text) {
    if (Object.hasOwn(ENGINEERING_SYMBOL_PATHS, char)) {
      runs.push({ kind: "symbol", symbol: char, width: 1000 });
      continue;
    }
    const code = char.codePointAt(0)!;
    const symbol = code > 0xff ? WIN_ANSI_EXTENDED.indexOf(char) : -1;
    const plain = char.normalize("NFD").codePointAt(0)!;
    const width = widths[plain - 32] ?? EXTRA_LATIN_WIDTHS[char] ?? 556;
    const latin = (code >= 32 && code <= 126) || (code >= 160 && code <= 255) || symbol >= 0;
    const font = latin ? latinFont : CJK_FONT;
    const encoded = latin ? (symbol >= 0 ? symbol + 128 : code) : code <= 0xffff ? code : 0xfffd;
    let run = runs[runs.length - 1];
    if (run?.kind !== "font" || run.font !== font) {
      run = { kind: "font", font, hex: "", width: 0 };
      runs.push(run);
    }
    const hex = encoded.toString(16).padStart(latin ? 2 : 4, "0");
    if (!latin) unicode.add(hex);
    run.hex += hex;
    run.width += latin ? (monospaced ? 600 : width) : 1000;
  }
  return runs;
}

function textOperators(
  node: SvgElement,
  style: Style,
  viewport: Viewport,
  resources: DrawingResources,
  fill: number[] | null,
  stroke: number[] | null,
): string[] {
  const text = textContent(node).normalize("NFC").replace(/[\t\r\n ]+/g, " ").trim();
  const size = length(style["font-size"]);
  if (!text || size <= 0) return [];
  const runs = textRuns(text, style, resources.unicode);
  const naturalWidth = runs.reduce((sum, run) => sum + run.width, 0) * size / 1000;
  const width = length(node.attributes.textLength, viewport.width, naturalWidth);
  if (width <= 0) return [];
  let x = length(style.x, viewport.width) + length(style.dx, viewport.width);
  const y = length(style.y, viewport.height) + length(style.dy, viewport.height);
  if (style["text-anchor"] === "middle") x -= width / 2;
  if (style["text-anchor"] === "end") x -= width;
  const hScale = width / naturalWidth;
  const emScale = size / 1000;
  const renderMode = fill ? (stroke ? 2 : 0) : 1;
  const symbolStrokeColor = fill ?? stroke;
  const operators: string[] = [];
  for (const run of runs) {
    if (run.kind === "symbol") {
      if (symbolStrokeColor) {
        operators.push(
          "q",
          `${operands(symbolStrokeColor.slice(0, 3))} RG`,
          `${operands([hScale * emScale, 0, 0, -emScale, x, y])} cm`,
          "[] 0 d",
          "65 w",
          "1 J",
          "1 j",
          ...ENGINEERING_SYMBOL_PATHS[run.symbol],
          "S",
          "Q",
        );
      }
    } else {
      resources.fonts.add(run.font);
      operators.push(
        "BT",
        `/F${run.font} ${pdfNumber(size)} Tf`,
        `${renderMode} Tr`,
        `${operands([hScale, 0, 0, -1, x, y])} Tm`,
        `<${run.hex}> Tj`,
        "ET",
      );
    }
    x += run.width / 1000 * size * hScale;
  }
  return operators;
}

function viewportMatrix(
  box: readonly number[], width: number, height: number, preserve = "xMidYMid meet",
): Matrix {
  const [minX, minY, boxWidth, boxHeight] = box;
  const sx = width / boxWidth;
  const sy = height / boxHeight;
  const [align, mode] = preserve.trim().split(/\s+/);
  if (align === "none") return [sx, 0, 0, sy, -minX * sx, -minY * sy];
  const scale = mode === "slice" ? Math.max(sx, sy) : Math.min(sx, sy);
  const offset = (axis: string, remaining: number) => align.includes(`${axis}Max`) ? remaining
    : align.includes(`${axis}Min`) ? 0 : remaining / 2;
  return [scale, 0, 0, scale, offset("x", width - boxWidth * scale) - minX * scale,
    offset("Y", height - boxHeight * scale) - minY * scale];
}

function viewBox(node: SvgElement): number[] | null {
  const box = numbers(node.attributes.viewBox ?? "");
  return box.length === 4 && box.every(Number.isFinite) && box[2] > 0 && box[3] > 0 ? box : null;
}

interface DrawingResources {
  readonly fonts: Set<number>;
  readonly alpha: Map<string, number>;
  readonly unicode: Set<string>;
  readonly cidFont: (typeof CID_FONTS)[keyof typeof CID_FONTS];
}

function alphaOperator(fill: number, stroke: number, resources: DrawingResources): string[] {
  if (fill === 1 && stroke === 1) return [];
  const state = `/ca ${pdfNumber(fill)} /CA ${pdfNumber(stroke)}`;
  let index = resources.alpha.get(state);
  if (index === undefined) {
    index = resources.alpha.size;
    resources.alpha.set(state, index);
  }
  return [`/GS${index} gs`];
}

function drawingOperators(root: SvgElement, viewport: Viewport, rootScale: number, resources: DrawingResources): string[] {
  const rules: StyleRule[] = [];
  const markers = new Map<string, SvgElement>();
  function collect(node: SvgElement) {
    if (node.name === "style") rules.push(...readRules(textContent(node)));
    if (node.name === "marker" && node.attributes.id) markers.set(node.attributes.id, node);
    for (const child of childElements(node)) collect(child);
  }
  collect(root);
  const output: string[] = [];

  function renderMarker(reference: string, point: Point, tangent: number, start: boolean, width: number) {
    const id = reference.match(/^url\(\s*["']?#([^\s)"']+)["']?\s*\)$/)?.[1];
    const marker = id ? markers.get(id) : undefined;
    if (!marker) return;
    const attrs = marker.attributes;
    const orient = attrs.orient ?? "0";
    const angle = orient === "auto" || orient === "auto-start-reverse"
      ? tangent + (start && orient === "auto-start-reverse" ? 180 : 0)
      : length(orient.replace(/deg$/, ""));
    const box = viewBox(marker);
    const markerWidth = length(attrs.markerWidth, 0, 3);
    const markerHeight = length(attrs.markerHeight, 0, 3);
    const markerViewport = { width: box?.[2] ?? markerWidth, height: box?.[3] ?? markerHeight };
    const matrix = box ? viewportMatrix(box, markerWidth, markerHeight, attrs.preserveAspectRatio) : null;
    const refX = length(attrs.refX, markerViewport.width);
    const refY = length(attrs.refY, markerViewport.height);
    const scale = attrs.markerUnits === "userSpaceOnUse" ? 1 : width;
    if (markerWidth <= 0 || markerHeight <= 0 || scale <= 0) return;
    output.push("q", `${operands([1, 0, 0, 1, ...point])} cm`, `${operands(rotation(angle))} cm`,
      `${operands([scale, 0, 0, scale, -refX * scale * (matrix?.[0] ?? 1), -refY * scale * (matrix?.[3] ?? 1)])} cm`);
    if (matrix) output.push(`${operands([matrix[0], 0, 0, matrix[3], 0, 0])} cm`);
    const style = elementStyle(marker, DEFAULT_STYLE, rules);
    for (const child of childElements(marker)) render(child, style, markerViewport, 1, 1, false);
    output.push("Q");
  }

  function render(node: SvgElement, inherited: Style, size: Viewport, parentOpacity: number, parentScale: number, includeMarkers = true) {
    if (["defs", "style", "marker", "title", "desc", "metadata", "script", "clipPath", "mask", "pattern",
      "linearGradient", "radialGradient", "symbol", "foreignObject"].includes(node.name)) return;
    const style = elementStyle(node, inherited, rules);
    if (style.display === "none") return;
    const combinedOpacity = opacity(style.opacity) * parentOpacity;
    if (combinedOpacity === 0) return;
    const matrices = transforms(style.transform ?? "");
    let localScale = matrices.reduce((scale, matrix) => scale * matrixScale(matrix), parentScale);
    if (localScale <= 0) return;
    const nested = node.name === "svg" && node !== root;
    if (nested || matrices.length) output.push("q", ...matrices.map(matrixOperator));
    if (nested) {
      // Studio places each projected view in a clipped SVG with its own viewBox.
      const width = length(style.width, size.width, size.width);
      const height = length(style.height, size.height, size.height);
      if (width <= 0 || height <= 0) {
        output.push("Q");
        return;
      }
      output.push(matrixOperator(translation(length(style.x, size.width), length(style.y, size.height))));
      if (style.overflow !== "visible") output.push(`${operands([0, 0, width, height])} re`, "W n");
      const box = viewBox(node);
      if (box) {
        const matrix = viewportMatrix(box, width, height, node.attributes.preserveAspectRatio);
        localScale *= matrixScale(matrix);
        output.push(matrixOperator(matrix));
      }
      size = { width: box?.[2] ?? width, height: box?.[3] ?? height };
    }
    if (style.visibility !== "hidden" && style.visibility !== "collapse") {
      const fill = node.name === "line" ? null : rgb(style.fill, style.color);
      const penBasis = Math.hypot(size.width, size.height) / Math.SQRT2;
      const nonScalingStroke = style["vector-effect"] === "non-scaling-stroke";
      const strokeWidth = length(style["stroke-width"], penBasis) / (nonScalingStroke ? localScale : 1);
      const stroke = strokeWidth > 0 ? rgb(style.stroke, style.color) : null;
      const fillAlpha = combinedOpacity * opacity(style["fill-opacity"]) * (fill?.[3] ?? 1);
      const strokeAlpha = combinedOpacity * opacity(style["stroke-opacity"]) * (stroke?.[3] ?? 1);
      if (node.name === "text") {
        const text = fill || stroke ? textOperators(node, style, size, resources, fill, stroke) : [];
        if (text.length) {
          // Keep color and transparency local to the text object.
          output.push("q", ...alphaOperator(fill ? fillAlpha : 1, stroke ? strokeAlpha : (fill ? fillAlpha : 1), resources));
          if (fill) output.push(`${operands(fill.slice(0, 3))} rg`);
          if (stroke) output.push(...strokeOperators(style, stroke, strokeWidth));
          for (const op of text) output.push(op);
          output.push("Q");
        }
      } else if (fill || stroke) {
        const paths = geometry(node, style, size);
        if (paths.length) {
          output.push("q", ...alphaOperator(fill ? fillAlpha : 1, stroke ? strokeAlpha : 1, resources));
          if (fill) output.push(`${operands(fill.slice(0, 3))} rg`);
          if (stroke) output.push(...strokeOperators(style, stroke, strokeWidth));
          const paint = fill ? `${stroke ? "B" : "f"}${style["fill-rule"] === "evenodd" ? "*" : ""}` : "S";
          for (const path of paths) output.push(path);
          output.push(paint, "Q");
        }
      }
      if (node.name === "line" && includeMarkers) {
        const from: Point = [length(style.x1, size.width), length(style.y1, size.height)];
        const to: Point = [length(style.x2, size.width), length(style.y2, size.height)];
        const angle = Math.atan2(to[1] - from[1], to[0] - from[0]) * 180 / Math.PI;
        renderMarker(style["marker-start"], from, angle, true, strokeWidth);
        renderMarker(style["marker-end"], to, angle, false, strokeWidth);
      }
    }
    if (node.name !== "text") {
      for (const child of childElements(node)) render(child, style, size, combinedOpacity, localScale, includeMarkers);
    }
    if (nested || matrices.length) output.push("Q");
  }

  render(root, DEFAULT_STYLE, viewport, 1, rootScale);
  return output;
}

function pdfStream(content: string): string {
  return `<< /Length ${content.length} >>\nstream\n${content}endstream`;
}

function unicodeMap(characters: Set<string>): string {
  const codes = [...characters];
  const rows = [
    "/CIDInit /ProcSet findresource begin", "12 dict begin", "begincmap",
    "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def",
    "/CMapName /StudioDrawingUnicode def", "/CMapType 2 def",
    "1 begincodespacerange", "<0000> <ffff>", "endcodespacerange",
  ];
  for (let offset = 0; offset < codes.length; offset += 100) {
    const batch = codes.slice(offset, offset + 100);
    rows.push(`${batch.length} beginbfchar`, ...batch.map((code) => `<${code}> <${code}>`), "endbfchar");
  }
  rows.push("endcmap", "CMapName currentdict /CMap defineresource pop", "end", "end", "");
  return rows.join("\n");
}

function writePdf(width: number, height: number, content: string, resources: DrawingResources) {
  const objects = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Count 1 /Kids [3 0 R] >>", "",
    pdfStream(content)];
  const addObject = (value: string) => objects.push(value);
  const fonts: string[] = [];
  for (const font of resources.fonts) {
    const name = LATIN_FONT_NAMES[font];
    let reference: number;
    if (font === CJK_FONT) {
      const { name, encoding, ordering, metrics } = resources.cidFont;
      const descriptor = addObject(`<< /Type /FontDescriptor /FontName /${name} /ItalicAngle 0 ${metrics} >>`);
      const cidFont = addObject(`<< /Type /Font /Subtype /CIDFontType0 /BaseFont /${name} /DW 1000 `
        + `/CIDSystemInfo << /Registry (Adobe) /Ordering (${ordering}) /Supplement 4 >> /FontDescriptor ${descriptor} 0 R >>`);
      const toUnicode = addObject(pdfStream(unicodeMap(resources.unicode)));
      reference = addObject(`<< /Type /Font /Subtype /Type0 /BaseFont /${name} /Encoding /${encoding} `
        + `/DescendantFonts [${cidFont} 0 R] /ToUnicode ${toUnicode} 0 R >>`);
    } else {
      reference = addObject(`<< /Type /Font /Subtype /Type1 /BaseFont /${name} /Encoding /WinAnsiEncoding >>`);
    }
    fonts.push(`/F${font} ${reference} 0 R`);
  }
  const states: string[] = [];
  for (const [state, index] of resources.alpha) {
    states.push(`/GS${index} ${addObject(`<< /Type /ExtGState ${state} >>`)} 0 R`);
  }
  const resourceDictionary = `/Resources << /Font << ${fonts.join(" ")} >> /ExtGState << ${states.join(" ")} >> >>`;
  objects[2] = `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${operands([width, height])}] ${resourceDictionary} /Contents 4 0 R >>`;

  // The content and object bodies use only ASCII, so string lengths are byte offsets.
  const chunks = ["%PDF-1.4\n"];
  const offsets = ["0000000000 65535 f \n"];
  let offset = chunks[0].length;
  objects.forEach((object, index) => {
    const chunk = `${index + 1} 0 obj\n${object}\nendobj\n`;
    offsets.push(`${String(offset).padStart(10, "0")} 00000 n \n`);
    chunks.push(chunk);
    offset += chunk.length;
  });
  chunks.push(`xref\n0 ${offsets.length}\n${offsets.join("")}trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${offset}\n%%EOF\n`);
  return new TextEncoder().encode(chunks.join(""));
}

export interface SvgToPdfOptions {
  readonly locale?: string;
  /** Requested native mode. The SVG fallback uses the viewer's built-in font references. */
  readonly fontMode?: "embed_subset" | "reference_only" | "outline_paths";
  readonly drawingJson?: string;
  readonly drawingStandard?: string;
}

export interface AuthoritativeDrawingExport {
  readonly exportAuthoritativeDrawingPdf?: (signal: AbortSignal, options?: SvgToPdfOptions) => Promise<void>;
  readonly loadAuthoritativeDrawingSvg?: (signal: AbortSignal) => Promise<string | Uint8Array | null>;
}

export function isCancelledDrawingExportError(error: unknown): boolean {
  if (!(error instanceof Error)) return false;
  return (
    error.name === "AbortError" ||
    error.message === translateStudio("drawing.export.cancelled") ||
    error.name.endsWith("ExportDiscardError")
  );
}

/** Prefer the backend's hidden-line drawing; use the unscaled preview only if it is unavailable. */
export async function resolveDrawingPdfExport(
  previewSvg: string,
  { exportAuthoritativeDrawingPdf, loadAuthoritativeDrawingSvg }: AuthoritativeDrawingExport,
  signal: AbortSignal,
  options?: SvgToPdfOptions,
): Promise<{ kind: "native" } | { kind: "download"; bytes: Uint8Array<ArrayBuffer>; usedPreview: boolean }> {
  signal.throwIfAborted();
  let authoritativeError: unknown;
  if (exportAuthoritativeDrawingPdf) {
    try {
      await exportAuthoritativeDrawingPdf(signal, options);
      signal.throwIfAborted();
      return { kind: "native" };
    } catch (error) {
      signal.throwIfAborted();
      if (isCancelledDrawingExportError(error)) throw error;
      authoritativeError = error;
    }
  }
  if (loadAuthoritativeDrawingSvg) {
    try {
      const content = await loadAuthoritativeDrawingSvg(signal);
      signal.throwIfAborted();
      const svg = typeof content === "string" ? content : content ? new TextDecoder().decode(content) : "";
      if (svg.trim()) return { kind: "download", bytes: svgToPdf(svg, options), usedPreview: false };
    } catch (error) {
      signal.throwIfAborted();
      if (isCancelledDrawingExportError(error)) throw error;
      authoritativeError = error;
    }
  }
  const resolvedLocale = options?.locale ? (normalizeBcp47Locale(options.locale) ?? undefined) : undefined;
  if (!previewSvg.trim()) throw authoritativeError ?? new Error(translateStudio("drawing.export.noDrawing", undefined, resolvedLocale));
  return { kind: "download", bytes: svgToPdf(previewSvg, options), usedPreview: true };
}

/** Convert a Studio drawing SVG into a single-page, vector PDF 1.4 document. */
export function svgToPdf(svgMarkup: string, options?: SvgToPdfOptions): Uint8Array<ArrayBuffer> {
  const root = parseSvg(svgMarkup);
  const box = viewBox(root);
  const defaultWidth = box?.[2] ?? 300;
  const defaultHeight = box?.[3] ?? 150;
  const widthPx = length(root.attributes.width, defaultWidth, defaultWidth);
  const heightPx = length(root.attributes.height, defaultHeight, defaultHeight);
  if (widthPx <= 0 || heightPx <= 0) throw new Error("Invalid drawing SVG page size");
  const width = widthPx * POINTS_PER_PX;
  const height = heightPx * POINTS_PER_PX;
  const viewport: Viewport = { width: box?.[2] ?? widthPx, height: box?.[3] ?? heightPx };
  const matrix: Matrix = box ? viewportMatrix(box, width, height, root.attributes.preserveAspectRatio)
    : [POINTS_PER_PX, 0, 0, POINTS_PER_PX, 0, 0];
  const useJapaneseCid = options?.locale?.toLowerCase().startsWith("ja") || hasJapaneseText(root);
  const resources: DrawingResources = {
    fonts: new Set(),
    alpha: new Map(),
    unicode: new Set(),
    cidFont: useJapaneseCid ? CID_FONTS.japanese : CID_FONTS.chinese,
  };
  const operators = ["q", matrixOperator([1, 0, 0, -1, 0, height]), matrixOperator(matrix)];
  const drawing = drawingOperators(root, viewport, matrixScale(matrix) / POINTS_PER_PX, resources);
  return writePdf(width, height, `${operators.join("\n")}\n${drawing.join("\n")}\nQ\n`, resources);
}