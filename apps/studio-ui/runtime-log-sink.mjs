import { randomBytes } from "node:crypto";
import { appendFileSync, mkdirSync, readFileSync, renameSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";

const FALLBACK_RUNTIME_CODES = [
  "R010_GPU_FALLBACK",
  "R011_IPC_FAILED",
  "R012_KERNEL_NATIVE",
  "R013_EMPTY_ISOSURFACE",
  "R014_VLM_DEGRADED",
  "R015_DAEMON_RECONNECT",
  "R016_IO_ERROR",
  "R017_NON_INTERACTIVE_DISPLAY",
];

const FALLBACK_OBSERVE_LIMITS = {
  MAX_LOG_MESSAGE_CHARS: 512,
  MAX_DIAGNOSTIC_CODE_CHARS: 128,
  DEFAULT_LOG_MAX_BYTES: 10 * 1024 * 1024,
  DEFAULT_LOG_KEEP_FILES: 5,
};

const FALLBACK_REDACTION_TOKENS = {
  GENERIC: "<redacted>",
  BEARER: "Bearer <redacted>",
  URL: "<redacted-url>",
  PATH: "<redacted-path>",
};

function loadSsotConstants() {
  try {
    const raw = readFileSync(new URL("../../schemas/contracts-ssot.json", import.meta.url), "utf8");
    const parsed = JSON.parse(raw);
    const runtimeCodes = Array.isArray(parsed?.runtime_codes)
      ? parsed.runtime_codes.map((entry) => entry?.code).filter((c) => typeof c === "string")
      : FALLBACK_RUNTIME_CODES;
    const limits = { ...FALLBACK_OBSERVE_LIMITS, ...(parsed?.observe_limits ?? {}) };
    const tokens = { ...FALLBACK_REDACTION_TOKENS, ...(parsed?.redaction_tokens ?? {}) };
    return {
      runtimeCodes: runtimeCodes.length > 0 ? runtimeCodes : FALLBACK_RUNTIME_CODES,
      limits,
      tokens,
    };
  } catch {
    return {
      runtimeCodes: FALLBACK_RUNTIME_CODES,
      limits: FALLBACK_OBSERVE_LIMITS,
      tokens: FALLBACK_REDACTION_TOKENS,
    };
  }
}

const SSOT = loadSsotConstants();
export const MAX_LOG_MESSAGE_CHARS = Number(SSOT.limits.MAX_LOG_MESSAGE_CHARS) || 512;
const MAX_DIAGNOSTIC_CODE_CHARS = Number(SSOT.limits.MAX_DIAGNOSTIC_CODE_CHARS) || 128;
const MAX_LOG_BYTES = Number(SSOT.limits.DEFAULT_LOG_MAX_BYTES) || 10 * 1024 * 1024;
const LOG_ARCHIVES = Number(SSOT.limits.DEFAULT_LOG_KEEP_FILES) || 5;
const LEVELS = new Set(["error", "warn", "info", "debug", "trace"]);
const RUNTIME_CODES = new Set(SSOT.runtimeCodes);
const REDACT_GENERIC = SSOT.tokens.GENERIC;
const REDACT_BEARER = SSOT.tokens.BEARER;
const REDACT_URL = SSOT.tokens.URL;
const REDACT_PATH = SSOT.tokens.PATH;

export const RUNTIME_TRACE_ID_PATTERN = /^[0-9A-Za-z_-]{8,64}$/;

const SECRET_SUBSTRINGS = [
  "api_key",
  "apikey",
  "api-key",
  "token",
  "secret",
  "password",
  "passwd",
  "authorization",
  "credential",
];

const POSIX_SENSITIVE_ROOTS = [
  "/Users/",
  "/home/",
  "/etc/",
  "/var/",
  "/tmp/",
  "/opt/",
  "/private/",
];

function isValidId(value) {
  return typeof value === "string" && RUNTIME_TRACE_ID_PATTERN.test(value);
}

function isAsciiAlphaCode(code) {
  return (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
}

function isAsciiDigitCode(code) {
  return code >= 48 && code <= 57;
}

function isAsciiAlnumCode(code) {
  return isAsciiAlphaCode(code) || isAsciiDigitCode(code);
}

function isAsciiWhitespaceCode(code) {
  return code === 32 || code === 9 || code === 10 || code === 13 || code === 12;
}

function isUnicodeWhitespaceChar(ch) {
  const code = ch.charCodeAt(0);
  if (code <= 0x7f) {
    return code === 32 || code === 9 || code === 10 || code === 13 || code === 11 || code === 12;
  }
  if (code === 0x85) return true;
  return /\s/.test(ch);
}

function isWordCode(code) {
  return isAsciiAlnumCode(code) || code === 95; // '_'
}

function isKeyIdentCode(code) {
  return isWordCode(code) || code === 45; // '-'
}

function isTokenCode(code) {
  return (
    isAsciiAlnumCode(code)
    || code === 45 // '-'
    || code === 95 // '_'
    || code === 46 // '.'
    || code === 47 // '/'
    || code === 43 // '+'
    || code === 61 // '='
  );
}

function isJwtCode(code) {
  return isAsciiAlnumCode(code) || code === 95 || code === 45;
}

function isWindowsDriveRooted(text, idx = 0) {
  return (
    idx + 2 < text.length
    && isAsciiAlphaCode(text.charCodeAt(idx))
    && text.charCodeAt(idx + 1) === 58 // ':'
    && (text.charCodeAt(idx + 2) === 47 || text.charCodeAt(idx + 2) === 92)
  );
}

function startsWithPosixSensitiveRoot(text, idx) {
  for (const prefix of POSIX_SENSITIVE_ROOTS) {
    if (text.startsWith(prefix, idx)) return true;
  }
  return false;
}

function isSecretKeyIdent(ident) {
  const low = ident.toLowerCase();
  return SECRET_SUBSTRINGS.some((sub) => low.includes(sub));
}

function isUnescapedAt(text, contentStart, k) {
  let backslashes = 0;
  let p = k;
  while (p > contentStart && text.charCodeAt(p - 1) === 92) {
    backslashes += 1;
    p -= 1;
  }
  return (backslashes % 2) === 0;
}

function isStrongSepCode(code) {
  return (
    code === 44 // ','
    || code === 59 // ';'
    || code === 123 // '{'
    || code === 91 // '['
    || code === 125 // '}'
    || code === 93 // ']'
    || code === 40 // '('
  );
}

function precedingKvAssignment(text, contentStart, quoteIdx) {
  let p = quoteIdx;
  while (p > contentStart && (text.charCodeAt(p - 1) === 32 || text.charCodeAt(p - 1) === 9)) {
    p -= 1;
  }
  if (p <= contentStart) return null;
  const eq = text.charCodeAt(p - 1);
  if (eq !== 61 && eq !== 58) return null;
  p -= 1;
  while (p > contentStart && (text.charCodeAt(p - 1) === 32 || text.charCodeAt(p - 1) === 9)) {
    p -= 1;
  }
  let keyQuote = null;
  if (p > contentStart && (text.charCodeAt(p - 1) === 34 || text.charCodeAt(p - 1) === 39)) {
    p -= 1;
    keyQuote = text.charCodeAt(p);
  }
  const identEnd = p;
  while (p > contentStart && isKeyIdentCode(text.charCodeAt(p - 1))) {
    p -= 1;
  }
  const identStart = p;
  if (identStart === identEnd) return null;
  let hasAlpha = false;
  for (let idx = identStart; idx < identEnd; idx += 1) {
    if (isAsciiAlphaCode(text.charCodeAt(idx))) {
      hasAlpha = true;
      break;
    }
  }
  if (!hasAlpha) return null;
  if (keyQuote !== null) {
    if (p <= contentStart || text.charCodeAt(p - 1) !== keyQuote) return null;
    p -= 1;
  }
  const openerStart = p;
  let strongSep = false;
  if (p > contentStart) {
    const prev = text.charCodeAt(p - 1);
    if (isStrongSepCode(prev)) {
      strongSep = true;
    } else if (prev === 32 || prev === 9) {
      let s = p;
      while (s > contentStart && (text.charCodeAt(s - 1) === 32 || text.charCodeAt(s - 1) === 9)) {
        s -= 1;
      }
      strongSep = s > contentStart && isStrongSepCode(text.charCodeAt(s - 1));
    }
  }
  return { identStart, identEnd, openerStart, strongSep };
}

function precedingBearerOpener(text, contentStart, quoteIdx) {
  let p = quoteIdx;
  if (p <= contentStart || (text.charCodeAt(p - 1) !== 32 && text.charCodeAt(p - 1) !== 9)) {
    return null;
  }
  while (p > contentStart && (text.charCodeAt(p - 1) === 32 || text.charCodeAt(p - 1) === 9)) {
    p -= 1;
  }
  if (p < contentStart + 6 || text.slice(p - 6, p).toLowerCase() !== "bearer") {
    return null;
  }
  const openerStart = p - 6;
  if (openerStart > contentStart && isWordCode(text.charCodeAt(openerStart - 1))) {
    return null;
  }
  let strongSep = false;
  if (openerStart > contentStart) {
    const prev = text.charCodeAt(openerStart - 1);
    if (isStrongSepCode(prev)) {
      strongSep = true;
    } else if (prev === 32 || prev === 9) {
      let s = openerStart;
      while (s > contentStart && (text.charCodeAt(s - 1) === 32 || text.charCodeAt(s - 1) === 9)) {
        s -= 1;
      }
      strongSep = s > contentStart && isStrongSepCode(text.charCodeAt(s - 1));
    }
  }
  return { openerStart, strongSep };
}

function isValidClosingBoundary(text, closeIdx) {
  if (closeIdx + 1 >= text.length) return true;
  const nxt = text.charCodeAt(closeIdx + 1);
  return (
    isAsciiWhitespaceCode(nxt)
    || nxt === 44 // ','
    || nxt === 59 // ';'
    || nxt === 125 // '}'
    || nxt === 93 // ']'
    || nxt === 41 // ')'
    || nxt === 46 // '.'
  );
}

function startsKvAssignmentAfter(text, sepIdx, policy) {
  const n = text.length;
  let p = sepIdx + 1;
  while (p < n) {
    const c = text.charCodeAt(p);
    if (c === 32 || c === 9 || c === 40 || c === 123 || c === 91 || c === 41 || c === 125 || c === 93) {
      p += 1;
    } else {
      break;
    }
  }
  if (
    p + 6 < n
    && text.slice(p, p + 6).toLowerCase() === "bearer"
    && (text.charCodeAt(p + 6) === 32 || text.charCodeAt(p + 6) === 9)
  ) {
    let v = p + 6;
    while (v < n && (text.charCodeAt(v) === 32 || text.charCodeAt(v) === 9)) {
      v += 1;
    }
    if (v < n) {
      const vc = text.charCodeAt(v);
      if (vc === 34 || vc === 39 || (vc !== 61 && isTokenCode(vc))) {
        return true;
      }
    }
  }
  let keyQuote = null;
  if (p < n && (text.charCodeAt(p) === 34 || text.charCodeAt(p) === 39)) {
    keyQuote = text.charCodeAt(p);
    p += 1;
  }
  const identStart = p;
  while (p < n && isKeyIdentCode(text.charCodeAt(p))) {
    p += 1;
  }
  const identEnd = p;
  if (identStart === identEnd) return false;
  let hasAlpha = false;
  for (let idx = identStart; idx < identEnd; idx += 1) {
    if (isAsciiAlphaCode(text.charCodeAt(idx))) {
      hasAlpha = true;
      break;
    }
  }
  if (!hasAlpha) return false;
  if (keyQuote !== null) {
    if (p >= n || text.charCodeAt(p) !== keyQuote) return false;
    p += 1;
  }
  while (p < n && (text.charCodeAt(p) === 32 || text.charCodeAt(p) === 9)) {
    p += 1;
  }
  if (p >= n || (text.charCodeAt(p) !== 61 && text.charCodeAt(p) !== 58)) {
    return false;
  }
  p += 1;
  while (p < n && (text.charCodeAt(p) === 32 || text.charCodeAt(p) === 9)) {
    p += 1;
  }
  if (p >= n) return false;
  const val = text.charCodeAt(p);
  if (policy === "PathStrongSep") {
    return !isAsciiWhitespaceCode(val);
  }
  return val === 34 || val === 39 || (!isAsciiWhitespaceCode(val) && isSecretKeyIdent(text.slice(identStart, identEnd)));
}

function findUnclosedFallbackEnd(text, contentStart, crossedSecretOpener) {
  const n = text.length;
  if (crossedSecretOpener) {
    for (let idx = contentStart; idx < n; idx += 1) {
      const c = text.charCodeAt(idx);
      if (c === 13 || c === 10) return idx;
    }
    return n;
  }
  let p = contentStart;
  while (p < n) {
    const c = text.charCodeAt(p);
    if (c === 13 || c === 10) return p;
    if (c === 44 || c === 59) {
      const hasNext = p + 1 < n;
      const nxt = hasNext ? text.charCodeAt(p + 1) : 0;
      if (
        !hasNext
        || nxt === 32
        || nxt === 9
        || nxt === 13
        || nxt === 10
        || nxt === 125
        || nxt === 93
        || startsKvAssignmentAfter(text, p, "PathStrongSep")
      ) {
        return p;
      }
    } else if (c === 125 || c === 93) {
      const hasNext = p + 1 < n;
      const nxt = hasNext ? text.charCodeAt(p + 1) : 0;
      if (
        !hasNext
        || nxt === 32
        || nxt === 9
        || nxt === 13
        || nxt === 10
        || nxt === 44
        || nxt === 59
        || nxt === 125
        || nxt === 93
        || startsKvAssignmentAfter(text, p, "PathStrongSep")
      ) {
        return p;
      }
    }
    p += 1;
  }
  return n;
}

function rfindBreak(text, start, end) {
  for (let idx = end - 1; idx >= start; idx -= 1) {
    const c = text.charCodeAt(idx);
    if (
      c === 13 || c === 10 || c === 44 || c === 59 || c === 123 || c === 91 || c === 40 || c === 125 || c === 93
    ) {
      return idx - start;
    }
  }
  return null;
}

function scanQuotedSpan(text, openIdx, quoteCode, policy) {
  const n = text.length;
  const contentStart = openIdx + 1;
  let crossedSecretOpener = false;
  let k = contentStart;
  while (k < n && text.charCodeAt(k) !== 13 && text.charCodeAt(k) !== 10) {
    const kc = text.charCodeAt(k);
    if ((kc === 34 || kc === 39) && isUnescapedAt(text, contentStart, k)) {
      const kv = precedingKvAssignment(text, contentStart, k);
      if (kv !== null) {
        const isSecret = isSecretKeyIdent(text.slice(kv.identStart, kv.identEnd));
        const applies = policy === "Path" ? (kv.strongSep || isSecret) : isSecret;
        if (applies) {
          if (kv.strongSep) {
            const d = rfindBreak(text, contentStart, kv.openerStart);
            if (d !== null) {
              return { closed: false, index: contentStart + d };
            }
          }
          if (isSecret) crossedSecretOpener = true;
          k += 1;
          continue;
        }
        if (
          kv.strongSep
          || (kv.openerStart > contentStart && k + 1 < n && isAsciiWhitespaceCode(text.charCodeAt(k + 1)))
        ) {
          k += 1;
          continue;
        }
      } else {
        const bearer = precedingBearerOpener(text, contentStart, k);
        if (bearer !== null) {
          if (bearer.strongSep) {
            const d = rfindBreak(text, contentStart, bearer.openerStart);
            if (d !== null) {
              return { closed: false, index: contentStart + d };
            }
          }
          crossedSecretOpener = true;
          k += 1;
          continue;
        }
      }
      if (kc === quoteCode && isValidClosingBoundary(text, k)) {
        return { closed: true, index: k };
      }
    }
    k += 1;
  }
  return { closed: false, index: findUnclosedFallbackEnd(text, contentStart, crossedSecretOpener) };
}

function charStepAt(text, idx) {
  const cp = text.codePointAt(idx);
  return cp !== undefined && cp > 0xffff ? 2 : 1;
}

export function truncateMessage(text, limit = MAX_LOG_MESSAGE_CHARS) {
  if (typeof text !== "string") return "";
  const chars = Array.from(text);
  if (chars.length <= limit) return text;
  if (limit <= 0) return "…";
  return `${chars.slice(0, limit - 1).join("")}…`;
}

export function redactUrls(message) {
  const n = message.length;
  const out = [];
  let i = 0;
  while (i < n) {
    const code = message.charCodeAt(i);
    if ((i === 0 || !isWordCode(message.charCodeAt(i - 1))) && isAsciiAlphaCode(code)) {
      let s = i + 1;
      while (s < n) {
        const sc = message.charCodeAt(s);
        if (isAsciiAlnumCode(sc) || sc === 43 || sc === 46 || sc === 45) {
          s += 1;
        } else {
          break;
        }
      }
      if (s + 3 <= n && message.startsWith("://", s)) {
        const bodyStart = s + 3;
        let end = bodyStart;
        while (end < n) {
          const step = charStepAt(message, end);
          const ch = message.slice(end, end + step);
          if (isUnicodeWhitespaceChar(ch) || ch === "<" || ch === ">" || ch === "\"" || ch === "'") {
            break;
          }
          const ec = message.charCodeAt(end);
          if (
            (
              ec === 44 || ec === 59 || ec === 40 || ec === 123 || ec === 91 || ec === 41 || ec === 125 || ec === 93
              || (ec === 58 && end > bodyStart)
            )
            && startsKvAssignmentAfter(message, end, "UrlQuotedAssignment")
          ) {
            break;
          }
          end += step;
        }
        if (end > bodyStart) {
          out.push(REDACT_URL);
          i = end;
          continue;
        }
      }
    }
    const step = charStepAt(message, i);
    out.push(message.slice(i, i + step));
    i += step;
  }
  return out.join("");
}

export function redactInlinePaths(message) {
  const n = message.length;
  const out = [];
  let i = 0;
  while (i < n) {
    const code = message.charCodeAt(i);
    if (code === 34 || code === 39) {
      const matchesPath = message.startsWith("\\\\", i + 1)
        || isWindowsDriveRooted(message, i + 1)
        || startsWithPosixSensitiveRoot(message, i + 1);
      if (matchesPath) {
        const span = scanQuotedSpan(message, i, code, "Path");
        const q = message[i];
        if (span.closed) {
          out.push(q, REDACT_PATH, q);
          i = span.index + 1;
          continue;
        }
        out.push(q, REDACT_PATH);
        i = span.index;
        continue;
      }
    }
    if (
      (i === 0 || !isWordCode(message.charCodeAt(i - 1)))
      && (message.startsWith("\\\\", i) || isWindowsDriveRooted(message, i))
    ) {
      let end = i;
      while (end < n) {
        const step = charStepAt(message, end);
        const ec = message.charCodeAt(end);
        if (ec === 13 || ec === 10 || ec === 34 || ec === 39 || ec === 60 || ec === 62 || ec === 124) {
          break;
        }
        if ((ec === 44 || ec === 59) && startsKvAssignmentAfter(message, end, "PathStrongSep")) {
          break;
        }
        if (
          (
            ec === 32 || ec === 9 || ec === 40 || ec === 123 || ec === 91 || ec === 41 || ec === 125 || ec === 93
            || (ec === 58 && end > i + 2)
          )
          && startsKvAssignmentAfter(message, end, "PathWhitespaceSep")
        ) {
          break;
        }
        end += step;
      }
      out.push(REDACT_PATH);
      i = end;
      continue;
    }
    if (
      (i === 0 || (!isWordCode(message.charCodeAt(i - 1)) && message.charCodeAt(i - 1) !== 47))
      && !message.slice(0, i).endsWith("<external>")
      && startsWithPosixSensitiveRoot(message, i)
    ) {
      let end = i;
      while (end < n) {
        const step = charStepAt(message, end);
        const ch = message.slice(end, end + step);
        if (isUnicodeWhitespaceChar(ch) || ch === "\"" || ch === "'" || ch === "<" || ch === ">" || ch === "|") {
          break;
        }
        const ec = message.charCodeAt(end);
        if ((ec === 44 || ec === 59) && startsKvAssignmentAfter(message, end, "PathStrongSep")) {
          break;
        }
        if (
          (ec === 40 || ec === 123 || ec === 91 || ec === 41 || ec === 125 || ec === 93 || ec === 58)
          && startsKvAssignmentAfter(message, end, "PathWhitespaceSep")
        ) {
          break;
        }
        end += step;
      }
      out.push(REDACT_PATH);
      i = end;
      continue;
    }
    const step = charStepAt(message, i);
    out.push(message.slice(i, i + step));
    i += step;
  }
  return out.join("");
}

function matchKeyValueSecret(message, lower, i) {
  const n = message.length;
  if (!isKeyIdentCode(message.charCodeAt(i)) || (i > 0 && isWordCode(message.charCodeAt(i - 1)))) {
    return null;
  }
  let kEnd = i;
  while (kEnd < n && isKeyIdentCode(message.charCodeAt(kEnd))) {
    kEnd += 1;
  }
  const keySlice = lower.slice(i, kEnd);
  if (!SECRET_SUBSTRINGS.some((sub) => keySlice.includes(sub))) {
    return null;
  }
  let j = kEnd;
  if (j < n && (message.charCodeAt(j) === 34 || message.charCodeAt(j) === 39)) {
    j += 1;
  }
  while (j < n && (message.charCodeAt(j) === 32 || message.charCodeAt(j) === 9)) {
    j += 1;
  }
  if (j >= n || (message.charCodeAt(j) !== 61 && message.charCodeAt(j) !== 58)) {
    return null;
  }
  j += 1;
  while (j < n && (message.charCodeAt(j) === 32 || message.charCodeAt(j) === 9)) {
    j += 1;
  }
  if (j >= n) return null;
  const valueStart = j;
  if (message.charCodeAt(j) === 34 || message.charCodeAt(j) === 39) {
    const span = scanQuotedSpan(message, j, message.charCodeAt(j), "Secret");
    const end = span.closed ? span.index + 1 : span.index;
    return { valueStart, end };
  }
  let scan = valueStart;
  for (const prefix of ["bearer", "basic"]) {
    if (lower.startsWith(prefix, valueStart)) {
      const afterPrefix = valueStart + prefix.length;
      if (afterPrefix < n && (message.charCodeAt(afterPrefix) === 32 || message.charCodeAt(afterPrefix) === 9)) {
        let v = afterPrefix;
        while (v < n && (message.charCodeAt(v) === 32 || message.charCodeAt(v) === 9)) {
          v += 1;
        }
        scan = v;
        break;
      }
    }
  }
  if (scan < n && (message.charCodeAt(scan) === 34 || message.charCodeAt(scan) === 39)) {
    const span = scanQuotedSpan(message, scan, message.charCodeAt(scan), "Secret");
    const end = span.closed ? span.index + 1 : span.index;
    return { valueStart, end };
  }
  let end = scan;
  while (end < n) {
    const step = charStepAt(message, end);
    const ch = message.slice(end, end + step);
    const ec = message.charCodeAt(end);
    if (isUnicodeWhitespaceChar(ch) || ec === 44 || ec === 59 || ec === 125 || ec === 93) {
      break;
    }
    if (ec === 34 || ec === 39) {
      const kv = precedingKvAssignment(message, scan, end);
      if (kv !== null) {
        if (isSecretKeyIdent(message.slice(kv.identStart, kv.identEnd))) {
          end = kv.openerStart;
          break;
        }
      } else if (isValidClosingBoundary(message, end)) {
        break;
      }
    }
    end += step;
  }
  return end > scan ? { valueStart, end } : null;
}

function matchStandaloneToken(message, i) {
  const n = message.length;
  if (i > 0 && isWordCode(message.charCodeAt(i - 1))) return null;
  if (message.startsWith("sk-", i)) {
    let end = i + 3;
    while (end < n && isJwtCode(message.charCodeAt(end))) {
      end += 1;
    }
    if (end - (i + 3) >= 9 && (end === n || !isWordCode(message.charCodeAt(end)))) {
      return end;
    }
  }
  for (const prefix of ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]) {
    if (message.startsWith(prefix, i)) {
      let end = i + prefix.length;
      while (end < n && isWordCode(message.charCodeAt(end))) {
        end += 1;
      }
      if (end - (i + prefix.length) >= 10 && (end === n || !isWordCode(message.charCodeAt(end)))) {
        return end;
      }
    }
  }
  if (message.startsWith("eyJ", i)) {
    let p = i;
    for (let seg = 0; seg < 3; seg += 1) {
      const segStart = p;
      while (p < n && isJwtCode(message.charCodeAt(p))) {
        p += 1;
      }
      if (p === segStart) return null;
      if (seg < 2) {
        if (p >= n || message.charCodeAt(p) !== 46) return null;
        p += 1;
      }
    }
    if (p === n || !isWordCode(message.charCodeAt(p))) {
      return p;
    }
  }
  return null;
}

function toAsciiLower(text) {
  const out = [];
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code >= 65 && code <= 90) {
      out.push(String.fromCharCode(code + 32));
    } else {
      out.push(text[i]);
    }
  }
  return out.join("");
}

