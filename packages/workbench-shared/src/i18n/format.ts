import type { DecimalSeparatorMode, SupportedLocale } from "./locale.ts";

type MessageParams = Readonly<Record<string, string | number | boolean | null | undefined>>;

const PSEUDO_LETTERS = "åḃçďéḟğĥïĵķļṁñöṕɋŕšţûṽŵẋýž";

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

type MessagePart = string | {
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
  const text = /[^{}]+/y;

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

  function readParts(): readonly MessagePart[] {
    const parts: MessagePart[] = [];
    while (cursor < template.length && template[cursor] !== "}") {
      parts.push(template[cursor] === "{" ? readArgument() : read(text));
    }
    return parts;
  }

  function readArgument(): MessagePart {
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

    const options = new Map<string, readonly MessagePart[]>();
    while (template[cursor] !== "}") {
      let key = read(option);
      if (!key) throw new SyntaxError("Expected an option key");
      if (kind === "plural" && key.startsWith("=")) {
        const literal = key.slice(1);
        if (!/^[+-]?(?:\d+(?:\.\d+)?|\.\d+)$/.test(literal) || !Number.isFinite(Number(literal))) {
          throw new SyntaxError("Invalid exact plural value");
        }
        key = `=${Number(literal)}`;
      }
      if (options.has(key)) throw new SyntaxError("Duplicate option");

      read(whitespace);
      expect("{");
      options.set(key, readParts());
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
  locale: SupportedLocale = "en",
  pseudo = false,
): string {
  if (!/[{}]/.test(template)) return pseudo ? pseudolocalizeMessage(template) : template;

  let pluralRules: Intl.PluralRules | undefined;
  let numberFormat: Intl.NumberFormat | undefined;

  function render(parts: readonly MessagePart[], pluralCount?: number): string {
    return parts.map((part) => {
      if (typeof part === "string") {
        const text = pseudo ? accentText(part) : part;
        if (pluralCount === undefined || !text.includes("#")) return text;
        const count = (numberFormat ??= new Intl.NumberFormat(locale)).format(pluralCount);
        return text.replaceAll("#", count);
      }

      const value = params && Object.hasOwn(params, part.name) ? params[part.name] : undefined;
      if (!part.choice) return value == null ? part.source : String(value);

      const { kind, options } = part.choice;
      const other = options.get("other")!;
      if (kind === "select") {
        return render(options.get(String(value)) ?? other, pluralCount);
      }

      const count = typeof value === "string" && value.trim() ? Number(value) : value;
      if (typeof count !== "number" || !Number.isFinite(count)) return part.source;
      const selected = options.get(`=${count}`)
        ?? options.get((pluralRules ??= new Intl.PluralRules(locale)).select(count))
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
  const locale = options?.decimalSeparator === "locale" ? options.locale ?? "en" : "en";
  return new Intl.NumberFormat(locale, {
    minimumFractionDigits: options?.minimumFractionDigits,
    maximumFractionDigits: options?.maximumFractionDigits ?? Math.max(20, options?.minimumFractionDigits ?? 0),
    useGrouping: options?.useGrouping ?? false,
  }).format(value);
}

function stripGrouping(integer: string, separator: string): string | null {
  const [first, ...groups] = integer.split(separator);
  if (!/^[1-9]\d{0,2}$/.test(first) || groups.some((group) => !/^\d{3}$/.test(group))) return null;
  return first + groups.join("");
}

export function parseEngineeringNumber(
  raw: string,
  options?: { locale?: SupportedLocale; allowUnitSuffix?: boolean },
): number | null {
  let input = raw.normalize("NFKC").trim();
  if (options?.allowUnitSuffix) {
    input = input.replace(/(?:mm|cm|m|in|um|ft|deg|°|N|MPa|kg|g)$/, "").trimEnd();
  }
  const match = /^([+-]?)([\d.,]+)([eE][+-]?\d+)?$/.exec(input);
  if (!match) return null;

  const [, sign, mantissa, exponent = ""] = match;
  const dot = mantissa.lastIndexOf(".");
  const comma = mantissa.lastIndexOf(",");
  let decimal = mantissa;

  if (dot !== -1 && comma !== -1) {
    const decimalIndex = Math.max(dot, comma);
    const integer = stripGrouping(mantissa.slice(0, decimalIndex), dot > comma ? "," : ".");
    const fraction = mantissa.slice(decimalIndex + 1);
    if (integer === null || !/^\d+$/.test(fraction)) return null;
    decimal = `${integer}.${fraction}`;
  } else if (dot !== -1 || comma !== -1) {
    const separator = dot !== -1 ? "." : ",";
    if (mantissa.indexOf(separator) !== Math.max(dot, comma)) {
      const integer = stripGrouping(mantissa, separator);
      if (integer === null) return null;
      decimal = integer;
    } else {
      // A single separator followed by three digits can be decimal or grouping.
      const groupingSeparator = options?.locale === "de" ? "." : ",";
      const integer = separator === groupingSeparator ? stripGrouping(mantissa, separator) : null;
      decimal = integer ?? mantissa.replace(separator, ".");
    }
  }

  const value = Number(`${sign}${decimal}${exponent}`);
  return Number.isFinite(value) ? value : null;
}
