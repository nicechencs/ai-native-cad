import { useI18n } from "../../core/i18n/i18nContext.tsx";
/**
 * One page of a host-owned assembly tree.
 * Search, paging, and the ROI digest all go through `virtualTreeModel`, which calls `CadSessionTransport`.
 */
import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  HLOD_LEVELS,
  type CadSessionTransport,
  type HlodLevel,
  type PrototypeChunkMap,
  type RoiInterfaceDigest,
  type VirtualTreeNode,
} from "../../sync/cadSessionTransport.ts";
import {
  assemblyInstanceIdFromComponentId,
  computePageBounds,
  createBrowseWindowHierarchy,
  createInitialVirtualTreeState,
  formatAssemblyBreadcrumb,
  inspectSelectionRoiDigest,
  loadVirtualTreePage,
  revealVirtualTreeInstance,
  searchVirtualTree,
  selectVirtualTreeInstance,
  type VirtualTreeState,
} from "./virtualTreeModel.ts";

const SEARCH_DEBOUNCE_MS = 300;

export interface VirtualAssemblyTreePanelProps {
  readonly transport: CadSessionTransport;
  readonly sessionId: string;
  readonly pageSize?: number;
  /** Undefined leaves selection local; null clears an externally controlled selection. */
  readonly selectedInstanceId?: string | null;
  readonly selectionRevealVersion?: number;
  readonly onSelectInstance?: (node: VirtualTreeNode) => void;
  readonly onDigestReady?: (digest: RoiInterfaceDigest) => void;
  readonly onPrototypeChunksChange?: (prototypeChunks: PrototypeChunkMap) => void;
  readonly hlodLevel?: HlodLevel;
  readonly onSelectHlodLevel?: (level: HlodLevel) => void;
}