export function redactSecrets(message) {
  const lower = toAsciiLower(message);
  const n = message.length;
  const out = [];
  let i = 0;
  while (i < n) {
    const kv = matchKeyValueSecret(message, lower, i);
    if (kv !== null) {
      out.push(message.slice(i, kv.valueStart), REDACT_GENERIC);
      i = kv.end;
      continue;
    }
    if ((i === 0 || !isWordCode(message.charCodeAt(i - 1))) && lower.startsWith("bearer", i)) {
      const after = i + 6;
      if (after < n && (message.charCodeAt(after) === 32 || message.charCodeAt(after) === 9)) {
        let tokenStart = after;
        while (tokenStart < n && (message.charCodeAt(tokenStart) === 32 || message.charCodeAt(tokenStart) === 9)) {
          tokenStart += 1;
        }
        if (tokenStart < n && (message.charCodeAt(tokenStart) === 34 || message.charCodeAt(tokenStart) === 39)) {
          const span = scanQuotedSpan(message, tokenStart, message.charCodeAt(tokenStart), "Secret");
          const end = span.closed ? span.index + 1 : span.index;
          out.push(REDACT_BEARER);
          i = end;
          continue;
        }
        let end = tokenStart;
        while (end < n && isTokenCode(message.charCodeAt(end))) {
          end += 1;
        }
        if (end > tokenStart) {
          out.push(REDACT_BEARER);
          i = end;
          continue;
        }
      }
    }
    const tokEnd = matchStandaloneToken(message, i);
    if (tokEnd !== null) {
      out.push(REDACT_GENERIC);
      i = tokEnd;
      continue;
    }
    const step = charStepAt(message, i);
    out.push(message.slice(i, i + step));
    i += step;
  }
  return out.join("");
}

