import { useEffect, useMemo, useRef, useState } from "react";
import {
  getCommandCategoryLabel,
  isCommandEnabled,
  isImeComposingEvent,
  searchCommands,
  type CommandContext,
  type CommandDefinition,
} from "../../core/commands/commandRegistry.ts";
import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap.ts";
import type { CanonicalGraph } from "../../types/graphIr.ts";
import { CadIcon, type CadIconName } from "../icons/CadIcons.tsx";

export interface CommandPaletteProps {
  readonly open: boolean;
  readonly commands: readonly CommandDefinition[];
  readonly context: CommandContext;
  readonly graphIr?: CanonicalGraph | null;
  readonly onSelectNode?: (nodeId: string) => void;
  readonly onClose: () => void;
  readonly onExecute: (commandId: string) => void;
}

type FinderEntry =
  | { readonly kind: "command"; readonly cmd: CommandDefinition }
  | { readonly kind: "node"; readonly nodeId: string; readonly name: string; readonly nodeKind: string }
  | { readonly kind: "param"; readonly name: string; readonly detail: string };

/**
 * NX-inspired Command Finder: searches commands (with Ribbon breadcrumb path),
 * parametric feature nodes, and model parameters from a single Ctrl+K popup.
 */
export function CommandPalette({
  open,
  commands,
  context,
  graphIr,
  onSelectNode,
  onClose,
  onExecute,
}: CommandPaletteProps) {
  const { resolvedLocale, t } = useI18n();
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const keyboardNavRef = useRef(false);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useModalFocusTrap({ open, dialogRef, initialFocusRef: inputRef });

  const entries = useMemo<readonly FinderEntry[]>(() => {
    const cmdEntries: FinderEntry[] = searchCommands(commands, query, context, resolvedLocale).map((cmd) => ({
      kind: "command",
      cmd,
    }));

    const trimmed = query.trim().toLowerCase();
    if (!trimmed || !graphIr) return cmdEntries;

    const nodeEntries: FinderEntry[] = Object.values(graphIr.nodes)
      .filter((node) => `${node.name} ${node.id} ${node.kind.kind}`.toLowerCase().includes(trimmed))
      .slice(0, 6)
      .map((node) => ({
        kind: "node",
        nodeId: node.id,
        name: node.name || node.id,
        nodeKind: node.kind.kind,
      }));

    const paramEntries: FinderEntry[] = Object.values(graphIr.parameters)
      .filter((param) => `${param.name} ${param.formula ?? ""}`.toLowerCase().includes(trimmed))
      .slice(0, 5)
      .map((param) => ({
        kind: "param",
        name: param.name,
        detail: param.formula ? `= ${param.formula}` : param.ir_type,
      }));

    return [...cmdEntries, ...nodeEntries, ...paramEntries];
  }, [commands, query, context, graphIr, resolvedLocale]);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
    const frame = window.requestAnimationFrame(() => inputRef.current?.focus());
    const handleWindowKeyDown = (event: KeyboardEvent) => {
      if (isImeComposingEvent(event)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", handleWindowKeyDown);
    return () => {
      window.cancelAnimationFrame(frame);
      window.removeEventListener("keydown", handleWindowKeyDown);
    };
  }, [open]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query, resolvedLocale]);

  useEffect(() => {
    if (!open || !keyboardNavRef.current) return;
    keyboardNavRef.current = false;
    const activeEl = listRef.current?.querySelector<HTMLElement>(".palette-item.is-selected");
    activeEl?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIndex]);

  if (!open) return null;

  const runEntry = (entry: FinderEntry | undefined) => {
    if (!entry) return;
    if (entry.kind === "command") {
      if (!isCommandEnabled(entry.cmd, context)) return;
      onClose();
      onExecute(entry.cmd.id);
      return;
    }
    if (entry.kind === "node") {
      onClose();
      onSelectNode?.(entry.nodeId);
      onExecute("panel.openModelTree");
      return;
    }
    onClose();
    onExecute("panel.openProperties");
  };

  return (
    <div
      ref={dialogRef}
      tabIndex={-1}
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("workbench.commandPalette.dialogLabel")}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="command-palette">
        <div className="palette-input-row">
          <CadIcon name="search" size={16} />
          <input
            ref={inputRef}
            type="text"
            className="palette-input"
            placeholder={t("workbench.commandPalette.placeholder")}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (isImeComposingEvent({
                isComposing: event.nativeEvent.isComposing,
                key: event.key,
                keyCode: event.keyCode,
              })) {
                return;
              }
              if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                onClose();
              } else if (event.key === "ArrowDown") {
                event.preventDefault();
                keyboardNavRef.current = true;
                setActiveIndex((prev) => (entries.length ? (prev + 1) % entries.length : 0));
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                keyboardNavRef.current = true;
                setActiveIndex((prev) =>
                  entries.length ? (prev - 1 + entries.length) % entries.length : 0,
                );
              } else if (event.key === "Enter") {
                event.preventDefault();
                runEntry(entries[activeIndex]);
              }
            }}
          />
          <kbd className="shortcut-kbd">{t("workbench.commandPalette.escapeKey")}</kbd>
        </div>

        <div ref={listRef} className="palette-list" role="listbox" aria-label={t("workbench.commandPalette.resultsLabel")}>
          {entries.length === 0 ? (
            <div className="palette-empty">{t("workbench.commandPalette.empty")}</div>
          ) : (
            entries.map((entry, index) => {
              const selected = index === activeIndex;
              if (entry.kind === "node") {
                return (
                  <button
                    key={`node:${entry.nodeId}`}
                    type="button"
                    role="option"
                    aria-selected={selected}
                    className={`palette-item${selected ? " is-selected" : ""}`}
                    onMouseEnter={() => setActiveIndex(index)}
                    onClick={() => runEntry(entry)}
                  >
                    <span className="palette-item-icon">
                      <CadIcon name="cube" size={15} />
                    </span>
                    <span className="palette-item-main">
                      <span className="palette-item-title">{entry.name}</span>
                      <span className="palette-item-desc">
                        {t("workbench.commandPalette.featureDescription", { kind: entry.nodeKind, id: entry.nodeId })}
                      </span>
                    </span>
                    <span className="palette-item-meta">
                      <span className="palette-category-tag">{t("workbench.commandPalette.featureTag")}</span>
                    </span>
                  </button>
                );
              }
              if (entry.kind === "param") {
                return (
                  <button
                    key={`param:${entry.name}`}
                    type="button"
                    role="option"
                    aria-selected={selected}
                    className={`palette-item${selected ? " is-selected" : ""}`}
                    onMouseEnter={() => setActiveIndex(index)}
                    onClick={() => runEntry(entry)}
                  >
                    <span className="palette-item-icon">
                      <CadIcon name="properties" size={15} />
                    </span>
                    <span className="palette-item-main">
                      <span className="palette-item-title">{entry.name}</span>
                      <span className="palette-item-desc">
                        {t("workbench.commandPalette.parameterDescription", { detail: entry.detail })}
                      </span>
                    </span>
                    <span className="palette-item-meta">
                      <span className="palette-category-tag">{t("workbench.commandPalette.parameterTag")}</span>
                    </span>
                  </button>
                );
              }
              const { cmd } = entry;
              const enabled = isCommandEnabled(cmd, context);
              return (
                <button
                  key={cmd.id}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  disabled={!enabled}
                  className={`palette-item${selected ? " is-selected" : ""}`}
                  onMouseEnter={() => setActiveIndex(index)}
                  onClick={() => runEntry(entry)}
                >
                  <span className="palette-item-icon">
                    <CadIcon name={(cmd.icon as CadIconName) ?? "command"} size={15} />
                  </span>
                  <span className="palette-item-main">
                    <span className="palette-item-title">{cmd.title}</span>
                    {(cmd.ribbonPath || cmd.description) && (
                      <span className="palette-item-desc">
                        {cmd.ribbonPath && cmd.description
                          ? t("workbench.commandPalette.commandDescription", { path: cmd.ribbonPath, description: cmd.description })
                          : cmd.ribbonPath || cmd.description}
                      </span>
                    )}
                  </span>
                  <span className="palette-item-meta">
                    <span className="palette-category-tag">{getCommandCategoryLabel(cmd.category, resolvedLocale)}</span>
                    {cmd.shortcut && <kbd className="shortcut-kbd">{cmd.shortcut}</kbd>}
                  </span>
                </button>
              );
            })
          )}
        </div>

        <div className="palette-footer">
          <span>{t("workbench.commandPalette.navigateHint")}</span>
          <span>{t("workbench.commandPalette.executeHint")}</span>
          <span>{t("workbench.commandPalette.searchHint")}</span>
          <span>{t("workbench.commandPalette.closeHint")}</span>
        </div>
      </div>
    </div>
  );
}