export function VirtualAssemblyTreePanel({
  transport,
  sessionId,
  pageSize,
  selectedInstanceId: selectedComponentId,
  selectionRevealVersion,
  onSelectInstance,
  onDigestReady,
  onPrototypeChunksChange,
  hlodLevel,
  onSelectHlodLevel,
}: VirtualAssemblyTreePanelProps) {
  const { t, formatNumber } = useI18n();
  const searchId = useId();
  const [state, setState] = useState(() => createInitialVirtualTreeState(sessionId, pageSize));
  const [draft, setDraft] = useState("");
  const stateRef = useRef(state);
  const transportRef = useRef(transport);
  const requestGen = useRef(0);
  const draftGen = useRef(0);
  const searchTimer = useRef<number | null>(null);
  const selectedRowRef = useRef<HTMLLIElement | null>(null);
  const scrollRequest = useRef<number | null>(null);
  const lastRevealVersion = useRef(selectionRevealVersion);
  stateRef.current = state;
  transportRef.current = transport;

  const bounds = useMemo(
    () => computePageBounds(state.offset, state.limit, state.totalCount),
    [state.offset, state.limit, state.totalCount],
  );
  const hierarchy = useMemo(
    () => createBrowseWindowHierarchy(state.nodes, state.searchQuery),
    [state.nodes, state.searchQuery],
  );
  const [hierarchyVersion, setHierarchyVersion] = useState(0);
  const visibleIndices = useMemo(
    () => hierarchy
      ? hierarchy.visibleRange(0, hierarchy.visibleCount()).sort((a, b) => a - b)
      : state.nodes.map((_, index) => index),
    [hierarchy, hierarchyVersion, state.nodes],
  );
  const selectedIndex = state.nodes.findIndex((node) => node.instance_id === state.selectedInstanceId);
  const selected = state.nodes[selectedIndex] ?? null;

  const commit = (next: VirtualTreeState) => {
    stateRef.current = next;
    setState(next);
  };

  // Page loads must not wipe a tier click or a row click that happened while the request was in flight.
  const commitTree = (next: VirtualTreeState) => {
    const latest = stateRef.current;
    commit({
      ...next,
      hlodLevel: latest.hlodLevel,
      selectedInstanceId: latest.selectedInstanceId,
      latestDigest: latest.latestDigest,
    });
    if (Object.keys(next.prototypeChunks).length > 0) {
      onPrototypeChunksChange?.(next.prototypeChunks);
    }
  };

  useEffect(() => {
    const keptTier = stateRef.current.hlodLevel;
    draftGen.current += 1;
    if (searchTimer.current !== null) {
      window.clearTimeout(searchTimer.current);
      searchTimer.current = null;
    }
    const initial = createInitialVirtualTreeState(sessionId, pageSize);
    const gen = requestGen.current + 1;
    requestGen.current = gen;
    commit({ ...initial, hlodLevel: keptTier, loading: true });
    setDraft("");
    void loadVirtualTreePage(transport, initial, 0).then((next) => {
      if (requestGen.current !== gen) return;
      commitTree({ ...next, hlodLevel: keptTier });
    });
    return () => {
      requestGen.current += 1;
    };
  }, [transport, sessionId, pageSize]);

  useEffect(() => {
    const myDraft = draftGen.current + 1;
    draftGen.current = myDraft;
    if (draft.trim() === stateRef.current.searchQuery) return;
    searchTimer.current = window.setTimeout(() => {
      searchTimer.current = null;
      if (draftGen.current !== myDraft) return;
      const current = stateRef.current;
      if (draft.trim() === current.searchQuery) return;
      const gen = requestGen.current + 1;
      requestGen.current = gen;
      commit({ ...current, loading: true, error: null });
      void searchVirtualTree(transportRef.current, current, draft).then((next) => {
        if (requestGen.current !== gen || draftGen.current !== myDraft) return;
        commitTree(next);
      });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      if (searchTimer.current !== null) {
        window.clearTimeout(searchTimer.current);
        searchTimer.current = null;
      }
    };
  }, [draft]);

  useEffect(() => {
    const explicitlyRevealed = selectionRevealVersion !== undefined && selectionRevealVersion !== lastRevealVersion.current;
    lastRevealVersion.current = selectionRevealVersion;
    if (selectedComponentId === undefined) return;
    const current = stateRef.current;
    const selectedInstanceId = assemblyInstanceIdFromComponentId(selectedComponentId);
    const selected = selectVirtualTreeInstance(current, selectedInstanceId);
    scrollRequest.current = selectedInstanceId;
    if (selectedInstanceId === null) {
      if (current !== selected) commit(selected);
      return;
    }

    // An explicit viewport reveal takes priority over any page or search still in flight.
    const onPage = current.nodes.some((node) => node.instance_id === selectedInstanceId);
    if (onPage && !explicitlyRevealed) {
      commit({ ...selected });
      return;
    }
    draftGen.current += 1;
    if (searchTimer.current !== null) {
      window.clearTimeout(searchTimer.current);
      searchTimer.current = null;
    }
    const gen = ++requestGen.current;
    if (onPage) {
      setDraft(current.searchQuery);
      commit({ ...selected, loading: false, error: null });
      return;
    }
    commit({ ...selected, loading: true, error: null });
    const isCurrent = () => requestGen.current === gen && stateRef.current.selectedInstanceId === selectedInstanceId;
    void revealVirtualTreeInstance(transport, selected, selectedInstanceId, isCurrent).then((next) => {
      if (requestGen.current !== gen) return;
      if (!isCurrent()) {
        const latest = stateRef.current;
        if (current.loading && latest.nodes.length === 0 && latest.totalCount === 0 && !latest.searchQuery) {
          // Clearing the selection while the first reveal is pending must still show the initial page.
          void loadVirtualTreePage(transport, latest, 0).then((page) => {
            if (requestGen.current === gen) commitTree(page);
          });
        } else {
          commit({ ...latest, loading: false });
        }
        return;
      }
      setDraft(next.searchQuery);
      commitTree(next);
    });
  }, [transport, sessionId, pageSize, selectedComponentId, selectionRevealVersion]);

  useEffect(() => {
    if (scrollRequest.current === null || scrollRequest.current !== state.selectedInstanceId) return;
    if (!selectedRowRef.current) {
      if (selectedIndex >= 0 && hierarchy?.revealNode(selectedIndex)) {
        setHierarchyVersion((version) => version + 1);
      }
      return;
    }
    selectedRowRef.current.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    scrollRequest.current = null;
  }, [state, hierarchy, hierarchyVersion, selectedIndex]);

  const showOffset = (offset: number) => {
    const current = stateRef.current;
    const gen = requestGen.current + 1;
    requestGen.current = gen;
    commit({ ...current, loading: true, error: null });
    void loadVirtualTreePage(transportRef.current, current, offset).then((next) => {
      if (requestGen.current !== gen) return;
      commitTree(next);
    });
  };

  const selectInstance = (node: VirtualTreeNode) => {
    if (selectedComponentId === undefined) {
      const current = stateRef.current;
      commit(selectVirtualTreeInstance(current, node.instance_id));
    }
    onSelectInstance?.(node);
  };

  const inspectSelection = () => {
    const current = stateRef.current;
    if (current.selectedInstanceId === null) return;
    const gen = requestGen.current + 1;
    requestGen.current = gen;
    commit({ ...current, loading: true, error: null });
    void inspectSelectionRoiDigest(transportRef.current, current, current.selectedInstanceId).then((next) => {
      if (requestGen.current !== gen) return;
      const latest = stateRef.current;
      if (latest.selectedInstanceId !== next.selectedInstanceId) {
        commit({ ...latest, loading: false });
        return;
      }
      commit({ ...next, hlodLevel: latest.hlodLevel });
      if (next.error === null && next.latestDigest) onDigestReady?.(next.latestDigest);
    });
  };

  const formatCount = (count: number) => formatNumber(Number.isFinite(count) ? count : 0, {
    decimalSeparator: "locale",
    useGrouping: true,
    maximumFractionDigits: 0,
  });
  const pageLabel = t("modeling.assembly.page", {
    page: formatCount(bounds.pageCount === 0 ? 0 : bounds.pageIndex + 1),
    pages: formatCount(bounds.pageCount),
  });
  const countLabel = state.searchQuery
    ? t("modeling.assembly.matchCount", { count: formatCount(state.totalCount) })
    : t("modeling.assembly.instanceCount", { count: formatCount(state.totalCount) });

  return (
    <section className="panel-stack virtual-assembly-tree" aria-label={t("modeling.assembly.tree")} aria-busy={state.loading}>
      <div className="panel-card">
        <header className="panel-card-header" style={{ flexWrap: "wrap", gap: 6 }}>
          <h2 className="panel-card-title" style={{ whiteSpace: "nowrap" }}>{t("modeling.assembly.structure")}</h2>
          <div role="group" aria-label={t("modeling.assembly.hlodLevels")} style={tierStyle}>
            {HLOD_LEVELS.map((level) => (
              <button
                key={level}
                type="button"
                className={`mini-badge${(hlodLevel ?? state.hlodLevel) === level ? " is-ok" : ""}`}
                aria-pressed={(hlodLevel ?? state.hlodLevel) === level}
                onClick={() => {
                  if (hlodLevel === undefined) commit({ ...stateRef.current, hlodLevel: level });
                  onSelectHlodLevel?.(level);
                }}
                style={tierButtonStyle}
              >
                {formatHlodTier(level)}
              </button>
            ))}
          </div>
          <span className="mini-badge" data-total-count={state.totalCount}>{countLabel}</span>
        </header>

        <form
          style={searchFormStyle}
          onSubmit={(event) => {
            event.preventDefault();
            if (searchTimer.current !== null) {
              window.clearTimeout(searchTimer.current);
              searchTimer.current = null;
            }
            const myDraft = draftGen.current + 1;
            draftGen.current = myDraft;
            const current = stateRef.current;
            const gen = requestGen.current + 1;
            requestGen.current = gen;
            commit({ ...current, loading: true, error: null });
            void searchVirtualTree(transportRef.current, current, draft).then((next) => {
              if (requestGen.current !== gen || draftGen.current !== myDraft) return;
              commitTree(next);
            });
          }}
        >
          <label htmlFor={searchId} style={labelStyle}>{t("modeling.assembly.search")}</label>
          <input
            id={searchId}
            className="text-input"
            type="search"
            value={draft}
            placeholder={t("modeling.assembly.searchPlaceholder")}
            onChange={(event) => setDraft(event.target.value)}
          />
        </form>

        {state.error ? <p role="alert" style={errorStyle}>{state.error}</p> : null}
        {state.loading ? <p style={hintStyle}>{t("modeling.assembly.loadingPage")}</p> : null}

        {state.nodes.length === 0 && !state.loading ? (
          <p style={emptyStyle}>{state.searchQuery ? t("modeling.assembly.noMatches") : t("modeling.assembly.noInstances")}</p>
        ) : (
          <ol role="list" aria-label={t("modeling.assembly.instanceList")} style={listStyle}>
            {visibleIndices.map((index) => {
              const node = state.nodes[index];
              const isSelected = node.instance_id === state.selectedInstanceId;
              const expanded = hierarchy?.isExpanded(index) ?? false;
              const label = node.name.trim() || formatAssemblyBreadcrumb(node);
              return (
                <li key={`${node.instance_id}-${index}`} data-instance-id={node.instance_id} ref={isSelected ? selectedRowRef : undefined} style={listItemStyle}>
                  {hierarchy?.hasChildren(index) ? (
                    <button
                      type="button"
                      className="tool-btn is-compact"
                      aria-label={t(expanded ? "modeling.assembly.collapse" : "modeling.assembly.expand", { name: label })}
                      aria-expanded={expanded}
                      onClick={() => {
                        if (hierarchy.toggleNodeExpanded(index)) setHierarchyVersion((version) => version + 1);
                      }}
                    >
                      <span aria-hidden="true">{expanded ? "▾" : "▸"}</span>
                    </button>
                  ) : null}
                  <button
                    type="button"
                    aria-current={isSelected ? "true" : undefined}
                    data-lightweight={node.frozen_lightweight ? "true" : "false"}
                    onClick={() => selectInstance(node)}
                    style={{
                      ...rowStyle,
                      background: isSelected ? "var(--bg-active)" : "transparent",
                      borderColor: isSelected ? "var(--accent-primary)" : "var(--border-subtle)",
                    }}
                  >
                    <span style={nameStyle}>{label}</span>
                    <span style={opStyle}>{node.part_number || "—"}</span>
                    {node.frozen_lightweight ? <span className="mini-badge is-ok">{t("modeling.assembly.lightweight")}</span> : null}
                    {node.placeholder_envelope ? (
                      <span
                        className="status-pill is-warn"
                        title={node.placeholder_note || t("modeling.assembly.envelopeHint")}
                      >
                        {t("modeling.assembly.envelope")}
                      </span>
                    ) : null}
                    <span style={opStyle}>{formatBboxSize(node)}</span>
                    {node.parent_id !== null ? <span style={crumbStyle}>{formatAssemblyBreadcrumb(node)}</span> : null}
                  </button>
                </li>
              );
            })}
          </ol>
        )}

        <div style={pagerStyle}>
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={!bounds.hasPrev || state.loading}
            onClick={() => showOffset(Math.max(0, state.offset - state.limit))}
          >
            {t("modeling.assembly.previousPage")}
          </button>
          <span style={hintStyle}>{pageLabel}</span>
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={!bounds.hasNext || state.loading}
            onClick={() => showOffset(state.offset + state.limit)}
          >
            {t("modeling.assembly.nextPage")}
          </button>
          <span style={spacerStyle} />
          <button
            type="button"
            className="tool-btn is-compact"
            disabled={selected === null || state.loading}
            onClick={inspectSelection}
          >
            {t("modeling.assembly.inspectDigest")}
          </button>
        </div>

        {state.latestDigest ? (
          <div aria-label={t("modeling.assembly.digest")} style={digestStyle}>
            <span className="status-pill is-ok">
              {t("modeling.assembly.componentCount", { count: formatCount(state.latestDigest.component_count) })}
            </span>
            <span style={opStyle}>{compactSummary(state.latestDigest.summary_json, t("modeling.assembly.noDigest"))}</span>
          </div>
        ) : null}
      </div>
    </section>
  );
}

function formatHlodTier(level: HlodLevel): string {
  switch (level) {
    case "hlod0":
      return "HLOD0";
    case "hlod1":
      return "HLOD1";
    case "hlod2":
      return "HLOD2";
  }
}

function formatBboxSize(node: VirtualTreeNode): string {
  const size = [0, 1, 2].map((axis) => formatMillimetres(node.bbox_max_mm[axis] - node.bbox_min_mm[axis]));
  return `${size[0]} × ${size[1]} × ${size[2]} mm`;
}

function formatMillimetres(value: number): string {
  if (!Number.isFinite(value)) return "—";
  const rounded = Math.round(value * 10) / 10;
  if (Object.is(rounded, -0)) return "0";
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1);
}

