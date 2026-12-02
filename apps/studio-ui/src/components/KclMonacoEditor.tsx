/// <reference types="vite/client" />
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import "monaco-editor/esm/vs/editor/edcore.main.js";
import * as monaco from "monaco-editor/esm/vs/editor/editor.api.js";
import EditorWorker from "monaco-editor/esm/vs/editor/editor.worker.js?worker";
import type { SupportedLocale } from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { formatCompilerDiagnostic } from "../core/i18n/diagnosticFormat.ts";
import { useI18n } from "../core/i18n/i18nContext.tsx";
import { KCL_LANGUAGE_ID, KCL_MONACO_EDITOR_OPTIONS, registerKclLanguage } from "../language/kclMonarch.ts";
export { KCL_MONACO_EDITOR_OPTIONS };
import type { WorkbenchBackend } from "../sync/workbenchBackend.ts";
import type { CompilerDiagnostic, SourceSpan } from "../types/scene.ts";
import { analyzeKclLspFallback } from "../utils/studioHelpers.ts";

export interface KclCursorPosition {
  readonly line: number;
  readonly col: number;
}

interface KclMonacoEditorProps {
  readonly source: string;
  readonly ariaLabel: string;
  readonly readOnly: boolean;
  readonly cursor: KclCursorPosition;
  readonly requestedCaret: KclCursorPosition | null;
  readonly onCaretApplied: () => void;
  readonly onChange: (source: string) => void;
  readonly onCursorChange: (position: KclCursorPosition) => void;
  readonly analyzeLsp?: WorkbenchBackend["analyzeLsp"];
  readonly diagnostics: readonly CompilerDiagnostic[];
  readonly highlightedSpan: SourceSpan | null;
  readonly fallback: ReactNode;
}

const markerOwner = "cad-lsp";
let registered = false;

function utf16Column(text: string, column: number): number {
  return Array.from(text).slice(0, Math.max(0, column - 1)).join("").length + 1;
}

function sourceRange(model: monaco.editor.ITextModel, span: SourceSpan): monaco.Range {
  const startLine = Math.max(1, Math.min(model.getLineCount(), span.start_line));
  const endLine = Math.max(1, Math.min(model.getLineCount(), span.end_line));
  return model.validateRange({
    startLineNumber: startLine,
    endLineNumber: endLine,
    startColumn: utf16Column(model.getLineContent(startLine), span.start_col),
    endColumn: utf16Column(model.getLineContent(endLine), span.end_col),
  });
}

function editorPosition(cursor: KclCursorPosition): monaco.IPosition {
  return { lineNumber: cursor.line, column: cursor.col };
}

