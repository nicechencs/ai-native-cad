import { execFile } from "node:child_process";
import { AsyncLocalStorage } from "node:async_hooks";
import { createHash, randomBytes } from "node:crypto";
import { createReadStream, existsSync, statSync } from "node:fs";
import fs from "node:fs/promises";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import * as zlib from "node:zlib";
import { normalizeBcp47Locale } from "../../packages/workbench-shared/src/i18n/locale.ts";
import {
  parameterFromDimension,
  projectParameterIntoKcl,
  SessionCommandError,
} from "./src/core/session/engineeringSession.ts";
import {
  analyzeKclLspFallback,
  generateFallbackDrawingSvg,
  generateFallbackDxfFromMesh,
} from "./src/utils/studioHelpers.ts";

import { envForCadCli, isCadCliBinary } from "./src/sync/cadCliSpawnEnv.mjs";
import { createRuntimeLogSink, emitRuntimeEvent, redactInlinePaths, RUNTIME_TRACE_ID_PATTERN } from "./runtime-log-sink.mjs";
import { createAiRoutes, sanitizeTextSecrets, sanitizeValueSecrets } from "./server/aiRoutes.mjs";
import { buildDemoSessionSeed, createCadpackRoutes } from "./server/cadpackRoutes.mjs";
import { createDaemonBridge } from "./server/daemonBridge.mjs";
import { INDEX_HTML } from "./server/legacyFallback.mjs";
import { createTelemetryRoutes } from "./server/telemetryRoutes.mjs";

export { buildAgentCliArgs, buildAgentSummary, parseAgentProgressLine, resolveSubprocessLlmEnv } from "./server/aiRoutes.mjs";
export { buildDemoSessionSeed, registerStudioSession } from "./server/cadpackRoutes.mjs";

const execFileAsyncBase = promisify(execFile);

// Per-request trace context (x-trace-id) propagated to child processes as AICAD_TRACE_ID.
const traceStore = new AsyncLocalStorage();
function newTraceId() {
  return randomBytes(16).toString("hex");
}
function currentTraceId() {
  const inherited = process.env.AICAD_TRACE_ID;
  return traceStore.getStore()?.traceId
    ?? (RUNTIME_TRACE_ID_PATTERN.test(inherited ?? "") ? inherited : newTraceId());
}
function withTraceEnv(env, file) {
  const traced = { ...(env ?? process.env), AICAD_TRACE_ID: currentTraceId() };
  if (isCadCliBinary(file)) {
    if (!traced.CAD_PDF_FONT_DIR?.trim() && existsSync(REPO_PDF_FONT_DIR)) {
      traced.CAD_PDF_FONT_DIR = REPO_PDF_FONT_DIR;
    }
    return envForCadCli(traced, file);
  }
  return traced;
}

function buildCliLocaleEnv(locale) {
  const env = { ...process.env };
  if (locale === undefined) {
    delete env.AICAD_LOCALE;
  } else {
    env.AICAD_LOCALE = locale;
  }
  return env;
}

function logSubprocessFailure({ file, args, traceId, error, exitCode, stdout, signal, subjectPath, workspaceRoot }) {
  if (!process.env.AICAD_LOG_DIR?.trim()) return;
  const agent = args[0] === "-m" && args[1] === "cad_agent.cli";
  const processName = agent ? "cad-agent" : "cad-cli";
  const payload = tryParseProjectJson(stdout);
  const errorCode = typeof error?.code === "string" ? error.code : undefined;
  const missingDll = exitCode === -1073741515 || exitCode === 0xc0000135 || /^0xC0000135$/i.test(errorCode ?? "");
  const diagnosticCode = [payload?.diagnostic_code, payload?.error_code, extractDiagnosticCode(payload)]
    .find((value) => typeof value === "string" && value.trim());
  const command = agent ? (args[2] === "--help" ? "help" : "run") : (args[0] === "--help" ? "help" : args[0]);
  const operation = !agent && args[0] !== "--help" && args.at(-1) === "--help"
    ? `${processName}.${command}.help`
    : `${processName}.${command}`;
  const option = (name) => {
    const index = args.indexOf(name);
    return index < 0 ? undefined : args[index + 1];
  };
  const inputPath = ["build", "inspect", "lsp"].includes(args[0]) ? args[1]
    : args[0] === "project" ? args[2] : undefined;
  const root = workspaceRoot ?? option("--workspace-root") ?? option("--workspace") ?? traceStore.getStore()?.workspaceRoot;
  emitRuntimeEvent({
    level: "error",
    trace_id: traceId,
    operation,
    message: missingDll ? `${processName} could not load a required DLL (0xC0000135)`
      : Number.isInteger(exitCode) ? `${processName} exited with code ${exitCode}`
      : signal ? `${processName} terminated by ${signal}` : `${processName} execution failed`,
    code: "R011_IPC_FAILED",
    diagnostic_code: diagnosticCode || (missingDll ? "STATUS_DLL_NOT_FOUND" : errorCode || signal),
    exit_code: missingDll ? -1073741515 : exitCode,
    native_status: missingDll ? "0xC0000135" : undefined,
    path: subjectPath ?? option("--project") ?? (inputPath?.startsWith("-") ? undefined : inputPath) ?? file,
  }, { workspaceRoot: root });
}

async function execFileAsync(file, args, options = {}, logContext = {}, runner = execFileAsyncBase) {
  const env = withTraceEnv(options.env, file);
  try {
    return await runner(file, args, { ...options, env });
  } catch (error) {
    if (!isClientAbort(options.signal, error)) {
      logSubprocessFailure({
        ...logContext, file, args, traceId: env.AICAD_TRACE_ID, error,
        exitCode: error?.code, signal: error?.signal, stdout: error?.stdout,
      });
    }
    throw error;
  }
}

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..", "..");
const REPO_PDF_FONT_DIR = path.join(REPO_ROOT, "runtime", "pdf-fonts");
const SAFE_LOCALE_RE = /^[A-Za-z][A-Za-z0-9_-]{1,34}$/;

const HOST = process.env.HOST || "127.0.0.1";
const PORT = Number.parseInt(process.env.PORT || "5173", 10);

const cliCapabilityCache = new Map();
const STUDIO_WEB_EXPORT_ARTIFACTS = {
  iges: { file: "output.iges", field: "igesContent", flag: "--out-iges", cap: "hasOutIges", encoding: "utf8" },
  urdf: { file: "output.urdf.zip", field: "urdfBase64", flag: "--out-urdf-zip", cap: "hasOutUrdfZip", encoding: "base64" },
  usda: { file: "output.usda", field: "usdaContent", flag: "--out-usda", cap: "hasOutUsda", encoding: "utf8" },
};

