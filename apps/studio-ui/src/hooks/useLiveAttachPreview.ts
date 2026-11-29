/**
 * Opens Change Preview when the desktop host emits `live-attach://preview-ready`.
 * The listener is a no-op in the browser.
 */
import { useEffect } from "react";
import { createDesktopIpcClient } from "../../../desktop/src/ipcBridge.ts";
import { subscribeLiveAttachPreviewReady } from "../sync/liveAttachListener.ts";
import { useEngineeringSession } from "./useEngineeringSession.ts";

function normalizeProjectPath(path: string): string {
  return path
    .replace(/^\\\\\?\\/, "")
    .replace(/\\/g, "/")
    .replace(/^([A-Za-z]):/, (_, drive: string) => `${drive.toLowerCase()}:`);
}

export function useLiveAttachPreviewReady(): void {
  const { dispatchSemanticCommand } = useEngineeringSession();
  useEffect(() => {
    const ipc = createDesktopIpcClient();
    let subscribed = true;
    const unsubscribe = subscribeLiveAttachPreviewReady((preview) => {
      // A queued preview event can arrive after the user has switched projects.
      void ipc.getLiveAttachActiveProject().then((projectPath) => {
        if (
          subscribed &&
          projectPath &&
          (!preview.projectPath || normalizeProjectPath(preview.projectPath) === normalizeProjectPath(projectPath))
        ) {
          dispatchSemanticCommand({ op: "open_preview", preview });
        }
      }).catch(() => { /* The host may already be shutting down. */ });
    });
    return () => {
      subscribed = false;
      unsubscribe();
    };
  }, [dispatchSemanticCommand]);
}
