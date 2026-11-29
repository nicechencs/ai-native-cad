import { createContext, createElement, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from "react";
import {
  applySessionCommands,
  canRedoSession,
  canUndoSession,
  createEngineeringSession,
  dispatchSessionCommand,
  redoSession,
  undoSession,
  type EngineeringSessionStore,
  type SessionOplogEntry,
  type WorkbenchSessionCommand,
} from "../core/session/engineeringSession.ts";

export {
  ATTACHED_CONTRACT_SUMMARY,
  canRedoSession,
  canUndoSession,
  createEngineeringSession,
  createMechanicalSessionGraph,
  dispatchSessionCommand,
  emptyVerificationReport,
  holeRadiusCommand,
  holeRadiusParameterName,
  MAIN_BRANCH,
  NO_DESIGN_CONTRACT_SUMMARY,
  parameterFromDimension,
  projectParameterIntoKcl,
  redoSession,
  STALE_VERIFICATION_SUMMARY,
  undoSession,
  applySessionCommands,
} from "../core/session/engineeringSession.ts";
export type {
  ChangePreview,
  ChangePreviewInput,
  EngineeringSessionState,
  EngineeringSessionStore,
  FeatureDiff,
  ParameterDiff,
  SemanticCommand,
  SessionOplogEntry,
  WorkbenchSessionCommand,
} from "../core/session/engineeringSession.ts";

export function isModelMutationCommand(
  command: WorkbenchSessionCommand,
  previousKclSource?: string,
): boolean {
  switch (command.op) {
    case "select":
    case "set_verification_report":
      return false;
    case "apply_graph_patch":
      return command.patch.ops.length > 0;
    case "load_kcl_document":
      if (command.authoritative === false && command.recordHistory === false) {
        return previousKclSource !== undefined && command.source !== previousKclSource;
      }
      if (command.recordHistory === false && previousKclSource !== undefined && command.source === previousKclSource) {
        return false;
      }
      return true;
    case "upsert_parameter":
    case "remove_parameter":
    case "rename_node":
    case "reorder_feature":
    case "set_node_suppressed":
    case "sync_kcl_view":
    case "reset_document":
    case "commit_preview":
    case "open_preview":
    case "discard_preview":
    case "set_design_contract":
    case "set_active_branch":
      return true;
  }
}

export function shouldCancelExportsForCommit(
  previous: EngineeringSessionStore,
  next: EngineeringSessionStore,
  commands: readonly WorkbenchSessionCommand[],
): boolean {
  if (next.state.revision === previous.state.revision) return false;
  return commands.some((command) => isModelMutationCommand(command, previous.state.kclSource));
}

export function createExportCancelRegistry() {
  const cancellers = new Set<() => void>();
  return {
    registerExportCanceller(cancel: () => void): () => void {
      cancellers.add(cancel);
      return () => {
        cancellers.delete(cancel);
      };
    },
    cancelActiveExports(): void {
      for (const cancel of Array.from(cancellers)) {
        try {
          cancel();
        } catch {
          // Best-effort cancellation across mounted export surfaces.
        }
      }
    },
  };
}

export interface EngineeringSessionApi {
  readonly revision: number;
  readonly activeBranch: string;
  readonly activeProjectPath: string | null;
  readonly graphIr: NonNullable<EngineeringSessionStore["state"]["graphIr"]> | undefined;
  readonly graphAuthoritative: boolean;
  readonly savedSequence: number;
  readonly kclSource: string;
  readonly verificationReport: EngineeringSessionStore["state"]["verificationReport"];
  readonly designContract: EngineeringSessionStore["state"]["designContract"];
  readonly selectedTopoRefs: readonly string[];
  readonly selectedNodeIds: readonly string[];
  readonly selectedNodeId: string | null;
  readonly preview: EngineeringSessionStore["state"]["preview"];
  readonly featureRollback: NonNullable<EngineeringSessionStore["state"]["featureRollback"]> | null;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  setActiveProjectPath(path: string | null): void;
  markProjectSaved(): void;
  registerExportCanceller(cancel: () => void): () => void;
  cancelActiveExports(): void;
  dispatchSemanticCommand(command: WorkbenchSessionCommand, summary?: string): number | undefined;
  applySemanticCommands(commands: readonly WorkbenchSessionCommand[], summary?: string): number | undefined;
  undo(): SessionOplogEntry | undefined;
  redo(): SessionOplogEntry | undefined;
  getStore(): EngineeringSessionStore;
}

const EngineeringSessionContext = createContext<EngineeringSessionApi | null>(null);

export function EngineeringSessionProvider({ children }: { readonly children: ReactNode }) {
  const api = useEngineeringSessionState();
  return createElement(EngineeringSessionContext.Provider, { value: api }, children);
}

export function useEngineeringSession(): EngineeringSessionApi {
  const session = useContext(EngineeringSessionContext);
  if (!session) {
    throw new Error("useEngineeringSession must be used inside EngineeringSessionProvider");
  }
  return session;
}

function useEngineeringSessionState(): EngineeringSessionApi {
  const [store, setStore] = useState(createEngineeringSession);
  const [activeProjectPath, setActiveProjectPathState] = useState<string | null>(null);
  const [savedSequence, setSavedSequence] = useState(0);
  const storeRef = useRef(store);
  storeRef.current = store;
  const exportRegistryRef = useRef<ReturnType<typeof createExportCancelRegistry> | null>(null);
  if (!exportRegistryRef.current) {
    exportRegistryRef.current = createExportCancelRegistry();
  }

  const registerExportCanceller = useCallback((cancel: () => void) => {
    return exportRegistryRef.current!.registerExportCanceller(cancel);
  }, []);

  const cancelActiveExports = useCallback(() => {
    exportRegistryRef.current!.cancelActiveExports();
  }, []);

  const setActiveProjectPath = useCallback((path: string | null) => {
    const trimmed = typeof path === "string" ? path.trim() : "";
    setActiveProjectPathState(trimmed ? trimmed : null);
  }, []);

  const markProjectSaved = useCallback(() => {
    setSavedSequence((prev) => prev + 1);
  }, []);

  const commit = useCallback((
    next: EngineeringSessionStore,
    previous: EngineeringSessionStore,
    commands: readonly WorkbenchSessionCommand[],
  ) => {
    storeRef.current = next;
    setStore(next);
    if (shouldCancelExportsForCommit(previous, next, commands)) {
      exportRegistryRef.current!.cancelActiveExports();
    }
    return next.state.revision !== previous.state.revision ? next.state.revision : undefined;
  }, []);

  const dispatchSemanticCommand = useCallback((command: WorkbenchSessionCommand, summary?: string) => {
    const previous = storeRef.current;
    return commit(dispatchSessionCommand(previous, command, summary), previous, [command]);
  }, [commit]);

  const applySemanticCommands = useCallback((commands: readonly WorkbenchSessionCommand[], summary?: string) => {
    const previous = storeRef.current;
    return commit(applySessionCommands(previous, commands, summary), previous, commands);
  }, [commit]);

  const undo = useCallback(() => {
    const previous = storeRef.current;
    const result = undoSession(previous);
    storeRef.current = result.store;
    setStore(result.store);
    if (result.undone && result.undone.commands.some((cmd) => isModelMutationCommand(cmd, previous.state.kclSource))) {
      exportRegistryRef.current!.cancelActiveExports();
    }
    return result.undone;
  }, []);

  const redo = useCallback(() => {
    const previous = storeRef.current;
    const result = redoSession(previous);
    storeRef.current = result.store;
    setStore(result.store);
    if (result.redone && result.redone.commands.some((cmd) => isModelMutationCommand(cmd, previous.state.kclSource))) {
      exportRegistryRef.current!.cancelActiveExports();
    }
    return result.redone;
  }, []);

  return useMemo<EngineeringSessionApi>(() => ({
    revision: store.state.revision,
    activeBranch: store.state.activeBranch,
    activeProjectPath,
    graphIr: store.state.graphIr ?? undefined,
    graphAuthoritative: Boolean(store.state.graphAuthoritative),
    savedSequence,
    kclSource: store.state.kclSource,
    verificationReport: store.state.verificationReport,
    designContract: store.state.designContract,
    selectedTopoRefs: store.state.selectedTopoRefs,
    selectedNodeIds: store.state.selectedNodeIds,
    selectedNodeId: store.state.selectedNodeId,
    preview: store.state.preview,
    featureRollback: store.state.featureRollback ?? null,
    canUndo: canUndoSession(store),
    canRedo: canRedoSession(store),
    setActiveProjectPath,
    markProjectSaved,
    registerExportCanceller,
    cancelActiveExports,
    dispatchSemanticCommand,
    applySemanticCommands,
    undo,
    redo,
    getStore: () => storeRef.current,
  }), [
    activeProjectPath,
    applySemanticCommands,
    cancelActiveExports,
    dispatchSemanticCommand,
    markProjectSaved,
    redo,
    registerExportCanceller,
    savedSequence,
    setActiveProjectPath,
    store,
    undo,
  ]);
}
