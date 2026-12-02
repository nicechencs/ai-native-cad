use crate::builtins::{
    builtin_completions, builtin_signature, builtin_summary, dimension_description,
    import_parameter_documentation, localized_text,
};
use crate::{
    CompletionItem, DocumentSymbol, LspDiagnostic, LspHover, LspPosition, LspRange, LspServerState,
    MarkupContent, QueryHover, QueryResult, SymbolKind,
};
use cad_hir::{HoverInfo, ImportArgumentHover, IrExpr, IrSketchStmt, Severity, check_and_lower};
use cad_syntax::{
    Block, CallArg, Expr, ParamDecl, SourceFile, Span, Stmt, Token, TokenKind, TopItem, parse,
};
use std::collections::{BTreeMap, HashMap};

fn document_symbol(
    name: String,
    detail: Option<String>,
    kind: SymbolKind,
    span: Span,
    selection: Span,
) -> DocumentSymbol {
    DocumentSymbol {
        name,
        detail,
        kind: kind as u8,
        range: span.into(),
        selection_range: selection.into(),
        children: Vec::new(),
    }
}

pub(crate) struct DocState {
    pub(crate) source: String,
    pub(crate) diagnostics: Vec<LspDiagnostic>,
    tokens: Vec<Token>,
    bindings: Bindings,
    hover_items: Vec<HoverInfo>,
    import_argument_hovers: Vec<ImportArgumentHover>,
    pub(crate) symbols: Vec<DocumentSymbol>,
}

impl DocState {
    pub(crate) fn new(source: &str) -> Self {
        let parsed = parse(source);
        let mut diags = Vec::new();

        for (span, message) in parsed
            .lex_errors
            .into_iter()
            .map(|error| (error.span, error.message))
            .chain(
                parsed
                    .syntax_errors
                    .into_iter()
                    .map(|error| (error.span, error.message)),
            )
        {
            diags.push(LspDiagnostic {
                range: span.into(),
                severity: 1,
                code: "E002_SYNTAX_ERROR".into(),
                source: "cad-syntax".into(),
                message_args: BTreeMap::from([("detail".into(), message.clone())]),
                message_key: Some("diag.e002.syntax_error".into()),
                message,
            });
        }

        let hir = check_and_lower(&parsed.file);
        for d in hir.diagnostics {
            let sev = match d.severity {
                Severity::Error => 1,
                Severity::Warning => 2,
                Severity::Info => 3,
            };
            diags.push(LspDiagnostic {
                range: d.span.into(),
                severity: sev,
                code: d.code,
                source: "cad-hir".into(),
                message: d.message,
                message_key: d.message_key,
                message_args: d.message_args,
            });
        }

        let mut hover_items = Vec::new();
        let mut symbols = Vec::new();

        for item in &parsed.file.items {
            let (name, span, params, detail, kind, parts) = match item {
                TopItem::Part(p) => (
                    &p.name,
                    p.span,
                    &p.params,
                    &p.return_type,
                    SymbolKind::Struct,
                    &hir.module.parts,
                ),
                TopItem::Assembly(p) => (
                    &p.name,
                    p.span,
                    &p.params,
                    &p.return_type,
                    SymbolKind::Module,
                    &hir.module.assemblies,
                ),
                TopItem::Const(c) => {
                    let ty = hir
                        .module
                        .constants
                        .iter()
                        .find(|node| node.span == c.span)
                        .map(|node| node.ty.to_string());
                    symbols.push(document_symbol(
                        c.name.clone(),
                        ty,
                        SymbolKind::Variable,
                        c.span,
                        c.name_span,
                    ));
                    continue;
                }
            };
            let mut children: Vec<_> = params
                .iter()
                .map(|p| {
                    document_symbol(
                        p.name.clone(),
                        Some(p.ty.clone()),
                        SymbolKind::Variable,
                        p.span,
                        p.span,
                    )
                })
                .collect();
            if let Some(part) = parts.iter().find(|p| p.span == span && p.name == *name) {
                hover_items.extend(part.hover_symbols.clone());
                for node in &part.nodes {
                    let mut nested = Vec::new();
                    sketch_symbols(&node.expr, &mut nested);
                    if let Some(name) = &node.name {
                        let mut binding = document_symbol(
                            name.clone(),
                            Some(node.ty.to_string()),
                            SymbolKind::Variable,
                            node.span,
                            name_selection(node.span, name, source),
                        );
                        binding.children = nested;
                        children.push(binding);
                    } else {
                        children.extend(nested);
                    }
                }
            }
            let mut symbol = document_symbol(name.clone(), detail.clone(), kind, span, span);
            symbol.children = children;
            symbols.push(symbol);
        }

        let bindings = Bindings::new(&parsed.file, &parsed.tokens);
        Self {
            source: source.to_owned(),
            diagnostics: diags,
            tokens: parsed.tokens,
            bindings,
            hover_items,
            import_argument_hovers: hir.import_argument_hovers,
            symbols,
        }
    }
}

