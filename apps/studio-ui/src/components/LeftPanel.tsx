import { lazy, memo, Suspense, createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type ReactNode, type Ref } from "react";
import type { KclCursorPosition as CursorPosition } from "./KclMonacoEditor.tsx";
import { VirtualAssemblyTreePanel } from "../features/assembly-tree/VirtualAssemblyTreePanel.tsx";
import type { WorkbenchSessionCommand } from "../core/session/engineeringSession.ts";
import { FaultTolerantFeatureTree } from "../features/feature-tree/FaultTolerantFeatureTree.tsx";
import { ValidationPanel } from "../features/validation/ValidationPanel.tsx";
import type { DatumPlane } from "../types/apiCommands.ts";
import type {
  CadSessionTransport,
  HlodLevel,
  PrototypeChunkMap,
  RoiInterfaceDigest,
  VirtualTreeNode,
} from "../sync/cadSessionTransport.ts";
import { componentIdFromAssemblyInstanceId } from "../features/assembly-tree/virtualTreeModel.ts";
import { graphIrForDocument, type FeatureRollbackState } from "../features/feature-tree/graphPatchBuilder.ts";
import type { CacheStatus, CanonicalGraph, GraphPatch, ParameterDef } from "../types/graphIr.ts";
import type { VerificationReport } from "../types/verification.ts";
import type { WorkbenchBackend } from "../sync/workbenchBackend.ts";
import { INITIAL_DEMO_KCL } from "../data/demoWorkbenchState.ts";
import type {
  AiConfigStatus,
  AiGenerateMode,
  AiProgressStep,
  AiRequestOptions,
  AiRunFeedback,
  CompilerDiagnostic,
  DesignContract,
  DiagnosticsReport,
  LspCompletionItem,
  LspHoverInfo,
  SceneMeshPayload,
  SelectionTarget,
  SourceSpan,
} from "../types/scene.ts";
import { analyzeKclLspFallback, applyKclCompletion } from "../utils/studioHelpers.ts";
import { hasLazySceneMeshGetter } from "../utils/viewportMeasurement.ts";
import type { DecodedCompactScene } from "../sync/cms2Decoder.ts";
import {
  countSceneEdgesWithoutUnpack,
  countSceneFacesWithoutUnpack,
  materializeCompactSceneEdge,
  materializeCompactSceneFace,
  sliceCompactSceneEdgeItems,
  sliceCompactSceneFaceItems,
} from "../features/viewport/cms2ViewportAdapter.ts";
import { loadWorkbenchUiPrefs, updateWorkbenchUiPrefs } from "../core/layout/workbenchPrefsStore.ts";
import {
  countHiddenEntities,
  countTranslucentEntities,
  hasActiveDisplayOverrides,
  type ViewportDisplayState,
} from "../core/viewport/displayState.ts";
import { CadIcon } from "../ui/icons/CadIcons.tsx";
import { TraceIdChip } from "./TraceIdChip.tsx";
import { focusWorkbenchTab, WorkbenchTabPanel, WorkbenchTabs } from "./WorkbenchTabs.tsx";
import { modelBrowserTopoBadge } from "./modelBrowserCounts.ts";

const LEFT_TABS = [
  { id: "model", label: "模型树" },
  { id: "assembly", label: "装配树" },
  { id: "source", label: "源码" },
  { id: "checks", label: "诊断" },
  { id: "ai", label: "AI" }, // Preserve the legacy LeftPanel prop value.
] as const;

// WorkbenchLayout now mounts AiAssistantPanel in the right dock. It still uses
// loadAiConfig and saveAiConfig for the same stored material and process choices.
const VISIBLE_LEFT_TABS = LEFT_TABS.filter((tab) => tab.id !== "ai");
export type LeftWorkbenchTab = (typeof LEFT_TABS)[number]["id"];

const LSP_DEBOUNCE_MS = 250;
type AnalyzeLsp = NonNullable<WorkbenchBackend["analyzeLsp"]>;
type LspAnalysis = Awaited<ReturnType<AnalyzeLsp>>;
const KCL_EDITOR_LABEL = "CAD-DSL 源码编辑器";
const BOM_ROW_HEIGHT = 32;
const BOM_VISIBLE_ROWS = 10;
const BOM_OVERSCAN = 4;

const KclMonacoEditor = lazy(() => import("./KclMonacoEditor.tsx").catch(() => ({
  default: ({ fallback }: ComponentProps<typeof import("./KclMonacoEditor.tsx").default>) => fallback,
})));

export interface LeftPanelProps {
  readonly activeTab: LeftWorkbenchTab;
  /**
   * The activity bar still owns the original tabs.
   * `assembly` is selected inside this panel when it draws its own tab strip.
   */
  readonly onSelectTab: (tab: Exclude<LeftWorkbenchTab, "assembly">) => void;
  readonly embedded?: boolean;
  readonly aiGenMode: AiGenerateMode;
  readonly onSelectAiMode: (mode: AiGenerateMode) => void;
  readonly sceneMesh: SceneMeshPayload;
  readonly compactScene?: DecodedCompactScene | null;
  readonly selectedTarget: SelectionTarget;
  readonly onSelectTarget: (target: NonNullable<SelectionTarget>) => void;
  readonly contract: DesignContract | null;
  readonly verificationReport: VerificationReport;
  readonly diagnosticsReport: DiagnosticsReport;
  /** Trace id for the latest compile, shown when source diagnostics failed. */
  readonly traceId?: string;
  readonly kclSource: string;
  readonly analyzeLsp?: WorkbenchBackend["analyzeLsp"];
  readonly highlightedSpan: SourceSpan | null;
  readonly highlightLabel: string | null;
  readonly onChangeSource: (nextSource: string) => void;
  readonly onSelectSpan: (span: SourceSpan, label: string) => void;
  readonly onAiGenerate?: (
    prompt: string,
    material: string,
    manufacturingMethod: string,
    options?: AiRequestOptions,
  ) => void | Promise<void>;
  readonly aiConfigStatus?: AiConfigStatus | null;
  readonly aiGenerating?: boolean;
  readonly aiFeedback?: AiRunFeedback | null;
  readonly aiProgressSteps?: readonly AiProgressStep[];
  readonly onApplyFeatureCommands?: (commands: readonly WorkbenchSessionCommand[], summary?: string) => number | undefined;
  readonly featureRollback?: FeatureRollbackState | null;
  /** Live canonical graph. When omitted, the feature-tree section stays hidden. */
  readonly graphIr?: CanonicalGraph;
  readonly graphCacheStatus?: CacheStatus;
  readonly selectedGraphNodeId?: string | null;
  readonly onEmitGraphPatch?: (patch: GraphPatch) => void;
  readonly onSelectGraphNode?: (nodeId: string, failedTopoRefs: readonly string[]) => void;
  /** Workspace `.aicad` path. Null means the project is still only in memory. */
  readonly activeProjectPath?: string | null;
  /** Create a workspace `.aicad` project. Offline servers should resolve locally instead of throwing. */
  readonly onInitRemoteProject?: (relativeDir: string, name: string) => void | Promise<void>;
  /** Write one feature-graph patch to the active `.aicad` project. */
  readonly onSyncRemotePatch?: (patch: GraphPatch) => void | Promise<void>;
  /** Host session door. Omitted until App (or a test) mounts one. */
  readonly sessionTransport?: CadSessionTransport;
  /** Host session for the virtual assembly tree. Null shows the empty prompt. */
  readonly assemblySessionId?: string | null;
  readonly onSelectAssemblyInstance?: (node: VirtualTreeNode) => void;
  readonly onAssemblyDigestReady?: (digest: RoiInterfaceDigest) => void;
  readonly onPrototypeChunksChange?: (prototypeChunks: PrototypeChunkMap) => void;
  readonly assemblyHlodLevel?: HlodLevel;
  readonly onSelectAssemblyHlodLevel?: (level: HlodLevel) => void;
  /** Latest assembly status line from the notification log. */
  readonly assemblyNotice?: string;
  /** Optional 3D display layering state & Display Pane callbacks. */
  readonly displayState?: ViewportDisplayState;
  readonly selectedComponentId?: string | null;
  readonly selectionRevealVersion?: number;
  readonly onSelectComponent?: (componentId: string | null) => void;
  readonly onToggleEntityHidden?: (scope: "component" | "face", id: string) => void;
  readonly onToggleEntityTranslucent?: (scope: "component" | "face", id: string) => void;
  readonly onIsolateEntity?: (id: string) => void;
  readonly onShowAllEntities?: () => void;
  readonly onStartSketchOnDatum?: (plane: DatumPlane) => void;
  readonly onAiRepairNode?: (nodeId: string, reason: string, failedTopoRefs: readonly string[]) => void;
  readonly onImportKcl?: () => void;
  readonly onExportKcl?: () => void;
}

