import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AssemblyTreeMountProvider, FeatureTreeMountProvider } from "./components/LeftPanel.tsx";
import { WorkbenchLayout } from "./components/WorkbenchLayout.tsx";
import {
  createInitialNotificationState,
  pushNotification,
} from "./core/notifications/notificationStore.ts";
import { EngineeringSessionProvider, useEngineeringSession } from "./hooks/useEngineeringSession.ts";
import {
  applyAicadGraphPatch,
  emitAicadKcl,
  initAicadProject,
  ProjectClientError,
  type ProjectClientOptions,
} from "./sync/projectClient.ts";
import {
  CadSessionTransportError,
  createSessionTransport,
  type HlodLevel,
  type PrototypeChunkMap,
  type PrototypeHlodChunkIds,
  type RoiInterfaceDigest,
  type VirtualTreeNode,
} from "./sync/cadSessionTransport.ts";
import { HlodChunkStreamer, selectHlodLevelForDistance, type HlodPrefetchCandidate } from "./sync/hlodStreamer.ts";
import { createWorkbenchBackend, type ExportKind, type WorkbenchBackend } from "./sync/workbenchBackend.ts";
import {
  DesktopOpenConfirmContext,
  RegisterStudioExtendedExportContext,
  StudioExtendedExportContext,
  type DesktopOpenDecision,
} from "./hooks/useWorkbenchDocument.ts";
import { ConfirmDialog } from "./ui/chrome/StudioOverlays.tsx";
import type { CacheStatus, GraphPatch, ParameterDef } from "./types/graphIr.ts";
import type { SceneMeshPayload } from "./types/scene.ts";
import { createProgressiveViewportController, hlodChunkToSceneMesh } from "./utils/hlodViewportBridge.ts";

/** Remote bridge succeeded, or the dev server was unreachable and the in-memory graph stays usable. */
export interface RemoteProjectActionResult {
  readonly mode: "remote" | "local_fallback";
  readonly accepted: boolean;
  readonly projectPath: string | null;
  readonly notice: string;
  readonly kcl: string | null;
  /** Present when the project bridge generated or echoed a trace id. */
  readonly traceId?: string;
}

/** Read a 16- or 32-character hex trace id from a project or session result. */
export function actionTraceId(value: unknown): string | undefined {
  if (!value || typeof value !== "object") return undefined;
  const id = (value as { traceId?: unknown }).traceId;
  if (typeof id !== "string") return undefined;
  const trimmed = id.trim().toLowerCase();
  return /^[0-9a-f]{16}$|^[0-9a-f]{32}$/.test(trimmed) ? trimmed : undefined;
}

/** Status 0 is the project client's "fetch never reached the dev server" signal. */
export function isOfflineProjectError(error: unknown): boolean {
  return error instanceof ProjectClientError && error.status === 0;
}

/**
 * Keep a path the dev server will accept on the next call.
 * Init and apply-patch often report an absolute location, which the bridge rejects.
 */
export function retainWorkspaceRelativePath(reported: string, fallback: string): string {
  const usable = reported.trim();
  const drive = /^[A-Za-z]:/.test(usable);
  const escapes = usable.split(/[\\/]/).includes("..");
  if (usable && !usable.includes("\0") && !usable.startsWith("/") && !usable.startsWith("\\") && !drive && !escapes) {
    return usable;
  }
  return fallback;
}

export interface RemoteProjectClientOptions extends ProjectClientOptions {
  readonly backend?: WorkbenchBackend;
}

/**
 * Create a workspace `.aicad` project.
 * When the dev server is offline, keep the relative directory so later syncs can retry.
 */