impl LspServerState {
    pub fn hover(&self, uri: &str, pos: LspPosition) -> Option<LspHover> {
        self.hover_with_dimensions(uri, pos, false)
    }

    pub(crate) fn hover_with_dimensions(
        &self,
        uri: &str,
        pos: LspPosition,
        dimensions: bool,
    ) -> Option<LspHover> {
        let hit = self
            .query_with_dimensions(uri, Some(pos), dimensions)?
            .hover?;
        Some(LspHover {
            contents: MarkupContent {
                kind: "markdown".into(),
                value: hit.summary,
            },
            range: hit.span.into(),
        })
    }

    /// Query completions, hover and outline for an already-open document.
    /// LSP positions here are zero-based; the CLI translates its one-based flags.
    pub fn query(&self, uri: &str, pos: Option<LspPosition>) -> Option<QueryResult> {
        self.query_with_dimensions(uri, pos, false)
    }

    pub(crate) fn query_with_dimensions(
        &self,
        uri: &str,
        pos: Option<LspPosition>,
        dimensions: bool,
    ) -> Option<QueryResult> {
        let doc = self.docs.get(uri)?;
        let token = pos.and_then(|pos| token_at(&doc.source, pos));
        let mut visible = BTreeMap::new();
        for symbol in &doc.symbols {
            if symbol.kind == SymbolKind::Variable as u8 {
                visible.insert(symbol.name.as_str(), symbol);
            }
        }
        if let Some((pos, scope)) = pos.and_then(|pos| {
            doc.symbols
                .iter()
                .find(|s| s.kind != SymbolKind::Variable as u8 && range_contains(s.range, pos))
                .map(|scope| (pos, scope))
        }) {
            visible_symbols(&scope.children, pos, &mut visible);
        }
        let variables: Vec<_> = visible
            .values()
            .map(|s| CompletionItem {
                label: s.name.clone(),
                kind: "variable",
                detail: s.detail.clone().unwrap_or_else(|| "Unknown".into()),
                insert_text: s.name.clone(),
            })
            .collect();
        let prefix = token
            .map(|(token, _)| token.trim_end_matches(':').to_ascii_lowercase())
            .unwrap_or_default();
        let matches_prefix =
            |item: &CompletionItem| item.label.to_ascii_lowercase().starts_with(&prefix);
        let completions = variables
            .iter()
            .filter(|c| matches_prefix(c))
            .cloned()
            .chain(builtin_completions(dimensions, &self.locale).filter(matches_prefix))
            .collect();
        let hover = pos.and_then(|pos| {
            if let Some(hit) = doc
                .import_argument_hovers
                .iter()
                .find(|hit| range_contains(hit.span.into(), pos))
            {
                let parameter = hit.parameter;
                return Some(QueryHover {
                    symbol: parameter.name.into(),
                    dimension_type: parameter.ty.to_string(),
                    summary: format!(
                        "**`{}: {}`**\n\n{}",
                        parameter.name,
                        parameter.ty,
                        import_parameter_documentation(parameter, &self.locale)
                    ),
                    span: hit.span,
                });
            }
            let hit = doc.hover_item(pos.line as usize + 1, pos.character as usize + 1);
            if let Some((token, span)) = token {
                if let Some(signature) = builtin_signature(token) {
                    return Some(QueryHover {
                        symbol: token.into(),
                        dimension_type: signature.into(),
                        summary: builtin_summary(token, signature, &self.locale),
                        span,
                    });
                }
                if let Some(sym) = visible.get(token) {
                    if let Some(hit) = hit.filter(|h| h.symbol == token) {
                        return Some(query_hover(hit, &self.locale));
                    }
                    let ty = sym.detail.clone().unwrap_or_else(|| "Unknown".into());
                    return Some(QueryHover {
                        symbol: token.into(),
                        summary: format!("{token}: {ty}"),
                        dimension_type: ty,
                        span,
                    });
                }
                if dimensions && let Some(description) = dimension_description(token, &self.locale)
                {
                    return Some(QueryHover {
                        symbol: token.into(),
                        dimension_type: token.into(),
                        summary: format!("{token}: {description}"),
                        span,
                    });
                }
            }
            hit.map(|hit| query_hover(hit, &self.locale))
        });
        Some(QueryResult {
            completions,
            variables,
            hover,
            symbols: doc.symbols.clone(),
            diagnostics: doc.diagnostics.clone(),
        })
    }
}

