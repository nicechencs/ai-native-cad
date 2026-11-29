//! Path anonymisation, message truncation, URL/path scrubbing and secret redaction.

use std::borrow::Cow;
use std::path::{Component, Path};

use crate::schema_constants::{observe_limits, redaction_tokens};

/// Maximum message length in characters.
pub const MAX_MESSAGE_CHARS: usize = observe_limits::MAX_LOG_MESSAGE_CHARS;

const SECRET_SUBSTRINGS: [&str; 9] = [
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

const POSIX_SENSITIVE_ROOTS: [&str; 7] = [
    "/Users/",
    "/home/",
    "/etc/",
    "/var/",
    "/tmp/",
    "/opt/",
    "/private/",
];

fn strip_windows_verbatim_prefix(text: &str) -> Cow<'_, str> {
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
            return Cow::Owned(format!(r"\\{}", &rest[4..]));
        }
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(text)
}

fn is_windows_drive_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_windows_drive_rooted(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn is_windows_rooted(text: &str) -> bool {
    is_windows_drive_prefix(text) || text.starts_with("\\\\")
}

fn has_windows_parent_traversal(text: &str) -> bool {
    text.contains('\\') && text.split(['/', '\\']).any(|part| part == "." || part == "..")
}

fn has_url_scheme_prefix(text: &str) -> bool {
    let Some(pos) = text.find("://") else {
        return false;
    };
    if pos == 0 {
        return false;
    }
    let bytes = text.as_bytes();
    bytes[0].is_ascii_alphabetic()
        && bytes[1..pos]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
}

/// Strip a Windows `workspace_root` prefix case-insensitively on any host OS.
fn strip_windows_workspace_prefix(path: &str, root: &str) -> Option<String> {
    if !is_windows_rooted(path) || !is_windows_rooted(root) {
        return None;
    }
    let path_parts: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let root_parts: Vec<&str> = root.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if root_parts.is_empty() || path_parts.len() <= root_parts.len() {
        return None;
    }
    if !path_parts[..root_parts.len()]
        .iter()
        .zip(root_parts.iter())
        .all(|(p, r)| p.eq_ignore_ascii_case(r))
    {
        return None;
    }
    let rel = &path_parts[root_parts.len()..];
    if rel.iter().any(|part| *part == "." || *part == "..") {
        return None;
    }
    Some(rel.join("/"))
}

fn external_basename(text: &str) -> String {
    let base = text
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or("unknown");
    format!("<external>/{base}")
}

/// Workspace-relative path with `/` separators; paths outside the workspace
/// (or when no workspace is known) become `<external>/<basename>`.
/// URLs (`scheme://...`) become `<external>/<redacted-url>`.
pub fn sanitize_path(path: impl AsRef<Path>, workspace_root: Option<&Path>) -> String {
    let rendered = path.as_ref().to_string_lossy();
    let normalized = strip_windows_verbatim_prefix(rendered.trim());
    let trimmed = normalized.as_ref();
    if has_url_scheme_prefix(trimmed) {
        return format!("<external>/{}", redaction_tokens::URL);
    }
    let path = Path::new(trimmed);
    if let Some(root) = workspace_root {
        let root_rendered = root.to_string_lossy();
        let root_normalized = strip_windows_verbatim_prefix(root_rendered.trim());
        let root_trimmed = root_normalized.as_ref();
        let root_path = Path::new(root_trimmed);
        if let Ok(rel) = path.strip_prefix(root_path)
            && !rel.as_os_str().is_empty()
            && rel.components().all(|c| matches!(c, Component::Normal(_)))
        {
            return rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
        }
        if let Some(rel) = strip_windows_workspace_prefix(trimmed, root_trimmed) {
            return rel;
        }
    }
    // Windows drive/UNC paths and backslash parent traversals look like single
    // relative components on Unix, so reject them before the relative-path shortcut.
    if is_windows_rooted(trimmed) || has_windows_parent_traversal(trimmed) {
        return external_basename(trimmed);
    }
    if path.is_relative()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
        && path.components().next().is_some()
    {
        return path
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
    }
    // Handle Windows separators even when running elsewhere.
    external_basename(trimmed)
}

/// Truncate to at most `max_chars` characters, appending `…` when cut.
pub fn truncate_message(message: &str, max_chars: usize) -> String {
    if message.chars().count() <= max_chars {
        return message.to_owned();
    }
    let mut out: String = message.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_key_ident_byte(b: u8) -> bool {
    is_word_byte(b) || b == b'-'
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'+' | b'=')
}

fn is_token_char(c: char) -> bool {
    c.is_ascii() && is_token_byte(c as u8)
}

fn is_jwt_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn starts_with_posix_sensitive_root(text: &str) -> bool {
    POSIX_SENSITIVE_ROOTS
        .iter()
        .any(|prefix| text.starts_with(prefix))
}

fn slice_contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn is_secret_key_ident(ident: &[u8]) -> bool {
    SECRET_SUBSTRINGS
        .iter()
        .any(|sub| slice_contains_ascii_ci(ident, sub.as_bytes()))
}

fn is_unescaped_at(bytes: &[u8], content_start: usize, k: usize) -> bool {
    let mut backslashes = 0usize;
    let mut p = k;
    while p > content_start && bytes[p - 1] == b'\\' {
        backslashes += 1;
        p -= 1;
    }
    backslashes.is_multiple_of(2)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KvSplitPolicy {
    /// Quoted inline paths: split on strong separator (`,`, `;`, `{`, `[`, `}`, `]`)
    /// before `key=` or on a secret key assignment.
    Path,
    /// Quoted secret values: split only when `key_ident` matches `SECRET_SUBSTRINGS`.
    Secret,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuotedSpan {
    Closed(usize),
    Unclosed { fallback_end: usize },
}

#[derive(Debug, Clone, Copy)]
struct KvPreceding {
    ident_start: usize,
    ident_end: usize,
    opener_start: usize,
    strong_sep: bool,
}

fn preceding_kv_assignment(
    bytes: &[u8],
    content_start: usize,
    quote_idx: usize,
) -> Option<KvPreceding> {
    let mut p = quote_idx;
    while p > content_start && matches!(bytes[p - 1], b' ' | b'\t') {
        p -= 1;
    }
    if p <= content_start || !matches!(bytes[p - 1], b'=' | b':') {
        return None;
    }
    p -= 1;
    while p > content_start && matches!(bytes[p - 1], b' ' | b'\t') {
        p -= 1;
    }
    let key_quote = if p > content_start && matches!(bytes[p - 1], b'"' | b'\'') {
        p -= 1;
        Some(bytes[p])
    } else {
        None
    };
    let ident_end = p;
    while p > content_start && is_key_ident_byte(bytes[p - 1]) {
        p -= 1;
    }
    let ident_start = p;
    if ident_start == ident_end
        || !bytes[ident_start..ident_end]
            .iter()
            .any(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    if let Some(kq) = key_quote {
        if p <= content_start || bytes[p - 1] != kq {
            return None;
        }
        p -= 1;
    }
    let opener_start = p;

    let strong_sep = if p == content_start {
        false
    } else if matches!(
        bytes[p - 1],
        b',' | b';' | b'{' | b'[' | b'}' | b']' | b'('
    ) {
        true
    } else if matches!(bytes[p - 1], b' ' | b'\t') {
        let mut s = p;
        while s > content_start && matches!(bytes[s - 1], b' ' | b'\t') {
            s -= 1;
        }
        s > content_start
            && matches!(
                bytes[s - 1],
                b',' | b';' | b'{' | b'[' | b'}' | b']' | b'('
            )
    } else {
        false
    };

    Some(KvPreceding {
        ident_start,
        ident_end,
        opener_start,
        strong_sep,
    })
}

fn preceding_bearer_opener(
    bytes: &[u8],
    content_start: usize,
    quote_idx: usize,
) -> Option<(usize, bool)> {
    let mut p = quote_idx;
    if p <= content_start || !matches!(bytes[p - 1], b' ' | b'\t') {
        return None;
    }
    while p > content_start && matches!(bytes[p - 1], b' ' | b'\t') {
        p -= 1;
    }
    if p < content_start + 6 || !bytes[p - 6..p].eq_ignore_ascii_case(b"bearer") {
        return None;
    }
    let opener_start = p - 6;
    if opener_start > content_start && is_word_byte(bytes[opener_start - 1]) {
        return None;
    }
    let strong_sep = if opener_start == content_start {
        false
    } else if matches!(
        bytes[opener_start - 1],
        b',' | b';' | b'{' | b'[' | b'}' | b']' | b'('
    ) {
        true
    } else if matches!(bytes[opener_start - 1], b' ' | b'\t') {
        let mut s = opener_start;
        while s > content_start && matches!(bytes[s - 1], b' ' | b'\t') {
            s -= 1;
        }
        s > content_start
            && matches!(
                bytes[s - 1],
                b',' | b';' | b'{' | b'[' | b'}' | b']' | b'('
            )
    } else {
        false
    };
    Some((opener_start, strong_sep))
}

fn is_valid_closing_boundary(bytes: &[u8], close_idx: usize) -> bool {
    match bytes.get(close_idx + 1) {
        None => true,
        Some(&b) => {
            b.is_ascii_whitespace() || matches!(b, b',' | b';' | b'}' | b']' | b')' | b'.')
        }
    }
}

fn find_unclosed_fallback_end(
    message: &str,
    content_start: usize,
    crossed_secret_opener: bool,
) -> usize {
    if crossed_secret_opener {
        return message[content_start..]
            .find(['\r', '\n'])
            .map_or(message.len(), |n| content_start + n);
    }
    let bytes = message.as_bytes();
    let mut p = content_start;
    while p < bytes.len() {
        match bytes[p] {
            b'\r' | b'\n' => return p,
            b',' | b';' => {
                let next = bytes.get(p + 1).copied();
                if next.is_none_or(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'}' | b']'))
                    || starts_kv_assignment_after(bytes, p, KvAfterPolicy::PathStrongSep)
                {
                    return p;
                }
            }
            b'}' | b']' => {
                let next = bytes.get(p + 1).copied();
                if next.is_none_or(|b| {
                    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b';' | b'}' | b']')
                }) || starts_kv_assignment_after(bytes, p, KvAfterPolicy::PathStrongSep)
                {
                    return p;
                }
            }
            _ => {}
        }
        p += 1;
    }
    message.len()
}

fn scan_quoted_span(
    message: &str,
    open_idx: usize,
    quote: u8,
    policy: KvSplitPolicy,
) -> QuotedSpan {
    let bytes = message.as_bytes();
    let content_start = open_idx + 1;
    let mut crossed_secret_opener = false;
    let mut k = content_start;
    while k < bytes.len() && !matches!(bytes[k], b'\r' | b'\n') {
        if matches!(bytes[k], b'"' | b'\'') && is_unescaped_at(bytes, content_start, k) {
            // Step 1: Evaluate KV-assignment / Bearer opener BEFORE closing-quote boundary checks
            // so `password="hunter2, token=" next_secret"` or `password="abc, def=" ghi,jkl"`
            // cannot close prematurely at an inner opener quote.
            if let Some(kv) = preceding_kv_assignment(bytes, content_start, k) {
                let is_secret = is_secret_key_ident(&bytes[kv.ident_start..kv.ident_end]);
                let applies = match policy {
                    KvSplitPolicy::Path => kv.strong_sep || is_secret,
                    KvSplitPolicy::Secret => is_secret,
                };
                if applies {
                    if kv.strong_sep
                        && let Some(d) = message[content_start..kv.opener_start]
                            .rfind(['\r', '\n', ',', ';', '{', '[', '(', '}', ']'])
                    {
                        return QuotedSpan::Unclosed {
                            fallback_end: content_start + d,
                        };
                    }
                    if is_secret {
                        crossed_secret_opener = true;
                    }
                    k += 1;
                    continue;
                }
                if kv.strong_sep
                    || (kv.opener_start > content_start
                        && bytes.get(k + 1).is_some_and(|b| b.is_ascii_whitespace()))
                {
                    k += 1;
                    continue;
                }
            } else if let Some((opener_start, strong_sep)) =
                preceding_bearer_opener(bytes, content_start, k)
            {
                if strong_sep
                    && let Some(d) = message[content_start..opener_start]
                        .rfind(['\r', '\n', ',', ';', '{', '[', '(', '}', ']'])
                {
                    return QuotedSpan::Unclosed {
                        fallback_end: content_start + d,
                    };
                }
                crossed_secret_opener = true;
                k += 1;
                continue;
            }
            // Step 2: Matching quote with a valid closing boundary.
            if bytes[k] == quote && is_valid_closing_boundary(bytes, k) {
                return QuotedSpan::Closed(k);
            }
        }
        k += 1;
    }
    let fallback_end = find_unclosed_fallback_end(message, content_start, crossed_secret_opener);
    QuotedSpan::Unclosed { fallback_end }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KvAfterPolicy {
    /// Stop URL scan at `,`/`;`/`(`/ `{`/`[`/`)`/`}`/`]`/`:` when followed by
    /// `<ws>*<key>=<ws>*<quote>`, `secret_key=<non-ws>`, or `Bearer <token>` (preserves query
    /// parameters like `https://example.com/?a=1;(b=2)` and port numbers like
    /// `https://example.com:8443/p`).
    UrlQuotedAssignment,
    /// Stop unquoted path scan at `,`/`;`/`}`/`]` when followed by any `<key>=<non-ws>` or `Bearer <token>`.
    PathStrongSep,
    /// Stop unquoted path scan at `' '` / `'\t'` / `(` / `{` / `[` / `)` / `}` / `]` / `:`
    /// when followed by `secret_key=<non-ws>`, `any_key=<quote>`, or `Bearer <token>`.
    PathWhitespaceSep,
}

fn starts_kv_assignment_after(bytes: &[u8], sep_idx: usize, policy: KvAfterPolicy) -> bool {
    let mut p = sep_idx + 1;
    while p < bytes.len()
        && matches!(
            bytes[p],
            b' ' | b'\t' | b'(' | b'{' | b'[' | b')' | b'}' | b']'
        )
    {
        p += 1;
    }
    if p + 6 < bytes.len()
        && bytes[p..p + 6].eq_ignore_ascii_case(b"bearer")
        && matches!(bytes[p + 6], b' ' | b'\t')
    {
        let mut v = p + 6;
        while v < bytes.len() && matches!(bytes[v], b' ' | b'\t') {
            v += 1;
        }
        if v < bytes.len()
            && (matches!(bytes[v], b'"' | b'\'') || (bytes[v] != b'=' && is_token_byte(bytes[v])))
        {
            return true;
        }
    }
    let key_quote = if p < bytes.len() && matches!(bytes[p], b'"' | b'\'') {
        let q = bytes[p];
        p += 1;
        Some(q)
    } else {
        None
    };
    let ident_start = p;
    while p < bytes.len() && is_key_ident_byte(bytes[p]) {
        p += 1;
    }
    let ident_end = p;
    if ident_start == ident_end
        || !bytes[ident_start..ident_end]
            .iter()
            .any(|b| b.is_ascii_alphabetic())
    {
        return false;
    }
    if let Some(kq) = key_quote {
        if p >= bytes.len() || bytes[p] != kq {
            return false;
        }
        p += 1;
    }
    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
        p += 1;
    }
    if p >= bytes.len() || !matches!(bytes[p], b'=' | b':') {
        return false;
    }
    p += 1;
    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
        p += 1;
    }
    if p >= bytes.len() {
        return false;
    }
    match policy {
        KvAfterPolicy::PathStrongSep => !bytes[p].is_ascii_whitespace(),
        KvAfterPolicy::UrlQuotedAssignment | KvAfterPolicy::PathWhitespaceSep => {
            matches!(bytes[p], b'"' | b'\'')
                || (!bytes[p].is_ascii_whitespace()
                    && is_secret_key_ident(&bytes[ident_start..ident_end]))
        }
    }
}

/// Replace `scheme://...` URLs with `<redacted-url>`.
pub fn redact_urls(message: &str) -> String {
    let bytes = message.as_bytes();
    let mut out = String::with_capacity(message.len());
    let mut i = 0;
    while i < bytes.len() {
        if !message.is_char_boundary(i) {
            i += 1;
            continue;
        }
        if (i == 0 || !is_word_byte(bytes[i - 1])) && bytes[i].is_ascii_alphabetic() {
            let mut s = i + 1;
            while s < bytes.len()
                && (bytes[s].is_ascii_alphanumeric() || matches!(bytes[s], b'+' | b'.' | b'-'))
            {
                s += 1;
            }
            if s + 3 <= bytes.len() && &bytes[s..s + 3] == b"://" {
                let body_start = s + 3;
                let mut end = body_start;
                while end < bytes.len() {
                    if !message.is_char_boundary(end) {
                        end += 1;
                        continue;
                    }
                    let ch = message[end..].chars().next().unwrap_or(' ');
                    if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'') {
                        break;
                    }
                    if (matches!(
                        bytes[end],
                        b',' | b';' | b'(' | b'{' | b'[' | b')' | b'}' | b']'
                    ) || (bytes[end] == b':' && end > body_start))
                        && starts_kv_assignment_after(
                            bytes,
                            end,
                            KvAfterPolicy::UrlQuotedAssignment,
                        )
                    {
                        break;
                    }
                    end += ch.len_utf8();
                }
                if end > body_start {
                    out.push_str(redaction_tokens::URL);
                    i = end;
                    continue;
                }
            }
        }
        let ch = message[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Replace inline Windows/UNC and sensitive POSIX absolute paths with `<redacted-path>`.
/// Preserves `<external>/...` placeholders.
pub fn redact_inline_paths(message: &str) -> String {
    let bytes = message.as_bytes();
    let mut out = String::with_capacity(message.len());
    let mut i = 0;
    while i < bytes.len() {
        if !message.is_char_boundary(i) {
            i += 1;
            continue;
        }
        // 1. Quoted Windows/UNC or POSIX paths on a single line.
        if matches!(bytes[i], b'"' | b'\'') {
            let quote = bytes[i];
            let after = &message[i + 1..];
            let matches_path = after.starts_with("\\\\")
                || is_windows_drive_rooted(after)
                || starts_with_posix_sensitive_root(after);
            if matches_path {
                match scan_quoted_span(message, i, quote, KvSplitPolicy::Path) {
                    QuotedSpan::Closed(close_idx) => {
                        out.push(quote as char);
                        out.push_str(redaction_tokens::PATH);
                        out.push(quote as char);
                        i = close_idx + 1;
                        continue;
                    }
                    QuotedSpan::Unclosed { fallback_end } => {
                        out.push(quote as char);
                        out.push_str(redaction_tokens::PATH);
                        i = fallback_end;
                        continue;
                    }
                }
            }
        }
        // 2. Unquoted Windows/UNC paths (allows spaces, stops at newline, delimiter, or KV boundary).
        if (i == 0 || !is_word_byte(bytes[i - 1]))
            && (message[i..].starts_with("\\\\") || is_windows_drive_rooted(&message[i..]))
        {
            let mut end = i;
            while end < bytes.len() {
                if !message.is_char_boundary(end) {
                    end += 1;
                    continue;
                }
                let ch = message[end..].chars().next().unwrap_or(' ');
                if matches!(ch, '\r' | '\n' | '"' | '\'' | '<' | '>' | '|') {
                    break;
                }
                if matches!(bytes[end], b',' | b';')
                    && starts_kv_assignment_after(bytes, end, KvAfterPolicy::PathStrongSep)
                {
                    break;
                }
                if (matches!(
                    bytes[end],
                    b' ' | b'\t' | b'(' | b'{' | b'[' | b')' | b'}' | b']'
                ) || (bytes[end] == b':' && end > i + 2))
                    && starts_kv_assignment_after(bytes, end, KvAfterPolicy::PathWhitespaceSep)
                {
                    break;
                }
                end += ch.len_utf8();
            }
            out.push_str(redaction_tokens::PATH);
            i = end;
            continue;
        }
        // 3. Unquoted POSIX paths under sensitive system/home roots.
        if (i == 0 || (!is_word_byte(bytes[i - 1]) && bytes[i - 1] != b'/'))
            && !message[..i].ends_with("<external>")
            && starts_with_posix_sensitive_root(&message[i..])
        {
            let mut end = i;
            while end < bytes.len() {
                if !message.is_char_boundary(end) {
                    end += 1;
                    continue;
                }
                let ch = message[end..].chars().next().unwrap_or(' ');
                if ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '|') {
                    break;
                }
                if matches!(bytes[end], b',' | b';')
                    && starts_kv_assignment_after(bytes, end, KvAfterPolicy::PathStrongSep)
                {
                    break;
                }
                if matches!(
                    bytes[end],
                    b'(' | b'{' | b'[' | b')' | b'}' | b']' | b':'
                )
                    && starts_kv_assignment_after(bytes, end, KvAfterPolicy::PathWhitespaceSep)
                {
                    break;
                }
                end += ch.len_utf8();
            }
            out.push_str(redaction_tokens::PATH);
            i = end;
            continue;
        }

        let ch = message[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn match_key_value_secret(message: &str, lower: &str, i: usize) -> Option<(usize, usize)> {
    let bytes = message.as_bytes();
    if !is_key_ident_byte(bytes[i]) || (i > 0 && is_word_byte(bytes[i - 1])) {
        return None;
    }
    let mut k_end = i;
    while k_end < bytes.len() && is_key_ident_byte(bytes[k_end]) {
        k_end += 1;
    }
    let key_slice = &lower[i..k_end];
    if !SECRET_SUBSTRINGS.iter().any(|sub| key_slice.contains(sub)) {
        return None;
    }
    let mut j = k_end;
    if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
        j += 1;
    }
    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    if j >= bytes.len() || !matches!(bytes[j], b'=' | b':') {
        return None;
    }
    j += 1;
    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    if j >= bytes.len() {
        return None;
    }
    let value_start = j;
    if matches!(bytes[j], b'"' | b'\'') {
        let quote = bytes[j];
        let end = match scan_quoted_span(message, j, quote, KvSplitPolicy::Secret) {
            QuotedSpan::Closed(close_idx) => close_idx + 1,
            QuotedSpan::Unclosed { fallback_end } => fallback_end,
        };
        return Some((value_start, end));
    }
    let mut scan = value_start;
    for prefix in ["bearer", "basic"] {
        if lower[value_start..].starts_with(prefix) {
            let after_prefix = value_start + prefix.len();
            if after_prefix < bytes.len() && matches!(bytes[after_prefix], b' ' | b'\t') {
                let mut v = after_prefix;
                while v < bytes.len() && matches!(bytes[v], b' ' | b'\t') {
                    v += 1;
                }
                scan = v;
                break;
            }
        }
    }
    if scan < bytes.len() && matches!(bytes[scan], b'"' | b'\'') {
        let quote = bytes[scan];
        let end = match scan_quoted_span(message, scan, quote, KvSplitPolicy::Secret) {
            QuotedSpan::Closed(close_idx) => close_idx + 1,
            QuotedSpan::Unclosed { fallback_end } => fallback_end,
        };
        return Some((value_start, end));
    }
    let mut end = scan;
    while end < bytes.len() {
        if !message.is_char_boundary(end) {
            end += 1;
            continue;
        }
        let ch = message[end..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() || matches!(ch, ',' | ';' | '}' | ']') {
            break;
        }
        if matches!(bytes[end], b'"' | b'\'') {
            if let Some(kv) = preceding_kv_assignment(bytes, scan, end) {
                if is_secret_key_ident(&bytes[kv.ident_start..kv.ident_end]) {
                    end = kv.opener_start;
                    break;
                }
            } else if is_valid_closing_boundary(bytes, end) {
                break;
            }
        }
        end += ch.len_utf8();
    }
    (end > scan).then_some((value_start, end))
}

fn match_standalone_token(message: &str, i: usize) -> Option<usize> {
    let bytes = message.as_bytes();
    if i > 0 && is_word_byte(bytes[i - 1]) {
        return None;
    }
    let rest = &message[i..];
    if rest.starts_with("sk-") {
        let mut end = i + 3;
        while end < bytes.len() && is_jwt_char(bytes[end]) {
            end += 1;
        }
        if end - (i + 3) >= 9 && (end == bytes.len() || !is_word_byte(bytes[end])) {
            return Some(end);
        }
    }
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        if rest.starts_with(prefix) {
            let mut end = i + prefix.len();
            while end < bytes.len() && is_word_byte(bytes[end]) {
                end += 1;
            }
            if end - (i + prefix.len()) >= 10 && (end == bytes.len() || !is_word_byte(bytes[end])) {
                return Some(end);
            }
        }
    }
    if rest.starts_with("eyJ") {
        let mut p = i;
        for seg in 0..3 {
            let seg_start = p;
            while p < bytes.len() && is_jwt_char(bytes[p]) {
                p += 1;
            }
            if p == seg_start {
                return None;
            }
            if seg < 2 {
                if p >= bytes.len() || bytes[p] != b'.' {
                    return None;
                }
                p += 1;
            }
        }
        if p == bytes.len() || !is_word_byte(bytes[p]) {
            return Some(p);
        }
    }
    None
}

/// Redact `key=value` / `key: value` secrets, `Bearer` tokens, `sk-` / `gh*_` keys, and JWTs.
pub fn redact_secrets(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    let bytes = message.as_bytes();
    let mut out = String::with_capacity(message.len());
    let mut i = 0;
    while i < message.len() {
        if !message.is_char_boundary(i) {
            i += 1;
            continue;
        }
        if let Some((value_start, end)) = match_key_value_secret(message, &lower, i) {
            out.push_str(&message[i..value_start]);
            out.push_str(redaction_tokens::GENERIC);
            i = end;
            continue;
        }
        if (i == 0 || !is_word_byte(bytes[i - 1])) && lower[i..].starts_with("bearer") {
            let after = i + 6;
            if after < bytes.len() && matches!(bytes[after], b' ' | b'\t') {
                let mut token_start = after;
                while token_start < bytes.len() && matches!(bytes[token_start], b' ' | b'\t') {
                    token_start += 1;
                }
                if token_start < bytes.len() && matches!(bytes[token_start], b'"' | b'\'') {
                    let quote = bytes[token_start];
                    let end =
                        match scan_quoted_span(message, token_start, quote, KvSplitPolicy::Secret) {
                            QuotedSpan::Closed(close_idx) => close_idx + 1,
                            QuotedSpan::Unclosed { fallback_end } => fallback_end,
                        };
                    out.push_str(redaction_tokens::BEARER);
                    i = end;
                    continue;
                }
                let end = message[token_start..]
                    .find(|c: char| !is_token_char(c))
                    .map_or(message.len(), |n| token_start + n);
                if end > token_start {
                    out.push_str(redaction_tokens::BEARER);
                    i = end;
                    continue;
                }
            }
        }
        if let Some(end) = match_standalone_token(message, i) {
            out.push_str(redaction_tokens::GENERIC);
            i = end;
            continue;
        }
        let ch = message[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Scrub URLs, inline paths, and secrets, collapse `\r`/`\n`/`\t` to spaces,
/// then truncate to [`MAX_MESSAGE_CHARS`].
pub fn sanitize_message(message: &str) -> String {
    let urls_redacted = redact_urls(message);
    let paths_redacted = redact_inline_paths(&urls_redacted);
    let secrets_redacted = redact_secrets(&paths_redacted);
    let flat = secrets_redacted.replace(['\r', '\n', '\t'], " ");
    truncate_message(&flat, MAX_MESSAGE_CHARS)
}
