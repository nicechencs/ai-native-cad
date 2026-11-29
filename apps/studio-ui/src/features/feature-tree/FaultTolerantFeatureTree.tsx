/**
 * NX Part Navigator / Creo Model Tree style Fault-Tolerant Feature Tree.
 *
 * Features:
 * - Compact single-line industrial rows with status icon, feature icon, and hover actions
 * - Datum planes (XY / XZ / YZ) quick-sketch strip & quick search/filter bar
 * - Parent / child dependency highlighting when selecting or hovering a feature
 * - Creo-style "Insert Here" timeline rollback divider
 * - Fault-tolerant rollback diagnostics with TopoRef chips and one-click AI repair trigger
 */
import { useId, useMemo, useRef, useState, type DragEvent } from "react";
import { isOutlineFeature, orderedFeatureNodes, referencedNodeIds, type WorkbenchSessionCommand } from "../../core/session/engineeringSession.ts";
import { experimentalTracksEnabled, isExperimentalBlob, isExperimentalFeatureNode } from "../../core/session/experimentalTracks.ts";
import type { DatumPlane } from "../../types/apiCommands.ts";
import { CadIcon, type CadIconName } from "../../ui/icons/CadIcons.tsx";
import {
  buildFeatureRollbackPatch,
  buildRollbackHighlightSummary,
  buildToggleSuppressPatch,
  buildUpdateParameterPatch,
  type FeatureRollbackState,
} from "./graphPatchBuilder.ts";
import { FeaturePropertyInspector } from "./FeaturePropertyInspector.tsx";
import { failedTopoRefsOf, readRecoveryHint } from "./nodeFailure.ts";
import type {
  BlobKind,
  BlobManifestEntry,
  CacheStatus,
  CanonicalGraph,
  GraphPatch,
  IrNode,
  IrType,
  NodeState,
  ParameterDef,
} from "../../types/graphIr.ts";

export interface FaultTolerantFeatureTreeProps {
  readonly graph: CanonicalGraph;
  /** Shown next to `graph.graph_id` when the project name differs from the graph id. */
  readonly projectId?: string;
  readonly cacheStatus?: CacheStatus;
  readonly selectedNodeId?: string | null;
  readonly featureRollback?: FeatureRollbackState | null;
  readonly onApplyFeatureCommands?: (commands: readonly WorkbenchSessionCommand[], summary?: string) => number | undefined;
  readonly onEmitPatch: (patch: GraphPatch) => void;
  readonly onSelectNode: (nodeId: string, failedTopoRefs: readonly string[]) => void;
  readonly onRenameNode?: (nodeId: string, name: string) => void;
  readonly onSetNodeSuppressed?: (nodeId: string, suppressed: boolean) => void;
  readonly onUpsertParameter?: (value: ParameterDef) => void;
  /** Clicking a Datum plane launches Sketch on that plane (Creo/NX pattern). */
  readonly onStartSketchOnDatum?: (plane: DatumPlane) => void;
  /** Clicking "AI 修复" on a failed_with_rollback node invokes Point-and-Prompt repair. */
  readonly onAiRepairNode?: (nodeId: string, reason: string, failedTopoRefs: readonly string[]) => void;
  /** When false, hides bottom inline inspector because the unified Right Inspector displays it. */
  readonly showInlineInspector?: boolean;
}

type FeatureTrack = "Solid" | "Surface" | "SubD" | "Field" | "StdLib";

const TRACK_COLOR: Readonly<Record<FeatureTrack, string>> = {
  Solid: "var(--accent-primary)",
  Surface: "var(--accent-cyan)",
  SubD: "var(--accent-ai)",
  Field: "var(--status-ok)",
  StdLib: "var(--status-warn)",
};