export async function initRemoteProjectWithFallback(
  relativeDir: string,
  name: string,
  options?: RemoteProjectClientOptions,
): Promise<RemoteProjectActionResult> {
  const relative = relativeDir.trim();
  const projectName = name.trim();
  if (!relative || !projectName) {
    return {
      mode: "local_fallback",
      accepted: false,
      projectPath: null,
      notice: "请填写工程目录和名称。",
      kcl: null,
    };
  }
  try {
    let rawPath: string;
    let createdName: string;
    let traceId: string | undefined;
    if (options?.backend?.initAicadProject) {
      const created = await options.backend.initAicadProject({ relativeDir: relative, name: projectName });
      rawPath = created.projectPath;
      createdName = created.projectName;
      traceId = actionTraceId(created);
    } else {
      const created = await initAicadProject(relative, projectName, options);
      rawPath = created.path;
      createdName = created.project_name;
      traceId = actionTraceId(created);
    }
    const projectPath = retainWorkspaceRelativePath(rawPath, relative);
    const located = projectPath === rawPath ? "" : "（" + rawPath + "）";
    return {
      mode: "remote",
      accepted: true,
      projectPath,
      notice: "已初始化远程工程 " + createdName + located,
      kcl: null,
      ...(traceId ? { traceId } : {}),
    };
  } catch (error) {
    const traceId = actionTraceId(error);
    const offline =
      isOfflineProjectError(error) ||
      (error instanceof Error && (error.name === "WorkbenchUnavailableError" || error.name === "TypeError"));
    if (offline) {
      return {
        mode: "local_fallback",
        accepted: true,
        projectPath: relative,
        notice: "开发服务未连接，工程保留在本地，特征图仍可编辑。",
        kcl: null,
        ...(traceId ? { traceId } : {}),
      };
    }
    const message = error instanceof Error ? error.message : String(error);
    return {
      mode: "local_fallback",
      accepted: false,
      projectPath: null,
      notice: "远程初始化失败：" + message,
      kcl: null,
      ...(traceId ? { traceId } : {}),
    };
  }
}

/**
 * Write one graph patch to the `.aicad` project and export KCL.
 * A dead dev server leaves the patch in the local feature graph.
 */
export async function syncRemotePatchWithFallback(
  relativePath: string,
  patch: GraphPatch,
  options?: RemoteProjectClientOptions,
): Promise<RemoteProjectActionResult> {
  const relative = relativePath.trim();
  if (!relative) {
    return {
      mode: "local_fallback",
      accepted: true,
      projectPath: null,
      notice: "尚未初始化 .aicad 工程，补丁只写在本地特征图。",
      kcl: null,
    };
  }
  let rawPatchedPath: string;
  let patchId: string;
  let patchTraceId: string | undefined;
  try {
    if (options?.backend?.applyAicadPatch) {
      const patched = await options.backend.applyAicadPatch({ projectPath: relative, patch });
      rawPatchedPath = patched.projectPath;
      patchId = patched.patchId;
      patchTraceId = actionTraceId(patched);
    } else {
      const patched = await applyAicadGraphPatch(relative, patch, options);
      rawPatchedPath = patched.path;
      patchId = patched.patch_id;
      patchTraceId = actionTraceId(patched);
    }
  } catch (error) {
    const traceId = actionTraceId(error);
    const offline =
      isOfflineProjectError(error) ||
      (error instanceof Error && (error.name === "WorkbenchUnavailableError" || error.name === "TypeError"));
    if (offline) {
      return {
        mode: "local_fallback",
        accepted: true,
        projectPath: relative,
        notice: "开发服务未连接，补丁只写在本地特征图。",
        kcl: null,
        ...(traceId ? { traceId } : {}),
      };
    }
    const message = error instanceof Error ? error.message : String(error);
    return {
      mode: "local_fallback",
      accepted: false,
      projectPath: null,
      notice: "远程同步失败：" + message,
      kcl: null,
      ...(traceId ? { traceId } : {}),
    };
  }

  const projectPath = retainWorkspaceRelativePath(rawPatchedPath, relative);
  try {
    const emitted = options?.backend?.emitAicadKcl
      ? await options.backend.emitAicadKcl({ projectPath })
      : await emitAicadKcl(projectPath, options);
    const traceId = actionTraceId(emitted) ?? patchTraceId;
    return {
      mode: "remote",
      accepted: true,
      projectPath,
      notice: "已同步补丁 " + patchId + "，已导出 KCL",
      kcl: emitted.kcl,
      ...(traceId ? { traceId } : {}),
    };
  } catch (error) {
    const offline =
      isOfflineProjectError(error) ||
      (error instanceof Error && (error.name === "WorkbenchUnavailableError" || error.name === "TypeError"));
    const message = error instanceof Error ? error.message : String(error);
    const traceId = actionTraceId(error) ?? patchTraceId;
    return {
      mode: "remote",
      accepted: true,
      projectPath,
      notice: offline
        ? "已同步补丁 " + patchId + "，导出 KCL 时开发服务断开。"
        : "已同步补丁 " + patchId + "，KCL 尚未导出：" + message,
      kcl: null,
      ...(traceId ? { traceId } : {}),
    };
  }
}