impl DocState {
    fn hover_item(&self, line: usize, col: usize) -> Option<&HoverInfo> {
        self.hover_items
            .iter()
            .filter(|h| h.span.contains_line_col(line, col))
            .min_by_key(|h| h.span.end_byte.saturating_sub(h.span.start_byte))
    }
}

fn query_hover(hit: &HoverInfo, locale: &str) -> QueryHover {
    QueryHover {
        symbol: hit.symbol.clone(),
        dimension_type: hit.dim_type.to_string(),
        summary: hover_text(hit, locale),
        span: hit.span,
    }
}

fn hover_text(hit: &HoverInfo, locale: &str) -> String {
    let tier_note = localized_text(
        locale,
        match hit.sync_tier {
            Some(cad_hir::SyncTier::Tier1) => [
                "Tier 1 (Direct Editable)",
                "层级 1（可直接编辑）",
                "レベル 1（直接編集可能）",
                "Stufe 1 (direkt bearbeitbar)",
            ],
            Some(cad_hir::SyncTier::Tier2) => [
                "Tier 2 (Single-Variable Offset)",
                "层级 2（单变量偏移）",
                "レベル 2（単一変数のオフセット）",
                "Stufe 2 (Offset mit einer Variablen)",
            ],
            Some(cad_hir::SyncTier::Tier3) => [
                "Tier 3 (Coupled Expression)",
                "层级 3（耦合表达式）",
                "レベル 3（連動する式）",
                "Stufe 3 (gekoppelter Ausdruck)",
            ],
            None => ["Reference", "参考", "参照", "Referenz"],
        },
    );
    let unit_note = if hit.canonical_unit.is_empty() {
        String::new()
    } else {
        let label = localized_text(
            locale,
            [
                "Canonical Unit",
                "规范单位",
                "正規単位",
                "Kanonische Einheit",
            ],
        );
        format!(" | {label}: `{}`", hit.canonical_unit)
    };
    let policy = localized_text(
        locale,
        [
            "Sync Policy",
            "同步策略",
            "同期ポリシー",
            "Synchronisierungsregeln",
        ],
    );
    format!(
        "**`{}`**: `{}`{unit_note}\n\n{policy}: _{tier_note}_",
        hit.symbol, hit.dim_type
    )
}

fn sketch_symbols(expr: &IrExpr, output: &mut Vec<DocumentSymbol>) {
    match expr {
        IrExpr::Sketch { stmts, span, .. } => {
            let mut sketch = document_symbol(
                "sketch".into(),
                Some("Sketch2D".into()),
                SymbolKind::Module,
                *span,
                *span,
            );
            for stmt in stmts {
                match stmt {
                    IrSketchStmt::Let { name, expr, span } => {
                        let mut local = document_symbol(
                            name.clone(),
                            Some(expr.ty().to_string()),
                            SymbolKind::Variable,
                            *span,
                            *span,
                        );
                        sketch_symbols(expr, &mut local.children);
                        sketch.children.push(local);
                    }
                    IrSketchStmt::Expr { expr, .. } => sketch_symbols(expr, &mut sketch.children),
                }
            }
            output.push(sketch);
        }
        IrExpr::Array { elements, .. } => elements.iter().for_each(|e| sketch_symbols(e, output)),
        IrExpr::Unary { operand, .. } => sketch_symbols(operand, output),
        IrExpr::Binary { left, right, .. } | IrExpr::Pipe { left, right, .. } => {
            sketch_symbols(left, output);
            sketch_symbols(right, output);
        }
        IrExpr::Call { args, .. } => args.iter().for_each(|a| sketch_symbols(&a.value, output)),
        IrExpr::FieldAccess { receiver, .. } => sketch_symbols(receiver, output),
        IrExpr::MethodCall { receiver, args, .. } => {
            sketch_symbols(receiver, output);
            args.iter().for_each(|a| sketch_symbols(&a.value, output));
        }
        _ => {}
    }
}