export function FaultTolerantFeatureTree({
  graph,
  projectId,
  cacheStatus,
  selectedNodeId = null,
  featureRollback = null,
  onApplyFeatureCommands: applySemanticCommands,
  onEmitPatch,
  onSelectNode,
  onRenameNode,
  onSetNodeSuppressed,
  onUpsertParameter,
  onStartSketchOnDatum,
  onAiRepairNode,
  showInlineInspector = true,
}: FaultTolerantFeatureTreeProps) {
  const showExperimental = experimentalTracksEnabled();
  const [filterText, setFilterText] = useState("");
  const [onlyFailed, setOnlyFailed] = useState(false);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<{ readonly beforeNodeId: string | null } | null>(null);

  const history = useMemo(() => orderedFeatureNodes(graph), [graph]);
  const historyIndex = useMemo(() => new Map(history.map((node, index) => [node.id, index])), [history]);
  const outline = useMemo(() => history.filter(isOutlineFeature), [history]);
  const outlineIndex = useMemo(() => new Map(outline.map((node, index) => [node.id, index])), [outline]);
  const allNodes = useMemo(
    () => history.filter((node) => showExperimental || !isExperimentalFeatureNode(node)),
    [history, showExperimental],
  );
  const dependencyMap = useMemo(() => buildDependencyMap(allNodes), [allNodes]);

  const nodes = useMemo(() => {
    const q = filterText.trim().toLowerCase();
    return allNodes.filter((node) => {
      if (onlyFailed && node.state.status !== "failed_with_rollback") return false;
      if (!q) return true;
      return `${node.name} ${node.id} ${operationLabel(node)}`.toLowerCase().includes(q);
    });
  }, [allNodes, filterText, onlyFailed]);

  const blobs = useMemo(
    () => orderedBlobs(graph).filter((blob) => showExperimental || !isExperimentalBlob(blob.kind)),
    [graph, showExperimental],
  );
  const parameters = useMemo(
    () => Object.values(graph.parameters).sort((a, b) => compareId(a.name, b.name)),
    [graph.parameters],
  );
  const summary = useMemo(() => buildRollbackHighlightSummary(graph), [graph]);
  const title = projectId && projectId !== graph.graph_id ? projectId : graph.graph_id;
  const showGraphId = title !== graph.graph_id;

  const focusNodeId = hoveredNodeId ?? selectedNodeId;
  const focusParents = focusNodeId ? dependencyMap.parents.get(focusNodeId) ?? EMPTY_SET : EMPTY_SET;
  const focusChildren = focusNodeId ? dependencyMap.children.get(focusNodeId) ?? EMPTY_SET : EMPTY_SET;

  const commitParameterValue = (param: ParameterDef, numericValue: number) => {
    const patch = buildUpdateParameterPatch(param, numericValue);
    if (onUpsertParameter) {
      const op = patch.ops[0];
      if (op?.op === "upsert_parameter") {
        onUpsertParameter(op.value);
        return;
      }
    }
    onEmitPatch(patch);
  };

  const editingHistory = Boolean(applySemanticCommands) && !filterText.trim() && !onlyFailed;
  const rollbackIndex = featureRollback ? historyIndex.get(featureRollback.beforeNodeId) ?? history.length : history.length;
  const visibleRollbackAnchor = nodes.find((node) => (historyIndex.get(node.id) ?? -1) >= rollbackIndex)?.id ?? null;

  const moveRollback = (beforeNodeId: string | null) => {
    setDropTarget(null);
    if (!editingHistory || !applySemanticCommands || beforeNodeId === (featureRollback?.beforeNodeId ?? null)) return;
    try {
      const edit = buildFeatureRollbackPatch(history, featureRollback, beforeNodeId);
      applySemanticCommands([{ op: "apply_graph_patch", ...edit }], edit.patch.description);
      setHistoryError(null);
    } catch (error) {
      setHistoryError(error instanceof Error ? error.message : String(error));
    }
  };

  const moveFeature = (nodeId: string, beforeNodeId: string | null) => {
    if (!editingHistory || featureRollback || !applySemanticCommands) return;
    try {
      applySemanticCommands([{ op: "reorder_feature", nodeId, beforeNodeId }], `重排特征 ${nodeId}`);
      setHistoryError(null);
    } catch (error) {
      setHistoryError(error instanceof Error ? error.message : String(error));
    }
  };

  const rollbackDropHandlers = (locate: (event: DragEvent<HTMLLIElement>) => string | null) => ({
    onDragOver: (event: DragEvent<HTMLLIElement>) => {
      if (!editingHistory || !event.dataTransfer.types.includes(ROLLBACK_DRAG_TYPE)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = "move";
      const beforeNodeId = locate(event);
      setDropTarget((current) => current?.beforeNodeId === beforeNodeId ? current : { beforeNodeId });
    },
    onDrop: (event: DragEvent<HTMLLIElement>) => {
      if (!editingHistory || !event.dataTransfer.types.includes(ROLLBACK_DRAG_TYPE)) return;
      event.preventDefault();
      moveRollback(locate(event));
    },
  });

  const rollbackBar = applySemanticCommands && history.length > 0 ? (
    <li
      key="rollback-bar"
      data-insert-here
      className="tree-rollback-hint"
      draggable={editingHistory}
      onDragStart={(event) => {
        event.dataTransfer.effectAllowed = "move";
        event.dataTransfer.setData(ROLLBACK_DRAG_TYPE, "1");
      }}
      onDragEnd={() => setDropTarget(null)}
      style={{ display: "flex", alignItems: "center", gap: 6, cursor: editingHistory ? "grab" : undefined }}
      title={editingHistory ? "拖动到特征前，或用箭头移动回退标记" : "清除筛选后可移动回退标记"}
    >
      <strong style={{ marginInlineEnd: "auto" }}>Insert Here</strong>
      <button type="button" className="dp-icon-btn" aria-label="向上移动回退标记" disabled={!editingHistory || rollbackIndex === 0}
        onClick={() => moveRollback(history[rollbackIndex - 1]?.id ?? null)}>↑</button>
      <button type="button" className="dp-icon-btn" aria-label="向下移动回退标记" disabled={!editingHistory || rollbackIndex === history.length}
        onClick={() => moveRollback(history[rollbackIndex + 1]?.id ?? null)}>↓</button>
      {featureRollback && <button type="button" className="pill-btn" disabled={!editingHistory}
        onClick={() => moveRollback(null)}>结束回退</button>}
    </li>
  ) : null;

  return (
    <section className="panel-stack fault-tolerant-feature-tree" aria-label="容错特征树">
      {/* NX/Creo Tree Filter & Quick Datum Strip */}
      <div className="tree-toolbar-card">
        <div className="tree-search-row">
          <CadIcon name="search" size={12} />
          <input
            type="text"
            className="tree-search-input"
            aria-label="筛选特征节点"
            placeholder="过滤特征、类型或 ID…"
            value={filterText}
            onChange={(event) => setFilterText(event.target.value)}
          />
          {filterText && (
            <button
              type="button"
              className="icon-ghost-btn"
              aria-label="清空过滤"
              onClick={() => setFilterText("")}
            >
              <CadIcon name="close" size={11} />
            </button>
          )}
          {(summary.failedNodeIds.length > 0 || onlyFailed) && (
            <button
              type="button"
              className={`tree-filter-pill${onlyFailed ? " is-active" : ""}`}
              title="仅显示故障回退节点"
              onClick={() => setOnlyFailed((cur) => !cur)}
            >
              异常 {summary.failedNodeIds.length}
            </button>
          )}
        </div>

        <details className="tree-section-details">
          <summary className="tree-section-summary">
            <CadIcon name="datumPlane" size={12} />
            <span>基准平面</span>
            <span className="mini-badge">3</span>
          </summary>
          <div className="tree-datum-chips">
            {(["xy", "xz", "yz"] as const).map((plane) => (
              <button
                key={plane}
                type="button"
                className="tree-datum-btn"
                title={`在 ${plane.toUpperCase()} 基准面上新建草图`}
                onClick={() => onStartSketchOnDatum?.(plane)}
              >
                <CadIcon name="datumPlane" size={11} />
                <span>{plane.toUpperCase()} 平面</span>
              </button>
            ))}
          </div>
        </details>

        {parameters.length > 0 && (
          <details className="tree-section-details" open>
            <summary className="tree-section-summary">
              <CadIcon name="properties" size={12} />
              <span>关键参数</span>
              <span className="mini-badge">{parameters.length}</span>
            </summary>
            <ul className="tree-param-list">
              {parameters.map((param) => (
                <ParameterInlineRow
                  key={param.name}
                  param={param}
                  onCommit={(value) => commitParameterValue(param, value)}
                />
              ))}
            </ul>
          </details>
        )}
      </div>

      {/* Main Feature History Tree */}
      <div className="panel-card">
        <header className="panel-card-header">
          <h2 className="panel-card-title" title={graph.graph_id}>{title}</h2>
          <span className="mini-badge">{allNodes.length} 特征</span>
          {showGraphId ? <span className="mini-badge">{graph.graph_id}</span> : null}
          {cacheStatus === "kernel_version_drift" ? (
            <span className="status-pill is-warn">内核版本漂移</span>
          ) : null}
        </header>

        {summary.failedNodeIds.length > 0 ? (
          <p className="tree-rollback-hint">
            视口已保留上一次有效实体。点击节点或失效拓扑芯片可在 3D 视口标红定位。
          </p>
        ) : null}

        {historyError && <p className="tree-rollback-hint" role="alert">{historyError}</p>}
        {nodes.length === 0 ? (
          <p className="tree-empty-hint">{filterText ? "没有匹配过滤条件的特征。" : "暂无特征节点。"}</p>
        ) : (
          <ol aria-label="特征节点列表" className="cad-feature-tree-list">
            {nodes.flatMap((node, visibleIndex) => {
              const relation: "parent" | "child" | null = focusParents.has(node.id)
                ? "parent"
                : focusChildren.has(node.id)
                  ? "child"
                  : null;
              const index = historyIndex.get(node.id) ?? -1;
              const position = outlineIndex.get(node.id) ?? -1;
              const canReorder = editingHistory && !featureRollback && position >= 0;
              const nextVisibleId = nodes[visibleIndex + 1]?.id ?? null;
              const row = (
                <FeatureRow
                  key={`feature:${node.id}`}
                  node={node}
                  selected={node.id === selectedNodeId}
                  relation={relation}
                  onHover={setHoveredNodeId}
                  onEmitPatch={onEmitPatch}
                  onSelectNode={onSelectNode}
                  onRenameNode={onRenameNode}
                  onSetNodeSuppressed={onSetNodeSuppressed}
                  onAiRepairNode={onAiRepairNode}
                  rollbackLocked={index >= rollbackIndex}
                  onMoveUp={canReorder && position > 0 ? () => moveFeature(node.id, outline[position - 1].id) : undefined}
                  onMoveDown={canReorder && position + 1 < outline.length ? () => moveFeature(node.id, outline[position + 2]?.id ?? null) : undefined}
                  dropHandlers={rollbackDropHandlers((event) => {
                    const rect = event.currentTarget.getBoundingClientRect();
                    return event.clientY < rect.top + rect.height / 2 ? node.id : nextVisibleId;
                  })}
                  dropEdge={dropTarget?.beforeNodeId === node.id ? "top"
                    : dropTarget?.beforeNodeId === null && nextVisibleId === null ? "bottom" : undefined}
                />
              );
              if (node.id === visibleRollbackAnchor) return [rollbackBar, row];
              if (visibleRollbackAnchor === null && nextVisibleId === null) return [row, rollbackBar];
              return [row];
            })}
          </ol>
        )}
      </div>

      {blobs.length > 0 && (
        <div className="panel-card">
          <header className="panel-card-header">
            <h3 className="panel-card-title">嵌入资源</h3>
            <span className="mini-badge">{blobs.length} 项</span>
          </header>
          <ul aria-label="外部载荷块引用" className="cad-feature-tree-list">
            {blobs.map((blob) => (
              <BlobRow key={blob.handle} blob={blob} />
            ))}
          </ul>
        </div>
      )}

      {showInlineInspector && (
        <FeaturePropertyInspector
          graph={graph}
          node={selectedNodeId ? graph.nodes[selectedNodeId] ?? null : null}
          onRenameNode={onRenameNode}
          onSetNodeSuppressed={onSetNodeSuppressed}
          onUpsertParameter={onUpsertParameter}
          onEmitPatch={onEmitPatch}
        />
      )}
    </section>
  );
}

const EMPTY_SET: ReadonlySet<string> = new Set();
const ROLLBACK_DRAG_TYPE = "application/x-cad-feature-rollback";

function ParameterInlineRow({
  param,
  onCommit,
}: {
  readonly param: ParameterDef;
  readonly onCommit: (value: number) => void;
}) {
  const numericValue =
    param.value.type === "quantity"
      ? param.value.value.value
      : param.value.type === "int" || param.value.type === "scalar"
        ? param.value.value
        : null;
  const unitLabel =
    param.value.type === "quantity" && "unit" in param.value.value && param.value.value.unit
      ? param.value.value.unit
      : "";
  const [draft, setDraft] = useState(() => (numericValue !== null ? String(numericValue) : ""));
  const lastCommitted = useRef(numericValue);
  if (lastCommitted.current !== numericValue) {
    lastCommitted.current = numericValue;
    const nextText = numericValue !== null ? String(numericValue) : "";
    if (draft !== nextText) setDraft(nextText);
  }

  const commitIfChanged = () => {
    if (numericValue === null) return;
    const parsed = Number(draft);
    if (!Number.isFinite(parsed) || parsed === numericValue) {
      setDraft(String(numericValue));
      return;
    }
    onCommit(parsed);
  };

  return (
    <li className="tree-param-row">
      <span className="tree-param-name" title={param.formula ? `公式: ${param.formula}` : param.name}>
        {param.name}
      </span>
      {numericValue !== null ? (
        <span className="tree-param-input-wrap">
          <input
            type="number"
            step="any"
            className="tree-param-input"
            aria-label={`参数 ${param.name}`}
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            onBlur={commitIfChanged}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                commitIfChanged();
                event.currentTarget.blur();
              } else if (event.key === "Escape") {
                setDraft(String(numericValue));
                event.currentTarget.blur();
              }
            }}
          />
          <span className="tree-param-unit" aria-hidden={!unitLabel}>{unitLabel}</span>
        </span>
      ) : (
        <code className="tree-param-val">
          {param.value.type === "bool"
            ? String(param.value.value)
            : param.value.type === "string"
              ? param.value.value
              : param.ir_type}
        </code>
      )}
    </li>
  );
}

