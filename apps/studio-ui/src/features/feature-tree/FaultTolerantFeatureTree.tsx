import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { EngineeringNumberInput } from "../../components/EngineeringNumberInput.tsx";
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
  /** The per-feature repair action (AI 协助修复此特征) invokes Point-and-Prompt for a failed node. */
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
  const { t } = useI18n();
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
      return `${node.name} ${node.id} ${operationLabel(node, t)}`.toLowerCase().includes(q);
    });
  }, [allNodes, filterText, onlyFailed, t]);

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
    onEmitPatch({ ...patch, description: t("modeling.inspector.parameterPatch", { name: param.name }) });
  };

  const editingHistory = Boolean(applySemanticCommands) && !filterText.trim() && !onlyFailed;
  const rollbackIndex = featureRollback ? historyIndex.get(featureRollback.beforeNodeId) ?? history.length : history.length;
  const visibleRollbackAnchor = nodes.find((node) => (historyIndex.get(node.id) ?? -1) >= rollbackIndex)?.id ?? null;

  const moveRollback = (beforeNodeId: string | null) => {
    setDropTarget(null);
    if (!editingHistory || !applySemanticCommands || beforeNodeId === (featureRollback?.beforeNodeId ?? null)) return;
    try {
      const edit = buildFeatureRollbackPatch(history, featureRollback, beforeNodeId);
      const description = t(beforeNodeId === null ? "modeling.tree.endFeatureRollback" : "modeling.tree.moveRollbackMarker");
      applySemanticCommands([{ op: "apply_graph_patch", ...edit, patch: { ...edit.patch, description } }], description);
      setHistoryError(null);
    } catch (error) {
      setHistoryError(error instanceof Error ? error.message : String(error));
    }
  };

  const moveFeature = (nodeId: string, beforeNodeId: string | null) => {
    if (!editingHistory || featureRollback || !applySemanticCommands) return;
    try {
      applySemanticCommands([{ op: "reorder_feature", nodeId, beforeNodeId }], t("modeling.tree.reorder", { id: nodeId }));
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
      title={editingHistory ? t("modeling.tree.rollbackHint") : t("modeling.tree.clearFilterToRollback")}
    >
      <strong style={{ marginInlineEnd: "auto" }}>{t("modeling.tree.insertHere")}</strong>
      <button type="button" className="dp-icon-btn" aria-label={t("modeling.tree.moveRollbackUp")} disabled={!editingHistory || rollbackIndex === 0}
        onClick={() => moveRollback(history[rollbackIndex - 1]?.id ?? null)}>↑</button>
      <button type="button" className="dp-icon-btn" aria-label={t("modeling.tree.moveRollbackDown")} disabled={!editingHistory || rollbackIndex === history.length}
        onClick={() => moveRollback(history[rollbackIndex + 1]?.id ?? null)}>↓</button>
      {featureRollback && <button type="button" className="pill-btn" disabled={!editingHistory}
        onClick={() => moveRollback(null)}>{t("modeling.tree.endRollback")}</button>}
    </li>
  ) : null;

  return (
    <section className="panel-stack fault-tolerant-feature-tree" aria-label={t("modeling.tree.title")}>
      {/* NX/Creo Tree Filter & Quick Datum Strip */}
      <div className="tree-toolbar-card">
        <div className="tree-search-row">
          <CadIcon name="search" size={12} />
          <input
            type="text"
            className="tree-search-input"
            aria-label={t("modeling.tree.filter")}
            placeholder={t("modeling.tree.filterPlaceholder")}
            value={filterText}
            onChange={(event) => setFilterText(event.target.value)}
          />
          {filterText && (
            <button
              type="button"
              className="icon-ghost-btn"
              aria-label={t("modeling.tree.clearFilter")}
              onClick={() => setFilterText("")}
            >
              <CadIcon name="close" size={11} />
            </button>
          )}
          {(summary.failedNodeIds.length > 0 || onlyFailed) && (
            <button
              type="button"
              className={`tree-filter-pill${onlyFailed ? " is-active" : ""}`}
              title={t("modeling.tree.failedOnly")}
              onClick={() => setOnlyFailed((cur) => !cur)}
            >
              {t("modeling.tree.failureCount", { count: summary.failedNodeIds.length })}
            </button>
          )}
        </div>

        <details className="tree-section-details">
          <summary className="tree-section-summary">
            <CadIcon name="datumPlane" size={12} />
            <span>{t("modeling.feature.datumPlane")}</span>
            <span className="mini-badge">3</span>
          </summary>
          <div className="tree-datum-chips">
            {(["xy", "xz", "yz"] as const).map((plane) => (
              <button
                key={plane}
                type="button"
                className="tree-datum-btn"
                title={t("modeling.tree.sketchOnPlane", { plane: plane.toUpperCase() })}
                onClick={() => onStartSketchOnDatum?.(plane)}
              >
                <CadIcon name="datumPlane" size={11} />
                <span>{t("modeling.reference.axisPlane", { plane: plane.toUpperCase() })}</span>
              </button>
            ))}
          </div>
        </details>

        {parameters.length > 0 && (
          <details className="tree-section-details" open>
            <summary className="tree-section-summary">
              <CadIcon name="properties" size={12} />
              <span>{t("modeling.tree.keyParameters")}</span>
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
          <span className="mini-badge">{t("modeling.tree.featureCount", { count: allNodes.length })}</span>
          {showGraphId ? <span className="mini-badge">{graph.graph_id}</span> : null}
          {cacheStatus === "kernel_version_drift" ? (
            <span className="status-pill is-warn">{t("modeling.tree.kernelDrift")}</span>
          ) : null}
        </header>

        {summary.failedNodeIds.length > 0 ? (
          <p className="tree-rollback-hint">
            {t("modeling.tree.rollbackHelp")}
          </p>
        ) : null}

        {historyError && <p className="tree-rollback-hint" role="alert">{historyError}</p>}
        {nodes.length === 0 ? (
          <p className="tree-empty-hint">{filterText ? t("modeling.tree.noMatches") : t("modeling.tree.noFeatures")}</p>
        ) : (
          <ol aria-label={t("modeling.tree.nodes")} className="cad-feature-tree-list">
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
            <h3 className="panel-card-title">{t("modeling.tree.embeddedResources")}</h3>
            <span className="mini-badge">{t("modeling.tree.resourceCount", { count: blobs.length })}</span>
          </header>
          <ul aria-label={t("modeling.tree.blobReferences")} className="cad-feature-tree-list">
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
  const { t } = useI18n();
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

  return (
    <li className="tree-param-row">
      <span className="tree-param-name" title={param.formula ? t("modeling.tree.formula", { formula: param.formula }) : param.name}>
        {param.name}
      </span>
      {numericValue !== null ? (
        <EngineeringNumberInput
          value={numericValue}
          onCommit={onCommit}
          className="tree-param-input"
          inputWrapClassName="tree-param-input-wrap"
          ariaLabel={t("modeling.field.parameterNamed", { name: param.name })}
          suffix={<span className="tree-param-unit" aria-hidden={!unitLabel}>{unitLabel}</span>}
        />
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
  const { t } = useI18n();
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
      description: t("modeling.inspector.renamePatch", { name: node.id }),
      ops: [{ op: "update_node", value: { id: node.id, name: next, inputs: null, kind: null } }],
    });
  };

  const toggleSuppress = () => {
    if (onSetNodeSuppressed) {
      onSetNodeSuppressed(node.id, !suppressed);
      return;
    }
    const patch = buildToggleSuppressPatch(node);
    const description = t(suppressed ? "modeling.inspector.unsuppressPatch" : "modeling.inspector.suppressPatch", { name: node.id });
    onEmitPatch({ ...patch, description });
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
          title={statusLabel(node.state, t)}
        />
        <span className="cad-tree-kind-icon" style={{ color: TRACK_COLOR[track] }} title={operationLabel(node, t)}>
          <CadIcon name={featureIconFor(node)} size={13} />
        </span>

        {renaming ? (
          <input
            className="text-input cad-tree-rename-input"
            aria-label={t("modeling.action.renameNamed", { name: label })}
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
            title={t("modeling.tree.rowHint", { name: label, operation: operationLabel(node, t) })}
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
                {relation === "parent" ? t("modeling.tree.parent") : t("modeling.tree.child")}
              </span>
            )}
          </button>
        )}

        {failed ? (
          <span className="status-pill is-error" data-failed-badge="true">
            {t("modeling.tree.invalidCount", { count: refs.length })}
          </span>
        ) : suppressed ? (
          <span className="mini-badge">{t("modeling.tree.status.suppressed")}</span>
        ) : node.state.status === "stale" ? (
          <span className="status-pill is-warn">{t("modeling.tree.status.stale")}</span>
        ) : null}

        <span className="cad-tree-row-actions">
          {onMoveUp && <button type="button" className="dp-icon-btn" title={t("modeling.tree.moveFeatureUp")}
            aria-label={t("modeling.tree.moveUpNamed", { name: label })} onClick={onMoveUp}>↑</button>}
          {onMoveDown && <button type="button" className="dp-icon-btn" title={t("modeling.tree.moveFeatureDown")}
            aria-label={t("modeling.tree.moveDownNamed", { name: label })} onClick={onMoveDown}>↓</button>}
          <button
            disabled={rollbackLocked}
            type="button"
            className={`dp-icon-btn${suppressed ? " is-active" : ""}`}
            title={suppressed ? t("modeling.tree.unsuppressFeature") : t("modeling.tree.suppressFeature")}
            aria-pressed={suppressed}
            aria-label={t(suppressed ? "modeling.tree.unsuppressNamed" : "modeling.tree.suppressNamed", { name: label })}
            onClick={toggleSuppress}
          >
            <CadIcon name={suppressed ? "eyeOff" : "eye"} size={12} />
          </button>
        </span>
      </div>

      {failed ? (
        <details open className="cad-tree-failure-box">
          <summary>{t("modeling.tree.rollbackDetails")}</summary>
          <div id={failureId}>
            <p className="cad-tree-failure-reason">{node.state.reason}</p>
            {recoveryHint ? <p className="cad-tree-failure-hint">{t("modeling.tree.recoveryHint", { hint: recoveryHint })}</p> : null}
            {refs.length > 0 && (
              <ul aria-label={t("modeling.tree.invalidTopology")} className="cad-tree-chip-list">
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
                <span>{t("modeling.tree.aiRepair")}</span>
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

function operationLabel(node: IrNode, t: ReturnType<typeof useI18n>["t"]): string {
  switch (node.kind.kind) {
    case "primitive_box":
      return t("modeling.feature.box");
    case "primitive_cylinder":
      return t("modeling.feature.cylinder");
    case "sketch_2d":
      return t("modeling.sketch.title");
    case "extrude":
      return t("modeling.feature.extrude");
    case "revolve":
      return t("modeling.feature.rotation");
    case "sweep":
      return t("modeling.feature.sweep");
    case "loft_guided":
      return t("modeling.feature.loft");
    case "datum_point":
      return t("modeling.feature.datumPoint");
    case "datum_frame":
      return t("modeling.feature.datumFrame");
    case "datum_plane":
      return t("modeling.feature.referencePlane");
    case "curve_3d":
      return t("modeling.feature.curve3d");
    case "transform":
      return t("modeling.feature.transformBody");
    case "hole":
    case "std_lib_call":
      return t("modeling.feature.drill");
    case "fillet":
      return t("modeling.feature.fillet");
    case "chamfer":
      return t("modeling.feature.chamfer");
    case "shell":
      return t("modeling.feature.shell");
    case "draft":
      return t("modeling.feature.draft");
    case "pattern_linear":
      return t("modeling.feature.rectangularPattern");
    case "pattern_polar":
      return t("modeling.feature.circumferentialPattern");
    case "mirror":
      return t("modeling.feature.mirror");
    case "boolean_union":
      return t("modeling.feature.booleanUnion");
    case "boolean_subtract":
      return t("modeling.feature.booleanSubtract");
    case "boolean_intersect":
      return t("modeling.feature.booleanIntersection");
    case "direct_face_edit":
      return t("modeling.feature.adjustFace");
    case "assembly_component":
      return t("modeling.feature.assemblyComponent");
    case "assembly_mate":
      return t("modeling.feature.assemblyMate");
    case "tag_faces":
      return t("modeling.feature.topologyTag");
    case "assert_gate":
      return t("modeling.feature.designRule");
    case "field_tpms":
      return t("modeling.feature.latticeNamed", { family: node.kind.family });
    case "parameter_ref":
      return t("modeling.feature.parameterNamed", { id: node.kind.param_id });
    default:
      return node.kind.kind;
  }
}

function statusLabel(state: NodeState, t: ReturnType<typeof useI18n>["t"]): string {
  switch (state.status) {
    case "valid":
      return t("modeling.tree.status.valid");
    case "failed_with_rollback":
      return t("modeling.tree.status.rolledBack");
    case "suppressed":
      return t("modeling.tree.status.suppressed");
    case "stale":
      return t("modeling.tree.status.stale");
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