function registerLanguageServices(
  model: monaco.editor.ITextModel,
  getContext: () => { props: KclMonacoEditorProps; locale: SupportedLocale },
): monaco.IDisposable[] {
  const query = async (position: monaco.Position, token: monaco.CancellationToken) => {
    if (token.isCancellationRequested) return;
    const source = model.getValue();
    const version = model.getVersionId();
    const { lineNumber, column } = position;
    const { props: { analyzeLsp }, locale } = getContext();
    const controller = new AbortController();
    const cancellation = token.onCancellationRequested(() => controller.abort());
    const isCurrent = () => !token.isCancellationRequested && !model.isDisposed()
      && model.getVersionId() === version && getContext().locale === locale;
    try {
      const prefix = model.getLineContent(lineNumber).slice(0, column - 1);
      const col = Array.from(prefix).length + 1;
      const result = await analyzeLsp?.(source, lineNumber, col, controller.signal, locale);
      if (isCurrent()) {
        return { result: result ?? analyzeKclLspFallback(source, lineNumber, column, locale), fromBackend: Boolean(result) };
      }
    } catch {
      if (isCurrent()) {
        return { result: analyzeKclLspFallback(source, lineNumber, column, locale), fromBackend: false };
      }
    } finally {
      cancellation.dispose();
    }
  };
  const kinds = {
    keyword: monaco.languages.CompletionItemKind.Keyword,
    namespace: monaco.languages.CompletionItemKind.Module,
    operator: monaco.languages.CompletionItemKind.Operator,
    type: monaco.languages.CompletionItemKind.TypeParameter,
    variable: monaco.languages.CompletionItemKind.Variable,
  };
  return [
    monaco.languages.registerHoverProvider(KCL_LANGUAGE_ID, {
      async provideHover(target, position, token) {
        if (target !== model) return;
        const analysis = await query(position, token);
        const hover = analysis?.result.hover;
        if (!hover) return;
        const asText = (value: string) => ({ value: value.replace(/[\\`*_{}\[\]()#+.!<>|]/g, "\\$&") });
        const range = hover.span && analysis.fromBackend ? sourceRange(model, hover.span) : undefined;
        return {
          range: range?.containsPosition(position) ? range : undefined,
          contents: [asText(`${hover.symbol} · ${hover.dimension_type}`), asText(hover.summary)],
        };
      },
    }),
    monaco.languages.registerCompletionItemProvider(KCL_LANGUAGE_ID, {
      triggerCharacters: [":"],
      async provideCompletionItems(target, position, _context, token) {
        if (target !== model) return;
        const analysis = await query(position, token);
        if (!analysis) return;
        const line = model.getLineContent(position.lineNumber);
        const offset = position.column - 1;
        const prefix = /[A-Za-z_]\w*(?::[\w:]*)?$/.exec(line.slice(0, offset))?.[0] ?? "";
        const suffix = prefix || /[A-Za-z_]/.test(line[offset] ?? "")
          ? /^[\w:]*/.exec(line.slice(offset))?.[0] ?? "" : "";
        const range = new monaco.Range(position.lineNumber, position.column - prefix.length,
          position.lineNumber, position.column + suffix.length);
        return {
          suggestions: analysis.result.completions.map((item) => ({
            label: item.label,
            detail: item.detail,
            kind: kinds[item.kind],
            range,
            insertText: line[offset + suffix.length] === "(" ? item.insert_text.split("(")[0] : item.insert_text,
          })),
        };
      },
    }),
  ];
}

export default function KclMonacoEditor(props: KclMonacoEditorProps) {
  const container = useRef<HTMLDivElement>(null);
  const instance = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const decorations = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const { resolvedLocale: locale } = useI18n();
  const latest = useRef({ props, locale });
  const [failed, setFailed] = useState(false);

  useLayoutEffect(() => { latest.current = { props, locale }; });

  useLayoutEffect(() => {
    if (!container.current) return;
    let model: monaco.editor.ITextModel | undefined;
    let editor: monaco.editor.IStandaloneCodeEditor | undefined;
    const subscriptions: monaco.IDisposable[] = [];
    const dispose = () => {
      subscriptions.forEach((subscription) => subscription.dispose());
      editor?.setModel(null);
      editor?.dispose();
      model?.dispose();
      instance.current = null;
      decorations.current = null;
    };
    try {
      window.MonacoEnvironment ??= { getWorker: () => new EditorWorker() };
      if (!registered) {
        registerKclLanguage({
          languages: monaco.languages,
          editor: {
            defineTheme: (name, theme) => monaco.editor.defineTheme(name, { ...theme, rules: [...theme.rules] }),
          },
        });
        registered = true;
      }
      const initial = latest.current.props;
      model = monaco.editor.createModel(initial.source, KCL_LANGUAGE_ID);
      editor = monaco.editor.create(container.current, {
        ...KCL_MONACO_EDITOR_OPTIONS,
        model,
        ariaLabel: initial.ariaLabel,
        readOnly: initial.readOnly,
      });
      editor.setPosition(model.validatePosition(editorPosition(initial.cursor)));
      instance.current = editor;
      decorations.current = editor.createDecorationsCollection();
      const attachedModel = model;
      subscriptions.push(
        editor.onDidChangeModelContent((event) => {
          if (event.isFlush) return;
          const value = attachedModel.getValue();
          const { source, onChange } = latest.current.props;
          if (value !== source) onChange(value);
        }),
        editor.onDidChangeCursorPosition(({ position }) => {
          latest.current.props.onCursorChange({ line: position.lineNumber, col: position.column });
        }),
        ...registerLanguageServices(model, () => latest.current),
      );
    } catch {
      dispose();
      setFailed(true);
      return;
    }
    return dispose;
  }, []);

  useLayoutEffect(() => {
    const editor = instance.current;
    const model = editor?.getModel();
    if (!editor || !model || model.getValue() === props.source) return;
    const position = editor.getPosition();
    model.setValue(props.source);
    if (position) editor.setPosition(model.validatePosition(position));
  }, [props.source]);

  useLayoutEffect(() => {
    instance.current?.updateOptions({ readOnly: props.readOnly });
  }, [props.readOnly]);

  useLayoutEffect(() => {
    instance.current?.updateOptions({ ariaLabel: props.ariaLabel });
  }, [props.ariaLabel]);

  useLayoutEffect(() => {
    const editor = instance.current;
    const model = editor?.getModel();
    if (!editor || !model || !props.requestedCaret) return;
    const position = model.validatePosition(editorPosition(props.requestedCaret));
    editor.setPosition(position);
    editor.revealPositionInCenterIfOutsideViewport(position);
    editor.focus();
    props.onCaretApplied();
  }, [props.requestedCaret, props.onCaretApplied]);

  useLayoutEffect(() => {
    const model = instance.current?.getModel();
    if (!model) return;
    monaco.editor.setModelMarkers(model, markerOwner, props.diagnostics.map((diagnostic) => ({
      ...sourceRange(model, diagnostic.span),
      code: diagnostic.code,
      message: formatCompilerDiagnostic(diagnostic, locale),
      severity: diagnostic.severity === "error" ? monaco.MarkerSeverity.Error
        : diagnostic.severity === "warning" ? monaco.MarkerSeverity.Warning : monaco.MarkerSeverity.Info,
      source: markerOwner,
    })));
  }, [locale, props.diagnostics, props.source]);

  useLayoutEffect(() => {
    const editor = instance.current;
    const model = editor?.getModel();
    if (!editor || !model) return;
    if (props.highlightedSpan) {
      const range = sourceRange(model, props.highlightedSpan);
      decorations.current?.set([{ range, options: { isWholeLine: true, className: "kcl-line-active" } }]);
      editor.revealRangeInCenterIfOutsideViewport(range);
    } else {
      decorations.current?.clear();
    }
  }, [props.highlightedSpan, props.source]);

  return failed ? props.fallback : <div ref={container} className="kcl-code-view" style={{ height: 460, overflow: "hidden" }} />;
}
