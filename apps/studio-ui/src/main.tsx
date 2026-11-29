import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App, defaultBackend } from "./App.tsx";
import { ErrorBoundary } from "./components/ErrorBoundary.tsx";
import {
  createUiErrorReporter,
  installGlobalUiErrorHandlers,
  registerSharedUiErrorReporter,
} from "./core/observe/uiErrorReporter.ts";
import { applyObserveWindowTitle } from "./ui/chrome/confirmDialogObserve.ts";
import "./styles.css";

const uiErrorReporter = createUiErrorReporter({
  recordUiLog: (event) => defaultBackend.recordUiLog?.(event),
});
registerSharedUiErrorReporter(uiErrorReporter);
if (typeof window !== "undefined") {
  installGlobalUiErrorHandlers(window, uiErrorReporter);
}

const appliedObserveTitle = applyObserveWindowTitle();
if (appliedObserveTitle && typeof requestAnimationFrame === "function") {
  requestAnimationFrame(() => {
    applyObserveWindowTitle();
  });
}


const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <ErrorBoundary onReportError={(record, err) => { uiErrorReporter.report(record, err); }}>
        <App />
      </ErrorBoundary>
    </StrictMode>,
  );
}