fn name_selection(span: Span, name: &str, source: &str) -> Span {
    let Some(decl) = source.get(span.start_byte..span.end_byte) else {
        return span;
    };
    let line = decl.lines().next().unwrap_or_default();
    let Some(keyword_end) = line.find(char::is_whitespace) else {
        return span;
    };
    let rest = line[keyword_end..].trim_start();
    if !rest.starts_with(name) {
        return span;
    }
    let offset = line.len() - rest.len();
    let col = span.start_col + line[..offset].chars().count();
    Span::new(
        span.start_line,
        col,
        span.start_line,
        col + name.len(),
        span.start_byte + offset,
        span.start_byte + offset + name.len(),
    )
}

fn visible_symbols<'a>(
    symbols: &'a [DocumentSymbol],
    pos: LspPosition,
    visible: &mut BTreeMap<&'a str, &'a DocumentSymbol>,
) {
    for symbol in symbols {
        if symbol.kind == SymbolKind::Variable as u8
            && (position_key(symbol.range.end) <= position_key(pos)
                || range_contains(symbol.selection_range, pos)
                    && position_key(symbol.selection_range.end) != position_key(symbol.range.end))
        {
            visible.insert(symbol.name.as_str(), symbol);
        }
        if range_contains(symbol.range, pos) {
            visible_symbols(&symbol.children, pos, visible);
        }
    }
}

fn position_key(p: LspPosition) -> (u32, u32) {
    (p.line, p.character)
}

fn range_contains(range: LspRange, p: LspPosition) -> bool {
    let p = position_key(p);
    position_key(range.start) <= p && p < position_key(range.end)
}

fn token_at(source: &str, pos: LspPosition) -> Option<(&str, Span)> {
    let line = source.lines().nth(pos.line as usize)?;
    let col = pos.character as usize;
    let byte = line
        .char_indices()
        .nth(col)
        .map(|(i, _)| i)
        .or_else(|| (line.chars().count() == col).then_some(line.len()))?;
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = line.as_bytes();
    let mut lo = byte;
    let mut hi = byte;
    while lo > 0 {
        if is_word(bytes[lo - 1]) {
            lo -= 1;
        } else if lo >= 2 && &bytes[lo - 2..lo] == b"::" {
            lo -= 2;
        } else {
            break;
        }
    }
    while hi < bytes.len() {
        if is_word(bytes[hi]) {
            hi += 1;
        } else if bytes[hi..].starts_with(b"::") {
            hi += 2;
        } else {
            break;
        }
    }
    let token = &line[lo..hi];
    if token.is_empty() || !token.as_bytes()[0].is_ascii_alphabetic() && !token.starts_with('_') {
        return None;
    }
    let line_num = pos.line as usize + 1;
    let start_col = line[..lo].chars().count() + 1;
    Some((
        token,
        Span::new(line_num, start_col, line_num, start_col + token.len(), 0, 0),
    ))
}

struct Declaration {
    name: String,
    span: Span,
    callable: Option<Callable>,
}

struct Callable {
    params: Vec<(usize, String)>,
    return_type: String,
}

#[derive(Default)]
struct Bindings {
    declarations: Vec<Declaration>,
    // Unresolved occurrences let rename detect accidental capture.
    occurrences: Vec<(Span, Option<usize>)>,
    duplicates: Vec<(usize, usize)>,
}

impl Bindings {
    fn new(file: &SourceFile, tokens: &[Token]) -> Self {
        let mut builder = BindingBuilder {
            tokens,
            scopes: vec![HashMap::new()],
            bindings: Self::default(),
            named_arguments: Vec::new(),
        };
        for ann in &file.annotations {
            builder.args(&ann.args, None);
        }
        for item in &file.items {
            match item {
                TopItem::Const(binding) => builder.binding(binding),
                TopItem::Part(part) => builder.callable(
                    &part.name,
                    part.span,
                    &part.params,
                    &part.body,
                    part.return_type.as_deref().unwrap_or("Solid"),
                ),
                TopItem::Assembly(assembly) => builder.callable(
                    &assembly.name,
                    assembly.span,
                    &assembly.params,
                    &assembly.body,
                    assembly.return_type.as_deref().unwrap_or("Assembly"),
                ),
            }
        }
        let bindings = &mut builder.bindings;
        for (span, name, callee) in builder.named_arguments {
            if let Some(callable) = &bindings.declarations[callee].callable {
                let target = callable
                    .params
                    .iter()
                    .map(|(id, _)| *id)
                    .find(|id| bindings.declarations[*id].name == name);
                bindings.occurrences.push((span, target));
            }
        }
        bindings
            .occurrences
            .sort_by_key(|(span, _)| span.start_byte);
        bindings.occurrences.dedup();
        builder.bindings
    }