export function sanitizeText(value, limit = MAX_LOG_MESSAGE_CHARS) {
  if (typeof value !== "string") return "";
  const urls = redactUrls(value);
  const paths = redactInlinePaths(urls);
  const secrets = redactSecrets(paths);
  const flat = secrets.replace(/[\r\n\t]/g, " ");
  return truncateMessage(flat, limit);
}

function stripVerbatimPrefix(value) {
  return value.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/, "");
}

function isWindowsDrivePrefix(text) {
  return text.length >= 2 && isAsciiAlphaCode(text.charCodeAt(0)) && text.charCodeAt(1) === 58;
}

function isWindowsRooted(text) {
  return isWindowsDrivePrefix(text) || text.startsWith("\\\\");
}

function splitNonEmptyPathParts(text) {
  return text.replace(/\\/g, "/").split("/").filter(Boolean);
}

function stripPosixWorkspacePrefix(candidate, root) {
  if (!candidate.startsWith("/") || !root.startsWith("/")) return null;
  if (candidate.startsWith("//") || root.startsWith("//")) return null;
  const candParts = candidate.split("/").filter(Boolean);
  const rootParts = root.split("/").filter(Boolean);
  if (candParts.length <= rootParts.length) return null;
  for (let i = 0; i < rootParts.length; i += 1) {
    if (candParts[i] !== rootParts[i]) return null;
  }
  const rel = candParts.slice(rootParts.length);
  if (rel.some((part) => part === "." || part === "..")) return null;
  return rel.join("/");
}