function sanitizeExportMessage(text) {
  return sanitizeTextSecrets(redactInlinePaths(String(text ?? "")));
}
const MAX_WEB_EXPORT_BYTES = 128 * 1024 * 1024;
const MAX_ASSET_BYTES = 32 * 1024 * 1024;
const MAX_MESH_WORKSPACE_ASSET_BYTES = 128 * 1024 * 1024;
const MAX_WORKSPACE_ASSET_BYTES = 2 * 1024 * 1024 * 1024;
const MAX_JSON_BYTES = 1024 * 1024;
const MAX_LISTED_ASSETS = 256;
const ASSET_EXTS = new Set(["step", "stp", "brep", "iges", "igs", "stl", "3mf", "obj", "gltf", "glb"]);
const HANDLE_ASSET_EXTS = new Set([...ASSET_EXTS, "cadpack"]);
const WINDOWS_DEVICE_RE = /^(?:con|prn|aux|nul|conin\$|conout\$|com[1-9¹²³]|lpt[1-9¹²³])$/i;
const FORBIDDEN_FILENAME_CHARS_RE = /[<>:"/\\|?*\x00-\x1f\x7f]/;
const MESH_UNITS = new Set(["mm", "cm", "m", "in", "ft", "um"]);

function httpError(statusCode, message) {
  return Object.assign(new Error(message), { statusCode });
}

function splitSafeAssetName(name, allowCadpack = false) {
  if (typeof name !== "string" || name.length === 0 || name.length > 160) return null;
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return null;
  const stem = name.slice(0, dot);
  const ext = name.slice(dot + 1);
  if (!/^[A-Za-z0-9]+$/.test(ext)) return null;
  const extLower = ext.toLowerCase();
  const allowedExts = allowCadpack ? HANDLE_ASSET_EXTS : ASSET_EXTS;
  if (!allowedExts.has(extLower)) return null;
  if (stem.length > 128) return null;
  if (/^[\s.]|[\s.]$/.test(stem) || stem.includes("..") || FORBIDDEN_FILENAME_CHARS_RE.test(stem)) {
    return null;
  }
  const firstSegment = stem.split(".")[0].trimEnd();
  if (!firstSegment || WINDOWS_DEVICE_RE.test(firstSegment)) return null;
  return { stem, ext, extLower };
}

function isAssetName(name) {
  return splitSafeAssetName(name, false) !== null;
}

function isHandleAssetName(name) {
  return splitSafeAssetName(name, true) !== null;
}

async function openWorkspace(configuredRoot) {
  await fs.mkdir(configuredRoot, { recursive: true, mode: 0o700 });
  return fs.realpath(configuredRoot);
}

async function openAssetDirectory(root) {
  const dir = path.join(root, "assets");
  await fs.mkdir(dir, { mode: 0o700 }).catch((err) => {
    if (err.code !== "EEXIST") throw err;
  });
  const info = await fs.lstat(dir);
  if (!info.isDirectory() || info.isSymbolicLink() || await fs.realpath(dir) !== dir) {
    throw httpError(403, "The workspace assets directory must be a real directory inside the workspace");
  }
  return dir;
}

function describeAsset(name, sizeBytes) {
  const ext = path.extname(name).slice(1).toLowerCase();
  const format = { stp: "step", igs: "iges", glb: "gltf" }[ext] ?? ext;
  const assetPath = `assets/${name}`;
  const family = ["step", "brep", "iges"].includes(format) ? "step" : "mesh";
  const expression = `import::${family}(path = "${assetPath}")`;
  const previewExpression = family === "mesh"
    ? `import::mesh(path = "${assetPath}", allow_open_shell = true)`
    : undefined;
  const previewSource = previewExpression
    ? `part ImportedAsset() -> Solid {\n    return ${previewExpression}\n}\n`
    : undefined;
  return {
    name,
    path: assetPath,
    sizeBytes,
    format,
    expression,
    source: `part ImportedAsset() -> Solid {\n    return ${expression}\n}\n`,
    ...(previewExpression ? { previewExpression, previewSource } : {}),
  };
}

function describeAssetAtPath(name, relPosix, sizeBytes, sha256) {
  const ext = path.extname(name).slice(1).toLowerCase();
  const format = { stp: "step", igs: "iges", glb: "gltf" }[ext] ?? ext;
  if (format === "cadpack") {
    return {
      name,
      path: relPosix,
      sizeBytes,
      format,
      sha256,
      expression: "",
      source: "",
    };
  }
  const family = ["step", "brep", "iges"].includes(format) ? "step" : "mesh";
  const expression = `import::${family}(path = "${relPosix}")`;
  const previewExpression = family === "mesh"
    ? `import::mesh(path = "${relPosix}", allow_open_shell = true)`
    : undefined;
  const previewSource = previewExpression
    ? `part ImportedAsset() -> Solid {\n    return ${previewExpression}\n}\n`
    : undefined;
  return {
    name,
    path: relPosix,
    sizeBytes,
    format,
    sha256,
    expression,
    source: `part ImportedAsset() -> Solid {\n    return ${expression}\n}\n`,
    ...(previewExpression ? { previewExpression, previewSource } : {}),
  };
}

function maxWorkspaceBytesForAsset(name) {
  const ext = path.extname(name).slice(1).toLowerCase();
  return ["step", "stp", "brep", "iges", "igs", "cadpack"].includes(ext)
    ? MAX_WORKSPACE_ASSET_BYTES
    : MAX_MESH_WORKSPACE_ASSET_BYTES;
}

async function listAssets(dir) {
  const assets = [];
  const entries = await fs.opendir(dir);
  for await (const entry of entries) {
    if (!entry.isFile() || !isAssetName(entry.name)) continue;
    const info = await fs.lstat(path.join(dir, entry.name)).catch((err) => {
      if (err.code !== "ENOENT") throw err;
    });
    const limit = maxWorkspaceBytesForAsset(entry.name);
    if (info?.isFile() && info.nlink === 1 && info.size > 0 && info.size <= limit) {
      assets.push(describeAsset(entry.name, info.size));
    }
    if (assets.length === MAX_LISTED_ASSETS) break;
  }
  return assets.sort((a, b) => a.name.localeCompare(b.name));
}

async function readAssetPath(dir, assetPath) {
  const name = typeof assetPath === "string" && assetPath.startsWith("assets/") ? assetPath.slice(7) : "";
  if (!isAssetName(name)) throw httpError(400, "Expected a normalized assets/<name> path");
  const file = path.join(dir, name);
  try {
    const info = await fs.lstat(file);
    if (!info.isFile() || info.nlink !== 1 || await fs.realpath(file) !== file) {
      throw httpError(403, "The asset must be a regular file inside the workspace");
    }
    const limit = maxWorkspaceBytesForAsset(name);
    if (info.size === 0 || info.size > limit) throw httpError(413, "Asset size is outside the allowed range");
    return file;
  } catch (err) {
    if (err.code === "ENOENT") throw httpError(404, "Asset not found");
    throw err;
  }
}

async function resolveWorkspaceHandleFile(root, rawRelativePath, maxBytes = null) {
  const trimmed = typeof rawRelativePath === "string" ? rawRelativePath.trim() : "";
  if (!trimmed || trimmed.includes("\0")) {
    throw httpError(400, "Asset relative path must be non-empty");
  }
  if (path.isAbsolute(trimmed) || trimmed.startsWith("/") || trimmed.startsWith("\\") || trimmed.includes(":")) {
    throw httpError(400, "Asset handle path must be relative to the workspace root");
  }
  const segments = trimmed.split(/[\\/]+/);
  if (segments.some((seg) => !seg || seg === "." || seg === "..")) {
    throw httpError(400, "Asset relative path contains invalid traversal segments");
  }
  const fileName = segments[segments.length - 1];
  if (!isHandleAssetName(fileName)) {
    throw httpError(400, "Unsupported asset handle extension; expected STEP, BREP, IGES, STL, 3MF, OBJ, glTF/GLB, or CADPack");
  }
  const rootReal = await fs.realpath(root);
  const candidate = path.resolve(rootReal, ...segments);
  try {
    const info = await fs.lstat(candidate);
    if (!info.isFile() || info.isSymbolicLink()) {
      throw httpError(403, "Workspace asset handle must point to a regular non-symlink file inside the workspace");
    }
    const realFile = await fs.realpath(candidate);
    const relFromRoot = path.relative(rootReal, realFile);
    if (!relFromRoot || relFromRoot.startsWith("..") || path.isAbsolute(relFromRoot)) {
      throw httpError(403, "Workspace asset path escaped the controlled root");
    }
    if (info.size === 0 || (maxBytes !== null && info.size > maxBytes)) {
      throw httpError(413, "Asset size is outside the allowed range");
    }
    return {
      fileName,
      relPosix: segments.join("/"),
      realFile,
      sizeBytes: info.size,
    };
  } catch (err) {
    if (err.statusCode) throw err;
    if (err.code === "ENOENT") throw httpError(404, "Asset not found");
    throw err;
  }
}

async function sha256FileStreaming(filePath) {
  const hash = createHash("sha256");
  await new Promise((resolve, reject) => {
    const stream = createReadStream(filePath);
    stream.on("data", (chunk) => hash.update(chunk));
    stream.on("end", resolve);
    stream.on("error", reject);
  });
  return hash.digest("hex");
}

function normalizeAssetName(inputName) {
  const parts = splitSafeAssetName(inputName, false);
  if (!parts) {
    throw httpError(
      400,
      "Use a valid filename without path/reserved characters and a STEP, BREP, IGES, STL, 3MF, OBJ, GLB or embedded glTF extension",
    );
  }
  // Lowercase ASCII characters while preserving Unicode characters (e.g., Chinese part names).
  const normalizedStem = parts.stem.replace(/[A-Z]/g, (ch) => ch.toLowerCase());
  return `${normalizedStem}.${parts.extLower}`;
}

async function storeAsset(dir, name, bytes) {
  if (!bytes.length) throw httpError(400, "Asset file is empty");
  const file = path.join(dir, name);
  const staging = await fs.mkdtemp(path.join(dir, ".upload-"));
  try {
    const staged = path.join(staging, "payload");
    await fs.writeFile(staged, bytes, { flag: "wx", mode: 0o600 });
    // Publish complete data atomically without replacing files or following a destination link.
    await fs.link(staged, file);
    return describeAsset(name, bytes.length);
  } catch (err) {
    if (err.code === "EEXIST") throw httpError(409, "An asset with this name already exists");
    throw err;
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
}

async function inspectAsset(root, dir, body) {
  if (typeof body?.path === "string" && body.path.startsWith("assets/")) {
    await readAssetPath(dir, body.path);
  } else {
    await resolveWorkspaceHandleFile(root, body?.path, MAX_WORKSPACE_ASSET_BYTES);
  }
  if (body.sourceUnit !== undefined && !MESH_UNITS.has(body.sourceUnit)) {
    throw httpError(400, "Unsupported source unit");
  }
  if (
    body.sewingTol !== undefined
    && (typeof body.sewingTol !== "number" || !Number.isFinite(body.sewingTol) || body.sewingTol <= 0)
  ) {
    throw httpError(400, "sewingTol must be a finite positive number");
  }
  const cliBin = resolveCadCliBinary();
  if (!cliBin) throw httpError(503, "Build cad-cli to inspect assets");
  const args = ["inspect", body.path, "--workspace-root", root, "--json"];
  if (body.sourceUnit !== undefined) args.push("--source-unit", body.sourceUnit);
  if (body.heal === true) {
    args.push("--heal");
    if (body.sewingTol !== undefined) args.push("--sewing-tol", String(body.sewingTol));
  }
  if (body.detailed === true) args.push("--detailed");
  try {
    const { stdout } = await execFileAsync(cliBin, args, { timeout: 120_000, maxBuffer: 16 * 1024 * 1024 });
    return JSON.parse(stdout);
  } catch (err) {
    if (err.killed || err.code === "ERR_CHILD_PROCESS_STDIO_MAXBUFFER") {
      throw httpError(422, "Asset inspection exceeded time or output limits");
    }
    let diagnostic;
    try { diagnostic = JSON.parse(err.stdout); } catch { /* CLI emitted no structured diagnostic */ }
    throw Object.assign(httpError(422, "Asset could not be inspected. Check its format and the cad-cli build."),
      diagnostic && typeof diagnostic === "object" ? { payload: diagnostic } : {});
  }
}

const CAD_CLI_NOT_FOUND = "Compiled cad-cli binary not found. Build cad-cli or set CAD_CLI_BIN to its path.";

export function resolveCadCliBinary() {
  const explicitBinary = process.env.CAD_CLI_BIN?.trim();
  if (explicitBinary && statSync(explicitBinary, { throwIfNoEntry: false })?.isFile()) {
    return path.resolve(explicitBinary);
  }

  const cargoTargetDir = process.env.CARGO_TARGET_DIR?.trim() || process.env.CARGO_BUILD_TARGET_DIR?.trim();
  const targetDirs = cargoTargetDir
    ? [path.resolve(REPO_ROOT, cargoTargetDir), path.join(REPO_ROOT, "target")]
    : [path.join(REPO_ROOT, "target")];
  const binaryNames = process.platform === "win32" ? ["cad-cli.exe", "cad-cli"] : ["cad-cli", "cad-cli.exe"];
  for (const dir of new Set(targetDirs)) {
    let best = null;
    let bestMtime = -Infinity;
    for (const profile of ["release", "debug"]) {
      for (const name of binaryNames) {
        const candidate = path.join(dir, profile, name);
        const info = statSync(candidate, { throwIfNoEntry: false });
        if (info?.isFile() && info.mtimeMs > bestMtime) {
          best = candidate;
          bestMtime = info.mtimeMs;
        }
      }
    }
    if (best) return best;
  }
  return null;
}

async function detectCliCapabilities(cliBin, runner = null) {
  const useCache = typeof runner !== "function";
  const cacheKey = useCache ? `${cliBin}:${statSync(cliBin).mtimeMs}` : null;
  if (cacheKey) {
    const cached = cliCapabilityCache.get(cacheKey);
    if (cached) {
      return cached;
    }
  }
  const exec = typeof runner === "function" ? runner : execFileAsync;

  let rootHelp = "";
  let buildHelp = "";
  try {
    const r1 = await exec(cliBin, ["--help"]);
    rootHelp = `${r1.stdout ?? ""}\n${r1.stderr ?? ""}`;
  } catch {
    // Ignore help probe failure
  }
  try {
    const r2 = await exec(cliBin, ["build", "--help"]);
    buildHelp = `${r2.stdout ?? ""}\n${r2.stderr ?? ""}`;
  } catch {
    // Ignore help probe failure
  }

  const caps = {
    hasOutMesh: buildHelp.includes("--out-mesh"),
    hasOutCms2: buildHelp.includes("--out-cms2"),
    hasOutDxf: buildHelp.includes("--out-dxf"),
    hasOutDrawing: buildHelp.includes("--out-drawing"),
    hasOut3mf: buildHelp.includes("--out-3mf"),
    hasOutIges: buildHelp.includes("--out-iges"),
    hasOutUrdfZip: buildHelp.includes("--out-urdf-zip"),
    hasOutUsda: buildHelp.includes("--out-usda"),
    hasComponent: buildHelp.includes("--component"),
    hasRequireAuthoritativeStep: buildHelp.includes("--require-authoritative-step"),
    hasLsp: /\blsp\b/.test(rootHelp),
  };
  if (cacheKey) {
    cliCapabilityCache.set(cacheKey, caps);
  }
  return caps;
}

async function detectProjectSaveCapabilities(cliBin) {
  if (!cliBin) return { graph: false, snapshot: false };
  const cacheKey = `${cliBin}:project-save-document:${statSync(cliBin).mtimeMs}`;
  const cached = cliCapabilityCache.get(cacheKey);
  if (cached) return cached;
  let helpText = "";
  try {
    const res = await execFileAsync(cliBin, ["project", "save-document", "--help"]);
    helpText = `${res.stdout ?? ""}\n${res.stderr ?? ""}`;
  } catch {
    // Ignore help probe failure
  }
  const capabilities = {
    graph: helpText.includes("--graph"),
    snapshot: helpText.includes("--out-snapshot"),
  };
  cliCapabilityCache.set(cacheKey, capabilities);
  return capabilities;
}

async function collectKclExamples() {
  const scanDirs = [
    {
      dir: path.join(REPO_ROOT, "examples", "mvp-tier1-plates"),
      category: "mvp-tier1-plates",
    },
    {
      dir: path.join(REPO_ROOT, "examples", "mvp-tier2-brackets"),
      category: "mvp-tier2-brackets",
    },
    {
      dir: path.join(REPO_ROOT, "examples", "mvp-tier3-advanced"),
      category: "mvp-tier3-advanced",
    },
    {
      dir: path.join(REPO_ROOT, "examples", "phase2-hybrid"),
      category: "phase2-hybrid",
    },
  ];

  const items = [];
  for (const entry of scanDirs) {
    if (!existsSync(entry.dir)) {
      continue;
    }
    const files = (await fs.readdir(entry.dir))
      .filter((name) => name.endsWith(".kcl"))
      .sort();
    for (const fileName of files) {
      const fullPath = path.join(entry.dir, fileName);
      const source = await fs.readFile(fullPath, "utf8");
      const relPath = path.relative(REPO_ROOT, fullPath).replace(/\\/g, "/");
      items.push({
        id: relPath,
        name: fileName.replace(/\.kcl$/, ""),
        category: entry.category,
        relativePath: relPath,
        source,
      });
    }
  }
  return items;
}

function sliceLinesSpan(source, span) {
  if (!span || typeof span.start_line !== "number" || typeof span.start_col !== "number") {
    return null;
  }
  const lines = source.split(/\r?\n/);
  const startLineIdx = Math.max(0, span.start_line - 1);
  const endLineIdx = Math.min(lines.length - 1, (span.end_line ?? span.start_line) - 1);
  if (startLineIdx > endLineIdx || startLineIdx >= lines.length) {
    return null;
  }

  if (startLineIdx === endLineIdx) {
    const line = lines[startLineIdx];
    const startColIdx = Math.max(0, span.start_col - 1);
    const endColIdx = Math.max(startColIdx, (span.end_col ?? line.length + 1) - 1);
    return {
      text: line.slice(startColIdx, endColIdx),
      baseLine: span.start_line,
      baseCol: startColIdx + 1,
    };
  }

  const parts = [];
  for (let i = startLineIdx; i <= endLineIdx; i += 1) {
    const line = lines[i];
    if (i === startLineIdx) {
      parts.push(line.slice(Math.max(0, span.start_col - 1)));
    } else if (i === endLineIdx) {
      parts.push(line.slice(0, Math.max(0, (span.end_col ?? line.length + 1) - 1)));
    } else {
      parts.push(line);
    }
  }
  return {
    text: parts.join("\n"),
    baseLine: span.start_line,
    baseCol: span.start_col,
  };
}

function advanceSpanFromIndex(baseLine, baseCol, sliceText, matchIndex, matchLength) {
  let line = baseLine;
  let col = baseCol;
  for (let i = 0; i < matchIndex; i += 1) {
    if (sliceText[i] === "\n") {
      line += 1;
      col = 1;
    } else {
      col += 1;
    }
  }
  let endLine = line;
  let endCol = col;
  for (let i = 0; i < matchLength; i += 1) {
    if (sliceText[matchIndex + i] === "\n") {
      endLine += 1;
      endCol = 1;
    } else {
      endCol += 1;
    }
  }
  return {
    start_line: line,
    start_col: col,
    end_line: endLine,
    end_col: endCol,
  };
}

export function enrichEditHandles(source, handles) {
  if (!Array.isArray(handles)) {
    return [];
  }
  const tier1ByParam = new Map();
  for (const h of handles) {
    if (h && h.tier === 1 && typeof h.param_name === "string") {
      tier1ByParam.set(h.param_name, h);
    }
  }

  return handles.map((h) => {
    if (!h || h.tier !== 2 || h.tier2_binding) {
      return h;
    }

    const lines = source.split(/\r?\n/);
    const spanSlice =
      sliceLinesSpan(source, h.ast_span) ??
      (() => {
        const lineNum = h.ast_span?.start_line ?? 1;
        const text = lines[lineNum - 1] ?? "";
        return { text, baseLine: lineNum, baseCol: 1 };
      })();

    const affineMatch =
      /([a-zA-Z_][\w]*)\s*([+-])\s*(\d[\d_]*(?:\.[\d_]+)?(?:[eE][+-]?\d[\d_]*)?)([a-zA-Z_]+)?/.exec(
        spanSlice.text,
      );
    if (!affineMatch || affineMatch.index === undefined) {
      return h;
    }

    const upstreamParam = affineMatch[1];
    const operator = affineMatch[2];
    const rawNumText = affineMatch[3];
    const offsetVal = Number.parseFloat(rawNumText.replace(/_/g, ""));
    const offsetUnit = affineMatch[4] ?? (h.unit === "unitless" ? "" : h.unit);
    const upstreamHandle = tier1ByParam.get(upstreamParam);
    const offsetToken = `${rawNumText}${affineMatch[4] ?? ""}`;

    const operatorPrefix = affineMatch[0].slice(
      0,
      affineMatch[0].length - offsetToken.length,
    );
    const offsetIndexInSlice = affineMatch.index + operatorPrefix.length;
    const offsetSpan = advanceSpanFromIndex(
      spanSlice.baseLine,
      spanSlice.baseCol,
      spanSlice.text,
      offsetIndexInSlice,
      offsetToken.length,
    );

    if (!upstreamHandle || !Number.isFinite(offsetVal)) {
      return h;
    }

    return {
      ...h,
      tier2_binding: {
        operator,
        upstream_param: upstreamParam,
        upstream_value: upstreamHandle.current_value,
        upstream_unit:
          upstreamHandle.unit === "unitless" ? "" : upstreamHandle.unit,
        upstream_span: upstreamHandle.ast_span,
        offset_value: offsetVal,
        offset_unit: offsetUnit,
        offset_span: offsetSpan,
      },
    };
  });
}

function isClientAbort(signal, err) {
  if (signal?.aborted) return true;
  if (!err || typeof err !== "object") return false;
  return err.name === "AbortError" || err.code === "ABORT_ERR" || err.code === "CLIENT_ABORTED";
}

function clientAbortError() {
  const err = new Error("The export was cancelled before it finished.");
  err.name = "AbortError";
  err.code = "CLIENT_ABORTED";
  return err;
}

export function enrichCm2eEnvelopeHandles(envelopeBuf, source, traceId = null) {
  if (!Buffer.isBuffer(envelopeBuf) || envelopeBuf.length < 32) {
    throw new Error("Invalid CM2E envelope buffer");
  }
  if (envelopeBuf.readUInt32BE(0) !== 0x434d3245) {
    throw new Error("Unexpected magic header in CM2E envelope");
  }
  const version = envelopeBuf.readUInt32LE(4);
  if (version !== 1) {
    throw new Error(`Unsupported CM2E envelope version: ${version}`);
  }
  const cms2Offset = envelopeBuf.readUInt32LE(8);
  const cms2Len = envelopeBuf.readUInt32LE(12);
  const metadataOffset = envelopeBuf.readUInt32LE(16);
  const metadataLen = envelopeBuf.readUInt32LE(20);
  if (
    cms2Offset !== 32 ||
    cms2Offset + cms2Len > envelopeBuf.length ||
    metadataOffset !== cms2Offset + cms2Len ||
    metadataOffset + metadataLen !== envelopeBuf.length
  ) {
    throw new Error("Corrupted section bounds in CM2E envelope");
  }
  const cms2Bytes = envelopeBuf.subarray(cms2Offset, cms2Offset + cms2Len);
  const meta = JSON.parse(
    envelopeBuf.subarray(metadataOffset, metadataOffset + metadataLen).toString("utf8"),
  );
  if (meta && typeof meta === "object") {
    meta.edit_handles = enrichEditHandles(source, meta.edit_handles);
    if (!meta.trace_id && traceId) {
      meta.trace_id = traceId;
    }
  }
  const nextMetaBuf = Buffer.from(JSON.stringify(meta), "utf8");
  const out = Buffer.allocUnsafe(32 + cms2Bytes.length + nextMetaBuf.length);
  envelopeBuf.copy(out, 0, 0, 32);
  out.writeUInt32LE(32, 8);
  out.writeUInt32LE(cms2Bytes.length, 12);
  out.writeUInt32LE(32 + cms2Bytes.length, 16);
  out.writeUInt32LE(nextMetaBuf.length, 20);
  cms2Bytes.copy(out, 32);
  nextMetaBuf.copy(out, 32 + cms2Bytes.length);
  return out;
}

async function tryDaemonCompile(daemonBridge, cliBin, body, fromGraph, fileName, signal) {
  try {
    const { supported, result } = await daemonBridge.request(
      cliBin,
      fromGraph ? "compile_graph_cms2" : "compile_cms2",
      fromGraph ? { graph: body.graph, preview_only: true } : { source: body.source, preview_only: true },
      { signal, env: withTraceEnv(process.env, cliBin) },
    );
    if (signal.aborted) throw clientAbortError();
    // An unavailable envelope can also mean the daemon's evaluator cannot handle
    // this source. Let the one-shot runner provide the usual preview or diagnostics.
    if (!supported || typeof result?.cm2e_bytes !== "string") return null;
    const diagnostics = result.diagnostics;
    if (!diagnostics || !["ok", "error"].includes(diagnostics.status)) return null;
    const emitted = fromGraph ? { kcl: result.kcl_source, graph: body.graph } : undefined;
    if (emitted && (typeof emitted.kcl !== "string" || !emitted.kcl.trim())) return null;
    const envelope = enrichCm2eEnvelopeHandles(
      Buffer.from(result.cm2e_bytes, "base64"), emitted?.kcl ?? body.source, currentTraceId(),
    );
    return {
      emitted,
      build: {
        ok: diagnostics.status === "ok",
        status: diagnostics.status,
        exitCode: diagnostics.status === "ok" ? 0 : 1,
        cliBinary: path.relative(REPO_ROOT, cliBin).replace(/\\/g, "/"),
        file: fileName || "model.kcl",
        componentId: null,
        diagnostics,
        metrics: diagnostics.metrics,
        sceneMesh: null,
        cms2Envelope: envelope,
        views: {},
        stepContent: "",
        dxfContent: "",
        dxfIsCutProfile: false,
        drawingSvg: "",
        threemfBase64: "",
      },
    };
  } catch (err) {
    // Protocol/transport errors use the one-shot runner's established diagnostics.
    if (isClientAbort(signal, err)) throw clientAbortError();
    return null;
  }
}

async function runCadCliBuild(fileName, source, workspaceRoot, componentId, previewOnly = false, cadCliRunner = null, signal = null, wantCms2 = false, options = null) {
  const hasCustomRunner = typeof cadCliRunner === "function";
  const cliBin = hasCustomRunner ? (resolveCadCliBinary() ?? "cad-cli") : resolveCadCliBinary();
  if (!cliBin) {
    const err = new Error(CAD_CLI_NOT_FOUND);
    err.statusCode = 503;
    throw err;
  }
  if (signal?.aborted) throw clientAbortError();

  const exportKind = normalizeExportKindForLog(options?.exportKind);
  const webArtifact = exportKind ? STUDIO_WEB_EXPORT_ARTIFACTS[exportKind] : undefined;
  const caps = await detectCliCapabilities(cliBin, cadCliRunner);
  if (webArtifact && !caps[webArtifact.cap]) {
    const err = new Error(`This cad-cli build does not support ${exportKind.toUpperCase()} export (${webArtifact.flag}).`);
    err.statusCode = 501;
    throw err;
  }
  if (componentId && !caps.hasComponent) {
    const err = new Error("This cad-cli build does not support component export (--component).");
    err.statusCode = 501;
    throw err;
  }
  const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-"));
  // The display name never controls a filesystem path (including Windows device names).
  const kclName = "model.kcl";
  const kclPath = path.join(tmpDir, kclName);
  const stepPath = path.join(tmpDir, "output.step");
  const meshPath = path.join(tmpDir, "output.mesh.json");
  const cms2Path = path.join(tmpDir, "scene.cm2e");
  const viewsDir = path.join(tmpDir, "views");
  const dxfPath = path.join(tmpDir, "output.dxf");
  const drawingPath = path.join(tmpDir, "drawing.svg");
  const threemfPath = path.join(tmpDir, "output.3mf");
  const webArtifactPath = webArtifact ? path.join(tmpDir, webArtifact.file) : null;

  try {
    await fs.writeFile(kclPath, source, "utf8");
    await fs.mkdir(viewsDir, { recursive: true });

    const useCms2 = Boolean(wantCms2 && previewOnly && !webArtifact && caps.hasOutCms2 && !hasCustomRunner);
    const args = useCms2
      ? ["build", kclPath, "--workspace-root", workspaceRoot, "--out-cms2", cms2Path]
      : ["build", kclPath, "--workspace-root", workspaceRoot, "--out-mesh", meshPath];
    if (webArtifact) {
      args.push(webArtifact.flag, webArtifactPath);
    } else if (!previewOnly) {
      args.push("--out-step", stepPath, "--out-views", viewsDir);
      if (caps.hasOutDxf) args.push("--out-dxf", dxfPath);
      if (caps.hasOutDrawing) args.push("--out-drawing", drawingPath);
      if (caps.hasOut3mf) args.push("--out-3mf", threemfPath);
      if (options?.exportKind === "step" && !options.allowNonAuthoritativePreview && caps.hasRequireAuthoritativeStep) {
        args.push("--require-authoritative-step");
      }
    }
    if (caps.hasComponent && componentId) {
      args.push("--component", componentId);
    }
    args.push("--json");

    let stdout = "";
    let stderr = "";
    let exitCode = 0;

    try {
      if (signal?.aborted) throw clientAbortError();
      const execOptions = {
        maxBuffer: 25 * 1024 * 1024,
        timeout: 60_000,
      };
      // Custom runners and execFile both receive this. Aborting it kills the
      // production child; a runner that keeps going is discarded by the caller.
      if (signal) execOptions.signal = signal;
      const res = await execFileAsync(cliBin, args, execOptions, { subjectPath: fileName || kclName, workspaceRoot },
        hasCustomRunner ? cadCliRunner : undefined);
      if (signal?.aborted) throw clientAbortError();
      stdout = res.stdout ?? "";
      stderr = res.stderr ?? "";
    } catch (execErr) {
      if (isClientAbort(signal, execErr)) throw clientAbortError();
      exitCode = typeof execErr.code === "number" ? execErr.code : 1;
      stdout = execErr.stdout ?? "";
      stderr = execErr.stderr ?? execErr.message ?? "";
    }

    let diagnosticsReport;
    let transportError = null;
    try {
      diagnosticsReport = JSON.parse(stdout);
      if (webArtifact && !["ok", "error"].includes(diagnosticsReport?.status)) {
        throw new Error("Invalid export diagnostics");
      }
    } catch {
      // Transport/process failure: report it as such instead of a fake source diagnostic.
      const rawMessage = String(stderr || stdout || "cad-cli failed without JSON output");
      transportError = {
        message: (webArtifact ? sanitizeExportMessage(rawMessage) : rawMessage).slice(0, 2000),
        exit_code: exitCode,
      };
      diagnosticsReport = {
        status: "error",
        file: fileName || kclName,
        diagnostics: [
          {
            code: "R011_IPC_FAILED",
            severity: "error",
            message: transportError.message,
            span: null,
          },
        ],
        transport_error: transportError.message,
        trace_id: currentTraceId(),
        code: "R011_IPC_FAILED",
        metrics: {
          watertight: false,
          volume_mm3: 0,
          bbox_mm: { min: [0, 0, 0], max: [0, 0, 0] },
          face_count: 0,
          edge_count: 0,
        },
      };
    }

    if (webArtifact) {
      const label = exportKind.toUpperCase();
      const nonAuthoritativeIges = exportKind === "iges" && diagnosticsReport.metrics?.kernel_authoritative === false;
      const diagnostics = (Array.isArray(diagnosticsReport.diagnostics) ? diagnosticsReport.diagnostics : [])
        .map((item) => typeof item?.message === "string" ? { ...item, message: sanitizeExportMessage(item.message) } : item);
      const content = !nonAuthoritativeIges && diagnosticsReport.status === "ok" && exitCode === 0
        ? await fs.readFile(webArtifactPath, { encoding: webArtifact.encoding, signal: signal ?? undefined }).catch((error) => {
            if (isClientAbort(signal, error)) throw clientAbortError();
            if (error.code !== "ENOENT") throw httpError(500, `无法读取 ${label} 导出文件。`);
            return "";
          })
        : "";
      if (signal?.aborted) throw clientAbortError();
      const ok = Boolean(content.trim());
      if (!ok && !diagnostics.some((item) => item?.severity === "error")) {
        diagnostics.push({
          code: "E401_EXPORT_FAILED",
          severity: "error",
          message: nonAuthoritativeIges ? "IGES 导出需要精确 OCCT 实体；解析预览内核不支持此格式。" : `cad-cli 未生成可下载的 ${label} 文件。`,
          span: null,
        });
      }
      const status = ok ? "ok" : "error";
      return {
        ok,
        status,
        exitCode,
        file: sanitizeExportMessage(fileName || kclName),
        componentId: componentId || null,
        diagnostics: {
          ...diagnosticsReport,
          file: sanitizeExportMessage(fileName || kclName),
          status,
          diagnostics,
        },
        ...(transportError
          ? { transport_error: transportError.message, trace_id: currentTraceId(), code: "R011_IPC_FAILED" }
          : {}),
        [webArtifact.field]: ok ? content : "",
      };
    }

    let sceneMesh = null;
    if (existsSync(meshPath)) {
      const rawMesh = JSON.parse(await fs.readFile(meshPath, "utf8"));
      sceneMesh = {
        ...rawMesh,
        edit_handles: enrichEditHandles(source, rawMesh.edit_handles),
      };
    }

    let cms2Envelope = null;
    if (useCms2 && existsSync(cms2Path)) {
      const rawCms2 = await fs.readFile(cms2Path);
      cms2Envelope = enrichCm2eEnvelopeHandles(rawCms2, source, currentTraceId());
    }

    let stepContent = "";
    if (existsSync(stepPath)) {
      stepContent = await fs.readFile(stepPath, "utf8");
    }

    const stepExport = Array.isArray(diagnosticsReport?.exports)
      ? diagnosticsReport.exports.find((entry) => entry?.kind === "step")
      : null;
    let stepAuthoritative = stepExport?.authoritative ?? diagnosticsReport?.metrics?.kernel_authoritative;
    let stepMessage = typeof stepExport?.message === "string" && stepExport.message.trim()
      ? stepExport.message
      : undefined;

    if (!previewOnly && options?.exportKind === "step") {
      const nonAuthRejectMessage =
        "当前为解析预览内核，不能将结果作为权威 STEP AP242 导出。若仅需非权威预览 STEP，请在界面确认后再导出。";
      const isExplicitNonAuthoritative =
        stepExport?.authoritative === false ||
        diagnosticsReport?.metrics?.kernel_authoritative === false;
      if (!options.allowNonAuthoritativePreview && isExplicitNonAuthoritative) {
        stepContent = "";
        stepAuthoritative = false;
        stepMessage = undefined;
        if (!Array.isArray(diagnosticsReport.diagnostics)) {
          diagnosticsReport.diagnostics = [];
        }
        const alreadyPresent = diagnosticsReport.diagnostics.some(
          (item) => item?.severity === "error" && (item?.code === "E401_EXPORT_FAILED" || item?.message === nonAuthRejectMessage),
        );
        if (!alreadyPresent) {
          diagnosticsReport.diagnostics.push({
            code: "E401_EXPORT_FAILED",
            severity: "error",
            message: nonAuthRejectMessage,
            span: null,
          });
        }
        diagnosticsReport.status = "error";
      } else if (
        options.allowNonAuthoritativePreview &&
        isExplicitNonAuthoritative &&
        stepContent &&
        !stepMessage
      ) {
        stepMessage = "已导出非权威预览 STEP。该文件不是精确 OCCT B-Rep。";
      }
    }

    const views = {};
    for (const viewName of ["front", "top", "right", "iso"]) {
      const svgPath = path.join(viewsDir, `${viewName}.svg`);
      if (existsSync(svgPath)) {
        views[viewName] = await fs.readFile(svgPath, "utf8");
      }
    }

    const buildOk = diagnosticsReport.status === "ok" && exitCode === 0;

    let dxfContent = "";
    if (existsSync(dxfPath)) {
      dxfContent = await fs.readFile(dxfPath, "utf8");
    } else if (buildOk && !previewOnly && sceneMesh && !caps.hasOutDxf) {
      dxfContent = generateFallbackDxfFromMesh(sceneMesh);
    }

    let drawingSvg = "";
    if (existsSync(drawingPath)) {
      drawingSvg = await fs.readFile(drawingPath, "utf8");
    } else if (buildOk && !previewOnly && sceneMesh && diagnosticsReport?.metrics) {
      drawingSvg = generateFallbackDrawingSvg(
        sceneMesh,
        diagnosticsReport.metrics,
        views,
      );
    }

    let threemfBase64 = "";
    if (existsSync(threemfPath)) {
      threemfBase64 = (await fs.readFile(threemfPath)).toString("base64");
    }

    if (signal?.aborted) throw clientAbortError();

    return {
      ok: buildOk,
      status: buildOk ? "ok" : "error",
      exitCode,
      cliBinary: path.relative(REPO_ROOT, cliBin).replace(/\\/g, "/"),
      file: fileName || kclName,
      componentId: componentId || null,
      diagnostics: diagnosticsReport,
      ...(transportError
        ? { transport_error: transportError.message, trace_id: currentTraceId(), code: "R011_IPC_FAILED" }
        : {}),
      metrics: diagnosticsReport.metrics,
      sceneMesh,
      ...(cms2Envelope ? { cms2Envelope } : {}),
      views,
      stepContent,
      ...(stepAuthoritative !== undefined ? { stepAuthoritative } : {}),
      ...(stepMessage !== undefined ? { stepMessage } : {}),
      dxfContent,
      dxfIsCutProfile: existsSync(dxfPath),
      drawingSvg,
      threemfBase64,
    };
  } finally {
    await fs.rm(tmpDir, { recursive: true, force: true });
  }
}

async function runLspQuery(fileName, source, workspaceRoot, line, col, locale) {
  const cliBin = resolveCadCliBinary();
  if (cliBin) {
    const caps = await detectCliCapabilities(cliBin);
    if (caps.hasLsp) {
      const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-lsp-"));
      const kclPath = path.join(tmpDir, "query.kcl");
      try {
        await fs.writeFile(kclPath, source, "utf8");
        const args = ["lsp", kclPath, "--workspace-root", workspaceRoot];
        if (typeof line === "number" && typeof col === "number") {
          args.push("--line", String(line), "--col", String(col));
        }
        args.push("--json");
        const { stdout } = await execFileAsync(cliBin, args, {
          maxBuffer: 5 * 1024 * 1024,
          env: buildCliLocaleEnv(locale),
        }).catch((err) => ({ stdout: err.stdout }));
        const parsed = JSON.parse(stdout || "null");
        if (Array.isArray(parsed?.completions)) {
          return { ...parsed, backend: "cad-cli-lsp", file: fileName || "query.kcl" };
        }
      } catch {
        // Fall through to built-in analyzer if cad-cli lsp fails
      } finally {
        await fs.rm(tmpDir, { recursive: true, force: true });
      }
    }
  }
  return {
    file: fileName || "query.kcl",
    ...analyzeKclLspFallback(source, line ?? 1, col ?? 1, normalizeBcp47Locale(locale) ?? undefined),
  };
}

async function readBody(req, limit) {
  if (Number(req.headers["content-length"]) > limit) {
    req.resume();
    throw httpError(413, "Request body is too large");
  }
  const chunks = [];
  let size = 0;
  for await (const chunk of req.iterator({ destroyOnReturn: false })) {
    size += chunk.length;
    if (size > limit) {
      req.resume();
      throw httpError(413, "Request body is too large");
    }
    chunks.push(chunk);
  }
  return Buffer.concat(chunks, size);
}

async function readJsonBody(req, maxBytes = MAX_JSON_BYTES) {
  const raw = await readBody(req, maxBytes);
  if (!raw.length) return {};
  let value;
  try { value = JSON.parse(raw.toString("utf8")); } catch { throw httpError(400, "Invalid JSON request body"); }
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw httpError(400, "Expected a JSON object");
  }
  return value;
}

function sendJson(res, statusCode, payload) {
  const exitCode = payload?.exit_code ?? payload?.exitCode;
  const body = JSON.stringify(statusCode >= 400 && Number.isInteger(exitCode)
    ? { ...payload, exit_code: exitCode, exitCode }
    : payload);
  res.writeHead(statusCode, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
  });
  res.end(body);
}