export const defaultBackend = createWorkbenchBackend();

export function getDefaultWorkbenchBackend(): WorkbenchBackend {
  return defaultBackend;
}

/**
 * Choose the host session for the virtual assembly tree.
 * A `.cadpack` path identifies the selected pack, and an `.aicad` stem identifies its companion pack.
 * A connected workbench with no usable path uses the demo session.
 */
export function resolveAssemblySessionId(
  activeProjectPath: string | null | undefined,
  connected = false,
): string | null {
  const raw = typeof activeProjectPath === "string" ? activeProjectPath : "";
  if (raw.toLowerCase().endsWith(".cadpack")) {
    const relative = raw.replaceAll("\\", "/").replace(/^(?:\.\/|\/)+/, "");
    if (relative.length <= 256
      && !/[<>:"|?*#\p{Cc}]/u.test(relative)
      && relative.split("/").every((part) => part !== "" && !/[. ]$/.test(part))) {
      return relative;
    }
  } else if (raw) {
    const base = raw.trim().split(/[\\/]/).pop() ?? "";
    const stem = base.replace(/\.aicad$/i, "");
    const usable = stem !== base
      && stem.length > 0
      && stem.length <= 256
      && stem !== "."
      && stem !== ".."
      && !stem.includes("..")
      && !/[\u0000-\u001f\u007f/\\?#]/.test(stem);
    if (usable) return stem;
  }
  if (connected) return "demo";
  return null;
}

export function formatAssemblyInstanceNotice(node: VirtualTreeNode): string {
  const name = node.name.trim();
  if (name) return "已选择装配实例 " + name;
  const part = node.part_number.trim();
  if (part) return "已选择装配实例 " + part;
  return "已选择装配实例 #" + String(node.instance_id);
}

export function resolvePrototypeChunkIds(
  prototypeChunks: PrototypeChunkMap,
  prototypeId: number,
): PrototypeHlodChunkIds | null {
  const entry = prototypeChunks[prototypeId];
  if (!entry) return null;
  if (entry.hlod0 === undefined && entry.hlod1 === undefined && entry.hlod2 === undefined) {
    return null;
  }
  return entry;
}

export function prefetchCandidatesForPrototype(
  node: VirtualTreeNode,
  chunkIdsByLevel: PrototypeHlodChunkIds,
  cameraDistanceMm: number,
): HlodPrefetchCandidate[] {
  const { bbox_min_mm: min, bbox_max_mm: max } = node;
  const bboxDiagMm = Math.hypot(max[0] - min[0], max[1] - min[1], max[2] - min[2]);
  const targetLevel = selectHlodLevelForDistance(cameraDistanceMm, bboxDiagMm);
  // The progressive request already fetches the coarse and target levels.
  return (["hlod0", "hlod1"] as const)
    .filter((level) => level !== targetLevel && chunkIdsByLevel[level] !== undefined)
    .map((level) => ({ chunkId: chunkIdsByLevel[level]!, distanceMm: cameraDistanceMm }));
}

export interface AssemblyDigestNotice {
  readonly title: string;
  readonly detail: string;
}

export function formatAssemblyDigestNotice(componentCount: number): AssemblyDigestNotice {
  const count = Number.isFinite(componentCount) && componentCount > 0
    ? Math.trunc(componentCount)
    : 0;
  return {
    title: "装配接口摘要已就绪",
    detail: String(count) + " 个组件",
  };
}

function noticeLine(title: string, detail?: string): string {
  return detail ? `${title}：${detail}` : title;
}

export function App({ backend = defaultBackend }: { readonly backend?: WorkbenchBackend }) {
  return (
    <EngineeringSessionProvider>
      <StudioDocumentLifecycle backend={backend} />
    </EngineeringSessionProvider>
  );
}

function StudioDocumentLifecycle({ backend }: { readonly backend: WorkbenchBackend }) {
  const [openPrompt, setOpenPrompt] = useState<{ fileName: string; discard: boolean } | null>(null);
  const pendingDecision = useRef<((decision: DesktopOpenDecision) => void) | null>(null);
  const finish = useCallback((decision: DesktopOpenDecision) => {
    pendingDecision.current?.(decision);
    pendingDecision.current = null;
    setOpenPrompt(null);
  }, []);
  const confirm = useCallback((fileName: string) => new Promise<DesktopOpenDecision>((resolve) => {
    pendingDecision.current?.("cancel");
    pendingDecision.current = resolve;
    setOpenPrompt({ fileName, discard: false });
  }), []);
  useEffect(() => () => {
    pendingDecision.current?.("cancel");
    pendingDecision.current = null;
  }, []);
  const exportHandler = useRef<((kind: ExportKind) => void) | null>(null);
  const registerExport = useCallback((handler: (kind: ExportKind) => void) => {
    exportHandler.current = handler;
    return () => { if (exportHandler.current === handler) exportHandler.current = null; };
  }, []);
  const exportModel = useCallback((kind: ExportKind) => exportHandler.current?.(kind), []);
  const discard = openPrompt?.discard ?? false;

  return (
    <DesktopOpenConfirmContext.Provider value={confirm}>
      <RegisterStudioExtendedExportContext.Provider value={registerExport}>
        <StudioExtendedExportContext.Provider value={exportModel}>
          <WorkbenchApp backend={backend} />
        </StudioExtendedExportContext.Provider>
      </RegisterStudioExtendedExportContext.Provider>
      <ConfirmDialog
        key={discard ? "discard" : "save"}
        open={openPrompt !== null}
        title={discard ? "放弃未保存的更改？" : "打开另一个工程"}
        description={discard
          ? `放弃当前更改并打开 ${openPrompt?.fileName ?? "工程"}？此操作不能撤销。`
          : `当前文档有未保存的更改。打开 ${openPrompt?.fileName ?? "工程"} 前是否保存？`}
        confirmLabel={discard ? "放弃更改并打开" : "保存并打开"}
        cancelLabel={discard ? "取消打开" : "不保存…"}
        onConfirm={() => finish(discard ? "discard" : "save")}
        onCancel={() => {
          if (discard) finish("cancel");
          else setOpenPrompt((prompt) => prompt && { ...prompt, discard: true });
        }}
      />
    </DesktopOpenConfirmContext.Provider>
  );
}

function WorkbenchApp({ backend }: { readonly backend: WorkbenchBackend }) {
  const {
    graphIr,
    revision,
    activeProjectPath,
    savedSequence,
    setActiveProjectPath,
    selectedNodeId,
    selectedTopoRefs,
    applySemanticCommands,
    dispatchSemanticCommand,
  } = useEngineeringSession();
  const graphCacheStatus: CacheStatus = revision === 0 ? "fresh_exact_match" : "graph_modified";
  // Toasts stay in WorkbenchLayout. This log is the feature-tree notice source.
  const [notifications, setNotifications] = useState(createInitialNotificationState);
  const latestFeatureNotice = notifications.logs.find((item) => item.source === "特征图");
  const patchNotice = latestFeatureNotice === undefined
    ? undefined
    : noticeLine(latestFeatureNotice.title, latestFeatureNotice.detail);
  const patchTraceId = latestFeatureNotice?.traceId;
  const latestAssemblyNotice = notifications.logs.find((item) => item.source === "装配树");
  const assemblyNotice = latestAssemblyNotice === undefined
    ? undefined
    : noticeLine(latestAssemblyNotice.title, latestAssemblyNotice.detail);
  const assemblyTraceId = latestAssemblyNotice?.traceId;

  const sessionTransport = useMemo(() => createSessionTransport(), []);
  const [mountedCadpackPath, setMountedCadpackPath] = useState<string | null>(null);
  useEffect(() => {
    setMountedCadpackPath(null);
  }, [activeProjectPath]);
  const assemblySessionId = useMemo(
    () => resolveAssemblySessionId(mountedCadpackPath ?? activeProjectPath, true),
    [activeProjectPath, mountedCadpackPath],
  );

  const [assemblyPreview, setAssemblyPreview] = useState<{
    scene: SceneMeshPayload; level: HlodLevel; sessionId: string;
  } | null>(null);
  const assemblyFocus = useRef<{ node: VirtualTreeNode; sessionId: string; level?: HlodLevel } | null>(null);
  const prototypeChunksRef = useRef<PrototypeChunkMap>({});
  const [requestedAssemblyLevel, setRequestedAssemblyLevel] = useState<HlodLevel>();
  useEffect(() => {
    assemblyFocus.current = null;
    prototypeChunksRef.current = {};
    setAssemblyPreview(null);
    setRequestedAssemblyLevel(undefined);
  }, [assemblySessionId]);

  const onPrototypeChunksChange = useCallback((chunks: PrototypeChunkMap) => {
    prototypeChunksRef.current = { ...prototypeChunksRef.current, ...chunks };
  }, []);

  const logNotice = useCallback((
    level: "info" | "error",
    title: string,
    detail?: string,
    source = "特征图",
    traceId?: string,
  ) => {
    setNotifications((current) => pushNotification(current, {
      level,
      title,
      detail,
      source,
      showToast: false,
      ...(traceId ? { traceId } : {}),
    }).state);
  }, []);

  const hlodStreamer = useMemo(() => new HlodChunkStreamer({ transport: sessionTransport }), [sessionTransport]);
  const progressiveController = useMemo(() => createProgressiveViewportController({
    streamer: hlodStreamer,
    onSceneReady(scene, level) {
      const current = assemblyFocus.current;
      if (!current || current.sessionId !== assemblySessionId || current.level) return;
      setAssemblyPreview({ scene, level, sessionId: current.sessionId });
      if (level !== "hlod2") logNotice("info", "装配预览已细化", level.toUpperCase(), "装配树");
    },
    onError(error) {
      const protoId = assemblyFocus.current?.node.prototype_id;
      const hasExplicitMapping = protoId !== undefined && prototypeChunksRef.current[String(protoId)] !== undefined;
      if (error instanceof CadSessionTransportError && (error.status === 0 || (error.status === 404 && !hasExplicitMapping))) return;
      logNotice("error", "装配预览加载失败", error instanceof Error ? error.message : String(error), "装配树", actionTraceId(error));
    },
  }), [assemblySessionId, hlodStreamer, logNotice]);

  const ensurePrototypeChunkIds = useCallback(async (
    sessionId: string,
    prototypeId: number,
  ): Promise<PrototypeHlodChunkIds> => {
    const existing = resolvePrototypeChunkIds(prototypeChunksRef.current, prototypeId);
    if (existing) return existing;
    const page = await sessionTransport.fetchTreeSlice(sessionId, 0, 1);
    if (page.prototype_chunks) {
      prototypeChunksRef.current = { ...prototypeChunksRef.current, ...page.prototype_chunks };
    }
    const fetched = resolvePrototypeChunkIds(prototypeChunksRef.current, prototypeId);
    if (!fetched) {
      throw new Error(`Prototype ${prototypeId} 缺少 HLOD chunk 映射`);
    }
    return fetched;
  }, [sessionTransport]);

  const onSelectAssemblyInstance = useCallback((node: VirtualTreeNode) => {
    logNotice("info", formatAssemblyInstanceNotice(node), undefined, "装配树");
    if (!assemblySessionId) return;
    const request = { node, sessionId: assemblySessionId };
    assemblyFocus.current = request;
    setRequestedAssemblyLevel(undefined);
    const cameraDistanceMm = 120;
    void ensurePrototypeChunkIds(assemblySessionId, node.prototype_id).then((chunkIdsByLevel) => {
      if (assemblyFocus.current !== request) return;
      return progressiveController.focusInstance({
        sessionId: request.sessionId,
        node,
        chunkIdsByLevel,
        cameraDistanceMm,
        prefetchCandidates: prefetchCandidatesForPrototype(node, chunkIdsByLevel, cameraDistanceMm),
      });
    }).catch((error: unknown) => {
      if (assemblyFocus.current !== request) return;
      if (error instanceof CadSessionTransportError && (error.status === 0 || error.status === 404)) return;
      if (error instanceof Error && error.message.includes("缺少 HLOD chunk 映射")) {
        logNotice("error", "装配预览加载失败", error.message, "装配树", actionTraceId(error));
      }
      /* Other progressive request errors are handled by progressiveController.onError. */
    });
  }, [assemblySessionId, ensurePrototypeChunkIds, logNotice, progressiveController]);

  const onSelectAssemblyHlodLevel = useCallback((level: HlodLevel) => {
    const current = assemblyFocus.current;
    if (!current || current.sessionId !== assemblySessionId) return;
    const request = { ...current, level };
    assemblyFocus.current = request;
    setRequestedAssemblyLevel(level);
    void ensurePrototypeChunkIds(request.sessionId, request.node.prototype_id).then((chunkIdsByLevel) => {
      const chunkId = chunkIdsByLevel[level];
      if (chunkId === undefined) {
        throw new Error(`Prototype ${request.node.prototype_id} 缺少 ${level.toUpperCase()} chunk 映射`);
      }
      return hlodStreamer.loadChunk(request.sessionId, chunkId, undefined, {
        expectedPrototypeId: request.node.prototype_id,
        expectedLevel: level,
      });
    }).then((chunk) => {
      if (assemblyFocus.current !== request) return;
      setAssemblyPreview({ scene: hlodChunkToSceneMesh(chunk, { node: request.node }), level: chunk.level, sessionId: request.sessionId });
    }).catch((error: unknown) => {
      if (assemblyFocus.current !== request) return;
      setRequestedAssemblyLevel(undefined);
      logNotice("error", "装配预览加载失败", error instanceof Error ? error.message : String(error), "装配树", actionTraceId(error));
    });
  }, [assemblySessionId, ensurePrototypeChunkIds, hlodStreamer, logNotice]);

  const onAssemblyDigestReady = useCallback((digest: RoiInterfaceDigest) => {
    const notice = formatAssemblyDigestNotice(digest.component_count);
    logNotice("info", notice.title, notice.detail, "装配树");
  }, [logNotice]);

  const [pendingState, setPendingState] = useState<{
    readonly projectPath: string;
    readonly patches: readonly GraphPatch[];
  } | null>(null);
  const pendingPatches = useMemo(
    () => (activeProjectPath && pendingState?.projectPath === activeProjectPath ? pendingState.patches : []),
    [activeProjectPath, pendingState],
  );
  const pendingGraphPatch = pendingPatches.length > 0 ? pendingPatches[pendingPatches.length - 1] : null;

  useEffect(() => {
    setPendingState(null);
  }, [activeProjectPath, savedSequence]);

  const queueGraphPatch = useCallback((patch: GraphPatch) => {
    if (!activeProjectPath) return;
    setPendingState((current) => {
      const existing = current?.projectPath === activeProjectPath ? current.patches : [];
      return { projectPath: activeProjectPath, patches: [...existing, patch] };
    });
  }, [activeProjectPath]);

  const onEmitGraphPatch = useCallback((patch: GraphPatch) => {
    try {
      applySemanticCommands([{ op: "apply_graph_patch", patch }], patch.description);
      queueGraphPatch(patch);
      logNotice("info", patchNoticeTitle(patch));
    } catch (err) {
      logNotice("error", "特征图补丁未应用", err instanceof Error ? err.message : String(err), "特征图", actionTraceId(err));
    }
  }, [applySemanticCommands, logNotice, queueGraphPatch]);

  const onSelectGraphNode = useCallback((nodeId: string, failedTopoRefs: readonly string[]) => {
    dispatchSemanticCommand({ op: "select", nodeId, topoRefs: failedTopoRefs, nodeIds: [nodeId] });
  }, [dispatchSemanticCommand]);

  const onRenameNode = useCallback((nodeId: string, name: string) => {
    try {
      dispatchSemanticCommand({ op: "rename_node", nodeId, name });
      queueGraphPatch({
        patch_id: `rename-node:${nodeId}`,
        description: `Rename ${nodeId}`,
        ops: [{ op: "update_node", value: { id: nodeId, name, inputs: null, kind: null } }],
      });
      logNotice("info", `已重命名 ${nodeId}`);
    } catch (err) {
      logNotice("error", "重命名失败", err instanceof Error ? err.message : String(err));
    }
  }, [dispatchSemanticCommand, logNotice, queueGraphPatch]);

  const onSetNodeSuppressed = useCallback((nodeId: string, suppressed: boolean) => {
    try {
      dispatchSemanticCommand({ op: "set_node_suppressed", nodeId, suppressed });
      queueGraphPatch({
        patch_id: `toggle-suppress:${nodeId}`,
        description: `${suppressed ? "Suppress" : "Unsuppress"} ${nodeId}`,
        ops: [{
          op: "set_node_state",
          value: { id: nodeId, state: { status: suppressed ? "suppressed" : "stale" } },
        }],
      });
      logNotice("info", suppressed ? `已抑制 ${nodeId}` : `已取消抑制 ${nodeId}，节点待重算`);
    } catch (err) {
      logNotice("error", "抑制状态未更新", err instanceof Error ? err.message : String(err));
    }
  }, [dispatchSemanticCommand, logNotice, queueGraphPatch]);

  const onUpsertParameter = useCallback((value: ParameterDef) => {
    try {
      dispatchSemanticCommand({ op: "upsert_parameter", value });
      queueGraphPatch({
        patch_id: `update-parameter:${value.name}`,
        description: `Update parameter ${value.name}`,
        ops: [{ op: "upsert_parameter", value }],
      });
      logNotice("info", `已更新参数 ${value.name}`);
    } catch (err) {
      logNotice("error", "参数未更新", err instanceof Error ? err.message : String(err));
    }
  }, [dispatchSemanticCommand, logNotice, queueGraphPatch]);

  const onJumpToViolation = useCallback((target: { readonly nodeId: string | null; readonly topoRef: string | null }) => {
    dispatchSemanticCommand({
      op: "select",
      nodeId: target.nodeId,
      nodeIds: target.nodeId ? [target.nodeId] : [],
      topoRefs: target.topoRef ? [target.topoRef] : [],
    });
  }, [dispatchSemanticCommand]);

  const onInitRemoteProject = useCallback((relativeDir: string, name: string) => {
    return initRemoteProjectWithFallback(relativeDir, name, { backend }).then((result) => {
      if (result.projectPath) setActiveProjectPath(result.projectPath);
      logNotice(result.accepted ? "info" : "error", result.notice, undefined, "特征图", result.traceId);
    });
  }, [backend, logNotice, setActiveProjectPath]);

  const onSyncRemotePatch = useCallback(async (patch: GraphPatch) => {
    const patchesToFlush = pendingPatches.includes(patch)
      ? pendingPatches
      : [...pendingPatches, patch];
    let latestPath: string | null = activeProjectPath;
    let latestKcl: string | null = null;
    let lastResult: RemoteProjectActionResult | null = null;
    const flushed = new Set<GraphPatch>();

    for (const item of patchesToFlush) {
      const result = await syncRemotePatchWithFallback(latestPath ?? "", item, { backend });
      lastResult = result;
      if (!result.accepted) break;
      if (result.projectPath) {
        latestPath = result.projectPath;
        setActiveProjectPath(result.projectPath);
      }
      if (result.kcl) latestKcl = result.kcl;
      if (result.mode === "remote") {
        flushed.add(item);
      } else {
        break;
      }
    }

    if (flushed.size > 0) {
      setPendingState((current) => {
        if (!current) return null;
        const remaining = current.patches.filter((item) => !flushed.has(item));
        return remaining.length > 0 ? { ...current, patches: remaining } : null;
      });
    }
    if (latestKcl) {
      dispatchSemanticCommand({ op: "sync_kcl_view", source: latestKcl, recordHistory: false }, "同步远端 KCL 视图");
    }
    if (lastResult) {
      logNotice(lastResult.accepted ? "info" : "error", lastResult.notice, undefined, "特征图", lastResult.traceId);
    }
  }, [activeProjectPath, backend, dispatchSemanticCommand, logNotice, pendingPatches, setActiveProjectPath]);

  const featureTree = useMemo(() => ({
    graphIr,
    graphCacheStatus,
    selectedGraphNodeId: selectedNodeId,
    highlightedTopoRefs: selectedTopoRefs,
    highlightedFailedTopoRefs: selectedTopoRefs,
    activeProjectPath,
    pendingGraphPatch,
    patchNotice,
    patchTraceId,
    onEmitGraphPatch,
    onSelectGraphNode,
    onRenameNode,
    onSetNodeSuppressed,
    onUpsertParameter,
    onJumpToViolation,
    onInitRemoteProject,
    onSyncRemotePatch,
  }), [
    activeProjectPath,
    graphCacheStatus,
    graphIr,
    onEmitGraphPatch,
    onInitRemoteProject,
    onJumpToViolation,
    onRenameNode,
    onSelectGraphNode,
    onSetNodeSuppressed,
    onSyncRemotePatch,
    onUpsertParameter,
    pendingGraphPatch,
    patchNotice,
    patchTraceId,
    selectedNodeId,
    selectedTopoRefs,
  ]);

  const activeAssemblyPreview = assemblyPreview?.sessionId === assemblySessionId ? assemblyPreview : null;
  const assemblyHlodLevel = requestedAssemblyLevel ?? activeAssemblyPreview?.level;
  const assemblyTree = useMemo(() => ({
    sessionTransport,
    assemblySessionId,
    onSelectAssemblyInstance,
    onSelectAssemblyHlodLevel,
    assemblyHlodLevel,
    assemblyPreview: activeAssemblyPreview,
    onAssemblyDigestReady,
    onPrototypeChunksChange,
    assemblyNotice,
    assemblyTraceId,
  }), [
    assemblyNotice,
    assemblyTraceId,
    assemblySessionId,
    assemblyHlodLevel,
    activeAssemblyPreview,
    onAssemblyDigestReady,
    onPrototypeChunksChange,
    onSelectAssemblyInstance,
    onSelectAssemblyHlodLevel,
    sessionTransport,
  ]);

  return (
    <FeatureTreeMountProvider value={featureTree}>
      <AssemblyTreeMountProvider value={assemblyTree}>
        <WorkbenchLayout
          backend={backend}
          activeProjectPath={activeProjectPath}
          mountedCadpackPath={mountedCadpackPath}
          onOpenCadpack={setMountedCadpackPath}
        />
      </AssemblyTreeMountProvider>
    </FeatureTreeMountProvider>
  );
}

function patchNoticeTitle(patch: GraphPatch): string {
  if (patch.ops.length === 1) {
    const op = patch.ops[0];
    if (op?.op === "set_node_state") {
      return op.value.state.status === "suppressed"
        ? `已抑制 ${op.value.id}`
        : `已取消抑制 ${op.value.id}，节点待重算`;
    }
    if (op?.op === "upsert_parameter") {
      return `已更新参数 ${op.value.name}`;
    }
  }
  return patch.description;
}

export default App;