    fn at(&self, byte: usize) -> Option<(Span, usize)> {
        let index = self
            .occurrences
            .partition_point(|(span, _)| span.start_byte <= byte);
        let &(span, target) = self.occurrences.get(index.checked_sub(1)?)?;
        (byte <= span.end_byte).then_some((span, target?))
    }

    fn occurrences_of(
        &self,
        id: usize,
        include_declaration: bool,
    ) -> impl Iterator<Item = Span> + '_ {
        self.occurrences.iter().filter_map(move |&(span, target)| {
            (target == Some(id) && (include_declaration || span != self.declarations[id].span))
                .then_some(span)
        })
    }
}

struct BindingBuilder<'a> {
    tokens: &'a [Token],
    scopes: Vec<HashMap<String, usize>>,
    bindings: Bindings,
    named_arguments: Vec<(Span, String, usize)>,
}

impl BindingBuilder<'_> {
    fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn token_index(&self, span: Span) -> usize {
        self.tokens
            .partition_point(|token| token.span.start_byte < span.start_byte)
    }

    fn declare(&mut self, name: &str, token_index: usize) -> Option<usize> {
        let token = self.tokens.get(token_index)?;
        if !matches!(&token.kind, TokenKind::Ident(found) if name == found) {
            return None;
        }
        let id = self.bindings.declarations.len();
        self.bindings.declarations.push(Declaration {
            name: name.into(),
            span: token.span,
            callable: None,
        });
        self.bindings.occurrences.push((token.span, Some(id)));
        if let Some(previous) = self.scopes.last_mut().unwrap().insert(name.into(), id) {
            self.bindings.duplicates.push((previous, id));
        }
        Some(id)
    }

    fn callable(
        &mut self,
        name: &str,
        span: Span,
        params: &[ParamDecl],
        body: &Block,
        return_type: &str,
    ) {
        let id = self.declare(name, self.token_index(span) + 1);
        self.scopes.push(HashMap::new());
        let mut parameters = Vec::new();
        for param in params {
            for ann in &param.annotations {
                self.args(&ann.args, None);
            }
            if let Some(default) = &param.default {
                self.expr(default);
            }
            if let Some(id) = self.declare(&param.name, self.token_index(param.span)) {
                parameters.push((id, param.ty.clone()));
            }
        }
        if let Some(id) = id {
            self.bindings.declarations[id].callable = Some(Callable {
                params: parameters,
                return_type: return_type.into(),
            });
        }
        self.block(body);
        self.scopes.pop();
    }

    fn binding(&mut self, binding: &cad_syntax::LetStmt) {
        self.expr(&binding.value);
        self.declare(&binding.name, self.token_index(binding.name_span));
    }

    fn block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let(binding) => self.binding(binding),
                Stmt::Return(ret) => self.expr(&ret.value),
                Stmt::Expr(expr) => self.expr(expr),
            }
        }
    }

    fn args(&mut self, args: &[CallArg], callee: Option<usize>) {
        for arg in args {
            if let (Some(id), Some(name)) = (callee, &arg.name) {
                if let Some(token) = self.tokens.get(self.token_index(arg.span)) {
                    self.named_arguments.push((token.span, name.clone(), id));
                }
            }
            self.expr(&arg.value);
            for ann in &arg.annotations {
                self.args(&ann.args, None);
            }
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Path { segments, span } if segments.len() == 1 => {
                self.bindings
                    .occurrences
                    .push((*span, self.lookup(&segments[0])));
            }
            Expr::Call { callee, args, .. } => {
                let target = match callee.as_ref() {
                    Expr::Path { segments, .. } if segments.len() == 1 => self.lookup(&segments[0]),
                    _ => None,
                };
                self.expr(callee);
                self.args(args, target);
            }
            Expr::MethodCall { receiver, args, .. } => {
                self.expr(receiver);
                self.args(args, None);
            }
            Expr::Sketch { args, body, .. } => {
                self.args(args, None);
                self.scopes.push(HashMap::new());
                self.block(body);
                self.scopes.pop();
            }
            Expr::Array { elements, .. } => elements.iter().for_each(|e| self.expr(e)),
            Expr::Unary { expr, .. }
            | Expr::Paren { inner: expr, .. }
            | Expr::FieldAccess { receiver: expr, .. } => self.expr(expr),
            Expr::Binary { left, right, .. } | Expr::Pipe { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            _ => {}
        }
    }
}