// Project paths from HTTP clients stay inside workspaceRoot.
// Absolute paths, `..` segments, and null bytes are rejected before cad-cli runs.
function isAbsoluteProjectPath(value) {
  return path.win32.isAbsolute(value)
    || path.posix.isAbsolute(value)
    || /^[A-Za-z]:/.test(value);
}

function isInsideWorkspace(root, candidate) {
  const stripExtended = (input) => path.resolve(input).replace(/^\\\\\?\\/, "");
  const relative = path.relative(stripExtended(root), stripExtended(candidate));
  return relative === ""
    || (relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative));
}

function assertWorkspaceRelative(value, fieldName) {
  if (typeof value !== "string" || value.length === 0) {
    throw httpError(400, `Expected '${fieldName}' to be a workspace-relative path`);
  }
  if (value.includes("\0")) {
    throw httpError(400, `Expected '${fieldName}' to be a workspace-relative path without a null byte`);
  }
  if (isAbsoluteProjectPath(value)) {
    throw httpError(400, `Expected '${fieldName}' to be a workspace-relative path`);
  }
  if (value.split(/[\\/]/).includes("..")) {
    throw httpError(400, `Expected '${fieldName}' to stay inside the workspace`);
  }
}

function lexicalProjectPath(root, relativePath, fieldName) {
  assertWorkspaceRelative(relativePath, fieldName);
  const resolved = path.resolve(root, relativePath);
  if (!isInsideWorkspace(root, resolved)) {
    throw httpError(400, `Expected '${fieldName}' to stay inside the workspace`);
  }
  return resolved;
}