function FeatureRow({
  node,
  selected,
  relation,
  onHover,
  onEmitPatch,
  onSelectNode,
  onRenameNode,
  onSetNodeSuppressed,
  onAiRepairNode,
  rollbackLocked,
  onMoveUp,
  onMoveDown,
  dropHandlers,
  dropEdge,
}: {
  readonly node: IrNode;
  readonly rollbackLocked: boolean;
  readonly onMoveUp?: () => void;
  readonly onMoveDown?: () => void;
  readonly dropHandlers: {
    readonly onDragOver: (event: DragEvent<HTMLLIElement>) => void;
    readonly onDrop: (event: DragEvent<HTMLLIElement>) => void;
  };
  readonly dropEdge?: "top" | "bottom";
  readonly selected: boolean;
  readonly relation: "parent" | "child" | null;
  readonly onHover: (nodeId: string | null) => void;
  readonly onEmitPatch: (patch: GraphPatch) => void;
  readonly onSelectNode: (nodeId: string, failedTopoRefs: readonly string[]) => void;
  readonly onRenameNode?: (nodeId: string, name: string) => void;
  readonly onSetNodeSuppressed?: (nodeId: string, suppressed: boolean) => void;
  readonly onAiRepairNode?: (nodeId: string, reason: string, failedTopoRefs: readonly string[]) => void;
}) {
  const rowId = useId();
  const track = featureTrackOf(node);
  const suppressed = node.state.status === "suppressed";
  const failed = node.state.status === "failed_with_rollback";
  const refs = failedTopoRefsOf(node);
  const recoveryHint = readRecoveryHint(node);
  const failureId = `${rowId}-failure`;
  const label = node.name || node.id;
  const [renaming, setRenaming] = useState(false);
  const [draftName, setDraftName] = useState(label);
  const renameClosed = useRef(false);

  const commitRename = () => {
    if (renameClosed.current) return;
    renameClosed.current = true;
    setRenaming(false);
    const next = draftName.trim();
    if (!next || next === label) return;
    if (onRenameNode) {
      onRenameNode(node.id, next);
      return;
    }
    onEmitPatch({
      patch_id: `rename-node:${node.id}`,
      description: `Rename ${node.id}`,
      ops: [{ op: "update_node", value: { id: node.id, name: next, inputs: null, kind: null } }],
    });
  };

  const toggleSuppress = () => {
    if (onSetNodeSuppressed) {
      onSetNodeSuppressed(node.id, !suppressed);
      return;
    }
    onEmitPatch(buildToggleSuppressPatch(node));
  };

  return (
    <li
      data-node-id={node.id}
      data-status={node.state.status}
      data-track={track}
      data-failed-badge={failed ? "true" : undefined}
      aria-current={selected ? "true" : undefined}
      className={`cad-tree-row${selected ? " is-selected" : ""}${failed ? " is-failed" : ""}${suppressed ? " is-suppressed" : ""}${relation ? ` is-${relation}` : ""}`}
      onMouseEnter={() => onHover(node.id)}
      onMouseLeave={() => onHover(null)}
      {...dropHandlers}
      style={dropEdge ? { boxShadow: `inset 0 ${dropEdge === "top" ? "2px" : "-2px"} var(--accent-primary)` } : undefined}
    >
      <div className="cad-tree-row-main" aria-describedby={failed ? failureId : undefined}>
        <span
          className={`cad-tree-status-dot is-${node.state.status}`}
          title={statusLabel(node.state)}
        />
        <span className="cad-tree-kind-icon" style={{ color: TRACK_COLOR[track] }} title={operationLabel(node)}>
          <CadIcon name={featureIconFor(node)} size={13} />
        </span>

        {renaming ? (
          <input
            className="text-input cad-tree-rename-input"
            aria-label={`重命名 ${label}`}
            value={draftName}
            autoFocus
            onChange={(event) => setDraftName(event.target.value)}
            onBlur={commitRename}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                commitRename();
              } else if (event.key === "Escape") {
                renameClosed.current = true;
                setRenaming(false);
                setDraftName(label);
              }
            }}
          />
        ) : (
          <button
            type="button"
            className="cad-tree-name-btn"
            title={`${label} (${operationLabel(node)}) · 单击选中，双击重命名`}
            onClick={() => onSelectNode(node.id, refs)}
            onDoubleClick={() => {
              renameClosed.current = false;
              setDraftName(label);
              setRenaming(true);
            }}
          >
            <span className="cad-tree-name-text">{label}</span>
            {relation && (
              <span className={`cad-tree-rel-pill is-${relation}`}>
                {relation === "parent" ? "父" : "子"}
              </span>
            )}
          </button>
        )}

        {failed ? (
          <span className="status-pill is-error" data-failed-badge="true">
            失效 {refs.length}
          </span>
        ) : suppressed ? (
          <span className="mini-badge">已抑制</span>
        ) : node.state.status === "stale" ? (
          <span className="status-pill is-warn">待重算</span>
        ) : null}

        <span className="cad-tree-row-actions">
          {onMoveUp && <button type="button" className="dp-icon-btn" title="上移特征"
            aria-label={`上移 ${label}`} onClick={onMoveUp}>↑</button>}
          {onMoveDown && <button type="button" className="dp-icon-btn" title="下移特征"
            aria-label={`下移 ${label}`} onClick={onMoveDown}>↓</button>}
          <button
            disabled={rollbackLocked}
            type="button"
            className={`dp-icon-btn${suppressed ? " is-active" : ""}`}
            title={suppressed ? "取消抑制特征" : "抑制特征 (Suppress)"}
            aria-pressed={suppressed}
            aria-label={`${suppressed ? "取消抑制" : "抑制"} ${label}`}
            onClick={toggleSuppress}
          >
            <CadIcon name={suppressed ? "eyeOff" : "eye"} size={12} />
          </button>
        </span>
      </div>

      {failed ? (
        <details open className="cad-tree-failure-box">
          <summary>回退原因与失效拓扑</summary>
          <div id={failureId}>
            <p className="cad-tree-failure-reason">{node.state.reason}</p>
            {recoveryHint ? <p className="cad-tree-failure-hint">恢复提示：{recoveryHint}</p> : null}
            {refs.length > 0 && (
              <ul aria-label="失效拓扑引用" className="cad-tree-chip-list">
                {refs.map((topoRef, index) => (
                  <li key={`${topoRef}-${index}`}>
                    <button
                      type="button"
                      className="topo-chip"
                      onClick={() => onSelectNode(node.id, [topoRef])}
                    >
                      {topoRef}
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {onAiRepairNode && (
              <button
                type="button"
                className="pill-btn cad-tree-ai-repair-btn"
                onClick={() =>
                  onAiRepairNode(
                    node.id,
                    node.state.status === "failed_with_rollback" ? node.state.reason : "",
                    refs,
                  )
                }
              >
                <CadIcon name="sparkles" size={12} />
                <span>AI 协助修复此特征</span>
              </button>
            )}
          </div>
        </details>
      ) : null}
    </li>
  );
}

function BlobRow({ blob }: { readonly blob: BlobManifestEntry }) {
  return (
    <li title={blob.relative_path} className="cad-tree-blob-row">
      <span className="mini-badge">{blobMention(blob.kind)}</span>
      <span className="cad-tree-name-text">{blob.handle}</span>
      <code>sha256 {sha256Prefix(blob.sha256)}</code>
      <span>{formatByteSize(blob.byte_len)}</span>
    </li>
  );
}

function featureIconFor(node: IrNode): CadIconName {
  switch (node.kind.kind) {
    case "sketch_2d":
      return "sketch";
    case "primitive_box":
      return "boxPrimitive";
    case "primitive_cylinder":
      return "cylinderPrimitive";
    case "extrude":
      return "extrude";
    case "revolve":
      return "revolve";
    case "sweep":
      return "sweep";
    case "loft_guided":
      return "loft";
    case "datum_point":
      return "datumPoint";
    case "datum_frame":
      return "datumFrame";
    case "datum_plane":
      return "datumPlane";
    case "curve_3d":
      return "sweep";
    case "transform":
      return "transformSolid";
    case "hole":
    case "std_lib_call":
      return "throughHole";
    case "fillet":
      return "fillet";
    case "chamfer":
      return "chamfer";
    case "shell":
      return "shell";
    case "draft":
      return "draft";
    case "pattern_linear":
    case "pattern_polar":
      return "pattern";
    case "mirror":
      return "mirror";
    case "boolean_union":
    case "boolean_subtract":
    case "boolean_intersect":
      return "booleanOp";
    case "direct_face_edit":
      return "directEdit";
    case "assembly_component":
      return "assembly";
    case "assembly_mate":
      return "mate";
    case "tag_faces":
      return "tag";
    case "assert_gate":
      return "assertGate";
    default:
      return "cube";
  }
}

function buildDependencyMap(nodes: readonly IrNode[]): {
  readonly parents: ReadonlyMap<string, ReadonlySet<string>>;
  readonly children: ReadonlyMap<string, ReadonlySet<string>>;
} {
  const known = new Set(nodes.map((n) => n.id));
  const parents = new Map<string, Set<string>>();
  const children = new Map<string, Set<string>>();
  for (const node of nodes) {
    parents.set(node.id, new Set());
    children.set(node.id, new Set());
  }
  for (const node of nodes) {
    for (const dep of referencedNodeIds(node)) {
      if (dep !== node.id && known.has(dep)) {
        parents.get(node.id)?.add(dep);
        children.get(dep)?.add(node.id);
      }
    }
  }
  return { parents, children };
}

function orderedBlobs(graph: CanonicalGraph): BlobManifestEntry[] {
  return Object.values(graph.blobs).sort((left, right) => compareId(left.handle, right.handle));
}

function featureTrackOf(node: IrNode): FeatureTrack {
  if (node.kind.kind === "std_lib_call") return "StdLib";
  const fromOutput = trackFromOutput(node.output_type);
  if (fromOutput) return fromOutput;
  const kind = node.kind.kind;
  if (kind === "field_tpms" || kind.startsWith("field_") || kind.startsWith("implicit_")) return "Field";
  if (kind.startsWith("subd_")) return "SubD";
  if (kind.startsWith("surface_") || node.output_type === "sketch") return "Surface";
  return "Solid";
}

function trackFromOutput(outputType: IrType): FeatureTrack | undefined {
  switch (outputType) {
    case "solid":
      return "Solid";
    case "surface":
      return "Surface";
    case "subd":
      return "SubD";
    case "scalar_field":
    case "vector_field":
      return "Field";
    default:
      return undefined;
  }
}

function operationLabel(node: IrNode): string {
  switch (node.kind.kind) {
    case "primitive_box":
      return "长方体";
    case "primitive_cylinder":
      return "圆柱体";
    case "sketch_2d":
      return "草图";
    case "extrude":
      return "拉伸";
    case "revolve":
      return "旋转";
    case "sweep":
      return "扫掠";
    case "loft_guided":
      return "放样";
    case "datum_point":
      return "基准点";
    case "datum_frame":
      return "基准坐标系";
    case "datum_plane":
      return "基准参考面";
    case "curve_3d":
      return "3D 曲线";
    case "transform":
      return "变换实体";
    case "hole":
    case "std_lib_call":
      return "打孔";
    case "fillet":
      return "圆角";
    case "chamfer":
      return "倒角";
    case "shell":
      return "抽壳";
    case "draft":
      return "拔模";
    case "pattern_linear":
      return "矩形阵列";
    case "pattern_polar":
      return "圆周阵列";
    case "mirror":
      return "镜像";
    case "boolean_union":
      return "布尔合并";
    case "boolean_subtract":
      return "布尔切除";
    case "boolean_intersect":
      return "布尔交集";
    case "direct_face_edit":
      return "调整面";
    case "assembly_component":
      return "装配组件";
    case "assembly_mate":
      return "装配配合";
    case "tag_faces":
      return "拓扑打标";
    case "assert_gate":
      return "设计规则";
    case "field_tpms":
      return `晶格 (${node.kind.family})`;
    case "parameter_ref":
      return `参数 (${node.kind.param_id})`;
    default:
      return node.kind.kind;
  }
}

function statusLabel(state: NodeState): string {
  switch (state.status) {
    case "valid":
      return "有效";
    case "failed_with_rollback":
      return "已回退";
    case "suppressed":
      return "已抑制";
    case "stale":
      return "待重算";
  }
}

function blobMention(kind: BlobKind): string {
  switch (kind) {
    case "spline":
      return "@spline";
    case "subd":
      return "@subd";
    case "field":
      return "@field";
    case "import":
      return "@import";
  }
}

function sha256Prefix(sha256: string): string {
  const compact = sha256.trim().toLowerCase();
  if (compact.length <= 12) return compact;
  return `${compact.slice(0, 12)}…`;
}

function formatByteSize(byteLen: number): string {
  if (!Number.isFinite(byteLen) || byteLen < 0) return "—";
  const units = ["B", "KiB", "MiB", "GiB"] as const;
  let size = byteLen;
  let unitIndex = 0;
  while (size >= 1024 && unitIndex < units.length - 1) {
    size /= 1024;
    unitIndex += 1;
  }
  const rounded = unitIndex === 0 || Number.isInteger(size) ? String(Math.round(size)) : size.toFixed(1);
  return `${rounded} ${units[unitIndex]}`;
}

function compareId(left: string, right: string): number {
  if (left < right) return -1;
  if (left > right) return 1;
  return 0;
}
