import { spawn } from "node:child_process";

const START_TIMEOUT_MS = 5_000;
const REQUEST_TIMEOUT_MS = 60_000;
const CLOSE_TIMEOUT_MS = 1_000;
const MAX_LINE_BYTES = 16 * 1024 * 1024;
const MAX_DIAGNOSTIC_CHARS = 8_192;
const METHOD_NOT_FOUND = -32601;

function unsupported() {
  return { supported: false };
}

function lacksDaemon(diagnostic) {
  return /\b(?:unrecognized|unknown|invalid|unsupported|no such)\s+(?:subcommand|command|argument)(?:\s+named)?\s*[:=]?\s*['"‘`“]?daemon\b/i.test(diagnostic)
    || /\bdaemon\b['"’`”]?(?:\s+(?:subcommand|command))?(?:\s+is)?\s+(?:not supported|not implemented|not found)\b/i.test(diagnostic);
}

function terminate(child) {
  child.stdin.destroy();
  child.stdout.destroy();
  child.stderr.destroy();
  child.kill("SIGKILL");
}

function stop(connection, graceful = false) {
  if (connection.stopping) return;
  connection.stopping = true;
  if (connection.state.connection === connection) connection.state.connection = null;
  connection.pending?.finish(null);
  if (!graceful) {
    terminate(connection.child);
    return;
  }
  // The Rust daemon exits on stdin EOF, including when no RPC is pending.
  connection.child.stdin.end();
  const timer = setTimeout(() => terminate(connection.child), CLOSE_TIMEOUT_MS);
  connection.closed.then(() => clearTimeout(timer));
}

function readResponses(connection) {
  let chunks = [];
  let byteLength = 0;
  connection.child.stdout.on("data", (chunk) => {
    let offset = 0;
    while (offset < chunk.length && !connection.stopping) {
      const newline = chunk.indexOf(10, offset);
      const end = newline === -1 ? chunk.length : newline;
      byteLength += end - offset;
      if (byteLength > MAX_LINE_BYTES) {
        stop(connection);
        return;
      }
      if (end > offset) chunks.push(chunk.subarray(offset, end));
      if (newline === -1) return;

      const line = Buffer.concat(chunks, byteLength).toString("utf8");
      chunks = [];
      byteLength = 0;
      offset = newline + 1;
      let response;
      try {
        response = JSON.parse(line);
      } catch {
        continue;
      }
      const pending = connection.pending;
      if (pending && response?.jsonrpc === "2.0" && response.id === pending.id
        && (Object.hasOwn(response, "result") !== Object.hasOwn(response, "error"))) {
        pending.finish(response);
      }
    }
  });
}

function start(cliBin, state, env, connections, workspaceRoot, spawnProcess) {
  const args = ["daemon"];
  if (workspaceRoot) args.push("--workspace-root", workspaceRoot);
  let child;
  try {
    child = spawnProcess(cliBin, args, {
      env,
      windowsHide: true,
      stdio: ["pipe", "pipe", "pipe"],
    });
  } catch {
    return null;
  }
  const connection = {
    child, state, pending: null, stopping: false, ready: false, nextId: 1,
    missingMethods: new Set(),
  };
  let diagnostic = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    diagnostic = (diagnostic + chunk).slice(-MAX_DIAGNOSTIC_CHARS);
  });
  // An early exit can break stdin before close provides the startup diagnostic.
  child.stdin.on("error", () => {});
  child.stderr.on("error", () => {});
  child.stdout.on("error", () => stop(connection));
  child.on("error", () => stop(connection));
  connection.closed = new Promise((resolve) => {
    child.once("close", (code) => {
      if (state.connection === connection) {
        state.connection = null;
        if (!connection.ready && (code === 0 || lacksDaemon(diagnostic))) state.unsupported = true;
      }
      connection.stopping = true;
      connection.pending?.finish(null);
      connections.delete(connection);
      resolve();
    });
  });
  readResponses(connection);
  state.connection = connection;
  connections.add(connection);
  return connection;
}