async function canonicalProjectPath(root, relativePath, fieldName) {
  const lexical = lexicalProjectPath(root, relativePath, fieldName);
  const pending = [];
  let cursor = lexical;
  for (;;) {
    try {
      const real = await fs.realpath(cursor);
      if (!isInsideWorkspace(root, real)) {
        throw httpError(400, `Expected '${fieldName}' to stay inside the workspace`);
      }
      let resolved = real;
      for (let index = pending.length - 1; index >= 0; index -= 1) {
        resolved = path.join(resolved, pending[index]);
      }
      if (!isInsideWorkspace(root, resolved)) {
        throw httpError(400, `Expected '${fieldName}' to stay inside the workspace`);
      }
      return resolved;
    } catch (err) {
      if (err?.statusCode) throw err;
      if (err?.code !== "ENOENT") throw err;
      if (path.resolve(cursor) === path.resolve(root)) return lexical;
      pending.push(path.basename(cursor));
      const parent = path.dirname(cursor);
      if (parent === cursor) return lexical;
      cursor = parent;
    }
  }
}

function requireProjectName(name) {
  if (typeof name !== "string" || name.trim() === "" || name.includes("\0")) {
    throw httpError(400, "Expected a non-empty project name");
  }
  return name;
}

function textFromStdio(value) {
  if (typeof value === "string") return value;
  if (Buffer.isBuffer(value)) return value.toString("utf8");
  return "";
}

function tryParseProjectJson(stdout) {
  try {
    const value = JSON.parse(textFromStdio(stdout));
    if (!value || typeof value !== "object" || Array.isArray(value)) return null;
    return value;
  } catch {
    return null;
  }
}

function parseProjectCliJson(stdout) {
  const parsed = tryParseProjectJson(stdout);
  if (!parsed) {
    const message = "cad-cli returned invalid JSON";
    throw Object.assign(httpError(502, message), {
      code: "R011_IPC_FAILED",
      payload: {
        error: message,
        code: "R011_IPC_FAILED",
        transport_error: message,
        trace_id: currentTraceId(),
        exit_code: 0,
      },
    });
  }
  return parsed;
}

async function runProjectCli(args, json, { acceptVerificationFailure = false, signal, locale } = {}) {
  const cliBin = resolveCadCliBinary();
  if (!cliBin) {
    throw httpError(503, CAD_CLI_NOT_FOUND);
  }
  try {
    const result = await execFileAsync(cliBin, args, {
      timeout: 30_000,
      maxBuffer: 8 * 1024 * 1024,
      signal,
      env: buildCliLocaleEnv(locale),
    });
    return json ? parseProjectCliJson(result.stdout) : textFromStdio(result.stdout);
  } catch (err) {
    if (isClientAbort(signal, err) || err?.statusCode) throw err;
    if (err?.code === "ENOENT") {
      throw httpError(503, CAD_CLI_NOT_FOUND);
    }
    if (err?.killed || err?.signal || err?.code === "ERR_CHILD_PROCESS_STDIO_MAXBUFFER") {
      const message = "cad-cli project command exceeded time or output limits";
      throw Object.assign(httpError(502, message), {
        code: "R011_IPC_FAILED",
        payload: {
          error: message,
          code: "R011_IPC_FAILED",
          transport_error: message,
          trace_id: currentTraceId(),
          exit_code: typeof err?.code === "number" ? err.code : 1,
        },
      });
    }
    const stdout = textFromStdio(err?.stdout);
    const stderr = textFromStdio(err?.stderr);
    const exitCode = typeof err?.code === "number" ? err.code : 1;
    if (json) {
      const parsed = tryParseProjectJson(stdout);
      if (parsed) {
        // `verify` exits 1 for a valid failing gate. Other command failures still throw.
        if (acceptVerificationFailure && err.code === 1 && parsed.report?.overall_status === "FAIL") {
          return parsed;
        }
        throw Object.assign(httpError(422, "cad-cli project command failed"), {
          payload: { ...parsed, exit_code: exitCode },
        });
      }
    }
    const rawMessage = stderr.trim() || stdout.trim() || err?.message || "cad-cli project command failed";
    const safeMessage = String(rawMessage).slice(0, 2000);
    throw Object.assign(httpError(502, safeMessage), {
      code: "R011_IPC_FAILED",
      payload: {
        error: safeMessage,
        code: "R011_IPC_FAILED",
        transport_error: safeMessage,
        trace_id: currentTraceId(),
        exit_code: exitCode,
      },
    });
  }
}

const PROJECT_INIT_FORMAT_TO_CLI = new Map([
  ["directory", "directory"],
  ["sharded_directory", "sharded-dir"],
  ["sharded-dir", "sharded-dir"],
  ["sqlite", "sqlite"],
  ["archive", "archive"],
]);
const projectWriteLocks = new Map();

function normalizeProjectLockKey(absPath) {
  const resolved = path.resolve(absPath);
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

async function withProjectWriteLock(absPath, task) {
  const key = normalizeProjectLockKey(absPath);
  const previous = projectWriteLocks.get(key) ?? Promise.resolve();
  let releaseCurrent;
  const current = new Promise((resolve) => {
    releaseCurrent = resolve;
  });
  const tail = previous.then(() => current, () => current);
  projectWriteLocks.set(key, tail);
  await previous.catch(() => {});
  try {
    return await task();
  } finally {
    releaseCurrent();
    if (projectWriteLocks.get(key) === tail) {
      projectWriteLocks.delete(key);
    }
  }
}

function projectRevisionConflict(message, payload) {
  const code = "E409_REVISION_CONFLICT";
  const error = message.includes(code) ? message : `${code}: ${message}`;
  return Object.assign(httpError(409, error), { payload: { ...payload, code, error } });
}

function projectExpectedBranch(body) {
  const expected = body?.expected_branch ?? body?.expectedBranch ?? body?.branch;
  if (expected === undefined) return undefined;
  if (body?.branch !== undefined && body.branch !== expected) {
    throw projectRevisionConflict("branch and expected_branch disagree");
  }
  return requireSafeBranchName(expected, "expected_branch");
}

async function runProjectCasCli(cliRunner, args) {
  try {
    return await cliRunner(args, true);
  } catch (err) {
    const msg = err?.payload?.message ?? err?.payload?.error ?? (err instanceof Error ? err.message : String(err));
    if (typeof msg === "string" && (msg.includes("E409_REVISION_CONFLICT") || /revision conflict/i.test(msg))) {
      throw projectRevisionConflict(msg, err?.payload);
    }
    throw err;
  }
}
const VALID_BRANCH_ACTIONS = new Set([
  "list",
  "create",
  "checkout",
  "rollback",
  "diff",
  "commit_preview",
  "discard_preview",
]);
const VALID_PREVIEW_ACTIONS = new Set(["diff", "commit_preview", "discard_preview"]);
const VALID_BRANCH_PURPOSES = new Set(["user", "ai_candidate"]);
const SAFE_BRANCH_NAME = /^[A-Za-z0-9_][A-Za-z0-9._/-]{0,127}$/;
const SAFE_NODE_ID = /^[A-Za-z0-9_][A-Za-z0-9._:/-]{0,127}$/;

function requireSafeBranchName(value, fieldName) {
  if (
    typeof value !== "string"
    || !SAFE_BRANCH_NAME.test(value)
    || value.includes("..")
    || value.includes("//")
    || value.endsWith("/")
    || value.endsWith(".")
  ) {
    throw httpError(400, `Expected '${fieldName}' to be a valid branch name`);
  }
  return value;
}

function requireSafeNodeIdList(value, fieldName) {
  if (!Array.isArray(value) || value.length === 0 || value.length > 256) {
    throw httpError(400, `Expected '${fieldName}' to contain between 1 and 256 node IDs`);
  }
  const out = [];
  for (const item of value) {
    if (typeof item !== "string" || !SAFE_NODE_ID.test(item) || item.includes("..")) {
      throw httpError(400, `Expected '${fieldName}' items to be valid node IDs`);
    }
    out.push(item);
  }
  return out;
}

function optionalNonNegativeInt(value, fieldName, fallback, max = 1_000_000) {
  if (value === undefined) return fallback;
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0 || value > max) {
    throw httpError(400, `Expected '${fieldName}' to be an integer between 0 and ${max}`);
  }
  return value;
}

async function runProjectInit(root, body, cliRunner = runProjectCli) {
  const absDir = await canonicalProjectPath(root, body?.relativeDir, "relativeDir");
  const name = requireProjectName(body?.name);
  const args = ["project", "init", absDir, "--name", name];
  if (body?.format !== undefined) {
    if (typeof body.format !== "string" || !PROJECT_INIT_FORMAT_TO_CLI.has(body.format)) {
      throw httpError(
        400,
        "Expected 'format' to be one of directory, sharded_directory, sqlite, or archive",
      );
    }
    args.push("--format", PROJECT_INIT_FORMAT_TO_CLI.get(body.format));
  }
  args.push("--json");
  return cliRunner(args, true);
}

async function runProjectInspect(root, body, cliRunner = runProjectCli) {
  const absPath = await canonicalProjectPath(root, body?.relativePath, "relativePath");
  return cliRunner(["project", "inspect", absPath, "--json"], true);
}

async function runProjectApplyPatch(root, body, cliRunner = runProjectCli) {
  const absPath = await canonicalProjectPath(root, body?.relativePath, "relativePath");
  const patch = body?.patch;
  if (!patch || typeof patch !== "object" || Array.isArray(patch)) {
    throw httpError(400, "Expected a GraphPatch object in 'patch'");
  }
  const branch = body?.branch !== undefined
    ? requireSafeBranchName(body.branch, "branch")
    : undefined;
  const expectedSeq = optionalNonNegativeInt(
    body?.expected_seq ?? body?.expectedSeq,
    "expected_seq",
    undefined,
    Number.MAX_SAFE_INTEGER,
  );
  return withProjectWriteLock(absPath, async () => {
    const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-project-patch-"));
    try {
      const patchFile = path.join(tmpDir, "patch.json");
      await fs.writeFile(patchFile, JSON.stringify(patch), "utf8");
      const args = ["project", "apply-patch", absPath, "--patch", patchFile];
      if (branch !== undefined) {
        args.push("--branch", branch);
      }
      if (expectedSeq !== undefined) {
        args.push("--expected-seq", String(expectedSeq));
      }
      args.push("--json");
      return await runProjectCasCli(cliRunner, args);
    } finally {
      await fs.rm(tmpDir, { recursive: true, force: true });
    }
  });
}

async function runProjectEmitKcl(root, body, cliRunner = runProjectCli) {
  const absPath = await canonicalProjectPath(root, body?.relativePath, "relativePath");
  const kcl = await cliRunner(["project", "emit-kcl", absPath], false);
  return { ok: true, kcl };
}

async function runProjectPreviewBranchOp(root, body, action, mcpToolRunner = null) {
  if (!VALID_PREVIEW_ACTIONS.has(action)) {
    throw httpError(400, "Expected preview action to be one of diff, commit_preview, or discard_preview");
  }
  const relPath = body?.relativePath ?? body?.projectPath ?? body?.project_path;
  const absPath = await canonicalProjectPath(root, relPath, "relativePath");
  const rawBranch = body?.branchName ?? body?.branch;
  const branchName = requireSafeBranchName(rawBranch, "branchName");
  if ((action === "commit_preview" || action === "discard_preview") && branchName === "main") {
    throw httpError(400, `Cannot run '${action}' on protected branch 'main'`);
  }
  const expectedRevision = optionalNonNegativeInt(body?.expected_revision, "expected_revision", undefined, Number.MAX_SAFE_INTEGER);
  const branchRevision = optionalNonNegativeInt(body?.branch_revision, "branch_revision", undefined, Number.MAX_SAFE_INTEGER);
  const mainRevision = optionalNonNegativeInt(body?.main_revision, "main_revision", undefined, Number.MAX_SAFE_INTEGER);
  const run = () => aiRoutes.runMcpToolCalls({
    workspaceRoot: root,
    projectPath: absPath,
    runner: mcpToolRunner,
    calls: [
      {
        name: "cad_branch_control",
        arguments: {
          action,
          branch: branchName,
          ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
          ...(branchRevision !== undefined ? { expected_branch_revision: branchRevision } : {}),
          ...(mainRevision !== undefined ? { expected_main_revision: mainRevision } : {}),
        },
      },
    ],
  });
  const [result] = await (action === "diff" ? run() : withProjectWriteLock(absPath, run));
  return {
    ok: true,
    action,
    branch: branchName,
    ...(result && typeof result === "object" ? result : { result }),
  };
}