/** State App keeps for the feature tree mounted inside `LeftPanel`. */
export interface FeatureTreeMountValue {
  readonly graphIr?: CanonicalGraph;
  readonly graphCacheStatus?: CacheStatus;
  readonly selectedGraphNodeId?: string | null;
  /** Topology refs recorded by the latest node selection, for viewport rollback highlight. */
  readonly highlightedTopoRefs?: readonly string[];
  /** Same selection as `highlightedTopoRefs`. The viewport badge reads this name. */
  readonly highlightedFailedTopoRefs?: readonly string[];
  /** Latest concise notice from the notification log. */
  readonly patchNotice?: string;
  /** Trace id for the latest feature-tree error notice. */
  readonly patchTraceId?: string;
  readonly onEmitGraphPatch?: (patch: GraphPatch) => void;
  readonly onSelectGraphNode?: (nodeId: string, failedTopoRefs: readonly string[]) => void;
  readonly onRenameNode?: (nodeId: string, name: string) => void;
  readonly onSetNodeSuppressed?: (nodeId: string, suppressed: boolean) => void;
  readonly onUpsertParameter?: (value: ParameterDef) => void;
  readonly onJumpToViolation?: (target: { readonly nodeId: string | null; readonly topoRef: string | null }) => void;
  readonly activeProjectPath?: string | null;
  readonly pendingGraphPatch?: GraphPatch | null;
  readonly onInitRemoteProject?: (relativeDir: string, name: string) => void | Promise<void>;
  readonly onSyncRemotePatch?: (patch: GraphPatch) => void | Promise<void>;
}

const FeatureTreeMountContext = createContext<FeatureTreeMountValue | null>(null);

export function FeatureTreeMountProvider({
  value,
  children,
}: {
  readonly value: FeatureTreeMountValue;
  readonly children: ReactNode;
}) {
  return <FeatureTreeMountContext.Provider value={value}>{children}</FeatureTreeMountContext.Provider>;
}

function resolveFeatureTreeMount(
  props: FeatureTreeMountValue,
  mounted: FeatureTreeMountValue | null,
  source: string,
  demoSource: string,
): FeatureTreeMountValue {
  return {
    graphIr: graphIrForDocument(source, demoSource, props.graphIr, mounted?.graphIr),
    graphCacheStatus: props.graphCacheStatus ?? mounted?.graphCacheStatus,
    selectedGraphNodeId: props.selectedGraphNodeId !== undefined
      ? props.selectedGraphNodeId
      : mounted?.selectedGraphNodeId,
    highlightedTopoRefs: props.highlightedTopoRefs ?? mounted?.highlightedTopoRefs,
    highlightedFailedTopoRefs: props.highlightedFailedTopoRefs ?? mounted?.highlightedFailedTopoRefs,
    patchNotice: props.patchNotice ?? mounted?.patchNotice,
    patchTraceId: props.patchTraceId ?? mounted?.patchTraceId,
    onEmitGraphPatch: props.onEmitGraphPatch ?? mounted?.onEmitGraphPatch,
    onSelectGraphNode: props.onSelectGraphNode ?? mounted?.onSelectGraphNode,
    onRenameNode: props.onRenameNode ?? mounted?.onRenameNode,
    onSetNodeSuppressed: props.onSetNodeSuppressed ?? mounted?.onSetNodeSuppressed,
    onUpsertParameter: props.onUpsertParameter ?? mounted?.onUpsertParameter,
    onJumpToViolation: props.onJumpToViolation ?? mounted?.onJumpToViolation,
    activeProjectPath: props.activeProjectPath !== undefined
      ? props.activeProjectPath
      : mounted?.activeProjectPath,
    pendingGraphPatch: mounted?.pendingGraphPatch,
    onInitRemoteProject: props.onInitRemoteProject ?? mounted?.onInitRemoteProject,
    onSyncRemotePatch: props.onSyncRemotePatch ?? mounted?.onSyncRemotePatch,
  };
}

export function useFeatureTreeMount(): FeatureTreeMountValue | null {
  return useContext(FeatureTreeMountContext);
}

/** State App keeps for the virtual assembly tree mounted inside `LeftPanel`. */
export interface AssemblyTreeMountValue {
  readonly assemblyPreview?: { readonly scene: SceneMeshPayload; readonly level: HlodLevel } | null;
  readonly sessionTransport?: CadSessionTransport;
  readonly assemblySessionId?: string | null;
  readonly onSelectAssemblyInstance?: (node: VirtualTreeNode) => void;
  readonly onAssemblyDigestReady?: (digest: RoiInterfaceDigest) => void;
  readonly onPrototypeChunksChange?: (prototypeChunks: PrototypeChunkMap) => void;
  readonly assemblyHlodLevel?: HlodLevel;
  readonly onSelectAssemblyHlodLevel?: (level: HlodLevel) => void;
  readonly assemblyNotice?: string;
  /** Trace id for the latest assembly error notice. */
  readonly assemblyTraceId?: string;
}

const AssemblyTreeMountContext = createContext<AssemblyTreeMountValue | null>(null);

export function AssemblyTreeMountProvider({
  value,
  children,
}: {
  readonly value: AssemblyTreeMountValue;
  readonly children: ReactNode;
}) {
  return <AssemblyTreeMountContext.Provider value={value}>{children}</AssemblyTreeMountContext.Provider>;
}

function resolveAssemblyTreeMount(
  props: AssemblyTreeMountValue,
  mounted: AssemblyTreeMountValue | null,
  onSelectComponent?: (componentId: string | null) => void,
): AssemblyTreeMountValue {
  const onSelectAssemblyInstance = props.onSelectAssemblyInstance ?? mounted?.onSelectAssemblyInstance;
  return {
    sessionTransport: props.sessionTransport ?? mounted?.sessionTransport,
    assemblySessionId: props.assemblySessionId !== undefined
      ? props.assemblySessionId
      : mounted?.assemblySessionId,
    onSelectAssemblyInstance: onSelectComponent ? (node) => {
      onSelectComponent(componentIdFromAssemblyInstanceId(node.instance_id));
      onSelectAssemblyInstance?.(node);
    } : onSelectAssemblyInstance,
    onAssemblyDigestReady: props.onAssemblyDigestReady ?? mounted?.onAssemblyDigestReady,
    onPrototypeChunksChange: props.onPrototypeChunksChange ?? mounted?.onPrototypeChunksChange,
    assemblyHlodLevel: props.assemblyHlodLevel ?? mounted?.assemblyHlodLevel,
    onSelectAssemblyHlodLevel: props.onSelectAssemblyHlodLevel ?? mounted?.onSelectAssemblyHlodLevel,
    assemblyNotice: props.assemblyNotice ?? mounted?.assemblyNotice,
    assemblyTraceId: props.assemblyTraceId ?? mounted?.assemblyTraceId,
  };
}