function compactSummary(summary: string, emptyLabel: string): string {
  const line = summary.replace(/\s+/g, " ").trim();
  if (!line) return emptyLabel;
  if (line.length <= 96) return line;
  return `${line.slice(0, 93)}…`;
}

const tierStyle = { display: "inline-flex", gap: 4 } as const;
const tierButtonStyle = { border: 0, cursor: "pointer", font: "inherit" } as const;
const searchFormStyle = { display: "flex", flexDirection: "column", gap: 4 } as const;
const labelStyle = { fontSize: 11, color: "var(--text-muted)" } as const;
const listStyle = {
  listStyle: "none",
  margin: 0,
  padding: 0,
  display: "flex",
  flexDirection: "column",
  gap: 6,
  maxHeight: 360,
  overflow: "auto",
} as const;
const listItemStyle = { display: "flex", alignItems: "flex-start", gap: 4 } as const;
const rowStyle = {
  flex: 1,
  minWidth: 0,
  display: "flex",
  flexWrap: "wrap",
  alignItems: "center",
  gap: 6,
  textAlign: "left",
  border: "1px solid var(--border-subtle)",
  borderRadius: "var(--radius-sm)",
  padding: "6px 8px",
  color: "var(--text-primary)",
  cursor: "pointer",
} as const;
const nameStyle = { fontWeight: 600, color: "var(--text-primary)" } as const;
const opStyle = { fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-muted)" } as const;
const crumbStyle = { flexBasis: "100%", fontSize: 11, color: "var(--text-secondary)" } as const;
const pagerStyle = { display: "flex", flexWrap: "wrap", alignItems: "center", gap: 6 } as const;
const spacerStyle = { flex: "1 1 8px" } as const;
const hintStyle = { margin: 0, color: "var(--text-secondary)", fontSize: 12 } as const;
const emptyStyle = { margin: 0, color: "var(--text-muted)", fontSize: 12 } as const;
const errorStyle = { margin: 0, color: "var(--status-error)", fontSize: 12 } as const;
const digestStyle = { display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8 } as const;