async function runProjectBranch(root, body, cliRunner = runProjectCli, mcpToolRunner = null) {
  const absPath = await canonicalProjectPath(root, body?.relativePath, "relativePath");
  const action = body?.action;
  if (typeof action !== "string" || !VALID_BRANCH_ACTIONS.has(action)) {
    throw httpError(
      400,
      "Expected 'action' to be one of list, create, checkout, rollback, diff, commit_preview, or discard_preview",
    );
  }
  if (VALID_PREVIEW_ACTIONS.has(action)) {
    return runProjectPreviewBranchOp(root, body, action, mcpToolRunner);
  }
  if (action === "list") {
    return cliRunner(["project", "branch", absPath, "list", "--json"], true);
  }
  if (action === "create") {
    const branchName = requireSafeBranchName(body?.branchName, "branchName");
    const args = ["project", "branch", absPath, "create", branchName];
    if (body?.fromBranch !== undefined) {
      args.push("--from", requireSafeBranchName(body.fromBranch, "fromBranch"));
    }
    if (body?.purpose !== undefined) {
      if (typeof body.purpose !== "string" || !VALID_BRANCH_PURPOSES.has(body.purpose)) {
        throw httpError(400, "Expected 'purpose' to be one of user or ai_candidate");
      }
      args.push("--purpose", body.purpose);
    }
    args.push("--json");
    return cliRunner(args, true);
  }
  if (action === "checkout") {
    const branchName = requireSafeBranchName(body?.branchName, "branchName");
    return withProjectWriteLock(absPath, () =>
      cliRunner(["project", "branch", absPath, "checkout", branchName, "--json"], true));
  }
  const toSeq = optionalNonNegativeInt(body?.toSeq, "toSeq", undefined, Number.MAX_SAFE_INTEGER);
  if (toSeq === undefined) {
    throw httpError(400, "Expected 'toSeq' to be a non-negative integer for rollback");
  }
  const args = ["project", "branch", absPath, "rollback", "--to-seq", String(toSeq)];
  if (body.branchName != null) {
    args.push("--branch", requireSafeBranchName(body.branchName, "branchName"));
  }
  return withProjectWriteLock(absPath, () => cliRunner([...args, "--json"], true));
}

async function runProjectSliceContext(root, body, cliRunner = runProjectCli) {
  const absPath = await canonicalProjectPath(root, body?.relativePath, "relativePath");
  const focusNodes = requireSafeNodeIdList(body?.focusNodes, "focusNodes");
  const up = optionalNonNegativeInt(body?.upstreamDepth, "upstreamDepth", 1, 1000);
  const down = optionalNonNegativeInt(body?.downstreamDepth, "downstreamDepth", 1, 1000);
  if (body?.ensureValidClosure !== undefined && typeof body.ensureValidClosure !== "boolean") {
    throw httpError(400, "Expected 'ensureValidClosure' to be a boolean");
  }
  const args = [
    "project",
    "slice-context",
    absPath,
    "--focus",
    focusNodes.join(","),
    "--up",
    String(up),
    "--down",
    String(down),
  ];
  if (body?.ensureValidClosure === false) {
    args.push("--no-closure");
  }
  args.push("--json");
  return cliRunner(args, true);
}

async function runProjectVacuum(root, body, cliRunner = runProjectCli) {
  const absPath = await canonicalProjectPath(root, body?.relativePath, "relativePath");
  const keepRecent = optionalNonNegativeInt(
    body?.keepRecentOplog,
    "keepRecentOplog",
    undefined,
    1_000_000,
  );
  const args = ["project", "vacuum", absPath];
  if (keepRecent !== undefined) {
    args.push("--keep-recent-oplog", String(keepRecent));
  }
  args.push("--json");
  return cliRunner(args, true);
}

async function runProjectPackAndGo(root, body, cliRunner = runProjectCli) {
  const absPath = await canonicalProjectPath(root, body?.relativePath, "relativePath");
  const absOut = await canonicalProjectPath(root, body?.outputRelativePath, "outputRelativePath");
  if (path.resolve(absPath) === path.resolve(absOut)) {
    throw httpError(400, "Expected 'outputRelativePath' to differ from 'relativePath'");
  }
  return cliRunner(
    ["project", "pack-and-go", absPath, "--workspace-root", root, "--out", absOut, "--json"],
    true,
  );
}

const MAX_WEB_AICAD_IMPORT_BYTES = 32 * 1024 * 1024;

function normalizeAicadDocumentKind(value) {
  if (value === undefined || value === null || value === "") return undefined;
  if (value === "part" || value === "assembly") return value;
  throw httpError(400, "Expected 'document_kind' to be 'part' or 'assembly'");
}