function stripWindowsWorkspacePrefix(candidate, root) {
  if (!isWindowsRooted(candidate) || !isWindowsRooted(root)) return null;
  const candParts = splitNonEmptyPathParts(candidate);
  const rootParts = splitNonEmptyPathParts(root);
  if (rootParts.length === 0 || candParts.length <= rootParts.length) return null;
  for (let i = 0; i < rootParts.length; i += 1) {
    if (candParts[i].toLowerCase() !== rootParts[i].toLowerCase()) return null;
  }
  const rel = candParts.slice(rootParts.length);
  if (rel.some((part) => part === "." || part === "..")) return null;
  return rel.join("/");
}

export function sanitizeRuntimePath(value, workspaceRoot) {
  if (typeof value !== "string" || !value.trim()) return undefined;
  const trimmed = stripVerbatimPrefix(value.trim());
  if (/^[a-z][a-z\d+.-]*:\/\//i.test(trimmed)) return `<external>/${REDACT_URL}`;
  if (typeof workspaceRoot === "string" && workspaceRoot.trim()) {
    const rootTrimmed = stripVerbatimPrefix(workspaceRoot.trim());
    const posixRel = stripPosixWorkspacePrefix(trimmed, rootTrimmed);
    if (posixRel !== null) return sanitizeText(posixRel);
    const winRel = stripWindowsWorkspacePrefix(trimmed, rootTrimmed);
    if (winRel !== null) return sanitizeText(winRel);
  }
  const hasBackslashTraversal = trimmed.includes("\\")
    && trimmed.replace(/\\/g, "/").split("/").some((part) => part === "." || part === "..");
  if (!isWindowsRooted(trimmed) && !hasBackslashTraversal && !trimmed.startsWith("/")) {
    const parts = splitNonEmptyPathParts(trimmed);
    if (parts.length > 0 && !parts.some((part) => part === "." || part === "..")) {
      return sanitizeText(parts.join("/"));
    }
  }
  const parts = splitNonEmptyPathParts(trimmed);
  const base = parts.length > 0 ? parts[parts.length - 1] : "";
  return `<external>/${base && base !== "." && base !== ".." && !/^[a-z]:$/i.test(base) ? sanitizeText(base) : "unknown"}`;
}

function runtimeRecord(event, workspaceRoot) {
  const record = {
    ts: new Date().toISOString(),
    level: LEVELS.has(event.level) ? event.level : "info",
    trace_id: isValidId(event.trace_id) ? event.trace_id : randomBytes(16).toString("hex"),
    span_id: typeof event.span_id === "string" && /^[0-9a-f]{16}$/i.test(event.span_id)
      ? event.span_id
      : randomBytes(8).toString("hex"),
    component: "studio-server",
    operation: sanitizeText(event.operation).trim() || "unknown",
    message: sanitizeText(event.message),
  };
  if (isValidId(event.parent_span_id)) record.parent_span_id = event.parent_span_id;
  if (Number.isFinite(event.duration_ms) && event.duration_ms >= 0) record.duration_ms = event.duration_ms;
  if (Number.isInteger(event.exit_code)) record.exit_code = event.exit_code;
  const runtimeCode = RUNTIME_CODES.has(event.code);
  if (runtimeCode) record.code = event.code;
  const diagnosticCode = sanitizeText(event.diagnostic_code, MAX_DIAGNOSTIC_CODE_CHARS).trim()
    || (runtimeCode ? "" : sanitizeText(event.code, MAX_DIAGNOSTIC_CODE_CHARS).trim());
  if (diagnosticCode) record.diagnostic_code = diagnosticCode;
  for (const key of ["error_type", "node_id", "session_id", "native_status"]) {
    if (typeof event[key] === "string") record[key] = sanitizeText(event[key]);
  }
  const safePath = sanitizeRuntimePath(event.path, workspaceRoot);
  if (safePath) record.path = safePath;
  return record;
}

function rotate(file) {
  rmSync(`${file}.${LOG_ARCHIVES}`, { force: true });
  for (let index = LOG_ARCHIVES - 1; index >= 1; index -= 1) {
    try {
      renameSync(`${file}.${index}`, `${file}.${index + 1}`);
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
  }
  renameSync(file, `${file}.1`);
}

export function emitRuntimeEvent(event, { logDir, workspaceRoot } = {}) {
  const directory = logDir?.trim() || process.env.AICAD_LOG_DIR?.trim();
  if (!directory) return false;

  const line = `${JSON.stringify(runtimeRecord(event, workspaceRoot))}\n`;
  // Synchronous writes keep each rotation and append together within the server.
  try {
    const file = join(directory, "studio-server.jsonl");
    mkdirSync(directory, { recursive: true, mode: 0o700 });
    const size = statSync(file, { throwIfNoEntry: false })?.size ?? 0;
    if (size > 0 && size + Buffer.byteLength(line) > MAX_LOG_BYTES) rotate(file);
    appendFileSync(file, line, { encoding: "utf8", mode: 0o600 });
    return true;
  } catch {
    // Logging must never interrupt a request or child-process cleanup.
    return false;
  }
}

export function createRuntimeLogSink(options = {}) {
  return (event) => emitRuntimeEvent(event, options);
}