function exchange(connection, method, params, env, timeoutMs) {
  const id = connection.nextId++;
  const message = JSON.stringify({ jsonrpc: "2.0", id, method, params, trace_id: env?.AICAD_TRACE_ID });
  if (connection.stopping) return Promise.resolve(null);
  return new Promise((resolve) => {
    const timer = setTimeout(() => stop(connection), timeoutMs);
    connection.pending = {
      id,
      finish(response) {
        clearTimeout(timer);
        connection.pending = null;
        resolve(response);
      },
    };
    connection.child.stdin.write(`${message}\n`);
  });
}

/** Create a lazy, serialized JSON-RPC connection per cad-cli binary. */
export function createDaemonBridge({ workspaceRoot, spawnProcess = spawn } = {}) {
  const binaries = new Map();
  const connections = new Set();
  let closing;

  async function drain(cliBin, state) {
    state.draining = true;
    for (const job of state.queue) {
      state.queue.delete(job);
      try {
        if (state.unsupported) {
          job.finish(unsupported());
          continue;
        }
        const { method, params, env } = job;
        const current = state.connection;
        if (current && (current.child.exitCode != null || current.child.signalCode != null)) stop(current);
        const connection = state.connection ?? start(cliBin, state, env, connections, workspaceRoot, spawnProcess);
        if (!connection) {
          job.finish(unsupported());
          continue;
        }
        job.connection = connection;
        if (!connection.ready) {
          // A matching JSON-RPC response proves the transport is live. The Rust
          // daemon returns { status: "ok", protocol: "aicad-daemon-v1", ... }.
          connection.ready = Boolean(await exchange(connection, "ping", {}, env, START_TIMEOUT_MS));
          if (!connection.ready || connection.stopping) {
            job.finish(unsupported());
            continue;
          }
        }
        if (connection.missingMethods.has(method)) {
          job.finish(unsupported());
          continue;
        }
        const response = await exchange(connection, method, params, env, REQUEST_TIMEOUT_MS);
        if (!response || response.error?.code === METHOD_NOT_FOUND) {
          if (response) connection.missingMethods.add(method);
          job.finish(unsupported());
        } else if (Object.hasOwn(response, "error")) {
          const error = new Error(response.error?.message ?? "cad-cli daemon request failed");
          error.code = response.error?.code;
          error.data = response.error?.data;
          job.fail(error);
        } else {
          job.finish({ supported: true, result: response.result });
        }
      } catch (error) {
        job.fail(error);
      }
    }
    state.draining = false;
  }

  return {
    async request(cliBin, method, params, { signal, env } = {}) {
      if (signal?.aborted) throw new DOMException("The operation was aborted", "AbortError");
      if (closing || !cliBin) return unsupported();
      let state = binaries.get(cliBin);
      if (!state) {
        state = { queue: new Set(), connection: null, unsupported: false, draining: false };
        binaries.set(cliBin, state);
      }
      return new Promise((resolve, reject) => {
        const job = {
          method, params, env,
          finish(result) {
            signal?.removeEventListener("abort", onAbort);
            resolve(result);
          },
          fail(error) {
            signal?.removeEventListener("abort", onAbort);
            reject(error);
          },
        };
        function onAbort() {
          state.queue.delete(job);
          job.fail(new DOMException("The operation was aborted", "AbortError"));
          if (job.connection) stop(job.connection);
        }
        signal?.addEventListener("abort", onAbort, { once: true });
        state.queue.add(job);
        if (!state.draining) void drain(cliBin, state);
      });
    },

    close() {
      if (closing) return closing;
      for (const state of binaries.values()) {
        for (const job of state.queue) job.finish(unsupported());
        state.queue.clear();
      }
      binaries.clear();
      for (const connection of connections) stop(connection, true);
      closing = Promise.all([...connections].map((connection) => connection.closed)).then(() => {});
      return closing;
    },
  };
}