function validateAicadFileName(rawName) {
  if (typeof rawName !== "string" || !rawName.trim()) {
    throw httpError(400, "Expected non-empty 'file_name'");
  }
  const trimmed = rawName.trim();
  if (
    trimmed.includes("/")
    || trimmed.includes("\\")
    || trimmed.includes("..")
    || /[<>:"|?*\u0000-\u001f\u007f]/.test(trimmed)
    || !trimmed.toLowerCase().endsWith(".aicad")
    || trimmed.toLowerCase() === ".aicad"
  ) {
    throw httpError(400, "请选择有效的 .aicad 工程文件名");
  }
  return trimmed;
}

async function runProjectImportAicad(root, body, cliRunner = runProjectCli) {
  const leaf = validateAicadFileName(body?.file_name);
  const encoded = body?.contents_base64;
  if (typeof encoded !== "string" || !encoded.trim()) {
    throw httpError(400, "Expected non-empty 'contents_base64'");
  }
  const bytes = Buffer.from(encoded, "base64");
  if (bytes.length === 0) {
    throw httpError(400, "无效的 .aicad 文件内容");
  }
  if (bytes.length > MAX_WEB_AICAD_IMPORT_BYTES) {
    throw httpError(413, "aicad 文件不能超过 32 MiB");
  }
  const relativeTarget = `imports/${leaf}`;
  const absTarget = await canonicalProjectPath(root, relativeTarget, "file_name");
  return withProjectWriteLock(absTarget, async () => {
    await fs.mkdir(path.dirname(absTarget), { recursive: true });

    const stagingName = `.import-staging-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}-${leaf}`;
    const stagingPath = path.join(path.dirname(absTarget), stagingName);
    try {
      await fs.writeFile(stagingPath, bytes);
      const opened = await cliRunner(["project", "open-document", stagingPath, "--json"], true);
      await fs.rm(`${absTarget}-wal`, { force: true }).catch(() => {});
      await fs.rm(`${absTarget}-shm`, { force: true }).catch(() => {});
      await fs.rename(stagingPath, absTarget);
      return {
        ...opened,
        project_path: relativeTarget,
        document_id: relativeTarget,
      };
    } catch (err) {
      await fs.rm(stagingPath, { force: true }).catch(() => {});
      throw err;
    }
  });
}

function projectDocumentHistory(history) {
  // SQLite stores the initial graph at sequence zero without an oplog row.
  return history?.head_seq === 1 && history.oplog_len === 1 && history.previous_seq == null
    ? { ...history, previous_seq: 0, can_rollback: true }
    : history;
}

async function runProjectOpenAicad(root, body, cliRunner = runProjectCli, { undo = false } = {}) {
  const relPath = body?.project_path ?? body?.relativePath ?? body?.projectPath;
  const rawPath = typeof relPath === "string" ? relPath.trim() : "";
  if (!rawPath) {
    throw httpError(400, "Expected non-empty 'project_path'");
  }
  const absPath = await canonicalProjectPath(root, rawPath, "project_path");
  const openArgs = ["project", "open-document", absPath, "--json"];
  const execute = async () => {
    let opened = await cliRunner(openArgs, true);
    let restoredRevision;
    if (undo) {
      const history = projectDocumentHistory(opened.history);
      const expectedBranch = projectExpectedBranch(body);
      if (expectedBranch !== undefined && expectedBranch !== history?.branch) {
        throw projectRevisionConflict(`expected branch '${expectedBranch}', found '${history?.branch ?? "unknown"}'`);
      }
      const expectedSeq = optionalNonNegativeInt(
        body?.expected_seq ?? body?.expectedSeq,
        "expected_seq", history?.head_seq ?? undefined, Number.MAX_SAFE_INTEGER,
      );
      if (expectedSeq !== undefined && expectedSeq !== history?.head_seq) {
        throw projectRevisionConflict(`expected sequence ${expectedSeq}, found ${history?.head_seq ?? "unknown"}`);
      }
      restoredRevision = history?.previous_seq;
      if (!Number.isSafeInteger(restoredRevision) || restoredRevision < 0) {
        throw httpError(422, "No container modeling history to undo");
      }
      const rollbackArgs = [
        "project",
        "branch",
        absPath,
        "rollback",
        "--to-seq",
        String(restoredRevision),
      ];
      if (expectedSeq !== undefined) rollbackArgs.push("--expected-seq", String(expectedSeq));
      rollbackArgs.push("--json");
      await runProjectCasCli(cliRunner, rollbackArgs);
      opened = await cliRunner(openArgs, true);
    }
    const displayPath = path.relative(root, absPath).split(path.sep).join("/");
    const normalizedProjectPath = displayPath || rawPath;
    return {
      ...opened,
      ...(opened.history ? { history: projectDocumentHistory(opened.history) } : {}),
      project_path: normalizedProjectPath,
      document_id: normalizedProjectPath,
      ...(undo ? { restored_revision: restoredRevision, kcl: opened.source } : {}),
    };
  };
  return undo ? withProjectWriteLock(absPath, execute) : execute();
}

async function runProjectSaveAicad(workspaceRoot, body, cliRunner, { supportsProjectSaveGraph, supportsProjectSaveSnapshot }) {
  const rawProjectPath = typeof body?.project_path === "string" ? body.project_path.trim() : "";
  if (!rawProjectPath) {
    throw httpError(400, "Expected non-empty 'project_path'");
  }
  const projectName = requireProjectName(body?.project_name);
  if (typeof body?.source !== "string") {
    throw httpError(400, "Expected string 'source'");
  }
  const hasGraph = body?.graph !== undefined;
  if (hasGraph && (!body.graph || typeof body.graph !== "object" || Array.isArray(body.graph))) {
    throw httpError(400, "Expected 'graph' to be a CanonicalGraph object");
  }
  const documentKind = normalizeAicadDocumentKind(body?.document_kind);
  const rawRequestId = body?.request_id ?? body?.requestId ?? body?.trace_id ?? body?.traceId ?? currentTraceId();
  const requestId = typeof rawRequestId === "string" && rawRequestId.trim() ? rawRequestId.trim() : undefined;
  const rawClientRevision = body?.client_revision ?? body?.clientRevision;
  const clientRevision =
    typeof rawClientRevision === "number" && Number.isSafeInteger(rawClientRevision) && rawClientRevision >= 0
      ? rawClientRevision
      : undefined;
  const expectedSeq = optionalNonNegativeInt(
    body?.expected_seq ?? body?.expectedSeq,
    "expected_seq",
    undefined,
    Number.MAX_SAFE_INTEGER,
  );
  const expectedBranch = projectExpectedBranch(body);
  const traceId = (typeof body?.trace_id === "string" && body.trace_id.trim()) || currentTraceId() || undefined;
  if (hasGraph && !await supportsProjectSaveGraph()) {
    throw httpError(501, "The configured cad-cli does not support atomic `project save-document --graph`. Upgrade or rebuild cad-cli before saving graph edits.");
  }
  const root = await workspaceRoot();
  const absPath = await canonicalProjectPath(root, rawProjectPath, "project_path");
  const normalizedProjectPath = path.relative(root, absPath).split(path.sep).join("/") || rawProjectPath;
  const documentId = body?.document_id ?? body?.documentId;
  if (documentId !== undefined && documentId !== normalizedProjectPath) {
    throw httpError(409, "Save does not target the requested document");
  }
  const snapshotSupported = await supportsProjectSaveSnapshot();
  return withProjectWriteLock(absPath, async () => {
    await fs.mkdir(path.dirname(absPath), { recursive: true });
    const existing = snapshotSupported ? await fs.stat(absPath).catch((error) => {
      if (error?.code !== "ENOENT") throw error;
    }) : undefined;

    const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-save-aicad-"));
    try {
      const kclFile = path.join(tmpDir, "document.kcl");
      await fs.writeFile(kclFile, body.source, "utf8");
      const args = ["project", "save-document", absPath, "--name", projectName, "--kcl", kclFile];
      if (hasGraph) {
        const graphFile = path.join(tmpDir, "graph.json");
        await fs.writeFile(graphFile, JSON.stringify(body.graph), "utf8");
        args.push("--graph", graphFile);
      }
      if (documentKind) {
        args.push("--document-kind", documentKind);
      }
      if (expectedSeq !== undefined) {
        args.push("--expected-seq", String(expectedSeq));
      }
      if (expectedBranch !== undefined) args.push("--expected-branch", expectedBranch);
      const snapshotPath = snapshotSupported && !existing?.isDirectory()
        ? path.join(tmpDir, "snapshot.aicad") : undefined;
      if (snapshotPath) args.push("--out-snapshot", snapshotPath);
      args.push("--json");
      const saved = await runProjectCasCli(cliRunner, args);

      let contentsBase64;
      if (snapshotPath) {
        const stat = await fs.stat(snapshotPath);
        if (stat.size <= MAX_WEB_AICAD_IMPORT_BYTES) {
          contentsBase64 = (await fs.readFile(snapshotPath)).toString("base64");
        }
      }
      return {
        ...saved,
        ...(saved?.history ? { history: projectDocumentHistory(saved.history) } : {}),
        project_path: normalizedProjectPath,
        document_id: normalizedProjectPath,
        ...(requestId ? { request_id: requestId } : {}),
        ...(traceId ? { trace_id: traceId } : {}),
        ...(clientRevision !== undefined ? { client_revision: clientRevision } : {}),
        ...(typeof saved?.source === "string" ? { source: saved.source } : {}),
        ...(saved?.graph && typeof saved.graph === "object" ? { graph: saved.graph } : {}),
        ...(contentsBase64 ? { contents_base64: contentsBase64 } : {}),
      };
    } finally {
      await fs.rm(tmpDir, { recursive: true, force: true }).catch(() => {});
    }
  });
}

const DRAWING_STANDARD_CLI_ARGS = new Map([
  ["gbt", "gbt"],
  ["gb/t", "gbt"],
  ["din_iso", "din-iso"],
  ["din-iso", "din-iso"],
  ["din", "din-iso"],
  ["iso", "din-iso"],
  ["jis", "jis"],
  ["asme", "asme"],
  ["ansi", "asme"],
]);

const PROJECTION_CLI_ARGS = new Map([
  ["first_angle", "first-angle"],
  ["first-angle", "first-angle"],
  ["third_angle", "third-angle"],
  ["third-angle", "third-angle"],
]);

const PDF_FONT_MODE_CLI_ARGS = new Map([
  ["embed_subset", "embed-subset"],
  ["embed-subset", "embed-subset"],
  ["reference_only", "reference-only"],
  ["reference-only", "reference-only"],
  ["outline_paths", "outline-paths"],
  ["outline-paths", "outline-paths"],
]);

function parseOptionalDrawingLocale(rawLocale) {
  if (rawLocale === undefined || rawLocale === null || rawLocale === "") return undefined;
  if (typeof rawLocale !== "string" || !SAFE_LOCALE_RE.test(rawLocale)) {
    throw httpError(400, "Expected 'locale' to match [A-Za-z][A-Za-z0-9_-]{1,34}");
  }
  return rawLocale;
}

function parseOptionalPdfFontMode(rawPdfFontMode) {
  if (rawPdfFontMode === undefined) return undefined;
  const normalized = typeof rawPdfFontMode === "string"
    ? PDF_FONT_MODE_CLI_ARGS.get(rawPdfFontMode.trim().toLowerCase())
    : undefined;
  if (normalized === undefined) {
    throw httpError(400, "Expected 'pdfFontMode' to be one of embed_subset, reference_only, or outline_paths");
  }
  return normalized;
}

async function runDrawingAutoDraft(root, body, cliRunner = runProjectCli) {
  const source = typeof body?.source === "string" ? body.source : "";
  if (!source.trim()) {
    throw httpError(400, "Expected non-empty 'source'");
  }
  const { drawingStandard, projection, pdfFontMode, locale: rawLocale } = body;
  const standardArg = typeof drawingStandard === "string"
    ? DRAWING_STANDARD_CLI_ARGS.get(drawingStandard.trim().toLowerCase())
    : undefined;
  if (drawingStandard !== undefined && standardArg === undefined) {
    throw httpError(400, "Expected 'drawingStandard' to be one of gbt, din_iso, jis, or asme");
  }
  const projectionArg = typeof projection === "string"
    ? PROJECTION_CLI_ARGS.get(projection.trim().toLowerCase())
    : undefined;
  if (projection !== undefined && projectionArg === undefined) {
    throw httpError(400, "Expected 'projection' to be first_angle or third_angle");
  }
  const pdfFontModeArg = parseOptionalPdfFontMode(pdfFontMode);
  const locale = parseOptionalDrawingLocale(rawLocale);
  const cliOptions = locale === undefined ? undefined : { locale };
  const fileName = typeof body?.fileName === "string" && body.fileName.trim()
    ? path.basename(body.fileName.trim()).replace(/[^a-zA-Z0-9._-]/g, "_")
    : "model.kcl";
  const rawPaperSize = typeof body?.paperSize === "string" ? body.paperSize.trim().toUpperCase() : "";
  const paperSize = /^(?:A[0-4]|ANSI-[A-E])$/.test(rawPaperSize) ? rawPaperSize : undefined;
  const dimLevel = typeof body?.dimLevel === "string" && /^(envelope|essential|full)$/i.test(body.dimLevel.trim())
    ? body.dimLevel.trim().toLowerCase()
    : "essential";
  const dimStyle = typeof body?.dimStyle === "string" && /^(auto|baseline|chain)$/i.test(body.dimStyle.trim())
    ? body.dimStyle.trim().toLowerCase()
    : "auto";
  const autoSection = body?.autoSection === true;
  const allowHiddenDims = body?.allowHiddenDims === true;
  const groupPatterns = body?.groupPatterns !== false;
  const rawFlatMode = typeof body?.flatPatternMode === "string" ? body.flatPatternMode.trim().toLowerCase() : "auto";
  const flatPatternCliArg = rawFlatMode === "combined"
    ? "combined"
    : rawFlatMode === "flat_only" || rawFlatMode === "flat-only"
      ? "flat-only"
      : rawFlatMode === "disabled" || rawFlatMode === "off"
        ? "off"
        : "auto";
  const includeBendTable = body?.includeBendTable !== false;
  const assemblyBalloons = body?.assemblyBalloons !== false;
  const includeBomTable = body?.includeBomTable !== false;
  const existingDrawingJson = typeof body?.existingDrawingJson === "string" && body.existingDrawingJson.trim()
    ? body.existingDrawingJson.trim()
    : null;

  const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-auto-draft-"));
  const kclFile = path.join(tmpDir, fileName.endsWith(".kcl") ? fileName : `${fileName}.kcl`);
  const drawingFile = path.join(tmpDir, "sheet.drawing.json");
  const reportFile = path.join(tmpDir, "sheet.report.json");
  const svgFile = path.join(tmpDir, "sheet.svg");
  try {
    await fs.writeFile(kclFile, source, "utf8");
    let autoDimReport;
    let refreshReport;
    if (existingDrawingJson) {
      await fs.writeFile(drawingFile, existingDrawingJson, "utf8");
      const refreshOut = await cliRunner([
        "drawing", "refresh", kclFile,
        "--drawing", drawingFile,
        "--workspace-root", root,
        "--out", drawingFile,
        "--json",
      ], true, cliOptions);
      refreshReport = refreshOut?.refresh_report;
    } else {
      const draftArgs = [
        "drawing", "auto-draft", kclFile,
        "--workspace-root", root,
        "--out", drawingFile,
        ...(paperSize !== undefined ? ["--paper", paperSize] : []),
        "--dim-level", dimLevel,
        "--dim-style", dimStyle,
        "--dim-report", reportFile,
        "--json",
      ];
      if (autoSection) draftArgs.push("--auto-section");
      if (allowHiddenDims) draftArgs.push("--allow-hidden-dims");
      if (!groupPatterns) draftArgs.push("--no-group-patterns");
      draftArgs.push("--flat-pattern", flatPatternCliArg);
      if (!includeBendTable) draftArgs.push("--no-bend-table");
      if (!assemblyBalloons) draftArgs.push("--no-balloons");
      if (!includeBomTable) draftArgs.push("--no-bom");
      if (standardArg !== undefined) draftArgs.push("--standard", standardArg);
      if (projectionArg !== undefined) draftArgs.push("--projection", projectionArg);
      if (pdfFontModeArg !== undefined) draftArgs.push("--pdf-font-mode", pdfFontModeArg);
      if (locale !== undefined) draftArgs.push("--drawing-lang", locale);
      const draftOut = await cliRunner(draftArgs, true, cliOptions);
      autoDimReport = draftOut?.auto_dim_report;
      if (!autoDimReport && existsSync(reportFile)) {
        autoDimReport = JSON.parse(await fs.readFile(reportFile, "utf8"));
      }
    }

    const renderArgs = [
      "drawing", "render", kclFile,
      "--drawing", drawingFile,
      "--workspace-root", root,
      "--out-svg", svgFile,
      "--json",
    ];
    if (locale !== undefined) renderArgs.push("--drawing-lang", locale);
    await cliRunner(renderArgs, true, cliOptions);

    const svg = await fs.readFile(svgFile, "utf8");
    const drawingJson = await fs.readFile(drawingFile, "utf8");
    const doc = JSON.parse(drawingJson);
    const views = extractDrawingViewsMeta(doc);
    const dimensions = extractDrawingDimensionsMeta(doc, views);
    const titleBlock = doc?.gbt_title_block;
    const titleBlockMeta = {};
    if (doc?.base?.paper_size) titleBlockMeta.paper_size = String(doc.base.paper_size);
    if (titleBlock && typeof titleBlock === "object") {
      for (const k of ["organization", "part_name", "drawing_number", "material", "stage", "scale", "designer"]) {
        if (typeof titleBlock[k] === "string" && titleBlock[k].trim()) {
          titleBlockMeta[k] = titleBlock[k].trim();
        }
      }
    }
    const summaryNotes = Array.isArray(doc?.technical_notes?.notes)
      ? doc.technical_notes.notes.map((n) => String(n))
      : [];
    const scaleLabel = typeof titleBlock?.scale === "string" && titleBlock.scale.trim()
      ? titleBlock.scale.trim()
      : "1:1";
    const resolvedCount = dimensions.filter((d) => d.status === "resolved").length;
    const danglingCount = dimensions.length - resolvedCount;

    return {
      status: "ok",
      sheet_id: typeof doc?.base?.sheet_id === "string" ? doc.base.sheet_id : "sheet-1",
      title: typeof doc?.base?.title === "string" && doc.base.title.trim() ? doc.base.title : fileName,
      paper_size: typeof doc?.base?.paper_size === "string"
        ? doc.base.paper_size
        : (paperSize ?? (standardArg === "asme" ? "ANSI-B" : "A3")),
      scale_label: scaleLabel,
      svg,
      drawing_json: drawingJson,
      resolved_dimensions: resolvedCount,
      dangling_dimensions: danglingCount,
      views,
      dimensions,
      ...(Object.keys(titleBlockMeta).length > 0 ? { title_block_meta: titleBlockMeta } : {}),
      ...(summaryNotes.length > 0 ? { summary_notes: summaryNotes } : {}),
      ...(autoDimReport ? { auto_dim_report: autoDimReport } : {}),
      ...(refreshReport ? { refresh_report: refreshReport } : {}),
    };
  } finally {
    await fs.rm(tmpDir, { recursive: true, force: true }).catch(() => {});
  }
}

function extractDrawingViewsMeta(doc) {
  const views = [];
  for (const v of Array.isArray(doc?.base?.views) ? doc.base.views : []) {
    const kindObj = v?.kind;
    const rawKind = typeof kindObj === "string" ? kindObj : kindObj?.kind;
    let kind = "front";
    let label = String(v?.view_id ?? "front");
    if (rawKind === "front") { kind = "front"; label = "主视"; }
    else if (rawKind === "top") { kind = "top"; label = "俯视"; }
    else if (rawKind === "right") { kind = "right"; label = "右视"; }
    else if (rawKind === "isometric") { kind = "iso"; label = "轴测"; }
    else if (rawKind === "section") {
      kind = "section_aa";
      const lbl = typeof kindObj?.label === "string" && kindObj.label.trim() ? kindObj.label.trim() : "A-A";
      label = `剖面 ${lbl}`;
    } else if (rawKind === "detail") { kind = "detail"; label = "局部放大"; }
    views.push({ id: String(v?.view_id ?? kind), kind, label });
  }
  if (doc?.flat_pattern && typeof doc.flat_pattern === "object") {
    const fpId = typeof doc.flat_pattern.view_id === "string" && doc.flat_pattern.view_id.trim()
      ? doc.flat_pattern.view_id.trim()
      : "flat_pattern";
    const fpLabel = typeof doc.flat_pattern.label === "string" && doc.flat_pattern.label.trim()
      ? doc.flat_pattern.label.trim()
      : "展开图";
    views.push({ id: fpId, kind: "flat_pattern", label: fpLabel });
  }
  return views;
}

function extractDrawingDimensionsMeta(doc, views) {
  const viewKindById = new Map(views.map((v) => [v.id, v.kind]));
  const defaultView = views[0]?.kind ?? "front";
  const out = [];
  for (const exp of Array.isArray(doc?.explicit_dimensions) ? doc.explicit_dimensions : []) {
    const binding = exp?.binding;
    const rawStatus = binding?.state?.status;
    const status = rawStatus === "dangling" ? "dangling" : rawStatus === "ambiguous" ? "ambiguous" : "resolved";
    const firstAnchor = Array.isArray(binding?.anchors) ? binding.anchors[0] : null;
    const topoRefId = typeof firstAnchor?.Lineage?.ref_id === "string"
      ? firstAnchor.Lineage.ref_id
      : typeof firstAnchor?.SemanticTag === "string"
        ? firstAnchor.SemanticTag
        : "";
    const nominal = typeof exp?.nominal === "number" && Number.isFinite(exp.nominal) ? exp.nominal : 0;
    const formattedNum = Math.abs(nominal - Math.round(nominal)) <= 1e-6
      ? String(Math.round(nominal))
      : String(Number(nominal.toFixed(2)));
    const label = typeof exp?.nominal_text === "string" && exp.nominal_text.trim()
      ? exp.nominal_text.trim()
      : `${exp?.prefix ?? ""}${formattedNum}${exp?.suffix ?? ""}`;
    const tol = exp?.tolerance;
    let toleranceText = "";
    if (tol?.kind === "symmetric" && typeof tol.plus_minus_mm === "number") {
      toleranceText = `±${tol.plus_minus_mm}`;
    } else if (tol?.kind === "limits" && typeof tol.upper_mm === "number" && typeof tol.lower_mm === "number") {
      toleranceText = `${tol.upper_mm >= 0 ? "+" : ""}${tol.upper_mm}/${tol.lower_mm >= 0 ? "+" : ""}${tol.lower_mm}`;
    } else if (tol?.kind === "iso_fit" && typeof tol.code === "string") {
      toleranceText = tol.code;
    } else if (tol?.kind === "reference") {
      toleranceText = "REF";
    }
    const viewId = typeof exp?.view_id === "string" ? exp.view_id : undefined;
    out.push({
      id: String(exp?.id ?? ""),
      label,
      nominalMm: nominal,
      toleranceText,
      status,
      topoRefId,
      view: (viewId && viewKindById.get(viewId)) || defaultView,
      ...(viewId ? { viewId } : {}),
      ...(typeof binding?.origin === "string" ? { origin: binding.origin } : {}),
      ...(typeof binding?.layout_lock === "string" ? { layoutLock: binding.layout_lock } : {}),
    });
  }
  return out;
}

async function runProjectRenderDrawing(root, body, cliRunner = runProjectCli) {
  if (body?.workspaceRoot !== undefined) {
    if (typeof body.workspaceRoot !== "string" || !body.workspaceRoot.trim()) {
      throw httpError(400, "Expected 'workspaceRoot' to be a non-empty path");
    }
    const requestedRoot = await fs.realpath(body.workspaceRoot).catch(() => path.resolve(body.workspaceRoot));
    const normalizedRoot = await fs.realpath(root).catch(() => path.resolve(root));
    if (requestedRoot !== normalizedRoot) {
      throw httpError(403, "Workspace root is not authorized");
    }
  }
  const relPath = body?.projectPath ?? body?.project_path ?? body?.relativePath;
  const rawPath = typeof relPath === "string" ? relPath.trim() : "";
  if (!rawPath) {
    throw httpError(400, "Expected non-empty 'projectPath'");
  }
  const absPath = await canonicalProjectPath(root, rawPath, "projectPath");
  const rawSheetId = body?.sheetId ?? body?.sheet_id;
  let sheetId = typeof rawSheetId === "string" ? rawSheetId.trim() : "";
  if (rawSheetId !== undefined && typeof rawSheetId !== "string") {
    throw httpError(400, "Expected 'sheetId' to be a string");
  }
  if (sheetId) {
    if (sheetId.length > 128 || sheetId.includes("\0") || /[\\/]/.test(sheetId) || sheetId.includes("..")) {
      throw httpError(400, "Expected 'sheetId' to be a valid sheet identifier");
    }
  } else {
    const discovered = new Set();
    try {
      const opened = await cliRunner(["project", "open-document", absPath, "--json"], true);
      const blobs = opened?.graph?.blobs;
      if (blobs && typeof blobs === "object" && !Array.isArray(blobs)) {
        for (const key of Object.keys(blobs)) {
          if (key.startsWith("drawing:gbt:") && key.length > "drawing:gbt:".length) {
            discovered.add(key.slice("drawing:gbt:".length));
          } else if (key.startsWith("drawing:") && key.length > "drawing:".length) {
            discovered.add(key.slice("drawing:".length));
          }
        }
      }
    } catch {
      // Fall back to checking legacy drawings directory below.
    }
    if (discovered.size === 0) {
      const drawingsDir = path.join(absPath, "drawings");
      const entries = await fs.readdir(drawingsDir).catch(() => []);
      for (const entry of entries) {
        if (entry.endsWith(".json")) {
          discovered.add(entry.slice(0, -5));
        }
      }
    }
    const candidates = Array.from(discovered).sort();
    if (candidates.length === 0) {
      throw httpError(404, "No drawing sheets found in project");
    }
    if (candidates.length > 1) {
      throw httpError(400, `Project has multiple drawing sheets (${candidates.join(", ")}); specify 'sheetId'`);
    }
    sheetId = candidates[0];
  }

  const includeDxf = body?.includeDxf === true;
  const includePdf = body?.includePdf === true;
  const pdfFontMode = parseOptionalPdfFontMode(body?.pdfFontMode ?? body?.pdf_font_mode);
  const locale = parseOptionalDrawingLocale(body?.locale ?? body?.drawingLang ?? body?.drawing_lang);
  const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-render-drawing-"));
  const svgOut = path.join(tmpDir, "sheet.svg");
  const dxfOut = path.join(tmpDir, "sheet.dxf");
  const pdfOut = path.join(tmpDir, "sheet.pdf");
  try {
    const args = ["project", "render-drawing", absPath, "--sheet", sheetId, "--out-svg", svgOut];
    if (includeDxf) args.push("--out-dxf", dxfOut);
    if (includePdf) args.push("--out-pdf", pdfOut);
    if (pdfFontMode !== undefined) args.push("--pdf-font-mode", pdfFontMode);
    if (locale !== undefined) args.push("--drawing-lang", locale);
    args.push("--json");

    const report = await cliRunner(args, true, locale === undefined ? undefined : { locale });
    const svg = await fs.readFile(svgOut, "utf8").catch(() => (typeof report?.svg === "string" ? report.svg : ""));
    if (!svg.trim()) {
      throw httpError(422, "cad-cli project render-drawing did not produce SVG output");
    }
    const dxf = includeDxf
      ? await fs.readFile(dxfOut, "utf8").catch(() => (typeof report?.dxf === "string" ? report.dxf : undefined))
      : undefined;
    const pdfBase64 = includePdf
      ? await fs.readFile(pdfOut).then((buf) => buf.toString("base64")).catch(() => (
          typeof report?.pdf_base64 === "string" ? report.pdf_base64 : undefined
        ))
      : undefined;

    const sanitizedReport = report && typeof report === "object" && !Array.isArray(report)
      ? { ...report }
      : {};
    delete sanitizedReport.out_svg;
    delete sanitizedReport.out_dxf;
    delete sanitizedReport.out_pdf;
    delete sanitizedReport.svg;
    delete sanitizedReport.dxf;
    delete sanitizedReport.pdf_base64;

    const displayPath = path.relative(root, absPath).split(path.sep).join("/");
    return {
      status: "ok",
      project_path: displayPath || rawPath,
      sheet_id: typeof report?.sheet_id === "string" ? report.sheet_id : sheetId,
      svg,
      ...(dxf !== undefined ? { dxf } : {}),
      ...(pdfBase64 !== undefined ? { pdf_base64: pdfBase64 } : {}),
      diagnostics: {
        resolved_dimensions: typeof report?.resolved_dimensions === "number" ? report.resolved_dimensions : 0,
        dangling_dimensions: typeof report?.dangling_dimensions === "number" ? report.dangling_dimensions : 0,
        unknown_view_ids: Array.isArray(report?.unknown_view_ids) ? report.unknown_view_ids : [],
        emitted_explicit_dimensions:
          typeof report?.emitted_explicit_dimensions === "number" ? report.emitted_explicit_dimensions : 0,
        skipped_explicit_dimensions:
          typeof report?.skipped_explicit_dimensions === "number" ? report.skipped_explicit_dimensions : 0,
      },
      ...sanitizedReport,
    };
  } finally {
    await fs.rm(tmpDir, { recursive: true, force: true }).catch(() => {});
  }
}

async function emitCompileGraph(graph, cliRunner, signal) {
  const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-studio-compile-graph-"));
  try {
    const graphFile = path.join(tmpDir, "graph.json");
    await fs.writeFile(graphFile, JSON.stringify(graph), { encoding: "utf8", signal });
    const saved = await cliRunner([
      "project", "save-document", path.join(tmpDir, "graph.aicad"),
      "--name", "main", "--graph", graphFile, "--json",
    ], true, { signal });
    if (typeof saved.source !== "string" || !saved.source.trim()) {
      throw httpError(422, "cad-cli did not emit KCL for the canonical graph");
    }
    return { kcl: saved.source, graph: saved.graph };
  } finally {
    await fs.rm(tmpDir, { recursive: true, force: true }).catch(() => {});
  }
}

const KNOWN_EXPORT_KINDS = new Set(["step", "dxf", "drawing", "3mf", "mesh", ...Object.keys(STUDIO_WEB_EXPORT_ARTIFACTS)]);
const KNOWN_ASSET_FORMATS = new Set(["step", "brep", "iges", "stl", "3mf", "obj", "gltf"]);
const MAX_TRACE_FIELD_CHARS = 128;

function normalizeExportKindForLog(raw) {
  if (typeof raw !== "string") return null;
  const normalized = raw.trim().toLowerCase();
  return KNOWN_EXPORT_KINDS.has(normalized) ? normalized : null;
}

function formatFromAssetName(raw) {
  if (typeof raw !== "string") return null;
  const clean = raw.trim().split(/[?#]/)[0];
  const ext = path.posix.extname(clean.replace(/\\/g, "/")).slice(1).toLowerCase();
  if (!ext) return null;
  const mapped = { stp: "step", igs: "iges", glb: "gltf" }[ext] ?? ext;
  return KNOWN_ASSET_FORMATS.has(mapped) ? mapped : "unknown";
}

function normalizeAssetFormatForLog(rawFormat, fallbackPath) {
  if (typeof rawFormat === "string") {
    const normalized = rawFormat.trim().toLowerCase();
    const mapped = { stp: "step", igs: "iges", glb: "gltf" }[normalized] ?? normalized;
    if (KNOWN_ASSET_FORMATS.has(mapped)) return mapped;
  }
  return formatFromAssetName(fallbackPath);
}

function sanitizeTraceField(value, maxLen = MAX_TRACE_FIELD_CHARS) {
  if (typeof value !== "string") return null;
  const sanitized = sanitizeTextSecrets(value).replace(/[\r\n\t]+/g, " ").trim();
  if (!sanitized) return null;
  return sanitized.length > maxLen ? sanitized.slice(0, maxLen) : sanitized;
}

function sanitizeAssetForLog(raw) {
  if (typeof raw !== "string") return null;
  const clean = raw.trim().replace(/\\/g, "/").split(/[?#]/)[0];
  if (!clean) return null;
  if (/^assets\/[A-Za-z0-9][A-Za-z0-9_.-]{0,120}$/.test(clean)) {
    return sanitizeTextSecrets(clean);
  }
  const base = path.posix.basename(clean).slice(0, 120);
  if (!base || base === "." || base === "..") return "[invalid-asset]";
  return sanitizeTextSecrets(base);
}

function extractDiagnosticCode(payload) {
  if (!payload || typeof payload !== "object") return null;
  if (typeof payload.code === "string" && payload.code) return payload.code;
  const list = Array.isArray(payload.diagnostics)
    ? payload.diagnostics
    : Array.isArray(payload.diagnostics?.diagnostics)
      ? payload.diagnostics.diagnostics
      : null;
  if (list) {
    const firstErr = list.find((d) => d && typeof d.code === "string" && d.severity === "error")
      ?? list.find((d) => d && typeof d.code === "string");
    if (firstErr) return firstErr.code;
  }
  return null;
}

const STATIC_CONTENT_TYPES = new Map([
  [".js", "text/javascript; charset=utf-8"],
  [".mjs", "text/javascript; charset=utf-8"],
  [".css", "text/css; charset=utf-8"],
  [".wasm", "application/wasm"],
  [".svg", "image/svg+xml"],
  [".png", "image/png"],
  [".ico", "image/x-icon"],
  [".json", "application/json; charset=utf-8"],
  [".map", "application/json; charset=utf-8"],
  [".woff2", "font/woff2"],
]);
const HTML_CONTENT_TYPE = "text/html; charset=utf-8";

function decodeStaticPath(requestPath) {
  let decoded;
  try {
    decoded = decodeURIComponent(requestPath);
  } catch {
    throw httpError(400, "Invalid static file path");
  }
  if (decoded.includes("\\") || decoded.includes("\0") || decoded.includes(":") ||
      /%[\da-f]{2}/i.test(decoded) || decoded.startsWith("//") ||
      decoded.split("/").some((segment) => segment && /[. ]$/.test(segment))) {
    throw httpError(400, "Invalid static file path");
  }
  return decoded;
}

async function readStaticFile(root, relativePath) {
  const file = await fs.realpath(path.join(root, relativePath));
  if (file === root || !isInsideWorkspace(root, file)) {
    throw httpError(403, "Static file path escaped the build directory");
  }
  if (!(await fs.stat(file)).isFile()) {
    throw httpError(404, "Static file not found");
  }
  return fs.readFile(file);
}

async function serveStudioPage(req, res, staticDistDir) {
  // Inspect the wire path because URL parsing normalizes dot segments.
  const requestPath = (req.url || "/").split("?", 1)[0];
  if (!requestPath.startsWith("/")) return false;
  const pathname = decodeStaticPath(requestPath);
  if (pathname === "/legacy") {
    res.writeHead(200, { "Content-Type": HTML_CONTENT_TYPE });
    res.end(INDEX_HTML);
    return true;
  }
  const contentType = STATIC_CONTENT_TYPES.get(path.extname(pathname).toLowerCase());
  const isHome = pathname === "/";
  const isAsset = pathname.startsWith("/assets/");
  const isTopLevelStatic = contentType && !pathname.slice(1).includes("/");
  if (!isHome && !isAsset && !isTopLevelStatic) return false;

  const hasIndex = await fs.lstat(path.join(staticDistDir, "index.html")).then(() => true, (err) => {
    if (err.code === "ENOENT") return false;
    throw err;
  });
  if (!hasIndex) {
    if (!isHome) return false;
    res.writeHead(200, { "Content-Type": HTML_CONTENT_TYPE, "X-Studio-UI-Fallback": "legacy-unbuilt" });
    res.end(INDEX_HTML);
    return true;
  }

  try {
    const root = await fs.realpath(staticDistDir);
    const bytes = await readStaticFile(root, isHome ? "index.html" : pathname.slice(1));
    res.writeHead(200, {
      "Content-Type": isHome ? HTML_CONTENT_TYPE : (contentType ?? "application/octet-stream"),
    });
    res.end(bytes);
    return true;
  } catch (err) {
    if (err.code === "ENOENT" || err.code === "ENOTDIR") {
      throw httpError(404, "Static file not found");
    }
    throw err;
  }
}
const cadpackRoutes = createCadpackRoutes({ httpError, readJsonBody, sendJson, isInsideWorkspace });
const aiRoutes = createAiRoutes({
  repoRoot: REPO_ROOT, httpError, readJsonBody, sendJson,
  withTraceEnv, logSubprocessFailure, execFileAsync, cadCliNotFound: CAD_CLI_NOT_FOUND,
  resolveCadCliBinary, detectCliCapabilities, runCadCliBuild, runProjectCli,
  textFromStdio, parseProjectCliJson, assertWorkspaceRelative, canonicalProjectPath,
  requireSafeBranchName, safeNodeId: SAFE_NODE_ID, assertSessionId: cadpackRoutes.assertSessionId,
  isAssetName, openAssetDirectory, readAssetPath,
});

export function createStudioServer(options = {}) {
  // This setting belongs to the host, never to an HTTP request.
  const configuredRoot = path.resolve(
    options.workspaceRoot
    || process.env.CAD_STUDIO_WORKSPACE_DIR
    || path.join(REPO_ROOT, ".studio-workspace"),
  );
  let workspace;
  const workspaceRoot = async () => {
    const root = await (workspace ??= openWorkspace(configuredRoot).catch((err) => {
      workspace = undefined;
      throw err;
    }));
    if (await fs.realpath(root).catch(() => null) !== root) {
      throw httpError(503, "The Studio workspace is no longer available");
    }
    return root;
  };

  const staticDistDir = path.resolve(options.staticDistDir ?? path.join(__dirname, "dist"));
  const projectCliRunner = typeof options.projectCliRunner === "function"
    ? options.projectCliRunner
    : runProjectCli;
  const projectSaveCapabilities = () => detectProjectSaveCapabilities(resolveCadCliBinary());
  const supportsProjectSaveGraph = async () => options.projectSaveGraphSupported ?? (
    projectCliRunner !== runProjectCli || (await projectSaveCapabilities()).graph
  );
  const supportsProjectSaveSnapshot = async () => options.projectSaveSnapshotSupported ?? (
    projectCliRunner === runProjectCli && (await projectSaveCapabilities()).snapshot
  );
  const mcpToolRunner = typeof options.mcpToolRunner === "function"
    ? options.mcpToolRunner
    : null;
  const agentCliRunner = typeof options.agentCliRunner === "function"
    ? options.agentCliRunner
    : null;
  const cadCliRunner = typeof options.cadCliRunner === "function"
    ? options.cadCliRunner
    : null;
  const onTraceLog = typeof options.onTraceLog === "function" ? options.onTraceLog : null;
  const emitRuntime = createRuntimeLogSink({ workspaceRoot: configuredRoot });
  const logStructuredRouteEvent = (entry) => {
    const record = {
      trace_id: sanitizeTraceField(currentTraceId(), 64) ?? newTraceId(),
      stage: sanitizeTraceField(entry.stage, 32) ?? "unknown",
      asset: sanitizeTraceField(entry.asset),
      format: sanitizeTraceField(entry.format, 32),
      export_kind: sanitizeTraceField(entry.export_kind, 32),
      status: entry.status === "ok" ? "ok" : "error",
      diagnostic_code: sanitizeTraceField(entry.diagnostic_code, 64),
    };
    const line = JSON.stringify(record);
    console.log(line);
    emitRuntime({
      trace_id: record.trace_id,
      level: record.status === "ok" ? "info" : "error",
      operation: record.stage,
      message: `${record.stage} ${record.status}`,
      diagnostic_code: entry.diagnostic_code,
      exit_code: entry.exit_code,
      path: entry.path ?? entry.asset,
    });
    if (onTraceLog) onTraceLog(record, line);
    return record;
  };

  let daemonBridge;
  const sessionStore = cadpackRoutes.createSessionStore();
  const telemetryRoutes = createTelemetryRoutes({
    options,
    readJsonBody,
    sendJson,
    httpError,
    workspaceRoot,
    canonicalProjectPath,
    resolveCadCliBinary,
    execFileAsync,
    currentTraceId,
  });
  const sessionSeeds = options.sessions ?? [];
  if (!Array.isArray(sessionSeeds)) throw httpError(422, "sessions must be an array");
  for (const seed of sessionSeeds) sessionStore.add(seed);
  if (!sessionSeeds.some((seed) => seed.id === "demo")) sessionStore.add(buildDemoSessionSeed());

  const server = http.createServer({ requestTimeout: 60_000 }, (req, res) => {
    const headerTrace = req.headers["x-trace-id"];
    const traceId = typeof headerTrace === "string" && RUNTIME_TRACE_ID_PATTERN.test(headerTrace)
      ? headerTrace
      : newTraceId();
    res.setHeader("x-trace-id", traceId);
    traceStore.run({ traceId, workspaceRoot: configuredRoot }, () => handleRequest(req, res));
  });
  const handleRequest = async (req, res) => {
    let traceLogged = false;
    let traceContext = null;
    const url = URL.parse(req.url || "/", "http://localhost");
    try {
      if (req.method === "GET" && !req.url?.startsWith("/api/") && await serveStudioPage(req, res, staticDistDir)) {
        return;
      }
      if (!url) throw httpError(400, "Invalid request URL");
      if (url.pathname.startsWith("/api/")) {
        // All CAD endpoints share the local workspace; reject cross-origin browser access.
        const host = req.headers.host;
        const origin = req.headers.origin;
        const isLoopbackOrigin = typeof origin === "string"
          && /^https?:\/\/(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?$/i.test(origin);
        if (req.headers["sec-fetch-site"] === "cross-site" ||
            (origin && origin !== `http://${host}` && origin !== `https://${host}` && !isLoopbackOrigin)) {
          throw httpError(403, "Cross-origin asset requests are not supported");
        }
        // Prevent DNS rebinding when using the default loopback listener.
        if (["127.0.0.1", "localhost", "::1"].includes(HOST) &&
            !/^(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?$/i.test(req.headers.host ?? "")) {
          throw httpError(403, "Invalid local workbench host");
        }
      }
      if (await telemetryRoutes.handleRequest(req, res, url)) return;
      if (await cadpackRoutes.handleRequest(req, res, url, sessionStore, workspaceRoot)) return;
      if (url.pathname === "/api/assets" || url.pathname === "/api/assets/handle" || url.pathname === "/api/inspect-asset") {
        try {
          const root = await workspaceRoot();
          const dir = await openAssetDirectory(root);
          if (req.method === "GET" && url.pathname === "/api/assets") {
            sendJson(res, 200, { assets: await listAssets(dir) });
            return;
          }
          if (req.method === "POST" && url.pathname === "/api/assets/handle") {
            const body = await readJsonBody(req);
            const resolved = await resolveWorkspaceHandleFile(root, body?.path ?? body?.relative_path);
            const sha256 = await sha256FileStreaming(resolved.realFile);
            const asset = describeAssetAtPath(
              resolved.fileName,
              resolved.relPosix,
              resolved.sizeBytes,
              sha256,
            );
            sendJson(res, 200, { asset });
            return;
          }
          if (req.method === "POST" && url.pathname === "/api/assets") {
            const rawName = url.searchParams.get("name");
            traceContext = {
              stage: "upload",
              asset: sanitizeAssetForLog(rawName),
              path: rawName,
              format: formatFromAssetName(rawName),
              export_kind: null,
            };
            if (req.headers["content-type"] !== "application/octet-stream") {
              throw httpError(415, "Upload raw asset bytes as application/octet-stream");
            }
            const name = normalizeAssetName(rawName);
            const bytes = await readBody(req, MAX_ASSET_BYTES);
            const asset = await storeAsset(dir, name, bytes);
            logStructuredRouteEvent({
              stage: "upload",
              asset: asset.path,
              format: asset.format,
              export_kind: null,
              status: "ok",
              diagnostic_code: null,
            });
            traceLogged = true;
            sendJson(res, 201, { asset });
            return;
          }
          if (req.method === "POST" && url.pathname === "/api/inspect-asset") {
            traceContext = {
              stage: "inspect-asset",
              asset: null,
              format: null,
              export_kind: null,
            };
            const body = await readJsonBody(req);
            traceContext = {
              stage: "inspect-asset",
              asset: sanitizeAssetForLog(body?.path),
              path: body?.path,
              format: formatFromAssetName(body?.path),
              export_kind: null,
            };
            const report = await inspectAsset(root, dir, body);
            logStructuredRouteEvent({
              stage: "inspect-asset",
              asset: sanitizeAssetForLog(report?.file ?? body?.path),
              path: body?.path,
              format: normalizeAssetFormatForLog(report?.format, body?.path),
              export_kind: null,
              status: report?.status === "error" ? "error" : "ok",
              diagnostic_code: extractDiagnosticCode(report),
            });
            traceLogged = true;
            sendJson(res, 200, report);
            return;
          }
          throw httpError(405, "Method not allowed");
        } catch (err) {
          if (err.statusCode) throw err;
          throw httpError(500, "Could not access the workspace assets directory");
        }
      }

      if (req.method === "GET" && url.pathname === "/api/examples") {
        const examples = await collectKclExamples();
        sendJson(res, 200, { count: examples.length, examples });
        return;
      }

      if (await aiRoutes.handleRequest(req, res, url, {
        workspaceRoot, agentCliRunner, mcpToolRunner, cadCliRunner, projectCliRunner,
      })) return;

      if (req.method === "POST" && ["/api/compile", "/api/compile-graph"].includes(url.pathname)) {
        const fromGraph = url.pathname === "/api/compile-graph";
        traceContext = {
          stage: "compile",
          asset: null,
          format: "kcl",
          export_kind: null,
        };
        const body = await readJsonBody(req);
        const fileName = typeof body?.file === "string" ? body.file : "untitled.kcl";
        const exportKind = normalizeExportKindForLog(body?.exportKind);
        const webArtifact = exportKind ? STUDIO_WEB_EXPORT_ARTIFACTS[exportKind] : undefined;
        const previewOnly = typeof body?.previewOnly === "boolean"
          ? body.previewOnly
          : !webArtifact && (fromGraph || (typeof body?.source === "string" && /\bimport\s*::\s*mesh\b/.test(body.source)));
        const stage = previewOnly ? "preview" : (exportKind ? "export" : "compile");
        const format = stage === "preview" ? "scene-mesh" : (exportKind ?? "kcl");
        traceContext = {
          stage,
          asset: sanitizeAssetForLog(fileName),
          path: fileName,
          format,
          export_kind: exportKind,
        };
        const inputError = webArtifact && previewOnly
          ? "The requested export cannot be combined with previewOnly."
          : fromGraph
            ? (!body?.graph || typeof body.graph !== "object" || Array.isArray(body.graph)
              ? "Expected 'graph' to be a CanonicalGraph object" : null)
            : (typeof body?.source !== "string" || !body.source.trim()
              ? "Missing non-empty 'source' field" : null);
        if (inputError) {
          logStructuredRouteEvent({
            ...traceContext,
            status: "error",
            diagnostic_code: "HTTP_400",
          });
          traceLogged = true;
          sendJson(res, 400, { error: inputError });
          return;
        }
        // The workbench aborts this fetch to cancel an export. Stop cad-cli and
        // do not publish the artifact; runCadCliBuild already deletes its temp dir.
        const abortController = new AbortController();
        const onClientDisconnect = () => {
          if (!res.writableEnded) abortController.abort();
        };
        res.on("close", onClientDisconnect);
        req.on("aborted", onClientDisconnect);
        const acceptHeader = String(req.headers.accept ?? "");
        const wantCms2 = previewOnly && (
          body.format === "cms2" || acceptHeader.includes("application/vnd.aicad.cm2e")
        );
        let result;
        let emitted;
        try {
          const { signal } = abortController;
          const componentId = typeof body.componentId === "string" ? body.componentId : undefined;
          // The binary RPC is preview-only and does not select components.
          const canUseDaemon = wantCms2 && !componentId && !exportKind && !cadCliRunner
            && (!fromGraph || projectCliRunner === runProjectCli);
          const cliBin = canUseDaemon ? resolveCadCliBinary() : null;
          if (signal.aborted) throw clientAbortError();
          if (cliBin) {
            const root = await workspaceRoot();
            daemonBridge ??= createDaemonBridge({ workspaceRoot: root });
            const compiled = await tryDaemonCompile(daemonBridge, cliBin, body, fromGraph, fileName, signal);
            result = compiled?.build;
            emitted = compiled?.emitted;
          }
          if (!result) {
            if (signal.aborted) throw clientAbortError();
            if (fromGraph) {
              emitted = await emitCompileGraph(body.graph, projectCliRunner, signal);
            }
            result = await runCadCliBuild(
              fileName, emitted?.kcl ?? body.source, await workspaceRoot(), componentId,
              previewOnly, cadCliRunner, signal, wantCms2,
              { exportKind, allowNonAuthoritativePreview: Boolean(body.allowNonAuthoritativePreview) },
            );
          }
        } catch (buildErr) {
          if (isClientAbort(abortController.signal, buildErr)) {
            logStructuredRouteEvent({
              ...traceContext,
              status: "error",
              diagnostic_code: "CLIENT_ABORTED",
            });
            traceLogged = true;
            return;
          }
          throw buildErr;
        } finally {
          res.off("close", onClientDisconnect);
          req.off("aborted", onClientDisconnect);
        }
        if (abortController.signal.aborted || res.writableEnded) {
          logStructuredRouteEvent({
            ...traceContext,
            status: "error",
            diagnostic_code: "CLIENT_ABORTED",
          });
          traceLogged = true;
          return;
        }
        const requestedReady = exportKind === "step" ? Boolean(result.stepContent)
          : exportKind === "dxf" ? Boolean(result.dxfContent)
          : exportKind === "drawing" ? Boolean(result.drawingSvg)
          : exportKind === "3mf" ? Boolean(result.threemfBase64)
          : result.ok;
        const suppressUnrelatedExportFailure = Boolean(exportKind) && requestedReady;
        logStructuredRouteEvent({
          ...traceContext,
          status: requestedReady ? "ok" : "error",
          exit_code: result.exitCode,
          diagnostic_code: suppressUnrelatedExportFailure
            ? null
            : (extractDiagnosticCode(result.diagnostics) ?? result.code ?? null),
        });
        traceLogged = true;
        const isIpcFailure = result.code === "R011_IPC_FAILED" || Boolean(result.transport_error);
        const responseStatus = isIpcFailure ? 502 : 200;
        if (emitted) {
          // Keep the graph and KCL alongside the mesh and diagnostics in JSON.
          const { cms2Envelope, ...build } = result;
          sendJson(res, responseStatus, {
            ...build,
            ...emitted,
            ...(isIpcFailure ? { error: result.transport_error || "cad-cli IPC failed" } : {}),
            ...(cms2Envelope ? { cms2Base64: cms2Envelope.toString("base64") } : {}),
          });
          return;
        }
        if (!isIpcFailure && wantCms2 && Buffer.isBuffer(result.cms2Envelope)) {
          res.writeHead(200, {
            "Content-Type": "application/octet-stream",
            "Content-Length": String(result.cms2Envelope.length),
            "Cache-Control": "no-store",
            ...(currentTraceId() ? { "x-trace-id": currentTraceId() } : {}),
          });
          res.end(result.cms2Envelope);
          return;
        }
        sendJson(res, responseStatus, {
          ...result,
          ...(isIpcFailure ? { error: result.transport_error || "cad-cli IPC failed" } : {}),
        });
        return;
      }

      if (req.method === "POST" && url.pathname === "/api/lsp") {
        const body = await readJsonBody(req);
        if (typeof body.source !== "string") {
          sendJson(res, 400, { error: "Missing 'source' field" });
          return;
        }
        const line = body.line ?? 1;
        const col = body.col ?? 1;
        if (![line, col].every((value) => Number.isSafeInteger(value) && value > 0 && value <= 0xffffffff)) {
          sendJson(res, 400, { error: "LSP line and col must be positive 1-based integers" });
          return;
        }
        const locale = typeof body.locale === "string" && SAFE_LOCALE_RE.test(body.locale)
          ? body.locale : undefined;
        const result = await runLspQuery(
          typeof body.file === "string" ? body.file : "query.kcl", body.source, await workspaceRoot(), line, col, locale,
        );
        sendJson(res, 200, result);
        return;
      }

      if (req.method === "POST" && url.pathname === "/api/writeback") {
        const body = await readJsonBody(req);
        const { source, handle, targetValue } = body;
        const paramName = handle && typeof handle.param_name === "string" ? handle.param_name : "";
        const unit = handle && typeof handle.unit === "string" ? handle.unit : "mm";
        if (typeof source !== "string" || !paramName || typeof targetValue !== "number") {
          sendJson(res, 400, { error: "Invalid writeback payload" });
          return;
        }
        try {
          const updatedSource = projectParameterIntoKcl(
            source,
            parameterFromDimension(paramName, targetValue, unit),
          );
          sendJson(res, 200, { kind: "tier1", updatedSource, paramName });
        } catch (error) {
          const message = error instanceof SessionCommandError
            ? error.message
            : error instanceof Error
              ? error.message
              : String(error);
          sendJson(res, 400, { error: message });
        }
        return;
      }

      if (req.method === "POST" && (
        url.pathname === "/api/project/init"
        || url.pathname === "/api/project/inspect"
        || url.pathname === "/api/project/apply-patch"
        || url.pathname === "/api/project/emit-kcl"
        || url.pathname === "/api/project/branch"
        || url.pathname === "/api/project/preview/diff"
        || url.pathname === "/api/project/preview/commit"
        || url.pathname === "/api/project/preview/discard"
        || url.pathname === "/api/project/slice-context"
        || url.pathname === "/api/project/vacuum"
        || url.pathname === "/api/project/pack-and-go"
        || url.pathname === "/api/project/open-aicad"
        || url.pathname === "/api/project/undo-aicad"
        || url.pathname === "/api/project/import-aicad"
        || url.pathname === "/api/project/save-aicad"
        || url.pathname === "/api/project/render-drawing"
        || url.pathname === "/api/drawing/auto-draft"
      )) {
        const maxBytes = url.pathname === "/api/project/import-aicad"
          ? 48 * 1024 * 1024
          : MAX_JSON_BYTES;
        const body = await readJsonBody(req, maxBytes);
        if (url.pathname === "/api/project/save-aicad") {
          sendJson(res, 200, await runProjectSaveAicad(workspaceRoot, body, projectCliRunner, {
            supportsProjectSaveGraph,
            supportsProjectSaveSnapshot,
          }));
          return;
        }
        const root = await workspaceRoot();
        if (url.pathname === "/api/project/init") {
          sendJson(res, 200, await runProjectInit(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/project/inspect") {
          sendJson(res, 200, await runProjectInspect(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/project/apply-patch") {
          sendJson(res, 200, await runProjectApplyPatch(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/project/emit-kcl") {
          sendJson(res, 200, await runProjectEmitKcl(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/project/branch") {
          sendJson(res, 200, await runProjectBranch(root, body, projectCliRunner, mcpToolRunner));
          return;
        }
        if (url.pathname === "/api/project/preview/diff") {
          sendJson(res, 200, await runProjectPreviewBranchOp(root, body, "diff", mcpToolRunner));
          return;
        }
        if (url.pathname === "/api/project/preview/commit") {
          sendJson(res, 200, await runProjectPreviewBranchOp(root, body, "commit_preview", mcpToolRunner));
          return;
        }
        if (url.pathname === "/api/project/preview/discard") {
          sendJson(res, 200, await runProjectPreviewBranchOp(root, body, "discard_preview", mcpToolRunner));
          return;
        }
        if (url.pathname === "/api/project/slice-context") {
          sendJson(res, 200, await runProjectSliceContext(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/project/vacuum") {
          sendJson(res, 200, await runProjectVacuum(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/project/open-aicad" || url.pathname === "/api/project/undo-aicad") {
          const undo = url.pathname === "/api/project/undo-aicad";
          sendJson(res, 200, await runProjectOpenAicad(root, body, projectCliRunner, { undo }));
          return;
        }
        if (url.pathname === "/api/project/import-aicad") {
          sendJson(res, 200, await runProjectImportAicad(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/project/render-drawing") {
          sendJson(res, 200, await runProjectRenderDrawing(root, body, projectCliRunner));
          return;
        }
        if (url.pathname === "/api/drawing/auto-draft") {
          sendJson(res, 200, await runDrawingAutoDraft(root, body, projectCliRunner));
          return;
        }
        sendJson(res, 200, await runProjectPackAndGo(root, body, projectCliRunner));
        return;
      }

      sendJson(res, 404, { error: "Not found" });
    } catch (err) {
      const envSecrets = [
        process.env.OPENAI_API_KEY,
        process.env.GEMINI_API_KEY,
      ];
      const status = typeof err.statusCode === "number" ? err.statusCode : 500;
      if (url && !traceLogged && req.method === "POST") {
        const fallbackContext = traceContext ?? (
          url.pathname === "/api/assets"
            ? {
                stage: "upload",
                asset: sanitizeAssetForLog(url.searchParams.get("name")),
                format: formatFromAssetName(url.searchParams.get("name")),
                export_kind: null,
              }
            : url.pathname === "/api/inspect-asset"
              ? { stage: "inspect-asset", asset: null, format: null, export_kind: null }
              : url.pathname === "/api/compile"
                ? { stage: "compile", asset: null, format: "kcl", export_kind: null }
                : null
        );
        if (fallbackContext) {
          logStructuredRouteEvent({
            ...fallbackContext,
            status: "error",
            diagnostic_code: extractDiagnosticCode(err?.payload)
              ?? (typeof err?.code === "string" ? err.code : null)
              ?? `HTTP_${status}`,
          });
        }
      }
      if (err && typeof err === "object" && err.payload && typeof err.payload === "object") {
        sendJson(res, status, sanitizeValueSecrets(err.payload, envSecrets));
        return;
      }
      sendJson(res, status, {
        error: sanitizeTextSecrets(err instanceof Error ? err.message : String(err), envSecrets),
      });
    }
  };
  server.on("close", () => {
    void daemonBridge?.close();
    daemonBridge = undefined;
  });
  server.registerStudioSession = (seed) => sessionStore.add(seed);
  return server;
}

if (process.argv[1] && path.resolve(process.argv[1]) === __filename) {
  const server = createStudioServer();
  server.listen(PORT, HOST, () => {
    console.log(`AI-Native CAD Studio dev-server listening at http://${HOST}:${PORT}`);
  });
}
