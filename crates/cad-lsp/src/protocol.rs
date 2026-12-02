use crate::{DocumentSymbol, LspPosition, LspRange, LspServerState};
use cad_syntax::Span;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    #[default]
    Starting,
    Running,
    Shutdown,
}

pub(crate) enum Output {
    Message(Value),
    Messages(Vec<Value>),
    Silent,
    Exit,
}

#[derive(Deserialize)]
struct ContentChange {
    range: Option<LspRange>,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormattingOptions {
    tab_size: u32,
    insert_spaces: bool,
}

type RpcError = (i32, &'static str);
const INVALID_PARAMS: RpcError = (-32602, "Invalid params");
const METHOD_NOT_FOUND: RpcError = (-32601, "Method not found");

impl LspServerState {
    /// Dispatch a JSON-RPC call using the original in-process API and scalar columns.
    pub fn handle_json_rpc(&mut self, request_json: &str) -> String {
        let request: Value = match serde_json::from_str(request_json) {
            Ok(request) => request,
            Err(error) => return parse_error(&error).to_string(),
        };
        let id = request["id"].clone();
        let params = &request["params"];
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        let position = || LspPosition {
            line: params["position"]["line"].as_u64().unwrap_or(0) as u32,
            character: params["position"]["character"].as_u64().unwrap_or(0) as u32,
        };
        let method_name = request["method"].as_str().unwrap_or("");
        let result = match method_name {
            "textDocument/didOpen" => {
                self.open_or_update(uri, params["textDocument"]["text"].as_str().unwrap_or(""));
                Ok(json!({"diagnostics": self.diagnostics_json(uri, false)}))
            }
            "initialize" => Ok(self.initialize(params)),
            "textDocument/didChange"
            | "textDocument/didClose"
            | "$/cad/setLocale"
            | "workspace/didChangeConfiguration" => {
                match self.sync_with_wire(method_name, params, false) {
                    Output::Message(message) => {
                        Ok(json!({"diagnostics": message["params"]["diagnostics"]}))
                    }
                    Output::Messages(messages) => {
                        let first = messages
                            .first()
                            .map(|m| m["params"]["diagnostics"].clone())
                            .unwrap_or_else(|| json!([]));
                        Ok(json!({
                            "diagnostics": first,
                            "published": messages.into_iter().map(|m| m["params"].clone()).collect::<Vec<_>>()
                        }))
                    }
                    Output::Silent | Output::Exit => Ok(Value::Null),
                }
            }
            "textDocument/completion" => Ok(self.completions(uri, position(), true)),
            "textDocument/hover" => Ok(json!(self.hover_with_dimensions(uri, position(), true))),
            "textDocument/documentSymbol" => Ok(json!(self.document_symbols(uri))),
            method => match self.request(method, params, false) {
                Err(METHOD_NOT_FOUND) => Ok(Value::Null),
                result => result,
            },
        };
        response(method_name, id, result).to_string()
    }

    pub(crate) fn dispatch(&mut self, lifecycle: &mut Lifecycle, input: &str) -> Output {
        let request: Value = match serde_json::from_str(input) {
            Ok(request) => request,
            Err(error) => return Output::Message(parse_error(&error)),
        };
        let method = request["method"].as_str();
        let id = request.get("id");
        if request["jsonrpc"] != "2.0"
            || method.is_none()
            || id.is_some_and(|id| !(id.is_null() || id.is_number() || id.is_string()))
        {
            return Output::Message(response(
                method.unwrap_or("unknown"),
                Value::Null,
                Err((-32600, "Invalid request")),
            ));
        }
        let method = method.unwrap();
        let params = &request["params"];
        let Some(id) = id else {
            return match method {
                "exit" => Output::Exit,
                "initialized" => Output::Silent,
                _ if *lifecycle == Lifecycle::Running => self.sync(method, params),
                _ => Output::Silent,
            };
        };
        let result = match (&*lifecycle, method) {
            (Lifecycle::Starting, "initialize") => {
                *lifecycle = Lifecycle::Running;
                Ok(self.initialize(params))
            }
            (Lifecycle::Starting, _) => Err((-32002, "Server not initialized")),
            (Lifecycle::Running, "shutdown") => {
                *lifecycle = Lifecycle::Shutdown;
                Ok(Value::Null)
            }
            (Lifecycle::Shutdown, _) => Err((-32600, "Server has shut down")),
            (
                _,
                "initialize"
                | "initialized"
                | "exit"
                | "textDocument/didOpen"
                | "textDocument/didChange"
                | "textDocument/didClose",
            ) => Err((-32600, "Unexpected request")),
            (_, method) => self.request(method, params, true),
        };
        Output::Message(response(method, id.clone(), result))
    }

    fn initialize(&mut self, params: &Value) -> Value {
        if let Some(locale) = params["locale"]
            .as_str()
            .or_else(|| params["initializationOptions"]["locale"].as_str())
        {
            self.set_locale(locale);
        }
        capabilities()
    }

    fn sync(&mut self, method: &str, params: &Value) -> Output {
        self.sync_with_wire(method, params, true)
    }

    fn sync_with_wire(&mut self, method: &str, params: &Value, wire: bool) -> Output {
        match method {
            "$/cad/setLocale" => {
                return self.apply_locale_change(params["locale"].as_str(), wire);
            }
            "workspace/didChangeConfiguration" => {
                let locale = params["settings"]["aicad"]["locale"]
                    .as_str()
                    .or_else(|| params["settings"]["locale"].as_str())
                    .or_else(|| params["locale"].as_str());
                return self.apply_locale_change(locale, wire);
            }
            _ => {}
        }
        let document = &params["textDocument"];
        let Some(uri) = document["uri"].as_str() else {
            return Output::Silent;
        };
        match method {
            "textDocument/didOpen" => {
                let Some(text) = document["text"].as_str() else {
                    return Output::Silent;
                };
                self.open_or_update(uri, text);
            }
            "textDocument/didChange" => {
                let Some(doc) = self.docs.get(uri) else {
                    return Output::Silent;
                };
                let Ok(changes) =
                    serde_json::from_value::<Vec<ContentChange>>(params["contentChanges"].clone())
                else {
                    return Output::Silent;
                };
                let Some(text) = apply_changes(&doc.source, changes) else {
                    return Output::Silent;
                };
                self.open_or_update(uri, &text);
            }
            "textDocument/didClose" => {
                self.docs.remove(uri);
            }
            _ => return Output::Silent,
        }
        let version = document.get("version").filter(|v| v.is_i64());
        Output::Message(self.publish_diagnostics_message(uri, version, wire))
    }

    fn apply_locale_change(&mut self, locale: Option<&str>, wire: bool) -> Output {
        let Some(locale) = locale.map(str::trim).filter(|s| !s.is_empty()) else {
            return Output::Silent;
        };
        let previous = self.locale.clone();
        self.set_locale(locale);
        if self.locale == previous || self.docs.is_empty() {
            return Output::Silent;
        }
        let mut uris: Vec<&str> = self.docs.keys().map(String::as_str).collect();
        uris.sort_unstable();
        let messages = uris
            .into_iter()
            .map(|uri| self.publish_diagnostics_message(uri, None, wire))
            .collect();
        Output::Messages(messages)
    }

    fn publish_diagnostics_message(&self, uri: &str, version: Option<&Value>, wire: bool) -> Value {
        let mut diagnostics = json!({"uri": uri, "diagnostics": self.diagnostics_json(uri, wire)});
        if let Some(version) = version {
            diagnostics["version"] = version.clone();
        }
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": diagnostics})
    }

    fn diagnostics_json(&self, uri: &str, wire: bool) -> Vec<Value> {
        let Some(doc) = self.docs.get(uri) else {
            return Vec::new();
        };
        let positions = wire.then(|| {
            (
                TextPositions::new(&doc.source, true),
                TextPositions::new(&doc.source, false),
            )
        });
        doc.diagnostics
            .iter()
            .map(|diag| {
                let mut entry = json!(diag);
                if let Some((wire, scalar)) = &positions {
                    entry["range"] = json!(wire.range_from(scalar, diag.range));
                }
                if let std::borrow::Cow::Owned(message) = diag.localized_message(&self.locale) {
                    entry["message"] = Value::String(message);
                }
                entry
            })
            .collect()
    }

    fn completions(&self, uri: &str, position: LspPosition, wire: bool) -> Value {
        let items = self
            .query_with_dimensions(uri, Some(position), wire)
            .map(|q| q.completions)
            .unwrap_or_default();
        Value::Array(items.into_iter().map(|item| json!({
            "label": item.label,
            "kind": match item.kind { "variable" => 6, "keyword" => 14, "type" => 7, _ => 3 },
            "detail": item.detail,
            "insertText": item.insert_text,
        })).collect())
    }

    fn request(&self, method: &str, params: &Value, wire: bool) -> Result<Value, RpcError> {
        let empty_result = match method {
            "textDocument/completion"
            | "textDocument/documentSymbol"
            | "textDocument/references"
            | "textDocument/formatting" => json!([]),
            "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/prepareRename"
            | "textDocument/rename"
            | "textDocument/signatureHelp" => Value::Null,
            _ => return Err(METHOD_NOT_FOUND),
        };
        let uri = params["textDocument"]["uri"]
            .as_str()
            .ok_or(INVALID_PARAMS)?;
        let Some(doc) = self.docs.get(uri) else {
            return Ok(empty_result);
        };
        let source = &doc.source;
        let positions = TextPositions::new(source, wire);
        let span_range = |span: Span| {
            if wire {
                LspRange {
                    start: positions.position(span.start_byte),
                    end: positions.position(span.end_byte),
                }
            } else {
                span.into()
            }
        };
        match method {
            "textDocument/documentSymbol" => {
                let scalar = TextPositions::new(source, false);
                return Ok(json!(
                    self.document_symbols(uri)
                        .iter()
                        .map(|symbol| wire_symbol(&positions, &scalar, symbol))
                        .collect::<Vec<_>>()
                ));
            }
            "textDocument/formatting" => {
                let options: FormattingOptions = serde_json::from_value(params["options"].clone())
                    .map_err(|_| INVALID_PARAMS)?;
                if options.tab_size == 0 {
                    return Err(INVALID_PARAMS);
                }
                let formatted = doc.format(options.tab_size as usize, options.insert_spaces);
                return Ok(if formatted == *source {
                    json!([])
                } else {
                    let end = positions.position(source.len());
                    json!([{"range": {"start": {"line": 0, "character": 0}, "end": end}, "newText": formatted}])
                });
            }
            _ => {}
        }
        let position =
            serde_json::from_value(params["position"].clone()).map_err(|_| INVALID_PARAMS)?;
        let Some(byte) = positions.offset(position) else {
            return Ok(empty_result);
        };
        let location = |span| json!({"uri": uri, "range": span_range(span)});
        Ok(match method {
            "textDocument/completion" => {
                self.completions(uri, TextPositions::new(source, false).position(byte), wire)
            }
            "textDocument/hover" => {
                let scalar = TextPositions::new(source, false);
                let hover = self
                    .hover_with_dimensions(uri, scalar.position(byte), wire)
                    .map(|mut hover| {
                        hover.range = positions.range_from(&scalar, hover.range);
                        hover
                    });
                json!(hover)
            }
            "textDocument/definition" => json!(doc.definition(byte).map(location)),
            "textDocument/references" => {
                let include = params["context"]["includeDeclaration"]
                    .as_bool()
                    .unwrap_or(false);
                json!(
                    doc.references(byte, include)
                        .into_iter()
                        .map(location)
                        .collect::<Vec<_>>()
                )
            }
            "textDocument/prepareRename" => {
                json!(doc.prepare_rename(byte).map(|(span, name)| {
                    json!({"range": span_range(span), "placeholder": name})
                }))
            }
            "textDocument/rename" => {
                let name = params["newName"].as_str().ok_or(INVALID_PARAMS)?;
                let ranges = doc
                    .rename(byte, name)
                    .map_err(|message| (-32602, message))?;
                let edits: Vec<_> = ranges
                    .into_iter()
                    .map(|span| json!({"range": span_range(span), "newText": name}))
                    .collect();
                json!({"changes": {uri: edits}})
            }
            "textDocument/signatureHelp" => json!(doc.signature_help(byte)),
            _ => unreachable!(),
        })
    }
}

fn capabilities() -> Value {
    json!({"capabilities": {
        "positionEncoding": "utf-16",
        "textDocumentSync": {"openClose": true, "change": 2},
        "completionProvider": {"triggerCharacters": [".", ":"]},
        "hoverProvider": true,
        "documentSymbolProvider": true,
        "definitionProvider": true,
        "referencesProvider": true,
        "renameProvider": {"prepareProvider": true},
        "signatureHelpProvider": {"triggerCharacters": ["(", ","], "retriggerCharacters": [","]},
        "documentFormattingProvider": true
    }})
}

fn apply_changes(source: &str, changes: Vec<ContentChange>) -> Option<String> {
    let mut source = source.to_owned();
    for change in changes {
        if let Some(range) = change.range {
            let positions = TextPositions::new(&source, true);
            let start = positions.offset(range.start)?;
            let end = positions.offset(range.end)?;
            if end < start {
                return None;
            }
            source.replace_range(start..end, &change.text);
        } else {
            source = change.text;
        }
    }
    Some(source)
}

fn parse_error(error: &serde_json::Error) -> Value {
    let msg = format!("parse error: {error}");
    cad_observe::tracing::warn!(
        component = "cad-lsp.protocol",
        operation = "parse_json_rpc",
        error_type = "JsonRpcError",
        native_status = -32700i32,
        "{}",
        cad_observe::sanitize_message(&msg)
    );
    json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": msg}})
}

fn response(method: &str, id: Value, result: Result<Value, RpcError>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            let safe_op = if method.is_empty() {
                "unknown".to_owned()
            } else {
                cad_observe::sanitize_message(method)
            };
            cad_observe::tracing::warn!(
                component = "cad-lsp.protocol",
                operation = %safe_op,
                error_type = "JsonRpcError",
                native_status = code,
                "{}",
                cad_observe::sanitize_message(message)
            );
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    }
}

fn wire_symbol(wire: &TextPositions, scalar: &TextPositions, symbol: &DocumentSymbol) -> Value {
    json!({
        "name": symbol.name,
        "detail": symbol.detail,
        "kind": symbol.kind,
        "range": wire.range_from(scalar, symbol.range),
        "selectionRange": wire.range_from(scalar, symbol.selection_range),
        "children": symbol.children.iter().map(|child| wire_symbol(wire, scalar, child)).collect::<Vec<_>>()
    })
}

struct TextPositions<'a> {
    source: &'a str,
    // Each pair holds the start and end of the line, excluding its line ending.
    lines: Vec<(usize, usize)>,
    utf16: bool,
}