export function useAssemblyTreeMount(): AssemblyTreeMountValue | null {
  return useContext(AssemblyTreeMountContext);
}

export interface MountedAssemblySession {
  readonly transport: CadSessionTransport;
  readonly sessionId: string;
}

/**
 * Pair a session door with a session id.
 * Both are required before the virtual tree may ask the host for a page.
 */
export function resolveMountedAssemblySession(
  sessionTransport: CadSessionTransport | null | undefined,
  assemblySessionId: string | null | undefined,
): MountedAssemblySession | null {
  if (sessionTransport == null) return null;
  if (typeof assemblySessionId !== "string" || assemblySessionId.length === 0) return null;
  return { transport: sessionTransport, sessionId: assemblySessionId };
}

/** Shown until a host session is available for the assembly tab. */
export function assemblyTreeEmptyMessage(): string {
  return "加载 .aicad 或 .cadpack 会话后，可以在这里分页浏览大型装配。树的数据留在主机上，这里只显示当前这一页。";
}

function selectionStatus(graph: CanonicalGraph, nodeId: string, recordedRefs: readonly string[] | undefined): string {
  const node = graph.nodes[nodeId];
  const label = node?.name || nodeId;
  const refs = recordedRefs ?? (node?.state.status === "failed_with_rollback" ? node.state.failed_topo_refs : []);
  if (refs.length === 0) return `已选择 ${label}`;
  return `已选择 ${label}，标红 ${refs.join("、")}`;
}



function getLineColFromOffset(source: string, offset: number): CursorPosition {
  let line = 1;
  let col = 1;
  const limit = Math.min(offset, source.length);
  for (let i = 0; i < limit; i += 1) {
    if (source[i] === "\n") {
      line += 1;
      col = 1;
    } else {
      col += 1;
    }
  }
  return { line, col };
}

function sourceDiagnostic(diagnostic: NonNullable<LspAnalysis["diagnostics"]>[number]): CompilerDiagnostic {
  const { start, end } = diagnostic.range;
  return {
    code: diagnostic.code,
    severity: diagnostic.severity === 1 ? "error" : diagnostic.severity === 2 ? "warning" : "info",
    message: diagnostic.message,
    span: {
      start_line: start.line + 1,
      start_col: start.character + 1,
      end_line: end.line + 1,
      end_col: end.character + 1,
    },
  };
}

type KclTextareaProps = Pick<ComponentProps<typeof import("./KclMonacoEditor.tsx").default>,
  "source" | "readOnly" | "requestedCaret" | "onCaretApplied" | "onChange" | "onCursorChange">;

function KclTextarea({ source, readOnly, requestedCaret, onCaretApplied, onChange, onCursorChange }: KclTextareaProps) {
  const textarea = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const input = textarea.current;
    if (!input || !requestedCaret) return;
    const lines = input.value.split("\n");
    const line = Math.min(requestedCaret.line, lines.length);
    const lineStart = lines.slice(0, line - 1).reduce((offset, text) => offset + text.length + 1, 0);
    const caret = lineStart + Math.min(requestedCaret.col - 1, lines[line - 1].length);
    input.focus();
    input.setSelectionRange(caret, caret);
    onCaretApplied();
  }, [requestedCaret, onCaretApplied]);
  return (
    <textarea
      ref={textarea}
      className="kcl-raw-textarea"
      value={source}
      readOnly={readOnly}
      onChange={(event) => {
        onChange(event.target.value);
        onCursorChange(getLineColFromOffset(event.target.value, event.target.selectionStart));
      }}
      onSelect={({ currentTarget }) => {
        onCursorChange(getLineColFromOffset(currentTarget.value, currentTarget.selectionStart));
      }}
      spellCheck={false}
      aria-label={KCL_EDITOR_LABEL}
    />
  );
}

type BomComponent = NonNullable<SceneMeshPayload["components"]>[number];

function BomList({ components, selectedId, revealVersion, renderRow }: {
  readonly components: readonly BomComponent[];
  readonly selectedId?: string | null;
  readonly revealVersion?: number;
  readonly renderRow: (component: BomComponent, index: number, windowed: boolean, selectedRow: Ref<HTMLLIElement>) => ReactNode;
}) {
  const list = useRef<HTMLUListElement>(null);
  const selectedRow = useRef<HTMLLIElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const windowed = components.length > 80;
  const viewHeight = BOM_VISIBLE_ROWS * BOM_ROW_HEIGHT;
  const maxScrollTop = Math.max(0, components.length * BOM_ROW_HEIGHT - viewHeight);
  const firstVisible = Math.floor(Math.min(scrollTop, maxScrollTop) / BOM_ROW_HEIGHT);
  const start = windowed ? Math.max(0, firstVisible - BOM_OVERSCAN) : 0;
  const end = windowed ? Math.min(components.length, firstVisible + BOM_VISIBLE_ROWS + BOM_OVERSCAN + 1) : components.length;

  useLayoutEffect(() => {
    const view = list.current;
    if (!view) return;
    if (!windowed) {
      selectedRow.current?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
      return;
    }
    const index = components.findIndex((component) => component.component_id === selectedId);
    let nextScroll = Math.min(view.scrollTop, maxScrollTop);
    if (index >= 0) {
      const rowTop = index * BOM_ROW_HEIGHT;
      nextScroll = Math.min(rowTop, Math.max(nextScroll, rowTop + BOM_ROW_HEIGHT - viewHeight));
    }
    view.scrollTop = nextScroll;
    setScrollTop(view.scrollTop);
  }, [components, selectedId, revealVersion, windowed, maxScrollTop, viewHeight]);

  return (
    <ul
      ref={list}
      className="model-items display-pane-list"
      tabIndex={windowed ? 0 : undefined}
      aria-label={windowed ? "装配体 BOM" : undefined}
      style={windowed ? { maxHeight: viewHeight, overflowY: "auto", overflowAnchor: "none", gap: 0 } : undefined}
      onScroll={windowed ? (event) => setScrollTop(event.currentTarget.scrollTop) : undefined}
    >
      {start > 0 && <li aria-hidden="true" style={{ flex: `0 0 ${start * BOM_ROW_HEIGHT}px` }} />}
      {components.slice(start, end).map((component, index) => renderRow(component, start + index, windowed, selectedRow))}
      {end < components.length && <li aria-hidden="true" style={{ flex: `0 0 ${(components.length - end) * BOM_ROW_HEIGHT}px` }} />}
    </ul>
  );
}

