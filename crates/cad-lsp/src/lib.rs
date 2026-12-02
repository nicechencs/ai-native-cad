use cad_observe::i18n_catalog::{format_diagnostic_message, normalize_locale};
use cad_syntax::Span;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

mod builtins;
mod features;
mod protocol;
pub mod transport;

pub use transport::{read_lsp_message, serve_stdio, write_lsp_message};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

impl From<Span> for LspRange {
    fn from(s: Span) -> Self {
        Self {
            start: LspPosition {
                line: s.start_line.saturating_sub(1) as u32,
                character: s.start_col.saturating_sub(1) as u32,
            },
            end: LspPosition {
                line: s.end_line.saturating_sub(1) as u32,
                character: s.end_col.saturating_sub(1) as u32,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub range: LspRange,
    pub severity: u8,
    pub code: String,
    pub source: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub message_args: BTreeMap<String, String>,
}

impl LspDiagnostic {
    /// Format the display message without changing the stored diagnostic.
    pub fn localized_message(&self, locale: &str) -> Cow<'_, str> {
        self.message_key
            .as_deref()
            .and_then(|key| format_diagnostic_message(locale, key, &self.message_args))
            .map_or_else(|| Cow::Borrowed(self.message.as_str()), Cow::Owned)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkupContent {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspHover {
    pub contents: MarkupContent,
    pub range: LspRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum SymbolKind {
    Module = 2,
    Function = 12,
    Variable = 13,
    Struct = 23,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentSymbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: u8,
    pub range: LspRange,
    pub selection_range: LspRange,
    pub children: Vec<DocumentSymbol>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompletionItem {
    pub label: String,
    pub kind: &'static str,
    pub detail: String,
    pub insert_text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueryHover {
    pub symbol: String,
    pub dimension_type: String,
    pub summary: String,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueryResult {
    pub completions: Vec<CompletionItem>,
    pub variables: Vec<CompletionItem>,
    pub hover: Option<QueryHover>,
    pub symbols: Vec<DocumentSymbol>,
    pub diagnostics: Vec<LspDiagnostic>,
}

pub struct LspServerState {
    docs: HashMap<String, features::DocState>,
    pub locale: String,
}

impl Default for LspServerState {
    fn default() -> Self {
        Self {
            docs: HashMap::new(),
            locale: "en".into(),
        }
    }
}

impl LspServerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_locale(mut self, locale: &str) -> Self {
        self.set_locale(locale);
        self
    }

    pub fn set_locale(&mut self, locale: &str) {
        self.locale = normalize_locale(locale).into();
    }

    pub fn open_or_update(&mut self, uri: impl Into<String>, source: &str) {
        let started = Instant::now();
        let uri = uri.into();
        let doc = features::DocState::new(source);
        let duration_ms = started.elapsed().as_millis() as u64;
        let safe_uri = sanitize_lsp_uri(&uri);
        if doc.diagnostics.is_empty() {
            cad_observe::tracing::info!(
                component = "cad-lsp",
                operation = "open_or_update",
                path = %safe_uri,
                duration_ms,
                "document analyzed with 0 diagnostics"
            );
        } else {
            cad_observe::tracing::warn!(
                component = "cad-lsp",
                operation = "open_or_update",
                path = %safe_uri,
                duration_ms,
                diagnostic_code = "LSP_DIAGNOSTICS",
                "document analyzed with {} diagnostics",
                doc.diagnostics.len()
            );
        }
        self.docs.insert(uri, doc);
    }

    pub fn diagnostics(&self, uri: &str) -> &[LspDiagnostic] {
        self.docs
            .get(uri)
            .map(|d| d.diagnostics.as_slice())
            .unwrap_or(&[])
    }

    pub fn document_symbols(&self, uri: &str) -> &[DocumentSymbol] {
        self.docs
            .get(uri)
            .map(|d| d.symbols.as_slice())
            .unwrap_or(&[])
    }
}

fn sanitize_lsp_uri(uri: &str) -> String {
    if uri.contains("://") {
        cad_observe::sanitize_message(uri)
    } else {
        cad_observe::sanitize_path(uri, None)
    }
}