impl DocState {
    pub(crate) fn definition(&self, byte: usize) -> Option<Span> {
        let (_, id) = self.bindings.at(byte)?;
        Some(self.bindings.declarations[id].span)
    }

    pub(crate) fn references(&self, byte: usize, include_declaration: bool) -> Vec<Span> {
        self.bindings.at(byte).map_or_else(Vec::new, |(_, id)| {
            self.bindings
                .occurrences_of(id, include_declaration)
                .collect()
        })
    }

    pub(crate) fn prepare_rename(&self, byte: usize) -> Option<(Span, &str)> {
        let (span, id) = self.bindings.at(byte)?;
        Some((span, &self.bindings.declarations[id].name))
    }

    pub(crate) fn rename(&self, byte: usize, name: &str) -> Result<Vec<Span>, &'static str> {
        let (_, id) = self
            .bindings
            .at(byte)
            .ok_or("No renameable symbol at this position")?;
        let (tokens, errors) = cad_syntax::tokenize(name);
        if !errors.is_empty()
            || !matches!(&tokens[0].kind, TokenKind::Ident(ident) if ident == name)
        {
            return Err("New name must be a KCL identifier");
        }
        let ranges: Vec<_> = self.bindings.occurrences_of(id, true).collect();
        if name == self.bindings.declarations[id].name {
            return Ok(ranges);
        }
        if builtin_signature(name).is_some() && self.bindings.declarations[id].callable.is_some() {
            return Err("New name conflicts with a built-in operator");
        }
        let mut renamed = self.source.clone();
        for span in ranges.iter().rev() {
            renamed.replace_range(span.start_byte..span.end_byte, name);
        }
        let parsed = parse(&renamed);
        let bindings = Bindings::new(&parsed.file, &parsed.tokens);
        if self.bindings.duplicates != bindings.duplicates
            || !self
                .bindings
                .occurrences
                .iter()
                .map(|(_, id)| id)
                .eq(bindings.occurrences.iter().map(|(_, id)| id))
        {
            return Err("New name changes which declaration an occurrence refers to");
        }
        Ok(ranges)
    }

    pub(crate) fn signature_help(&self, byte: usize) -> Option<SignatureHelp> {
        use TokenKind::*;
        let mut stack: Vec<ArgumentList> = Vec::new();
        for (index, token) in self.tokens.iter().enumerate() {
            if token.span.start_byte >= byte {
                break;
            }
            match token.kind {
                LParen | LBrace | LBracket => stack.push(ArgumentList {
                    open: index,
                    start: index + 1,
                    argument: 0,
                }),
                RParen | RBrace | RBracket => {
                    let open = match token.kind {
                        RParen => LParen,
                        RBrace => LBrace,
                        _ => LBracket,
                    };
                    if stack
                        .last()
                        .is_some_and(|frame| self.tokens[frame.open].kind == open)
                    {
                        stack.pop();
                    }
                }
                Comma => {
                    if let Some(frame) = stack.last_mut() {
                        frame.argument += 1;
                        frame.start = index + 1;
                    }
                }
                _ => {}
            }
        }
        // Enclosing calls remain useful while typing nested arrays or parenthesized expressions.
        stack.iter().rev().find_map(|frame| {
            if self.tokens[frame.open].kind != LParen {
                return None;
            }
            let (label, parameters) = self.call_signature(frame.open)?;
            let named = match self.tokens.get(frame.start..frame.start + 2) {
                Some([name, eq]) if eq.kind == Eq && eq.span.end_byte <= byte => {
                    Some(name.lexeme.as_str())
                }
                _ => None,
            };
            let active_parameter = named
                .and_then(|name| {
                    parameters.iter().position(|param| {
                        param
                            .split_once(':')
                            .is_some_and(|(key, _)| key.trim_end_matches('?') == name)
                    })
                })
                .or_else(|| {
                    (!parameters.is_empty()).then(|| frame.argument.min(parameters.len() - 1))
                });
            Some(SignatureHelp {
                signatures: [Signature {
                    label,
                    parameters: parameters
                        .into_iter()
                        .map(|label| SignatureParameter { label })
                        .collect(),
                }],
                active_signature: 0,
                active_parameter,
            })
        })
    }

    fn call_signature(&self, open: usize) -> Option<(String, Vec<String>)> {
        use TokenKind::*;
        let end = open.checked_sub(1)?;
        if !matches!(self.tokens[end].kind, Ident(_) | Sketch) {
            return None;
        }
        let mut start = end;
        while start >= 2
            && self.tokens[start - 1].kind == ColonColon
            && matches!(self.tokens[start - 2].kind, Ident(_))
        {
            start -= 2;
        }
        let prefix = start.checked_sub(1).map(|index| &self.tokens[index].kind);
        if matches!(prefix, Some(Part | Assembly | At)) {
            return None;
        }
        let name: String = self.tokens[start..=end]
            .iter()
            .map(|token| token.lexeme.as_str())
            .collect();
        if !matches!(prefix, Some(Dot)) {
            if let Some((span, id)) = self.bindings.at(self.tokens[start].span.start_byte) {
                let decl = &self.bindings.declarations[id];
                if span.start_byte == self.tokens[start].span.start_byte {
                    if let Some(callable) = &decl.callable {
                        let params: Vec<_> = callable
                            .params
                            .iter()
                            .map(|(id, ty)| {
                                format!("{}: {ty}", self.bindings.declarations[*id].name)
                            })
                            .collect();
                        let label =
                            format!("{name}({}) -> {}", params.join(", "), callable.return_type);
                        return Some((label, params));
                    }
                }
            }
        }
        let signature = builtin_signature(&name)?;
        let args = signature.split_once('(')?.1.split_once(')')?.0;
        let mut depth = 0;
        let parameters = args
            .split(|ch| {
                match ch {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ => {}
                }
                ch == ',' && depth == 0
            })
            .map(str::trim)
            .filter(|arg| !arg.is_empty())
            .map(str::to_owned)
            .collect();
        Some((format!("{name}{signature}"), parameters))
    }

    pub(crate) fn format(&self, tab_size: usize, insert_spaces: bool) -> String {
        let protected: Vec<_> = self
            .tokens
            .iter()
            .flat_map(|token| {
                let comments = token.leading_trivia.iter().filter_map(|trivia| {
                    (trivia.kind == cad_syntax::TriviaKind::BlockComment).then_some(trivia.span)
                });
                comments.chain(matches!(token.kind, TokenKind::Str(_)).then_some(token.span))
            })
            .collect();
        let mut protected = protected.into_iter().peekable();
        let mut formatted = String::with_capacity(self.source.len());
        let mut start = 0;
        for line in self.source.split_inclusive('\n') {
            let end = start + line.len();
            while protected.peek().is_some_and(|span| span.end_byte <= start) {
                protected.next();
            }
            let starts_in_token = protected.peek().is_some_and(|span| span.start_byte < start);
            let content = if starts_in_token {
                line
            } else {
                let content = line.trim_start_matches([' ', '\t']);
                let mut width = 0;
                for byte in line[..line.len() - content.len()].bytes() {
                    width += if byte == b'\t' {
                        tab_size - width % tab_size
                    } else {
                        1
                    };
                }
                if !insert_spaces {
                    formatted.extend(std::iter::repeat_n('\t', width / tab_size));
                    width %= tab_size;
                }
                formatted.extend(std::iter::repeat_n(' ', width));
                content
            };
            while protected.peek().is_some_and(|span| span.end_byte < end) {
                protected.next();
            }
            let ends_in_token = protected.peek().is_some_and(|span| span.start_byte < end);
            if !ends_in_token && let Some(content) = content.strip_suffix("\r\n") {
                formatted.push_str(content);
                formatted.push('\n');
            } else {
                formatted.push_str(content);
            }
            start = end;
        }
        formatted
    }
}

struct ArgumentList {
    open: usize,
    start: usize,
    argument: usize,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignatureHelp {
    signatures: [Signature; 1],
    active_signature: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_parameter: Option<usize>,
}

#[derive(serde::Serialize)]
struct Signature {
    label: String,
    parameters: Vec<SignatureParameter>,
}

#[derive(serde::Serialize)]
struct SignatureParameter {
    label: String,
}