export const LeftPanel = memo(function LeftPanel({
  activeTab,
  onSelectTab,
  embedded = false,
  sceneMesh,
  compactScene = null,
  selectedTarget,
  onSelectTarget,
  contract,
  verificationReport,
  diagnosticsReport,
  traceId,
  kclSource,
  analyzeLsp,
  highlightedSpan,
  highlightLabel,
  onChangeSource,
  onSelectSpan,
  onApplyFeatureCommands,
  featureRollback,
  graphIr,
  graphCacheStatus,
  selectedGraphNodeId,
  onEmitGraphPatch,
  onSelectGraphNode,
  activeProjectPath,
  onInitRemoteProject,
  onSyncRemotePatch,
  sessionTransport,
  assemblySessionId,
  onSelectAssemblyInstance,
  onAssemblyDigestReady,
  assemblyHlodLevel,
  onSelectAssemblyHlodLevel,
  assemblyNotice,
  displayState,
  selectedComponentId,
  selectionRevealVersion,
  onSelectComponent,
  onToggleEntityHidden,
  onToggleEntityTranslucent,
  onIsolateEntity,
  onShowAllEntities,
  onStartSketchOnDatum,
  onAiRepairNode,
  onImportKcl,
  onExportKcl,
}: LeftPanelProps) {
  const browserTopoBadge = modelBrowserTopoBadge(diagnosticsReport.metrics, sceneMesh, compactScene);
  const totalFaceCount = countSceneFacesWithoutUnpack(sceneMesh, compactScene, diagnosticsReport.metrics.face_count);
  const totalEdgeCount = countSceneEdgesWithoutUnpack(sceneMesh, compactScene, diagnosticsReport.metrics.edge_count);
  const usesLazyFaces = Boolean(compactScene && hasLazySceneMeshGetter(sceneMesh, "faces"));
  const usesLazyEdges = Boolean(compactScene && hasLazySceneMeshGetter(sceneMesh, "edges"));
  const mountedFeatureTree = useContext(FeatureTreeMountContext);
  const mountedAssemblyTree = useContext(AssemblyTreeMountContext);
  const featureTree = resolveFeatureTreeMount({
    graphIr,
    graphCacheStatus,
    selectedGraphNodeId,
    onEmitGraphPatch,
    onSelectGraphNode,
    activeProjectPath,
    onInitRemoteProject,
    onSyncRemotePatch,
  }, mountedFeatureTree, kclSource, INITIAL_DEMO_KCL);
  const assemblyTree = resolveAssemblyTreeMount({
    sessionTransport,
    assemblySessionId,
    onSelectAssemblyInstance,
    onAssemblyDigestReady,
    assemblyHlodLevel,
    onSelectAssemblyHlodLevel,
    assemblyNotice,
  }, mountedAssemblyTree, onSelectComponent);
  const [initialUiPrefs] = useState(loadWorkbenchUiPrefs);
  const [editMode, setEditMode] = useState<"highlighted" | "raw">(initialUiPrefs.kclEditMode);
  const [severityFilter, setSeverityFilter] = useState<
    "all" | CompilerDiagnostic["severity"]
  >(initialUiPrefs.diagnosticFilter);
  const [requestedCaret, setRequestedCaret] = useState<CursorPosition | null>(null);
  const [cursorPos, setCursorPos] = useState<CursorPosition>({ line: 6, col: 5 });
  const moveCursor = ({ line, col }: CursorPosition) => {
    setCursorPos((previous) => previous.line === line && previous.col === col ? previous : { line, col });
  };
  const [analysis, setAnalysis] = useState<{
    source: string;
    cursor: CursorPosition;
    analyze: AnalyzeLsp;
    result: LspAnalysis | null;
  }>();
  const [showLspDrawer, setShowLspDrawer] = useState<boolean>(initialUiPrefs.showLspDrawer);
  const [edgesExpanded, setEdgesExpanded] = useState(false);
  const [topologyOpen, setTopologyOpen] = useState(false);
  const prevHasGraphIrRef = useRef(Boolean(featureTree.graphIr));
  const [checksSubTab, setChecksSubTab] = useState<"diagnostics" | "contract">(initialUiPrefs.checksSubTab);

  useEffect(() => {
    updateWorkbenchUiPrefs({
      checksSubTab,
      diagnosticFilter: severityFilter,
      kclEditMode: editMode,
      showLspDrawer,
    });
  }, [checksSubTab, severityFilter, editMode, showLspDrawer]);
  // The activity bar does not list 装配树 yet. Remember it when this panel draws its own tabs.
  const [pinAssemblyTab, setPinAssemblyTab] = useState(false);
  const shownTab: LeftWorkbenchTab = pinAssemblyTab ? "assembly" : activeTab === "ai" ? "model" : activeTab;
  const mountedAssemblySession = resolveMountedAssemblySession(
    assemblyTree.sessionTransport,
    assemblyTree.assemblySessionId,
  );
  const [topologyPage, setTopologyPage] = useState<{ scene: SceneMeshPayload; faces: number; edges: number }>();
  const pageSize = 100;
  const facePage = topologyPage?.scene === sceneMesh ? topologyPage.faces : 0;
  const edgePage = topologyPage?.scene === sceneMesh ? topologyPage.edges : 0;
  const pageControls = (kind: "faces" | "edges", page: number) => {
    const total = kind === "faces" ? totalFaceCount : totalEdgeCount;
    const count = Math.ceil(total / pageSize);
    if (count < 2) return null;
    const go = (step: number) => setTopologyPage({ scene: sceneMesh, faces: facePage, edges: edgePage, [kind]: page + step });
    return (
      <div className="model-page-controls">
        <button type="button" className="pill-btn" disabled={page === 0} onClick={() => go(-1)}>上一页</button>
        <span>{page + 1} / {count}</span>
        <button type="button" className="pill-btn" disabled={page + 1 >= count} onClick={() => go(1)}>下一页</button>
      </div>
    );
  };

  const lines = useMemo(() => kclSource.split(/\r?\n/), [kclSource]);

  const lspVisible = shownTab === "source" || shownTab === "checks";
  useEffect(() => {
    if (!lspVisible || !analyzeLsp) return;
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          // The DOM counts UTF-16 units; Rust locates the cursor by Unicode character.
          const prefix = lines[cursorPos.line - 1]?.slice(0, cursorPos.col - 1);
          const col = prefix === undefined ? 1 : Array.from(prefix).length + 1;
          const result = await analyzeLsp(kclSource, cursorPos.line, col, controller.signal);
          if (!controller.signal.aborted) setAnalysis({ source: kclSource, cursor: cursorPos, analyze: analyzeLsp, result });
        } catch {
          if (!controller.signal.aborted) setAnalysis({ source: kclSource, cursor: cursorPos, analyze: analyzeLsp, result: null });
        }
      })();
    }, LSP_DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [analyzeLsp, cursorPos, kclSource, lines, lspVisible]);

  // Never show completions from an older cursor or diagnostics from an older source.
  const currentAnalysis = analysis?.source === kclSource && analysis.analyze === analyzeLsp ? analysis : undefined;
  const currentQuery = currentAnalysis?.cursor === cursorPos ? currentAnalysis : undefined;
  const lspResult = useMemo(() => {
    if (!lspVisible) return null;
    if (currentQuery?.result) return currentQuery.result;
    if (!analyzeLsp || currentQuery?.result === null) {
      return analyzeKclLspFallback(kclSource, cursorPos.line, cursorPos.col);
    }
    return null;
  }, [analyzeLsp, currentQuery, cursorPos, kclSource, lspVisible]);
  const lspDiagnostics = useMemo(
    () => currentAnalysis?.result?.diagnostics?.map(sourceDiagnostic) ?? [],
    [currentAnalysis],
  );

  const matchesSeverity = (diag: CompilerDiagnostic) => severityFilter === "all" || diag.severity === severityFilter;
  const filteredDiagnostics = diagnosticsReport.diagnostics.filter(matchesSeverity);
  const filteredLspDiagnostics = lspDiagnostics.filter(matchesSeverity);

  const handleInsertCompletion = (item: LspCompletionItem) => {
    const edit = applyKclCompletion(kclSource, cursorPos.line, cursorPos.col, item.insert_text);
    onChangeSource(edit.source);
    const caret = getLineColFromOffset(edit.source, edit.caret);
    moveCursor(caret);
    setRequestedCaret(caret);
    setEditMode("raw");
  };

  const activeHover: LspHoverInfo | null = lspResult?.hover ?? null;
  const clearRequestedCaret = () => setRequestedCaret(null);

  useEffect(() => {
    setPinAssemblyTab(false);
  }, [activeTab]);

  const selectLeftTab = (tab: LeftWorkbenchTab) => {
    if (tab === "assembly") {
      setPinAssemblyTab(true);
      return;
    }
    setPinAssemblyTab(false);
    onSelectTab(tab);
  };

  const openSourceTab = () => {
    setPinAssemblyTab(false);
    onSelectTab("source");
    focusWorkbenchTab("left", "source");
  };

  const renderDiagnosticList = (diagnostics: readonly CompilerDiagnostic[]) => (
    <ul className="diag-list">
      {diagnostics.map((diag, idx) => (
        <li key={`${diag.code}-${idx}`}>
          <button
            type="button"
            className={`diag-item diag-${diag.severity}`}
            onClick={() => {
              onSelectSpan(diag.span, `${diag.code} (L${diag.span.start_line})`);
              openSourceTab();
            }}
          >
            <div className="diag-item-top">
              <span className={`severity-dot severity-${diag.severity}`} />
              <span className="diag-code">{diag.code}</span>
              <span className="diag-loc">L{diag.span.start_line}:{diag.span.start_col}</span>
            </div>
            <div className="diag-msg">{diag.message}</div>
          </button>
        </li>
      ))}
    </ul>
  );

  const emitGraphPatch = (patch: GraphPatch) => {
    featureTree.onEmitGraphPatch?.(patch);
  };

  const components = sceneMesh.components?.length ? sceneMesh.components : diagnosticsReport.components;
  const selectedComponentRow = useRef<HTMLLIElement>(null);
  const modelComponentGroup = useRef<HTMLDetailsElement>(null);
  const modelBrowserOpen = shownTab === "model" && (!featureTree.graphIr || topologyOpen);

  useEffect(() => {
    const hasGraph = Boolean(featureTree.graphIr);
    if (shownTab === "model" && !prevHasGraphIrRef.current && hasGraph) {
      setTopologyOpen(true);
    }
    prevHasGraphIrRef.current = hasGraph;
  }, [featureTree.graphIr, shownTab]);

  useEffect(() => {
    if (shownTab === "model" && selectedComponentId != null &&
      components?.some((component) => component.component_id === selectedComponentId)) {
      setTopologyOpen(true);
    }
  }, [shownTab, components, selectedComponentId, selectionRevealVersion]);

  useEffect(() => {
    if (!modelBrowserOpen) return;
    const row = selectedComponentRow.current;
    if (!row) return;
    if (modelComponentGroup.current) modelComponentGroup.current.open = true;
    row.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [shownTab, modelBrowserOpen, components, selectedComponentId, selectionRevealVersion]);

  const checksSubTabs = useMemo(
    () =>
      [
        {
          id: "diagnostics" as const,
          label: "诊断列表",
          badge: diagnosticsReport.diagnostics.length + lspDiagnostics.length,
          isError: diagnosticsReport.diagnostics.some((d) => d.severity === "error") ||
            lspDiagnostics.some((d) => d.severity === "error"),
        },
        {
          id: "contract" as const,
          label: "设计契约",
          badge: contract?.interfaces.length ?? 0,
          isError: false,
        },
      ] as const,
    [contract, diagnosticsReport.diagnostics, lspDiagnostics],
  );

  const editorProps = {
    source: kclSource,
    readOnly: editMode === "highlighted",
    requestedCaret,
    onCaretApplied: clearRequestedCaret,
    onChange: onChangeSource,
    onCursorChange: moveCursor,
  };
  const editorFallback = <KclTextarea {...editorProps} />;

  return (
    <div className={embedded ? "panel-embedded" : "panel panel-left workbench-side"} aria-label="项目导航">
      {!embedded && (
        <WorkbenchTabs prefix="left" label="项目导航" tabs={VISIBLE_LEFT_TABS} active={shownTab} onSelect={selectLeftTab} className="workbench-side-tabs" />
      )}
      <WorkbenchTabPanel prefix="left" id="model" active={shownTab === "model"} className="workbench-side-tabpanel">
        {featureTree.graphIr ? (
          <>
            {featureTree.patchNotice ? <p role="status">{featureTree.patchNotice}</p> : null}
            {featureTree.patchTraceId ? <TraceIdChip traceId={featureTree.patchTraceId} /> : null}
            {featureTree.selectedGraphNodeId ? (
              <p role="status">
                {selectionStatus(
                  featureTree.graphIr,
                  featureTree.selectedGraphNodeId,
                  featureTree.highlightedFailedTopoRefs ?? featureTree.highlightedTopoRefs,
                )}
              </p>
            ) : null}
            <FaultTolerantFeatureTree
              graph={featureTree.graphIr}
              cacheStatus={featureTree.graphCacheStatus}
              selectedNodeId={featureTree.selectedGraphNodeId ?? null}
              onEmitPatch={emitGraphPatch}
              onApplyFeatureCommands={onApplyFeatureCommands}
              featureRollback={featureRollback}
              onSelectNode={(nodeId, failedTopoRefs) => {
                featureTree.onSelectGraphNode?.(nodeId, failedTopoRefs);
              }}
              onRenameNode={featureTree.onRenameNode}
              onSetNodeSuppressed={featureTree.onSetNodeSuppressed}
              onUpsertParameter={featureTree.onUpsertParameter}
              onStartSketchOnDatum={onStartSketchOnDatum}
              onAiRepairNode={onAiRepairNode}
              showInlineInspector={false}
            />
          </>
        ) : null}

        {(() => {
          const browserSection = (
          <section className="card model-browser">
            <div className="card-header">
              <h2 className="card-title">{sceneMesh.part_name || "零件拓扑"}</h2>
              <div className="card-header-badges">
                {displayState && hasActiveDisplayOverrides(displayState) && onShowAllEntities && (
                  <button
                    type="button"
                    className="mini-badge is-warn display-reset-btn"
                    title="显示全部已隐藏或孤立的对象"
                    onClick={onShowAllEntities}
                  >
                    <CadIcon name="eye" size={11} />
                    <span>
                      {displayState.isolatedIds
                        ? "退出孤立"
                        : `显示全部 (${countHiddenEntities(displayState) || countTranslucentEntities(displayState)})`}
                    </span>
                  </button>
                )}
                <span
                  className="mini-badge"
                  title={browserTopoBadge.source === "kernel" ? "内核面数 / 边数" : "预览网格面数 / 边数（暂无内核计数）"}
                >
                  {browserTopoBadge.faces}F / {browserTopoBadge.edges}E
                </span>
              </div>
            </div>
            {components && components.length > 0 && (
              <details ref={modelComponentGroup} open>
                <summary>组件 ({components.length})</summary>
                {modelBrowserOpen && (
                  <ul className="model-items display-pane-list">
                    {components.map((comp) => {
                      const override = displayState?.componentOverrides[comp.component_id];
                      const isHidden = Boolean(override?.hidden);
                      const isTranslucent = (override?.opacity ?? 1) < 0.99;
                      const isIsolated = Boolean(displayState?.isolatedIds?.includes(comp.component_id));
                      const isSelectedComp = selectedComponentId === comp.component_id;
                      return (
                        <li
                          key={comp.component_id}
                          ref={isSelectedComp ? selectedComponentRow : undefined}
                          className={`display-pane-row${isHidden ? " is-hidden" : ""}${isIsolated ? " is-isolated" : ""}`}
                        >
                          <button
                            type="button"
                            className="display-pane-name"
                            aria-pressed={isSelectedComp}
                            onClick={() => onSelectComponent?.(isSelectedComp ? null : comp.component_id)}
                          >
                            {comp.instance_name || comp.part_name || comp.component_id}
                          </button>
                          {onToggleEntityHidden && onToggleEntityTranslucent && onIsolateEntity && (
                            <span className="display-pane-actions" role="group" aria-label={`${comp.component_id} 显示控制`}>
                              <button
                                type="button"
                                className={`dp-icon-btn${isHidden ? " is-active" : ""}`}
                                title={isHidden ? "显示组件" : "隐藏组件"}
                                aria-label={isHidden ? `显示 ${comp.component_id}` : `隐藏 ${comp.component_id}`}
                                aria-pressed={isHidden}
                                onClick={() => onToggleEntityHidden("component", comp.component_id)}
                              >
                                <CadIcon name={isHidden ? "eyeOff" : "eye"} size={12} />
                              </button>
                              <button
                                type="button"
                                className={`dp-icon-btn${isTranslucent ? " is-active" : ""}`}
                                title={isTranslucent ? "恢复不透明" : "设为半透明"}
                                aria-label={`切换 ${comp.component_id} 半透明`}
                                aria-pressed={isTranslucent}
                                onClick={() => onToggleEntityTranslucent("component", comp.component_id)}
                              >
                                <CadIcon name="translucent" size={12} />
                              </button>
                              <button
                                type="button"
                                className={`dp-icon-btn${isIsolated ? " is-active" : ""}`}
                                title={isIsolated ? "退出孤立" : "孤立此组件"}
                                aria-label={`孤立 ${comp.component_id}`}
                                aria-pressed={isIsolated}
                                onClick={() => onIsolateEntity(comp.component_id)}
                              >
                                <CadIcon name="isolate" size={12} />
                              </button>
                            </span>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </details>
            )}
            <details open>
              <summary>面 ({totalFaceCount})</summary>
              {modelBrowserOpen && <ul className="model-items display-pane-list">
                {(usesLazyFaces && compactScene
                  ? sliceCompactSceneFaceItems(compactScene, facePage * pageSize, (facePage + 1) * pageSize).map((item) => {
                      const override = displayState?.faceOverrides[item.id];
                      const isHidden = Boolean(override?.hidden);
                      const isTranslucent = (override?.opacity ?? 1) < 0.99;
                      const isIsolated = Boolean(displayState?.isolatedIds?.includes(item.id));
                      return (
                        <li
                          key={item.key}
                          className={`display-pane-row${isHidden ? " is-hidden" : ""}${isIsolated ? " is-isolated" : ""}`}
                        >
                          <button
                            type="button"
                            className="display-pane-name"
                            aria-pressed={selectedTarget?.kind === "face" && selectedTarget.face.face_id === item.id}
                            onClick={() => {
                              const face = materializeCompactSceneFace(compactScene, item.instanceIndex, item.slotId);
                              if (face) onSelectTarget({ kind: "face", face });
                            }}
                          >
                            {item.id}
                          </button>
                          {onToggleEntityHidden && onToggleEntityTranslucent && onIsolateEntity && (
                            <span className="display-pane-actions" role="group" aria-label={`${item.id} 显示控制`}>
                              <button
                                type="button"
                                className={`dp-icon-btn${isHidden ? " is-active" : ""}`}
                                title={isHidden ? "显示面" : "隐藏面"}
                                aria-label={isHidden ? `显示 ${item.id}` : `隐藏 ${item.id}`}
                                aria-pressed={isHidden}
                                onClick={() => onToggleEntityHidden("face", item.id)}
                              >
                                <CadIcon name={isHidden ? "eyeOff" : "eye"} size={12} />
                              </button>
                              <button
                                type="button"
                                className={`dp-icon-btn${isTranslucent ? " is-active" : ""}`}
                                title={isTranslucent ? "恢复不透明" : "设为半透明"}
                                aria-label={`切换 ${item.id} 半透明`}
                                aria-pressed={isTranslucent}
                                onClick={() => onToggleEntityTranslucent("face", item.id)}
                              >
                                <CadIcon name="translucent" size={12} />
                              </button>
                              <button
                                type="button"
                                className={`dp-icon-btn${isIsolated ? " is-active" : ""}`}
                                title={isIsolated ? "退出孤立" : "孤立此面"}
                                aria-label={`孤立 ${item.id}`}
                                aria-pressed={isIsolated}
                                onClick={() => onIsolateEntity(item.id)}
                              >
                                <CadIcon name="isolate" size={12} />
                              </button>
                            </span>
                          )}
                        </li>
                      );
                    })
                  : hasLazySceneMeshGetter(sceneMesh, "faces")
                    ? null
                    : sceneMesh.faces.slice(facePage * pageSize, (facePage + 1) * pageSize).map((face) => {
                        const override = displayState?.faceOverrides[face.face_id];
                        const isHidden = Boolean(override?.hidden);
                        const isTranslucent = (override?.opacity ?? 1) < 0.99;
                        const isIsolated = Boolean(displayState?.isolatedIds?.includes(face.face_id));
                        return (
                          <li
                            key={face.face_id}
                            className={`display-pane-row${isHidden ? " is-hidden" : ""}${isIsolated ? " is-isolated" : ""}`}
                          >
                            <button
                              type="button"
                              className="display-pane-name"
                              aria-pressed={selectedTarget?.kind === "face" && selectedTarget.face.face_id === face.face_id}
                              onClick={() => onSelectTarget({ kind: "face", face })}
                            >
                              {face.face_id}
                            </button>
                            {onToggleEntityHidden && onToggleEntityTranslucent && onIsolateEntity && (
                              <span className="display-pane-actions" role="group" aria-label={`${face.face_id} 显示控制`}>
                                <button
                                  type="button"
                                  className={`dp-icon-btn${isHidden ? " is-active" : ""}`}
                                  title={isHidden ? "显示面" : "隐藏面"}
                                  aria-label={isHidden ? `显示 ${face.face_id}` : `隐藏 ${face.face_id}`}
                                  aria-pressed={isHidden}
                                  onClick={() => onToggleEntityHidden("face", face.face_id)}
                                >
                                  <CadIcon name={isHidden ? "eyeOff" : "eye"} size={12} />
                                </button>
                                <button
                                  type="button"
                                  className={`dp-icon-btn${isTranslucent ? " is-active" : ""}`}
                                  title={isTranslucent ? "恢复不透明" : "设为半透明"}
                                  aria-label={`切换 ${face.face_id} 半透明`}
                                  aria-pressed={isTranslucent}
                                  onClick={() => onToggleEntityTranslucent("face", face.face_id)}
                                >
                                  <CadIcon name="translucent" size={12} />
                                </button>
                                <button
                                  type="button"
                                  className={`dp-icon-btn${isIsolated ? " is-active" : ""}`}
                                  title={isIsolated ? "退出孤立" : "孤立此面"}
                                  aria-label={`孤立 ${face.face_id}`}
                                  aria-pressed={isIsolated}
                                  onClick={() => onIsolateEntity(face.face_id)}
                                >
                                  <CadIcon name="isolate" size={12} />
                                </button>
                              </span>
                            )}
                          </li>
                        );
                      }))}
              </ul>}
              {pageControls("faces", facePage)}
            </details>
            <details open={edgesExpanded} onToggle={(event) => setEdgesExpanded(event.currentTarget.open)}>
              <summary>边 ({totalEdgeCount})</summary>
              {modelBrowserOpen && edgesExpanded && <ul className="model-items">
                {(usesLazyEdges && compactScene
                  ? sliceCompactSceneEdgeItems(compactScene, edgePage * pageSize, (edgePage + 1) * pageSize).map((item) => (
                      <li key={item.key}>
                        <button
                          type="button"
                          aria-pressed={selectedTarget?.kind === "edge" && selectedTarget.edge.edge_id === item.id}
                          onClick={() => {
                            const edge = materializeCompactSceneEdge(compactScene, item.instanceIndex, item.slotId);
                            if (edge) onSelectTarget({ kind: "edge", edge });
                          }}
                        >
                          {item.id}
                        </button>
                      </li>
                    ))
                  : hasLazySceneMeshGetter(sceneMesh, "edges")
                    ? null
                    : sceneMesh.edges.slice(edgePage * pageSize, (edgePage + 1) * pageSize).map((edge) => (
                        <li key={edge.edge_id}>
                          <button
                            type="button"
                            aria-pressed={selectedTarget?.kind === "edge" && selectedTarget.edge.edge_id === edge.edge_id}
                            onClick={() => onSelectTarget({ kind: "edge", edge })}
                          >
                            {edge.edge_id}
                          </button>
                        </li>
                      )))}
              </ul>}
              {pageControls("edges", edgePage)}
            </details>
          </section>
          );
          if (!featureTree.graphIr) {
            return browserSection;
          }
          return (
            <details
              className="model-browser-details"
              open={topologyOpen}
              onToggle={(event) => setTopologyOpen(event.currentTarget.open)}
            >
              <summary className="tree-section-summary">
                <CadIcon name="layers" size={12} />
                <span>拓扑面与边</span>
                <span
                  className="mini-badge"
                  title={browserTopoBadge.source === "kernel" ? "内核面数 / 边数" : "预览网格面数 / 边数（暂无内核计数）"}
                >
                  {browserTopoBadge.faces}F / {browserTopoBadge.edges}E
                </span>
              </summary>
              {topologyOpen ? browserSection : null}
            </details>
          );
        })()}
      </WorkbenchTabPanel>

      <WorkbenchTabPanel prefix="left" id="assembly" active={shownTab === "assembly"} className="workbench-side-tabpanel">
        {shownTab === "assembly" ? (
          <div className="panel-stack">
            {/* Local scene Assembly BOM unified into Left Assembly Navigator (no duplicate right tab) */}
            {components && components.length > 0 && (
              <section className="card" aria-label="装配体 BOM 清单">
                <div className="card-header">
                  <h2 className="card-title">
                    装配体 BOM ({components.length})
                  </h2>
                  {selectedComponentId && onSelectComponent && (
                    <button type="button" className="pill-btn" onClick={() => onSelectComponent(null)}>
                      全部显示
                    </button>
                  )}
                </div>
                <BomList
                  components={components}
                  selectedId={selectedComponentId}
                  revealVersion={selectionRevealVersion}
                  renderRow={(comp, index, windowed, selectedBomRow) => {
                    const override = displayState?.componentOverrides[comp.component_id];
                    const isHidden = Boolean(override?.hidden);
                    const isTranslucent = (override?.opacity ?? 1) < 0.99;
                    const isIsolated = Boolean(displayState?.isolatedIds?.includes(comp.component_id));
                    const isSelected = selectedComponentId === comp.component_id;
                    return (
                      <li
                        key={comp.component_id}
                        ref={!windowed && isSelected ? selectedBomRow : undefined}
                        style={windowed ? { flex: `0 0 ${BOM_ROW_HEIGHT}px` } : undefined}
                        aria-posinset={windowed ? index + 1 : undefined}
                        aria-setsize={windowed ? components.length : undefined}
                        className={`display-pane-row${isHidden ? " is-hidden" : ""}${isIsolated ? " is-isolated" : ""}`}
                      >
                        <button
                          type="button"
                          className="display-pane-name"
                          aria-pressed={isSelected}
                          onClick={() => onSelectComponent?.(isSelected ? null : comp.component_id)}
                        >
                          {comp.instance_name || comp.part_name || comp.component_id}
                        </button>
                        {onToggleEntityHidden && onToggleEntityTranslucent && onIsolateEntity && (
                          <span className="display-pane-actions" role="group" aria-label={`${comp.component_id} 显示控制`}>
                            <button
                              type="button"
                              className={`dp-icon-btn${isHidden ? " is-active" : ""}`}
                              title={isHidden ? "显示组件" : "隐藏组件"}
                              onClick={() => onToggleEntityHidden("component", comp.component_id)}
                            >
                              <CadIcon name={isHidden ? "eyeOff" : "eye"} size={12} />
                            </button>
                            <button
                              type="button"
                              className={`dp-icon-btn${isTranslucent ? " is-active" : ""}`}
                              title={isTranslucent ? "恢复不透明" : "半透明"}
                              onClick={() => onToggleEntityTranslucent("component", comp.component_id)}
                            >
                              <CadIcon name="translucent" size={12} />
                            </button>
                            <button
                              type="button"
                              className={`dp-icon-btn${isIsolated ? " is-active" : ""}`}
                              title={isIsolated ? "退出孤立" : "孤立此组件"}
                              onClick={() => onIsolateEntity(comp.component_id)}
                            >
                              <CadIcon name="isolate" size={12} />
                            </button>
                          </span>
                        )}
                      </li>
                    );
                  }}
                />
              </section>
            )}

            {mountedAssemblySession ? (
              <>
                {assemblyTree.assemblyNotice ? <p role="status">{assemblyTree.assemblyNotice}</p> : null}
                {assemblyTree.assemblyTraceId ? <TraceIdChip traceId={assemblyTree.assemblyTraceId} /> : null}
                <VirtualAssemblyTreePanel
                  transport={mountedAssemblySession.transport}
                  sessionId={mountedAssemblySession.sessionId}
                  selectedInstanceId={selectedComponentId}
                  selectionRevealVersion={selectionRevealVersion}
                  onSelectInstance={assemblyTree.onSelectAssemblyInstance}
                  onDigestReady={assemblyTree.onAssemblyDigestReady}
                  onPrototypeChunksChange={assemblyTree.onPrototypeChunksChange}
                  hlodLevel={assemblyTree.assemblyHlodLevel}
                  onSelectHlodLevel={assemblyTree.onSelectAssemblyHlodLevel}
                />
              </>
            ) : (
              <section className="card" aria-label="装配树">
                <h2 className="card-title">大型装配会话树</h2>
                <p className="muted-text">{assemblyTreeEmptyMessage()}</p>
              </section>
            )}
          </div>
        ) : null}
      </WorkbenchTabPanel>

      <WorkbenchTabPanel prefix="left" id="checks" active={shownTab === "checks"} className="workbench-side-tabpanel">
        <WorkbenchTabs
          prefix="left-checks-sub"
          label="诊断与契约视图"
          tabs={checksSubTabs}
          active={checksSubTab}
          onSelect={setChecksSubTab}
          className="panel-subtabs"
          tabClassName={(_tab, active) => `panel-subtab${active ? " is-active" : ""}`}
          renderTab={(tab) => (
            <>
              <span>{tab.label}</span>
              {tab.badge !== undefined && tab.badge !== 0 && (
                <span className={`panel-subtab-badge${tab.isError ? " is-error" : ""}`}>
                  {tab.badge}
                </span>
              )}
            </>
          )}
        />

        <WorkbenchTabPanel
          prefix="left-checks-sub"
          id="diagnostics"
          active={checksSubTab === "diagnostics"}
          className="panel-subtabpanel"
        >
          <section className="card diagnostics-card">
            <div className="card-header">
              <h2 className="card-title">诊断 ({diagnosticsReport.diagnostics.length})</h2>
              {traceId && diagnosticsReport.status === "error" ? <TraceIdChip traceId={traceId} /> : null}
              <div className="pill-group" role="group" aria-label="诊断级别筛选">
                {(
                  [
                    { id: "all", label: "全部" },
                    { id: "error", label: "错误" },
                    { id: "warning", label: "警告" },
                    { id: "info", label: "信息" },
                  ] as const
                ).map((level) => (
                  <button
                    key={level.id}
                    type="button"
                    className={`pill-btn ${severityFilter === level.id ? "active" : ""}`}
                    onClick={() => setSeverityFilter(level.id)}
                  >
                    {level.label}
                  </button>
                ))}
              </div>
            </div>
            {renderDiagnosticList(filteredDiagnostics)}
            {filteredLspDiagnostics.length > 0 && (
              <section aria-label="源码诊断 (LSP)">
                <h3 className="card-title">源码诊断 (LSP)</h3>
                {renderDiagnosticList(filteredLspDiagnostics)}
              </section>
            )}
          </section>
        </WorkbenchTabPanel>

        <WorkbenchTabPanel
          prefix="left-checks-sub"
          id="contract"
          active={checksSubTab === "contract"}
          className="panel-subtabpanel"
        >
          <section className="card contract-card">
            <h2 className="card-title">设计契约</h2>
            {contract ? (
              <>
                <div className="contract-summary">
                  {verificationReport.summary ?? contract.summary ?? contract.part_name}
                </div>
                <p className="workbench-panel-empty">验证状态 {verificationReport.overall_status}</p>
                <dl className="contract-grid">
                  <div>
                    <dt>零件</dt>
                    <dd>{contract.part_name}</dd>
                  </div>
                  <div>
                    <dt>材料</dt>
                    <dd>
                      {typeof contract.material === "string"
                        ? contract.material
                        : contract.material.name}
                    </dd>
                  </div>
                  <div>
                    <dt>制造工艺</dt>
                    <dd>{contract.manufacturing_method}</dd>
                  </div>
                  <div>
                    <dt>Keep-In 包络</dt>
                    <dd>
                      [{contract.keep_in_bbox_mm.min.join(", ")}] .. [
                      {contract.keep_in_bbox_mm.max.join(", ")}]{" "}
                      {typeof contract.units === "string"
                        ? contract.units
                        : contract.units.length}
                    </dd>
                  </div>
                  <div>
                    <dt>配合接口</dt>
                    <dd>
                      {contract.interfaces
                        .map((item) => item.tolerance ?? item.interface_id)
                        .join(" · ") || "无"}
                    </dd>
                  </div>
                </dl>
                <ValidationPanel
                  report={verificationReport}
                  graph={featureTree.graphIr}
                  onJump={featureTree.onJumpToViolation}
                />
              </>
            ) : (
              <>
                <div className="contract-summary">暂未设置设计要求</div>
                <ValidationPanel
                  report={verificationReport}
                  graph={featureTree.graphIr}
                  onJump={featureTree.onJumpToViolation}
                />
              </>
            )}
          </section>
        </WorkbenchTabPanel>
      </WorkbenchTabPanel>

      <WorkbenchTabPanel prefix="left" id="source" active={shownTab === "source"} className="workbench-side-tabpanel">
      {shownTab === "source" && <section className="card editor-card">
        <h2 className="card-title" title={highlightLabel ?? undefined}>
          KCL 源码{highlightedSpan && ` · 第 ${highlightedSpan.start_line} 行`}
        </h2>
        <div className="card-header">
          <div className="pill-group">
            <button
              type="button"
              className={`pill-btn ${showLspDrawer ? "active" : ""}`}
              onClick={() => setShowLspDrawer((prev) => !prev)}
            >
              LSP 补全
            </button>
            <button
              type="button"
              className={`pill-btn ${editMode === "highlighted" ? "active" : ""}`}
              onClick={() => setEditMode("highlighted")}
            >
              高亮
            </button>
            <button
              type="button"
              className={`pill-btn ${editMode === "raw" ? "active" : ""}`}
              onClick={() => setEditMode("raw")}
            >
              直接编辑
            </button>
            {onImportKcl && (
              <button type="button" className="pill-btn" title="导入本地 .kcl 建模脚本" onClick={onImportKcl}>
                导入 .kcl
              </button>
            )}
            {onExportKcl && (
              <button type="button" className="pill-btn" title="导出当前 .kcl 建模脚本" onClick={onExportKcl}>
                导出 .kcl
              </button>
            )}
          </div>
        </div>

        {(showLspDrawer || activeHover || lspDiagnostics.length > 0) && (
          <div className="lsp-card">
            {lspDiagnostics.length > 0 && (
              <details>
                <summary>源码诊断 (LSP) · {lspDiagnostics.length}</summary>
                {renderDiagnosticList(lspDiagnostics)}
              </details>
            )}
            {activeHover && (
              <div className="lsp-hover-box">
                <div className="lsp-hover-title">
                  <strong>{activeHover.symbol}</strong>
                  <span className="badge badge-accent">{activeHover.dimension_type}</span>
                </div>
                <div className="lsp-hover-summary">{activeHover.summary}</div>
              </div>
            )}
            {showLspDrawer && (
              <div className="lsp-completion-row" aria-busy={!lspResult}>
                {lspResult?.completions.slice(0, 8).map((item) => (
                  <button
                    key={`${item.kind}-${item.label}`}
                    type="button"
                    className="topo-chip"
                    title={item.detail}
                    onClick={() => handleInsertCompletion(item)}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
            )}
          </div>
        )}

        <div role={editMode === "highlighted" ? "region" : undefined}
          aria-label={editMode === "highlighted" ? "CAD-DSL 语法高亮视图" : undefined}>
          {editMode === "raw" ? editorFallback : (
            <Suspense fallback={editorFallback}>
              {typeof window === "undefined" || typeof document === "undefined" ? editorFallback : (
                <KclMonacoEditor
                  {...editorProps}
                  cursor={cursorPos}
                  ariaLabel="CAD-DSL 语法高亮源码编辑器"
                  analyzeLsp={analyzeLsp}
                  diagnostics={lspDiagnostics}
                  highlightedSpan={highlightedSpan}
                  fallback={editorFallback}
                />
              )}
            </Suspense>
          )}
        </div>
      </section>}
      </WorkbenchTabPanel>
    </div>
  );
});