impl<'a> TextPositions<'a> {
    fn new(source: &'a str, utf16: bool) -> Self {
        let bytes = source.as_bytes();
        let mut lines = Vec::new();
        let mut start = 0;
        let breaks = source.match_indices(if utf16 {
            &['\r', '\n'][..]
        } else {
            &['\n'][..]
        });
        for (end, _) in breaks {
            if end >= start {
                lines.push((start, end));
                start = end
                    + 1
                    + usize::from(
                        utf16 && bytes[end] == b'\r' && bytes.get(end + 1) == Some(&b'\n'),
                    );
            }
        }
        lines.push((start, source.len()));
        Self {
            source,
            lines,
            utf16,
        }
    }

    fn offset(&self, pos: LspPosition) -> Option<usize> {
        let &(start, end) = self.lines.get(pos.line as usize)?;
        let line = &self.source[start..end];
        let target = pos.character as usize;
        if line.is_ascii() {
            return (target <= line.len()).then_some(start + target);
        }
        let mut column = 0;
        for (byte, ch) in line.char_indices() {
            if column == target {
                return Some(start + byte);
            }
            column += if self.utf16 { ch.len_utf16() } else { 1 };
            if column > target {
                return None;
            }
        }
        (column == target).then_some(end)
    }

    fn position(&self, byte: usize) -> LspPosition {
        let line = self.lines.partition_point(|&(start, _)| start <= byte) - 1;
        let (start, end) = self.lines[line];
        let prefix = &self.source[start..byte.min(end)];
        let character = if prefix.is_ascii() {
            prefix.len()
        } else if self.utf16 {
            prefix.encode_utf16().count()
        } else {
            prefix.chars().count()
        };
        LspPosition {
            line: line as u32,
            character: character as u32,
        }
    }

    fn range_from(&self, from: &Self, range: LspRange) -> LspRange {
        let convert = |pos| from.offset(pos).map_or(pos, |byte| self.position(byte));
        LspRange {
            start: convert(range.start),
            end: convert(range.end),
        }
    }
}
