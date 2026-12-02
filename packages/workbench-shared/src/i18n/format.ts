import { getLocaleDecimalSeparator, normalizeBcp47Locale } from "./locale.ts";
import type { DecimalSeparatorMode, SupportedLocale } from "./locale.ts";

type MessageParams = Readonly<Record<string, string | number | boolean | null | undefined>>;

const PSEUDO_LETTERS = "åḃçďéḟğĥïĵķļṁñöṕɋŕšţûṽŵẋýž";
const DEFAULT_ENGINEERING_UNITS = ["mm", "cm", "m", "in", "um", "ft", "deg", "°", "N", "MPa", "kg", "g"] as const;
const DECIMAL_LITERAL_PATTERN = /^[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/;

function accentText(text: string): string {
  return text.replace(/[A-Za-z]/g, (letter) => {
    const lower = letter.toLowerCase();
    const accented = PSEUDO_LETTERS[lower.charCodeAt(0) - "a".charCodeAt(0)];
    return letter === lower ? accented : accented.toUpperCase();
  });
}

function wrapPseudoMessage(text: string): string {
  return `[${text}${"~".repeat(Math.ceil(text.length * 0.35))}]`;
}

export function pseudolocalizeMessage(text: string): string {
  let depth = 0;
  const accented = text.replace(/[{}]|[^{}]+/g, (part) => {
    if (part === "{") depth += 1;
    else if (part === "}") depth = Math.max(0, depth - 1);
    else if (depth === 0) return accentText(part);
    return part;
  });
  return wrapPseudoMessage(accented);
}

type MessagePart =
  | string
  | { readonly literal: string }
  | {
    readonly name: string;
    readonly source: string;
    readonly choice?: {
      readonly kind: "plural" | "select";
      readonly options: ReadonlyMap<string, readonly MessagePart[]>;
    };
  };

function parseMessage(template: string): readonly MessagePart[] {
  let cursor = 0;
  const field = /[^,{}]*/y;
  const option = /[^\s,{}]+/y;
  const whitespace = /\s*/y;
  const text = /[^{}']+/y;

  function read(pattern: RegExp): string {
    pattern.lastIndex = cursor;
    const token = pattern.exec(template)?.[0] ?? "";
    cursor += token.length;
    return token;
  }

  function expect(character: string): void {
    if (template[cursor] !== character) throw new SyntaxError(`Expected ${character}`);
    cursor += 1;
  }

  function readQuoted(inPlural: boolean): MessagePart {
    const next = template[cursor + 1];
    if (next === "'") {
      cursor += 2;
      return { literal: "'" };
    }
    if (!next || !(inPlural ? "{}#" : "{}").includes(next)) {
      cursor += 1;
      return "'";
    }

    cursor += 1;
    let literal = "";
    while (cursor < template.length) {
      const ch = template[cursor];
      if (ch === "'") {
        if (template[cursor + 1] === "'") {
          literal += "'";
          cursor += 2;
        } else {
          cursor += 1;
          break;
        }
      } else {
        literal += ch;
        cursor += 1;
      }
    }
    return { literal };
  }

  function readParts(inPlural = false): readonly MessagePart[] {
    const parts: MessagePart[] = [];
    while (cursor < template.length && template[cursor] !== "}") {
      const ch = template[cursor];
      if (ch === "{") parts.push(readArgument(inPlural));
      else if (ch === "'") parts.push(readQuoted(inPlural));
      else parts.push(read(text));
    }
    return parts;
  }

  function readArgument(inPlural: boolean): MessagePart {
    const start = cursor;
    expect("{");
    const name = read(field).trim();
    if (!name || /\s/.test(name)) throw new SyntaxError("Invalid argument name");

    if (template[cursor] === "}") {
      expect("}");
      return { name, source: template.slice(start, cursor) };
    }

    expect(",");
    const kind = read(field).trim();
    if (kind !== "plural" && kind !== "select") throw new SyntaxError("Invalid argument type");
    expect(",");
    read(whitespace);

    const nextInPlural = inPlural || kind === "plural";
    const options = new Map<string, readonly MessagePart[]>();
    while (template[cursor] !== "}") {
      let key = read(option);
      if (!key) throw new SyntaxError("Expected an option key");
      if (kind === "plural" && key.startsWith("=")) {
        const literal = key.slice(1);
        if (!/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)$/.test(literal) || !Number.isFinite(Number(literal))) {
          throw new SyntaxError("Invalid exact plural value");
        }
        const parsed = Number(literal);
        key = `=${Object.is(parsed, -0) ? 0 : parsed}`;
      }
      if (options.has(key)) throw new SyntaxError("Duplicate option");

      read(whitespace);
      expect("{");
      options.set(key, readParts(nextInPlural));
      expect("}");
      read(whitespace);
    }
    expect("}");
    if (!options.has("other")) throw new SyntaxError("Expected an other option");
    return { name, source: template.slice(start, cursor), choice: { kind, options } };
  }

  const parts = readParts();
  if (cursor !== template.length) throw new SyntaxError("Unexpected closing brace");
  return parts;
}

export function formatIcuMessage(
  template: string,
  params?: MessageParams,
  locale: SupportedLocale | (string & {}) = "en",
  pseudo = false,
  decimalSeparator: DecimalSeparatorMode = "locale",
): string {
  if (!/[{}']/.test(template)) return pseudo ? pseudolocalizeMessage(template) : template;

  const normalizedLocale: SupportedLocale = normalizeBcp47Locale(locale) ?? "en";
  const numberLocale: SupportedLocale = decimalSeparator === "locale" ? normalizedLocale : "en";
  let pluralRules: Intl.PluralRules | undefined;
  let numberFormat: Intl.NumberFormat | undefined;

  function render(parts: readonly MessagePart[], pluralCount?: number): string {
    return parts.map((part) => {
      if (typeof part === "string") {
        const chunk = pseudo ? accentText(part) : part;
        if (pluralCount === undefined || !chunk.includes("#")) return chunk;
        const count = (numberFormat ??= new Intl.NumberFormat(numberLocale)).format(pluralCount);
        return chunk.replaceAll("#", count);
      }
      if ("literal" in part) {
        return pseudo ? accentText(part.literal) : part.literal;
      }

      const value = params && Object.hasOwn(params, part.name) ? params[part.name] : undefined;
      if (!part.choice) return value == null ? part.source : String(value);

      const { kind, options } = part.choice;
      const other = options.get("other")!;
      if (kind === "select") {
        const selected = value == null ? other : (options.get(String(value)) ?? other);
        return render(selected, pluralCount);
      }

      let rawCount: unknown = value;
      if (typeof value === "string") {
        const trimmed = value.trim();
        rawCount = DECIMAL_LITERAL_PATTERN.test(trimmed) ? Number(trimmed) : NaN;
      }
      if (typeof rawCount !== "number" || !Number.isFinite(rawCount)) return part.source;
      const count = Object.is(rawCount, -0) ? 0 : rawCount;
      const selected = options.get(`=${count}`)
        ?? options.get((pluralRules ??= new Intl.PluralRules(normalizedLocale)).select(count))
        ?? other;
      return render(selected, count);
    }).join("");
  }

  try {
    const message = render(parseMessage(template));
    return pseudo ? wrapPseudoMessage(message) : message;
  } catch {
    return pseudo ? pseudolocalizeMessage(template) : template;
  }
}

export function formatDisplayNumber(
  value: number,
  options?: {
    locale?: SupportedLocale;
    decimalSeparator?: DecimalSeparatorMode;
    minimumFractionDigits?: number;
    maximumFractionDigits?: number;
    useGrouping?: boolean;
  },
): string {
  const normalized = Object.is(value, -0) ? 0 : value;
  const locale = options?.decimalSeparator === "locale" ? options.locale ?? "en" : "en";
  const useGrouping = options?.useGrouping ?? false;

  if (options?.maximumFractionDigits !== undefined) {
    return new Intl.NumberFormat(locale, {
      minimumFractionDigits: options.minimumFractionDigits,
      maximumFractionDigits: options.maximumFractionDigits,
      useGrouping,
    }).format(normalized);
  }
  if (options?.minimumFractionDigits !== undefined) {
    const cleaned = Number.isFinite(normalized) && !Number.isInteger(normalized)
      ? Number(normalized.toPrecision(15))
      : normalized;
    return new Intl.NumberFormat(locale, {
      minimumFractionDigits: options.minimumFractionDigits,
      maximumFractionDigits: Math.max(20, options.minimumFractionDigits),
      useGrouping,
    }).format(cleaned);
  }
  if (Number.isInteger(normalized)) {
    return new Intl.NumberFormat(locale, {
      maximumFractionDigits: 0,
      useGrouping,
    }).format(normalized);
  }
  return new Intl.NumberFormat(locale, {
    maximumSignificantDigits: 15,
    useGrouping,
  }).format(normalized);
}

export type EngineeringNumberParseErrorReason =
  | "empty"
  | "mixed_separators"
  | "multiple_separators"
  | "wrong_decimal_separator"
  | "unsupported_unit"
  | "invalid_number";

export type EngineeringNumberParseResult =
  | { readonly ok: true; readonly value: number; readonly unit?: string }
  | { readonly ok: false; readonly reason: EngineeringNumberParseErrorReason };

export interface ParseEngineeringNumberOptions {
  readonly locale?: SupportedLocale;
  readonly decimalSeparator?: DecimalSeparatorMode;
  readonly allowUnitSuffix?: boolean;
  readonly allowedUnits?: readonly string[];
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function stripAllowedUnit(
  input: string,
  units: readonly string[],
): { readonly body: string; readonly unit?: string } {
  if (units.length === 0) return { body: input };
  const ordered = [...units].sort((left, right) => right.length - left.length);
  const pattern = new RegExp(`(?:${ordered.map(escapeRegExp).join("|")})$`);
  const match = pattern.exec(input);
  if (!match || (match.index > 0 && !/[\d\s]/.test(input[match.index - 1]))) {
    return { body: input };
  }
  return {
    body: input.slice(0, match.index).trimEnd(),
    unit: match[0],
  };
}

export function parseEngineeringNumberDetailed(
  raw: string,
  options?: ParseEngineeringNumberOptions,
): EngineeringNumberParseResult {
  let input = raw
    .replaceAll("\u2212", "-")
    .normalize("NFKC")
    .trim()
    .replaceAll("\u00b5m", "um")
    .replaceAll("\u03bcm", "um");
  if (!input) return { ok: false, reason: "empty" };

  const unitMode = options?.allowUnitSuffix ?? (options?.allowedUnits !== undefined);
  const allowedUnits = unitMode ? (options?.allowedUnits ?? DEFAULT_ENGINEERING_UNITS) : [];
  const { body, unit } = stripAllowedUnit(input, allowedUnits);
  if (!body) return { ok: false, reason: "invalid_number" };

  const match = /^([+-]?)([\d.,]+)([eE][+-]?\d+)?$/.exec(body);
  if (!match) {
    if (unitMode && unit === undefined) {
      const unitCandidate = /^([+-]?[\d.,]+(?:[eE][+-]?\d+)?)\s*([A-Za-z°µμ]+)$/.exec(body);
      if (unitCandidate) return { ok: false, reason: "unsupported_unit" };
    }
    return { ok: false, reason: "invalid_number" };
  }

  const [, sign, mantissa, exponent = ""] = match;
  if (!/\d/.test(mantissa)) return { ok: false, reason: "invalid_number" };

  const dotCount = (mantissa.match(/\./g) ?? []).length;
  const commaCount = (mantissa.match(/,/g) ?? []).length;
  if (dotCount > 0 && commaCount > 0) return { ok: false, reason: "mixed_separators" };
  if (dotCount > 1 || commaCount > 1) return { ok: false, reason: "multiple_separators" };
  if (mantissa.endsWith(".") || mantissa.endsWith(",")) return { ok: false, reason: "invalid_number" };

  if (commaCount === 1) {
    const localeDecimalSeparator = getLocaleDecimalSeparator(options?.locale ?? "en");
    const commaAllowed = options?.decimalSeparator === "locale"
      || (options?.decimalSeparator === undefined && localeDecimalSeparator === ",");
    if (!commaAllowed) return { ok: false, reason: "wrong_decimal_separator" };
  }

  const decimal = commaCount === 1 ? mantissa.replace(",", ".") : mantissa;
  const parsed = Number(`${sign}${decimal}${exponent}`);
  if (!Number.isFinite(parsed)) return { ok: false, reason: "invalid_number" };

  const value = Object.is(parsed, -0) ? 0 : parsed;
  return unit !== undefined ? { ok: true, value, unit } : { ok: true, value };
}

export function parseEngineeringNumber(
  raw: string,
  options?: ParseEngineeringNumberOptions,
): number | null {
  const result = parseEngineeringNumberDetailed(raw, options);
  return result.ok ? result.value : null;
}
