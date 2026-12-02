import { spawn } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { StringDecoder } from "node:string_decoder";
import { checkTemplatePrompt } from "../src/utils/promptSupport.ts";
import { translateStudio } from "../src/core/i18n/catalog.ts";
import { normalizeBcp47Locale } from "../../../packages/workbench-shared/src/i18n/index.ts";
import {
  loadClientAiProfileStore,
  resolveLlmWithSavedProfile,
  saveAiProfileStore,
  testAiProfileConnection,
} from "../ai-profile-store.mjs";

const agentCliProgressCache = new Map();
const MAX_AGENT_GENERATE_JSON_BYTES = 60 * 1024 * 1024;
const MAX_REFERENCE_IMAGES = 4;
const MAX_REFERENCE_IMAGE_BYTES = 10 * 1024 * 1024;
const VALID_AGENT_MODES = new Set(["generate", "edit"]);
const SAFE_AGENT_LOCALE = /^[A-Za-z][A-Za-z0-9_-]{1,34}$/;
const VALID_LLM_PROVIDERS = new Set(["auto", "template", "openai", "gemini", "deterministic"]);
const MAX_SELECTED_REFS = 64;
const MAX_SELECTED_REF_LEN = 256;
const SAFE_TOPO_REF = /^[^\x00-\x1f\x7f]{1,256}$/;
const WINDOWS_RESERVED_SEGMENT = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i;

function getServerAiConfig(env = process.env) {
  const hasOpenaiKey = Boolean((env.OPENAI_API_KEY || "").trim());
  const hasGeminiKey = Boolean((env.GEMINI_API_KEY || "").trim());
  const configuredProvider = (env.CAD_AGENT_PROVIDER || "").trim().toLowerCase();

  let defaultProvider;
  if (
    configuredProvider === "openai" ||
    configuredProvider === "gemini" ||
    configuredProvider === "template"
  ) {
    defaultProvider = configuredProvider;
  } else if (hasOpenaiKey) {
    defaultProvider = "openai";
  } else if (hasGeminiKey) {
    defaultProvider = "gemini";
  } else {
    defaultProvider = "template";
  }

  return {
    default_provider: defaultProvider,
    has_openai_key: hasOpenaiKey,
    has_gemini_key: hasGeminiKey,
    openai_base_url: (env.OPENAI_BASE_URL || "").trim() || "https://api.openai.com/v1",
    openai_model: (env.OPENAI_MODEL || "").trim() || "gpt-4o-mini",
    gemini_model: (env.GEMINI_MODEL || "").trim() || "gemini-2.5-flash",
  };
}

function isValidAgentLocale(locale) {
  return typeof locale === "string" && SAFE_AGENT_LOCALE.test(locale);
}

function resolveAgentMessageLocale(locale) {
  if (typeof locale !== "string" || !locale.trim()) return "zh-CN";
  return normalizeBcp47Locale(locale) ?? "en";
}

const AGENT_SERVER_MESSAGES = {
  "zh-CN": {
    editRequiresLlm: "修改模型 (edit) 需要配置真实 LLM（OpenAI / Gemini），已禁用离线假模板静默回退。",
    generateRequiresLlm: "AI 建模需要配置真实 LLM（OpenAI / Gemini）API Key 或兼容接口，已禁用离线假模板静默回退。",
    initEdit: "正在启动 AI V2 语义增量修改流程...",
    initGenerate: "正在启动 AI V2 语义参数化建模流程...",
    editNoPreview: "AI V2 语义修改未返回有效模型预览，已保留当前工程状态。",
    generateNoResult: ({ provider }) =>
      `AI V2 语义建模 (${provider}) 未返回有效几何结果，已中止（不静默回退到离线假模板）。请检查 API Key、模型配置与后端日志。`,
    compiling: "正在编译 V2 预览几何体并生成视口网格...",
    compileFailed: "V2 预览模型未通过编译校验，已保留当前工程状态。",
    completedEdit: "V2 语义修改与预览网格生成完成",
    completedGenerate: "V2 语义建模与预览网格生成完成",
  },
  en: {
    editRequiresLlm: "Editing a model requires a configured real LLM (OpenAI / Gemini); silent offline template fallback is disabled.",
    generateRequiresLlm: "AI modeling requires a configured real LLM (OpenAI / Gemini) API key or compatible endpoint; silent offline template fallback is disabled.",
    initEdit: "Starting AI V2 semantic incremental edit pipeline...",
    initGenerate: "Starting AI V2 semantic parametric modeling pipeline...",
    editNoPreview: "AI V2 semantic edit returned no valid model preview; the current project state was preserved.",
    generateNoResult: ({ provider }) =>
      `AI V2 semantic modeling (${provider}) returned no valid geometry and stopped without falling back to an offline template. Check your API key, model settings, and backend logs.`,
    compiling: "Compiling V2 preview geometry and generating viewport mesh...",
    compileFailed: "V2 preview model failed compilation checks; the current project state was preserved.",
    completedEdit: "V2 semantic edit and preview mesh generation complete",
    completedGenerate: "V2 semantic modeling and preview mesh generation complete",
  },
  ja: {
    editRequiresLlm: "モデルの編集 (edit) には有効な LLM（OpenAI / Gemini）の設定が必要です。オフラインテンプレートへのフォールバックは無効化されています。",
    generateRequiresLlm: "AI モデリングには有効な LLM（OpenAI / Gemini）の API キーまたは互換エンドポイントの設定が必要です。オフラインテンプレートへのフォールバックは無効化されています。",
    initEdit: "AI V2 セマンティック増分編集フローを開始しています...",
    initGenerate: "AI V2 セマンティックパラメトリックモデリングフローを開始しています...",
    editNoPreview: "AI V2 セマンティック編集で有効なモデルプレビューが返されませんでした。現在のプロジェクト状態を保持しました。",
    generateNoResult: ({ provider }) =>
      `AI V2 セマンティックモデリング (${provider}) は有効な形状結果を返さなかったため中止しました（オフラインテンプレートにはフォールバックしません）。API キー、モデル設定、バックエンドログを確認してください。`,
    compiling: "V2 プレビュー形状をコンパイルし、ビューポートメッシュを生成しています...",
    compileFailed: "V2 プレビューモデルがコンパイル検証に合格しませんでした。現在のプロジェクト状態を保持しました。",
    completedEdit: "V2 セマンティック編集とプレビューメッシュの生成が完了しました",
    completedGenerate: "V2 セマンティックモデリングとプレビューメッシュの生成が完了しました",
  },
  de: {
    editRequiresLlm: "Für die Modellbearbeitung (edit) ist ein konfiguriertes echtes LLM (OpenAI / Gemini) erforderlich; ein stiller Offline-Vorlagen-Fallback ist deaktiviert.",
    generateRequiresLlm: "Für die KI-Modellierung ist ein konfigurierter API-Schlüssel oder kompatibler Endpunkt für ein echtes LLM (OpenAI / Gemini) erforderlich; ein stiller Offline-Vorlagen-Fallback ist deaktiviert.",
    initEdit: "Starte inkrementellen semantischen KI-V2-Bearbeitungsablauf...",
    initGenerate: "Starte parametrischen semantischen KI-V2-Modellierungsablauf...",
    editNoPreview: "Die semantische KI-V2-Bearbeitung hat keine gültige Modellvorschau zurückgegeben; der aktuelle Projektzustand wurde beibehalten.",
    generateNoResult: ({ provider }) =>
      `Semantische KI-V2-Modellierung (${provider}) hat kein gültiges Geometrieergebnis zurückgegeben und abgebrochen (kein stiller Fallback auf Offline-Vorlagen). Prüfen Sie API-Schlüssel, Modellkonfiguration und Backend-Protokolle.`,
    compiling: "Kompiliere V2-Vorschaugeometrie und erzeuge Viewport-Netz...",
    compileFailed: "Das V2-Vorschaumodell hat die Kompilierungsprüfung nicht bestanden; der aktuelle Projektzustand wurde beibehalten.",
    completedEdit: "Semantische V2-Bearbeitung und Vorschaunetz-Erzeugung abgeschlossen",
    completedGenerate: "Semantische V2-Modellierung und Vorschaunetz-Erzeugung abgeschlossen",
  },
};

function agentServerMessage(key, locale, params) {
  const resolved = resolveAgentMessageLocale(locale);
  const table = AGENT_SERVER_MESSAGES[resolved] ?? AGENT_SERVER_MESSAGES.en;
  const entry = table[key] ?? AGENT_SERVER_MESSAGES.en[key];
  return typeof entry === "function" ? entry(params) : entry;
}

export function resolveSubprocessLlmEnv(baseEnv, provider, llm, locale) {
  const env = { ...baseEnv };
  if (isValidAgentLocale(locale)) {
    env.AICAD_LOCALE = locale;
  }
  const apiKey = typeof llm?.api_key === "string" ? llm.api_key.trim() : "";
  const model = typeof llm?.model === "string" ? llm.model.trim() : "";
  const baseUrl = typeof llm?.base_url === "string" ? llm.base_url.trim() : "";

  let resolvedProvider =
    typeof provider === "string" && VALID_LLM_PROVIDERS.has(provider) ? provider : "auto";

  if (resolvedProvider === "auto" && (apiKey || baseUrl)) {
    if (baseUrl) {
      resolvedProvider = /generativelanguage\.googleapis\.com/i.test(baseUrl)
        ? "gemini"
        : "openai";
    } else {
      const envProvider = (baseEnv.CAD_AGENT_PROVIDER || "").trim().toLowerCase();
      const looksGemini =
        /gemini/i.test(model) ||
        /^AIza/.test(apiKey) ||
        (!model && envProvider === "gemini");
      resolvedProvider = looksGemini ? "gemini" : "openai";
    }
  }

  if (resolvedProvider === "gemini") {
    delete env.CAD_AGENT_PROVIDER;
    delete env.OPENAI_API_KEY;
    if (apiKey) {
      env.GEMINI_API_KEY = apiKey;
    }
  } else if (resolvedProvider === "openai") {
    delete env.CAD_AGENT_PROVIDER;
    delete env.GEMINI_API_KEY;
    if (apiKey) {
      env.OPENAI_API_KEY = apiKey;
    }
  } else if (resolvedProvider === "template" || resolvedProvider === "deterministic") {
    delete env.OPENAI_API_KEY;
    delete env.GEMINI_API_KEY;
    env.CAD_AGENT_PROVIDER = resolvedProvider;
  }

  return { resolvedProvider, env };
}

function hasConfiguredRealLlm(resolvedProvider, llmEnv, llm) {
  if (resolvedProvider === "deterministic") {
    return true;
  }
  if (resolvedProvider === "template") {
    return false;
  }
  const hasBaseUrl = Boolean(typeof llm?.base_url === "string" && llm.base_url.trim());
  const hasOpenaiKey = Boolean((llmEnv.OPENAI_API_KEY || "").trim());
  const hasGeminiKey = Boolean((llmEnv.GEMINI_API_KEY || "").trim());
  if (resolvedProvider === "openai") {
    return hasOpenaiKey || hasBaseUrl;
  }
  if (resolvedProvider === "gemini") {
    return hasGeminiKey;
  }
  return hasOpenaiKey || hasGeminiKey || hasBaseUrl;
}

function isUnconfiguredTemplateRequest(mode, provider, llm, baseEnv = process.env) {
  if (mode !== "generate") {
    return false;
  }
  if (provider === "template") {
    return true;
  }
  if (provider === "openai" || provider === "gemini" || provider === "deterministic") {
    return false;
  }
  const hasRequestKey = Boolean(typeof llm?.api_key === "string" && llm.api_key.trim());
  const hasRequestBaseUrl = Boolean(typeof llm?.base_url === "string" && llm.base_url.trim());
  const hasProfileId = Boolean(typeof llm?.profile_id === "string" && llm.profile_id.trim());
  if (hasRequestKey || hasRequestBaseUrl || hasProfileId) {
    return false;
  }
  return getServerAiConfig(baseEnv).default_provider === "template";
}

const NATIVE_SUPPORTED_FEATURES = new Set(["ellipse", "spline", "spatial_curve"]);

function checkUnsupportedTemplateFeatures(prompt, locale) {
  const res = checkTemplatePrompt(prompt, locale);
  if (!res) {
    return null;
  }
  const remaining = Array.isArray(res.unsupported_features)
    ? res.unsupported_features.filter((id) => !NATIVE_SUPPORTED_FEATURES.has(id))
    : [];
  if (remaining.length === 0) {
    return null;
  }
  if (remaining.length === res.unsupported_features.length) {
    return res;
  }
  return {
    ...res,
    unsupported_features: remaining,
  };
}

export function sanitizeTextSecrets(message, secrets = []) {
  const allSecrets = [
    ...(Array.isArray(secrets) ? secrets : []),
    process.env.OPENAI_API_KEY,
    process.env.GEMINI_API_KEY,
  ];
  let out = String(message || "");
  for (const secret of allSecrets) {
    if (typeof secret === "string" && secret.trim().length >= 4) {
      out = out.split(secret.trim()).join("[REDACTED]");
    }
  }
  return out;
}

function sanitizeSecrets(message, secrets = []) {
  return sanitizeTextSecrets(message, secrets);
}

export function sanitizeValueSecrets(value, secrets = []) {
  if (typeof value === "string") {
    return sanitizeTextSecrets(value, secrets);
  }
  if (Array.isArray(value)) {
    return value.map((item) => sanitizeValueSecrets(item, secrets));
  }
  if (value && typeof value === "object") {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      out[k] = sanitizeValueSecrets(v, secrets);
    }
    return out;
  }
  return value;
}

const AGENT_PROGRESS_PREFIX = "CAD_AGENT_PROGRESS:";

export function parseAgentProgressLine(line) {
  if (typeof line !== "string") {
    return null;
  }
  const trimmed = line.trim();
  if (!trimmed.startsWith(AGENT_PROGRESS_PREFIX)) {
    return null;
  }
  const jsonText = trimmed.slice(AGENT_PROGRESS_PREFIX.length).trim();
  if (!jsonText) {
    return null;
  }
  try {
    const parsed = JSON.parse(jsonText);
    if (
      !parsed ||
      typeof parsed !== "object" ||
      Array.isArray(parsed) ||
      typeof parsed.stage !== "string" ||
      typeof parsed.message !== "string"
    ) {
      return null;
    }
    return {
      ...parsed,
      event: "progress",
      stage: parsed.stage,
      message: parsed.message,
    };
  } catch {
    return null;
  }
}

function isValidFewShotK(value) {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 5;
}

export function buildAgentCliArgs({
  prompt,
  material,
  manufacturingMethod,
  mode,
  resolvedProvider,
  workDir,
  cliBin,
  workspaceRoot,
  projectPath,
  target,
  previewBranch,
  contextAsset,
  existingKclPath,
  imagePaths = [],
  llm,
  locale,
  includeDrawings = true,
  progressStderr = false,
}) {
  const model = typeof llm?.model === "string" ? llm.model.trim() : "";
  const baseUrl = typeof llm?.base_url === "string" ? llm.base_url.trim() : "";
  const enableVlm = llm?.enable_vlm === true;
  const fewShotK = isValidFewShotK(llm?.few_shot_k) ? llm.few_shot_k : undefined;

  const args = [
    "-m",
    "cad_agent.cli",
    "--semantic-v2",
    `--prompt=${prompt}`,
    `--material=${material}`,
    `--manufacturing-method=${manufacturingMethod}`,
    `--mode=${mode}`,
    `--provider=${resolvedProvider}`,
    "--work-dir",
    workDir,
    "--cli-bin",
    cliBin,
    "--workspace-root",
    workspaceRoot,
    "--json",
  ];
  if (typeof projectPath === "string" && projectPath.trim()) {
    args.push("--project", projectPath.trim());
  }
  if (typeof target === "string" && target.trim()) {
    args.push("--target", target.trim());
  }
  if (typeof previewBranch === "string" && previewBranch.trim()) {
    args.push("--preview-branch", previewBranch.trim());
  }
  if (typeof contextAsset === "string" && contextAsset.trim()) {
    args.push("--context-asset", contextAsset.trim());
  }
  if (mode === "edit" && existingKclPath) {
    args.push("--existing-kcl", existingKclPath);
  }
  if (Array.isArray(imagePaths)) {
    for (const imgPath of imagePaths) {
      if (typeof imgPath === "string" && imgPath.trim()) {
        args.push("--image", imgPath.trim());
      }
    }
  }
  if (model) {
    args.push(`--model=${model}`);
  }
  if (baseUrl) {
    args.push(`--base-url=${baseUrl}`);
  }
  if (enableVlm) {
    args.push("--enable-vlm");
  }
  if (fewShotK !== undefined) {
    args.push(`--few-shot-k=${fewShotK}`);
  }
  if (!includeDrawings) {
    args.push("--no-drawings");
  }
  if (progressStderr) {
    args.push("--progress-stderr");
  }
  if (isValidAgentLocale(locale)) {
    if (locale.startsWith("-")) {
      // Keep a leading dash in the locale value when argparse reads argv.
      args.push(`--locale=${locale}`);
    } else {
      args.push("--locale", locale);
    }
  }
  return args;
}

export function buildAgentSummary(payload, fallbackMode = "generate") {
  const p = payload && typeof payload === "object" ? payload : {};
  return {
    passed: p.passed,
    archetype: p.archetype,
    iterations_run: p.iterations_run,
    contract: p.contract,
    verdict: p.verdict ?? p.overall_status,
    mode: p.mode ?? fallbackMode,
    llm_provider: p.llm_provider ?? null,
    llm_model: p.llm_model ?? null,
    used_llm: Boolean(p.used_llm),
    vlm_enabled: Boolean(p.vlm_enabled),
    retrieved_examples: Array.isArray(p.retrieved_examples) ? p.retrieved_examples : [],
    contract_repair_attempts: Number.isFinite(p.contract_repair_attempts)
      ? p.contract_repair_attempts
      : 0,
    ...(typeof p.runtime_path === "string" ? { runtime_path: p.runtime_path } : {}),
    ...(typeof p.evaluator === "string" ? { evaluator: p.evaluator } : {}),
    ...(typeof p.overall_status === "string" ? { overall_status: p.overall_status } : {}),
    ...(typeof p.branch === "string" ? { branch: p.branch } : {}),
    ...(typeof p.preview_branch === "string" ? { preview_branch: p.preview_branch } : {}),
    ...(Number.isSafeInteger(p.revision) ? { revision: p.revision } : {}),
  };
}

function mcpErrorStatusCode(code) {
  if (code === "E409_REVISION_CONFLICT" || code === "E_PREVIEW_DIVERGED") return 409;
  if (code === "E404_BRANCH_NOT_FOUND" || code === "E404_NODE_NOT_FOUND") return 404;
  if (code === "E400_INVALID_ARGUMENT" || code === "E400_INVALID_COMMAND") return 400;
  return 422;
}

function buildChangePreviewPayload(payload, {
  mode,
  explicitProjectRelPath,
  selectedTopoRefs,
  selectedNodeIds,
  sessionId,
}) {
  const p = payload && typeof payload === "object" ? payload : {};
  const previewBranch = typeof p.preview_branch === "string" && p.preview_branch.trim()
    ? p.preview_branch.trim()
    : (typeof p.branch === "string" && p.branch.trim() ? p.branch.trim() : null);
  const verdict = typeof p.overall_status === "string"
    ? p.overall_status
    : (typeof p.verdict === "string" ? p.verdict : (p.passed ? "PASS" : "UNKNOWN"));
  return {
    runtime_path: typeof p.runtime_path === "string" ? p.runtime_path : "semantic_v2",
    mode: typeof p.mode === "string" ? p.mode : mode,
    project_path: explicitProjectRelPath || null,
    preview_branch: previewBranch,
    base_branch: typeof p.base_branch === "string" && p.base_branch.trim() ? p.base_branch.trim() : "main",
    revision: Number.isSafeInteger(p.revision) ? p.revision : null,
    passed: Boolean(p.passed),
    verdict,
    diff: p.diff ?? null,
    verification: p.verification ?? null,
    explanation: p.explanation ?? null,
    commands: Array.isArray(p.commands) ? p.commands : [],
    selected_topo_refs: selectedTopoRefs,
    selected_node_ids: selectedNodeIds,
    ...(sessionId ? { session_id: sessionId } : {}),
    ...(Array.isArray(p.untrusted_asset_labels)
      ? { untrusted_asset_labels: p.untrusted_asset_labels }
      : {}),
  };
}

function detectReferenceImageFormat(buffer) {
  if (
    buffer.length >= 8 &&
    buffer[0] === 0x89 &&
    buffer[1] === 0x50 &&
    buffer[2] === 0x4e &&
    buffer[3] === 0x47 &&
    buffer[4] === 0x0d &&
    buffer[5] === 0x0a &&
    buffer[6] === 0x1a &&
    buffer[7] === 0x0a
  ) {
    return { mimeType: "image/png", ext: "png" };
  }
  if (buffer.length >= 3 && buffer[0] === 0xff && buffer[1] === 0xd8 && buffer[2] === 0xff) {
    return { mimeType: "image/jpeg", ext: "jpg" };
  }
  if (
    buffer.length >= 12 &&
    buffer.subarray(0, 4).toString("ascii") === "RIFF" &&
    buffer.subarray(8, 12).toString("ascii") === "WEBP"
  ) {
    return { mimeType: "image/webp", ext: "webp" };
  }
  if (buffer.length >= 5 && buffer.subarray(0, 1024).includes(Buffer.from("%PDF-"))) {
    return { mimeType: "application/pdf", ext: "pdf" };
  }
  return null;
}

function validateReferenceImages(raw) {
  if (raw === undefined || raw === null) {
    return { ok: true, values: [] };
  }
  if (!Array.isArray(raw)) {
    return { ok: false, error: "Invalid 'referenceImages': expected array" };
  }
  if (raw.length > MAX_REFERENCE_IMAGES) {
    return { ok: false, error: `At most ${MAX_REFERENCE_IMAGES} referenceImages are allowed` };
  }
  const values = [];
  for (let i = 0; i < raw.length; i += 1) {
    const item = raw[i];
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      return { ok: false, error: `Invalid referenceImages[${i}]: expected object` };
    }
    const rawData = typeof item.dataBase64 === "string"
      ? item.dataBase64
      : (typeof item.data_base64 === "string" ? item.data_base64 : "");
    const stripped = rawData
      .trim()
      .replace(/^data:(?:image\/[a-z0-9.+-]+|application\/(?:x-)?pdf);base64,/i, "");
    if (!stripped) {
      return { ok: false, error: `Invalid referenceImages[${i}]: missing base64 image data` };
    }
    const buffer = Buffer.from(stripped, "base64");
    if (!buffer.length || buffer.length > MAX_REFERENCE_IMAGE_BYTES) {
      return {
        ok: false,
        error: `Invalid referenceImages[${i}]: decoded image must be 1 byte..10 MiB`,
      };
    }
    const detected = detectReferenceImageFormat(buffer);
    if (!detected) {
      return {
        ok: false,
        error: `Invalid referenceImages[${i}]: unsupported or corrupted attachment (expected PNG, JPEG, WebP, or PDF)`,
      };
    }
    values.push({
      name: typeof item.name === "string" ? item.name.slice(0, 120) : `ref_${i}.${detected.ext}`,
      mimeType: detected.mimeType,
      ext: detected.ext,
      buffer,
    });
  }
  return { ok: true, values };
}

function writeSseEvent(res, eventName, data, secretsToRedact = []) {
  if (res.writableEnded || res.destroyed) {
    return;
  }
  const safeData = sanitizeValueSecrets(data, secretsToRedact);
  res.write(`event: ${eventName}\ndata: ${JSON.stringify(safeData)}\n\n`);
}

// The Studio host supplies its workspace, CLI and HTTP helpers so these routes
// share the same path policy, subprocess configuration and tracing.
export function createAiRoutes({
  repoRoot: REPO_ROOT, httpError, readJsonBody, sendJson,
  withTraceEnv, logSubprocessFailure, execFileAsync, cadCliNotFound: CAD_CLI_NOT_FOUND,
  resolveCadCliBinary, detectCliCapabilities, runCadCliBuild, runProjectCli,
  textFromStdio, parseProjectCliJson, assertWorkspaceRelative, canonicalProjectPath,
  requireSafeBranchName, safeNodeId: SAFE_NODE_ID, assertSessionId,
  isAssetName, openAssetDirectory, readAssetPath,
}) {
  async function detectAgentCliSupportsProgress(pyBin, env, cliPyPath) {
    let mtime = 0;
    try {
      mtime = statSync(cliPyPath).mtimeMs;
    } catch {
      // Ignore stat failure
    }
    const cacheKey = `${pyBin}:${mtime}`;
    if (agentCliProgressCache.has(cacheKey)) {
      return agentCliProgressCache.get(cacheKey);
    }
    let supported = false;
    try {
      const res = await execFileAsync(pyBin, ["-m", "cad_agent.cli", "--help"], {
        env,
        cwd: REPO_ROOT,
        timeout: 10000,
      });
      const combined = `${res.stdout ?? ""}\n${res.stderr ?? ""}`;
      supported = combined.includes("--progress-stderr");
    } catch (err) {
      if (err && err.code === "ENOENT") {
        return false;
      }
      const combined = `${err?.stdout ?? ""}\n${err?.stderr ?? ""}`;
      supported = combined.includes("--progress-stderr");
    }
    agentCliProgressCache.set(cacheKey, supported);
    return supported;
  }

  function runAgentCliSpawn(pyBin, args, { env, cwd, onProgressLine, signal, subjectPath, workspaceRoot }) {
    return new Promise((resolve) => {
      if (signal?.aborted) {
        resolve({ stdout: "", stderr: "", exitCode: -1, aborted: true, enoent: false });
        return;
      }

      const childEnv = withTraceEnv(env);
      const failureContext = { file: pyBin, args, traceId: childEnv.AICAD_TRACE_ID, subjectPath, workspaceRoot };
      const child = spawn(pyBin, args, {
        env: childEnv,
        cwd,
        stdio: ["ignore", "pipe", "pipe"],
      });

      const stdoutChunks = [];
      const stderrChunks = [];
      const stderrDecoder = new StringDecoder("utf8");
      let stderrLineBuf = "";
      let settled = false;
      let aborted = false;

      const finish = (result) => {
        if (settled) return;
        settled = true;
        if (signal) {
          signal.removeEventListener("abort", onAbort);
        }
        resolve(result);
      };

      const onAbort = () => {
        aborted = true;
        try {
          child.kill();
        } catch {
          // Ignore kill failure
        }
      };

      if (signal) {
        signal.addEventListener("abort", onAbort, { once: true });
      }

      child.stdout?.on("data", (chunk) => {
        stdoutChunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
      });

      child.stderr?.on("data", (chunk) => {
        const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
        stderrChunks.push(buf);
        if (onProgressLine) {
          stderrLineBuf += stderrDecoder.write(buf);
          const lines = stderrLineBuf.split(/\r?\n/);
          stderrLineBuf = lines.pop() ?? "";
          for (const line of lines) {
            onProgressLine(line);
          }
        }
      });

      child.on("error", (err) => {
        if (!settled && !aborted) logSubprocessFailure({ ...failureContext, error: err });
        finish({
          stdout: Buffer.concat(stdoutChunks).toString("utf8"),
          stderr: Buffer.concat(stderrChunks).toString("utf8"),
          exitCode: -1,
          aborted,
          enoent: Boolean(err && err.code === "ENOENT"),
        });
      });

      child.on("close", (code, signalName) => {
        if (onProgressLine) {
          stderrLineBuf += stderrDecoder.end();
          const lines = stderrLineBuf.split(/\r?\n/);
          for (const line of lines) {
            if (line.trim()) {
              onProgressLine(line);
            }
          }
          stderrLineBuf = "";
        }
        const stdout = Buffer.concat(stdoutChunks).toString("utf8");
        if (!settled && !aborted && code !== 0) {
          logSubprocessFailure({ ...failureContext, exitCode: code, signal: signalName, stdout });
        }
        finish({
          stdout,
          stderr: Buffer.concat(stderrChunks).toString("utf8"),
          exitCode: typeof code === "number" ? code : 1,
          aborted,
          enoent: false,
        });
      });
    });
  }

  function parseMcpToolEnvelope(envelope) {
    if (!envelope || typeof envelope !== "object") {
      throw httpError(422, "cad-cli mcp returned an invalid JSON-RPC envelope");
    }
    if (envelope.error && typeof envelope.error === "object") {
      const msg = typeof envelope.error.message === "string"
        ? envelope.error.message
        : "cad-cli mcp JSON-RPC error";
      const err = httpError(422, msg);
      err.payload = { ok: false, error: msg, error_code: String(envelope.error.code ?? "mcp_error") };
      throw err;
    }
    const result = envelope.result;
    const text = Array.isArray(result?.content) && typeof result.content[0]?.text === "string"
      ? result.content[0].text
      : "";
    let parsed = null;
    if (text.trim()) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = { raw: text };
      }
    }
    if (result?.isError) {
      const code = typeof parsed?.code === "string" ? parsed.code : "mcp_tool_error";
      const msg = typeof parsed?.message === "string"
        ? parsed.message
        : (text.trim() || "cad-cli mcp tool call failed");
      const err = httpError(mcpErrorStatusCode(code), msg);
      err.payload = {
        ok: false,
        error: msg,
        error_code: code,
        ...(parsed && typeof parsed === "object" ? { details: parsed } : {}),
      };
      throw err;
    }
    return parsed ?? result ?? {};
  }

  async function runMcpToolCalls({ workspaceRoot, projectPath, calls, cliBin = null, runner = null }) {
    if (typeof runner === "function") {
      return runner({ workspaceRoot, projectPath, calls });
    }
    const resolvedCli = cliBin || resolveCadCliBinary();
    if (!resolvedCli) {
      throw httpError(503, CAD_CLI_NOT_FOUND);
    }
    const requests = [
      {
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          protocolVersion: "2025-03-26",
          capabilities: {},
          clientInfo: { name: "aicad-studio-dev-server", version: "0.1.0" },
        },
      },
      ...calls.map((call, idx) => ({
        jsonrpc: "2.0",
        id: idx + 2,
        method: "tools/call",
        params: {
          name: call.name,
          arguments: call.arguments ?? {},
        },
      })),
    ];

    const stdinText = `${requests.map((r) => JSON.stringify(r)).join("\n")}\n`;
    const args = [
      "mcp",
      "--headless",
      "--project",
      projectPath,
      "--workspace",
      workspaceRoot,
    ];

    const { stdout, stderr, exitCode } = await new Promise((resolve, reject) => {
      const env = withTraceEnv(process.env, resolvedCli);
      const failureContext = { file: resolvedCli, args, traceId: env.AICAD_TRACE_ID, subjectPath: projectPath, workspaceRoot };
      const child = spawn(resolvedCli, args, {
        env,
        cwd: REPO_ROOT,
        stdio: ["pipe", "pipe", "pipe"],
      });
      const outChunks = [];
      const errChunks = [];
      let failed = false;
      const timer = setTimeout(() => {
        failed = true;
        logSubprocessFailure({ ...failureContext, error: { code: "ETIMEDOUT" } });
        try { child.kill(); } catch { /* ignore */ }
        reject(httpError(422, "cad-cli mcp command exceeded timeout"));
      }, 30_000);
      child.stdout?.on("data", (c) => outChunks.push(Buffer.isBuffer(c) ? c : Buffer.from(c)));
      child.stderr?.on("data", (c) => errChunks.push(Buffer.isBuffer(c) ? c : Buffer.from(c)));
      child.on("error", (err) => {
        clearTimeout(timer);
        if (!failed) logSubprocessFailure({ ...failureContext, error: err });
        failed = true;
        if (err?.code === "ENOENT") {
          reject(httpError(503, CAD_CLI_NOT_FOUND));
        } else {
          reject(httpError(422, err?.message || "Failed to start cad-cli mcp"));
        }
      });
      child.on("close", (code, signal) => {
        clearTimeout(timer);
        const stdout = Buffer.concat(outChunks).toString("utf8");
        if (!failed && code !== 0) logSubprocessFailure({ ...failureContext, exitCode: code, signal, stdout });
        resolve({
          stdout,
          stderr: Buffer.concat(errChunks).toString("utf8"),
          exitCode: typeof code === "number" ? code : 1,
        });
      });
      // A startup crash can close stdin before the request has been written.
      child.stdin?.on("error", () => {});
      child.stdin?.end(stdinText, "utf8");
    });

    const byId = new Map();
    for (const rawLine of stdout.split(/\r?\n/)) {
      const trimmed = rawLine.trim();
      if (!trimmed) continue;
      try {
        const msg = JSON.parse(trimmed);
        if (msg && typeof msg === "object" && msg.id !== undefined) {
          byId.set(msg.id, msg);
        }
      } catch {
        // Ignore non-JSON log lines
      }
    }

    if (!byId.has(1)) {
      const msg = stderr.trim() || stdout.trim() || `cad-cli mcp exited with code ${exitCode}`;
      throw httpError(422, msg.slice(0, 2000));
    }
    const initEnvelope = byId.get(1);
    if (initEnvelope?.error) {
      parseMcpToolEnvelope(initEnvelope);
    }

    const results = [];
    for (let i = 0; i < calls.length; i += 1) {
      const envelope = byId.get(i + 2);
      if (!envelope) {
        const msg = stderr.trim() || `cad-cli mcp returned no response for ${calls[i].name}`;
        throw httpError(422, msg.slice(0, 2000));
      }
      results.push(parseMcpToolEnvelope(envelope));
    }
    return results;
  }

  async function stageExistingKclIntoProject({
    workspaceRoot,
    projectPath,
    existingSource,
    cliBin,
    mcpToolRunner,
  }) {
    const results = await runMcpToolCalls({
      workspaceRoot,
      projectPath,
      cliBin,
      runner: mcpToolRunner,
      calls: [
        {
          name: "cad_sync_kcl_view",
          arguments: {
            action: "sync",
            expected_revision: 0,
            actor: { kind: "kcl_view" },
            kcl: existingSource,
          },
        },
        {
          name: "cad_inspect_and_slice",
          arguments: { granularity: "summary" },
        },
      ],
    });
    const envelope = results[1] && typeof results[1] === "object" ? results[1] : {};
    const summary = envelope.summary && typeof envelope.summary === "object"
      ? envelope.summary
      : envelope;
    const outputs = Array.isArray(summary.outputs) ? summary.outputs : [];
    for (let i = outputs.length - 1; i >= 0; i -= 1) {
      const out = outputs[i];
      if (typeof out === "string" && out.trim() && out.trim() !== "__design_contract") {
        return out.trim();
      }
    }
    const outline = Array.isArray(summary.feature_outline)
      ? summary.feature_outline
      : (Array.isArray(summary.nodes) ? summary.nodes : []);
    for (let i = outline.length - 1; i >= 0; i -= 1) {
      const node = outline[i];
      const id = typeof node?.node_id === "string"
        ? node.node_id
        : (typeof node?.id === "string" ? node.id : "");
      if (id.trim() && id.trim() !== "__design_contract") {
        return id.trim();
      }
    }
    const execOrder = Array.isArray(summary.validation?.execution_order)
      ? summary.validation.execution_order
      : [];
    for (let i = execOrder.length - 1; i >= 0; i -= 1) {
      const item = execOrder[i];
      if (
        typeof item === "string" &&
        item.trim() &&
        !item.startsWith("param:") &&
        item !== "__design_contract"
      ) {
        return item.trim();
      }
    }
    const params = Array.isArray(summary.parameters) ? summary.parameters : [];
    const userParam = params.find(
      (p) => typeof p?.name === "string" && p.name.trim() && !p.name.startsWith("dsl:") && p.formula == null,
    );
    if (userParam) {
      return userParam.name.trim();
    }
    if (typeof params[0]?.name === "string" && params[0].name.trim()) {
      return params[0].name.trim();
    }
    return "";
  }

  async function runKclVerification(source, workspaceRoot) {
    if (typeof source !== "string" || !source.trim()) {
      throw httpError(400, "Expected non-empty KCL source");
    }
    const tmpDir = await fs.mkdtemp(path.join(workspaceRoot, ".aicad-verify-"));
    const projectPath = path.join(tmpDir, "session.aicad");
    const graphDir = path.join(tmpDir, "graph");
    try {
      await stageExistingKclIntoProject({ workspaceRoot, projectPath, existingSource: source });
      const { report } = await runProjectCli(
        ["verify", "--project", projectPath, "--workspace", workspaceRoot, "--headless", "--profile", "fast", "--json"],
        true,
        { acceptVerificationFailure: true },
      );
      // Read exactly the graph that cad-cli verified, not a browser approximation.
      await runProjectCli(["project", "unpack", projectPath, "--out", graphDir, "--json"], true);
      const graph = JSON.parse(await fs.readFile(path.join(graphDir, "graph.ir.json"), "utf8"));
      return { report, graph };
    } finally {
      await fs.rm(tmpDir, { recursive: true, force: true });
    }
  }

  async function extractPreviewKclFromProject(projectPath, previewBranch, tmpDir, cliBin, projectCliRunner) {
    if (!existsSync(projectPath)) {
      return "";
    }
    const copyPath = path.join(tmpDir, "preview_read.aicad");
    await fs.copyFile(projectPath, copyPath);
    const runCli = async (args, json) => {
      if (typeof projectCliRunner === "function" && projectCliRunner !== runProjectCli) {
        return projectCliRunner(args, json);
      }
      const res = await execFileAsync(cliBin, args, {
        timeout: 30_000,
        maxBuffer: 8 * 1024 * 1024,
      });
      return json ? parseProjectCliJson(res.stdout) : textFromStdio(res.stdout);
    };
    if (typeof previewBranch === "string" && previewBranch.trim() && previewBranch.trim() !== "main") {
      try {
        await runCli(["project", "branch", copyPath, "checkout", previewBranch.trim(), "--json"], true);
      } catch {
        // Keep active branch of copied snapshot if branch is already checked out or absent
      }
    }
    try {
      const emitted = await runCli(["project", "emit-kcl", copyPath], false);
      if (typeof emitted === "string") return emitted;
      if (emitted && typeof emitted === "object" && typeof emitted.kcl === "string") return emitted.kcl;
    } catch {
      return "";
    }
    return "";
  }

  async function runAgentGenerate(prompt, material, manufacturingMethod, workspaceRoot, options = {}) {
    const mode = options.mode === "edit" ? "edit" : "generate";
    const existingSource =
      typeof options.existingSource === "string" ? options.existingSource : "";
    const llm = options.llm && typeof options.llm === "object" ? options.llm : {};
    const explicitProjectRelPath =
      typeof options.projectPath === "string" && options.projectPath.trim()
        ? options.projectPath.trim()
        : "";
    const selectedTopoRefs = Array.isArray(options.selectedTopoRefs) ? options.selectedTopoRefs : [];
    const selectedNodeIds = Array.isArray(options.selectedNodeIds) ? options.selectedNodeIds : [];
    const sessionId = typeof options.sessionId === "string" && options.sessionId.trim()
      ? options.sessionId.trim()
      : "";
    const contextAsset = typeof options.contextAsset === "string" && options.contextAsset.trim()
      ? options.contextAsset.trim()
      : "";
    const previewBranch = typeof options.previewBranch === "string" && options.previewBranch.trim()
      ? options.previewBranch.trim()
      : "";
    const referenceImages = Array.isArray(options.referenceImages) ? options.referenceImages : [];
    const streamProgress = options.streamProgress === true;
    const onProgress = typeof options.onProgress === "function" ? options.onProgress : null;
    const signal = options.signal || null;
    const agentCliRunner = typeof options.agentCliRunner === "function" ? options.agentCliRunner : null;
    const mcpToolRunner = typeof options.mcpToolRunner === "function" ? options.mcpToolRunner : null;
    const cadCliRunner = typeof options.cadCliRunner === "function" ? options.cadCliRunner : null;
    const projectCliRunner = typeof options.projectCliRunner === "function" ? options.projectCliRunner : null;

    const provider =
      typeof llm.provider === "string" && VALID_LLM_PROVIDERS.has(llm.provider)
        ? llm.provider
        : "auto";
    const secretsToRedact = [
      llm.api_key,
      process.env.OPENAI_API_KEY,
      process.env.GEMINI_API_KEY,
    ];
    const emitProgress = (payload) => {
      if (!onProgress || signal?.aborted) {
        return;
      }
      onProgress(sanitizeValueSecrets({ event: "progress", ...payload }, secretsToRedact));
    };

    const { resolvedProvider, env: llmEnv } = resolveSubprocessLlmEnv(
      process.env,
      provider,
      llm,
      options.locale,
    );

    // Never silently fabricate KCL with offline hardcoded templates when LLM is unconfigured.
    if (!hasConfiguredRealLlm(resolvedProvider, llmEnv, llm)) {
      const msg = agentServerMessage(
        mode === "edit" ? "editRequiresLlm" : "generateRequiresLlm",
        options.locale,
      );
      const err = new Error(msg);
      err.statusCode = 422;
      err.payload = {
        ok: false,
        error: msg,
        error_code: mode === "edit" ? "edit_requires_llm" : "llm_not_configured",
        mode,
      };
      throw err;
    }

    let resolvedExplicitProjectPath = "";
    if (explicitProjectRelPath) {
      resolvedExplicitProjectPath = await canonicalProjectPath(
        workspaceRoot,
        explicitProjectRelPath,
        "projectPath",
      );
    }
    if (contextAsset) {
      const assetsDir = await openAssetDirectory(workspaceRoot);
      await readAssetPath(assetsDir, contextAsset);
    }

    const pythonCandidates = [
      ...(process.env.CAD_AGENT_PYTHON ? [process.env.CAD_AGENT_PYTHON] : []),
      "python",
      "python3",
      "py",
    ];
    const agentSrc = path.join(REPO_ROOT, "services", "cad-agent", "src");
    const cliPyPath = path.join(agentSrc, "cad_agent", "cli.py");
    const tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "cad-agent-ui-"));
    let ephemeralProjectDir = null;

    try {
      const stagedImagePaths = [];
      for (let idx = 0; idx < referenceImages.length; idx += 1) {
        const img = referenceImages[idx];
        const filePath = path.join(tmpDir, `ref_${idx}.${img.ext}`);
        await fs.writeFile(filePath, img.buffer);
        stagedImagePaths.push(filePath);
      }
      let generatedSource = "";
      let generatorBackend = "cad-agent-v2";
      let agentSummary = null;
      let changePreview = null;
      let agentError = null;
      let v2Payload = null;

      if (streamProgress) {
        emitProgress({
          stage: "init",
          message: agentServerMessage(
            mode === "edit" ? "initEdit" : "initGenerate",
            options.locale,
          ),
        });
      }
      if (signal?.aborted) {
        return null;
      }

      const cliBin = resolveCadCliBinary() || (agentCliRunner || cadCliRunner ? "cad-cli" : null);
      if (!cliBin) {
        const err = new Error(CAD_CLI_NOT_FOUND);
        err.statusCode = 503;
        err.payload = { ok: false, error: err.message, error_code: "cad_cli_unavailable", mode };
        throw err;
      }

      let effectiveProjectPath = resolvedExplicitProjectPath;
      if (!effectiveProjectPath) {
        ephemeralProjectDir = await fs.mkdtemp(path.join(workspaceRoot, ".aicad-v2-tmp-"));
        effectiveProjectPath = path.join(ephemeralProjectDir, "session.aicad");
      }

      let target = selectedNodeIds[0] || selectedTopoRefs[0] || "";
      if (mode === "edit" && !resolvedExplicitProjectPath && existingSource.trim() && !agentCliRunner) {
        const discoveredTarget = await stageExistingKclIntoProject({
          workspaceRoot,
          projectPath: effectiveProjectPath,
          existingSource,
          cliBin,
          mcpToolRunner,
        });
        if (!target && discoveredTarget) {
          target = discoveredTarget;
        }
      }

      if (existsSync(cliPyPath) || agentCliRunner) {
        const caps = agentCliRunner
          ? { hasOutDxf: false, hasOutDrawing: false }
          : await detectCliCapabilities(cliBin, cadCliRunner);
        // Security: inject API key strictly via child process env, never CLI args.
        const env = {
          ...llmEnv,
          PYTHONPATH: agentSrc,
          PYTHONUTF8: "1",
          AICAD_PROJECT_PATH: effectiveProjectPath,
          ...(selectedTopoRefs.length > 0
            ? { AICAD_SELECTED_TOPO_REFS: JSON.stringify(selectedTopoRefs) }
            : {}),
          ...(selectedNodeIds.length > 0
            ? { AICAD_SELECTED_NODE_IDS: JSON.stringify(selectedNodeIds) }
            : {}),
          ...(sessionId ? { AICAD_SESSION_ID: sessionId } : {}),
        };

        const candidates = agentCliRunner ? [pythonCandidates[0] || "python"] : pythonCandidates;
        for (const pyBin of candidates) {
          if (signal?.aborted) {
            return null;
          }
          const supportsProgress = streamProgress
            ? (agentCliRunner ? true : await detectAgentCliSupportsProgress(pyBin, env, cliPyPath))
            : false;
          const args = buildAgentCliArgs({
            prompt,
            material,
            manufacturingMethod,
            mode,
            resolvedProvider,
            workDir: tmpDir,
            cliBin,
            workspaceRoot,
            projectPath: effectiveProjectPath,
            target: target || undefined,
            previewBranch: previewBranch || undefined,
            contextAsset: contextAsset || undefined,
            imagePaths: stagedImagePaths,
            llm,
            locale: options.locale,
            includeDrawings: caps.hasOutDxf && caps.hasOutDrawing,
            progressStderr: supportsProgress,
          });

          let stdout = "";
          if (agentCliRunner) {
            const customRes = await agentCliRunner(pyBin, args, {
              env,
              cwd: REPO_ROOT,
              signal,
              onProgressLine: streamProgress
                ? (line) => {
                    const ev = parseAgentProgressLine(line);
                    if (ev) emitProgress(ev);
                  }
                : undefined,
            });
            if (customRes?.aborted || signal?.aborted) {
              return null;
            }
            if (customRes?.enoent) {
              continue;
            }
            stdout = customRes?.stdout ?? "";
          } else if (streamProgress) {
            const spawnRes = await runAgentCliSpawn(pyBin, args, {
              env,
              cwd: REPO_ROOT,
              signal,
              subjectPath: effectiveProjectPath,
              workspaceRoot,
              onProgressLine: (line) => {
                const ev = parseAgentProgressLine(line);
                if (ev) {
                  emitProgress(ev);
                }
              },
            });
            if (spawnRes.aborted || signal?.aborted) {
              return null;
            }
            if (spawnRes.enoent) {
              continue;
            }
            stdout = spawnRes.stdout ?? "";
          } else {
            try {
              const res = await execFileAsync(pyBin, args, {
                env, cwd: REPO_ROOT, maxBuffer: 10 * 1024 * 1024,
              }, { subjectPath: effectiveProjectPath, workspaceRoot });
              stdout = res.stdout ?? "";
            } catch (err) {
              if (err && err.code === "ENOENT") {
                continue;
              }
              stdout = err.stdout ?? "";
            }
          }
          try {
            const payload = JSON.parse(stdout || "{}");
            if (!payload || typeof payload !== "object" || Array.isArray(payload)) {
              continue;
            }
            const verdictStr = String(payload.overall_status ?? payload.verdict ?? "").toUpperCase();
            const hasExplicitError =
              (typeof payload.error === "string" && payload.error.trim().length > 0) ||
              (typeof payload.error_code === "string" && payload.error_code.trim().length > 0);
            if (hasExplicitError) {
              const remainingUnsupported = Array.isArray(payload.unsupported_features)
                ? payload.unsupported_features.filter((id) => !NATIVE_SUPPORTED_FEATURES.has(id))
                : null;
              agentError = remainingUnsupported
                ? { ...payload, unsupported_features: remainingUnsupported }
                : payload;
              break;
            }
            if (verdictStr === "FAIL" || (payload.passed === false && verdictStr !== "UNKNOWN")) {
              agentError = {
                ...payload,
                error: typeof payload.explanation === "string" && payload.explanation.trim()
                  ? payload.explanation
                  : translateStudio(
                      mode === "edit"
                        ? "workbench.backend.semanticEditGateFailed"
                        : "workbench.backend.semanticModelGateFailed",
                      undefined,
                      resolveAgentMessageLocale(options.locale),
                    ),
                error_code: mode === "edit" ? "edit_validation_failed" : "verification_failed",
              };
              break;
            }
            if (
              typeof payload.kcl_code === "string" ||
              payload.runtime_path === "semantic_v2" ||
              typeof payload.branch === "string" ||
              typeof payload.preview_branch === "string" ||
              payload.verification !== undefined
            ) {
              v2Payload = payload;
              agentSummary = buildAgentSummary(payload, mode);
              changePreview = buildChangePreviewPayload(payload, {
                mode,
                explicitProjectRelPath,
                selectedTopoRefs,
                selectedNodeIds,
                sessionId,
              });
              if (typeof payload.kcl_code === "string" && payload.kcl_code.trim()) {
                generatedSource = payload.kcl_code;
              } else {
                generatedSource = await extractPreviewKclFromProject(
                  effectiveProjectPath,
                  changePreview.preview_branch,
                  tmpDir,
                  cliBin,
                  projectCliRunner,
                );
              }
              break;
            }
          } catch {
            // Try the next interpreter when no structured result was returned.
          }
        }
      }

      if (signal?.aborted) {
        return null;
      }

      if (agentError) {
        const safeMsg = sanitizeSecrets(agentError.error || "AI agent execution failed", secretsToRedact);
        const err = new Error(safeMsg);
        err.statusCode = 422;
        err.payload = {
          ok: false,
          error: safeMsg,
          error_code: agentError.error_code || "agent_error",
          ...(Array.isArray(agentError.unsupported_features)
            ? { unsupported_features: agentError.unsupported_features }
            : {}),
          mode: agentError.mode ?? mode,
          agentSummary: buildAgentSummary(agentError, mode),
          ...(agentError.diff_bundle !== undefined ? { diff_bundle: agentError.diff_bundle } : {}),
          ...(agentError.verification || agentError.diff || agentError.branch || agentError.preview_branch
            ? {
                changePreview: buildChangePreviewPayload(agentError, {
                  mode,
                  explicitProjectRelPath,
                  selectedTopoRefs,
                  selectedNodeIds,
                  sessionId,
                }),
              }
            : {}),
        };
        throw err;
      }

      if (!v2Payload || !generatedSource.trim()) {
        const msg = mode === "edit"
          ? agentServerMessage("editNoPreview", options.locale)
          : agentServerMessage("generateNoResult", options.locale, { provider: resolvedProvider });
        const err = new Error(msg);
        err.statusCode = 422;
        err.payload = {
          ok: false,
          error: msg,
          error_code: mode === "edit" ? "edit_validation_failed" : "llm_generation_failed",
          mode,
          llm_provider: resolvedProvider,
        };
        throw err;
      }

      if (streamProgress) {
        emitProgress({
          stage: "compiling",
          message: agentServerMessage("compiling", options.locale),
        });
      }
      if (signal?.aborted) {
        return null;
      }

      const compileResult = await runCadCliBuild(
        mode === "edit" ? "ai_edited.kcl" : "ai_generated.kcl",
        generatedSource,
        workspaceRoot,
        undefined,
        /\bimport\s*::\s*mesh\b/.test(generatedSource),
        cadCliRunner,
        signal,
      );
      if (signal?.aborted) {
        return null;
      }
      if (!compileResult.ok) {
        const diagMsg = compileResult.diagnostics?.diagnostics?.[0]?.message || "";
        const safeErrMsg = sanitizeSecrets(
          diagMsg || agentServerMessage("compileFailed", options.locale),
          secretsToRedact,
        );
        const err = new Error(safeErrMsg);
        err.statusCode = 422;
        err.payload = {
          ok: false,
          error: safeErrMsg,
          error_code: mode === "edit" ? "edit_validation_failed" : "compile_failed",
          mode,
          generatorBackend,
          agentSummary,
          changePreview,
          candidate_source: generatedSource,
          diagnostics: compileResult.diagnostics,
        };
        throw err;
      }

      if (streamProgress) {
        emitProgress({
          stage: "completed",
          message: agentServerMessage(
            mode === "edit" ? "completedEdit" : "completedGenerate",
            options.locale,
          ),
          passed: compileResult.ok && agentSummary?.passed !== false,
        });
      }

      return {
        ok: compileResult.ok,
        prompt,
        mode,
        generatorBackend,
        agentSummary,
        changePreview,
        ...(v2Payload?.diff_bundle !== undefined ? { diff_bundle: v2Payload.diff_bundle } : {}),
        source: generatedSource,
        ...compileResult,
      };
    } finally {
      await fs.rm(tmpDir, { recursive: true, force: true });
      if (ephemeralProjectDir) {
        await fs.rm(ephemeralProjectDir, { recursive: true, force: true });
      }
    }
  }

  function validateSelectionStringList(raw, fieldName, { nodeIds = false } = {}) {
    if (raw === undefined || raw === null) {
      return { ok: true, values: [] };
    }
    if (!Array.isArray(raw)) {
      return { ok: false, error: `Invalid '${fieldName}': expected string array` };
    }
    if (raw.length > MAX_SELECTED_REFS) {
      return {
        ok: false,
        error: `Invalid '${fieldName}': at most ${MAX_SELECTED_REFS} items allowed`,
      };
    }
    const seen = new Set();
    const out = [];
    for (const item of raw) {
      if (typeof item !== "string") {
        return { ok: false, error: `Invalid '${fieldName}': expected string items` };
      }
      const trimmed = item.trim();
      if (!trimmed || trimmed.length > MAX_SELECTED_REF_LEN || trimmed.includes("..")) {
        return { ok: false, error: `Invalid '${fieldName}' entry` };
      }
      if (nodeIds ? !SAFE_NODE_ID.test(trimmed) : !SAFE_TOPO_REF.test(trimmed)) {
        return { ok: false, error: `Invalid '${fieldName}' entry` };
      }
      if (!seen.has(trimmed)) {
        seen.add(trimmed);
        out.push(trimmed);
      }
    }
    return { ok: true, values: out };
  }


  function validateAgentGenerateBody(body) {
    if (!body || typeof body !== "object") {
      return {
        ok: false,
        status: 400,
        payload: { ok: false, error: "Missing JSON request body", error_code: "invalid_request" },
      };
    }
    const rawLocale = body.locale;
    const locale = rawLocale === "" || rawLocale === null ? undefined : rawLocale;
    if (locale !== undefined && !isValidAgentLocale(locale)) {
      return {
        ok: false,
        status: 400,
        payload: { ok: false, error: "Invalid 'locale'", error_code: "invalid_request" },
      };
    }
    const rawReferenceImages = body.referenceImages !== undefined
      ? body.referenceImages
      : body.reference_images;
    const refImgRes = validateReferenceImages(rawReferenceImages);
    if (!refImgRes.ok) {
      return {
        ok: false,
        status: 400,
        payload: { ok: false, error: refImgRes.error, error_code: "invalid_request" },
      };
    }
    const rawPrompt = typeof body.prompt === "string" ? body.prompt : "";
    if (!rawPrompt.trim() && refImgRes.values.length === 0) {
      return {
        ok: false,
        status: 400,
        payload: { ok: false, error: "Missing non-empty 'prompt' field", error_code: "invalid_request" },
      };
    }
    const mode = body.mode === undefined ? "generate" : body.mode;
    if (typeof mode !== "string" || !VALID_AGENT_MODES.has(mode)) {
      return {
        ok: false,
        status: 400,
        payload: {
          ok: false,
          error: "Invalid 'mode': expected 'generate' or 'edit'",
          error_code: "invalid_request",
        },
      };
    }

    const rawProjectPath = body.projectPath !== undefined ? body.projectPath : body.project_path;
    let projectPath = "";
    if (rawProjectPath !== undefined && rawProjectPath !== null) {
      if (typeof rawProjectPath !== "string" || !rawProjectPath.trim()) {
        return {
          ok: false,
          status: 400,
          payload: { ok: false, error: "Invalid 'projectPath': expected non-empty workspace-relative path", error_code: "invalid_request" },
        };
      }
      try {
        assertWorkspaceRelative(rawProjectPath.trim(), "projectPath");
        if (/[\x00-\x1f\x7f]/.test(rawProjectPath)) {
          throw httpError(400, "Invalid 'projectPath': control characters are not allowed");
        }
        for (const seg of rawProjectPath.trim().split(/[\\/]/)) {
          if (seg && WINDOWS_RESERVED_SEGMENT.test(seg)) {
            throw httpError(400, "Invalid 'projectPath': reserved device name");
          }
        }
      } catch (pathErr) {
        return {
          ok: false,
          status: 400,
          payload: {
            ok: false,
            error: pathErr instanceof Error ? pathErr.message : "Invalid 'projectPath'",
            error_code: "invalid_request",
          },
        };
      }
      projectPath = rawProjectPath.trim();
    }

    const rawTopoRefs = body.selectedTopoRefs !== undefined ? body.selectedTopoRefs : body.selected_topo_refs;
    const topoRes = validateSelectionStringList(rawTopoRefs, "selectedTopoRefs", { nodeIds: false });
    if (!topoRes.ok) {
      return {
        ok: false,
        status: 400,
        payload: { ok: false, error: topoRes.error, error_code: "invalid_request" },
      };
    }

    const rawNodeIds = body.selectedNodeIds !== undefined ? body.selectedNodeIds : body.selected_node_ids;
    const nodeRes = validateSelectionStringList(rawNodeIds, "selectedNodeIds", { nodeIds: true });
    if (!nodeRes.ok) {
      return {
        ok: false,
        status: 400,
        payload: { ok: false, error: nodeRes.error, error_code: "invalid_request" },
      };
    }

    const rawSessionId = body.sessionId !== undefined ? body.sessionId : body.session_id;
    let sessionId = "";
    if (rawSessionId !== undefined && rawSessionId !== null) {
      try {
        assertSessionId(rawSessionId);
        sessionId = rawSessionId;
      } catch {
        return {
          ok: false,
          status: 400,
          payload: { ok: false, error: "Invalid 'sessionId'", error_code: "invalid_request" },
        };
      }
    }

    const rawContextAsset = body.contextAsset !== undefined ? body.contextAsset : body.context_asset;
    let contextAsset = "";
    if (rawContextAsset !== undefined && rawContextAsset !== null) {
      if (
        typeof rawContextAsset !== "string" ||
        !rawContextAsset.startsWith("assets/") ||
        !isAssetName(rawContextAsset.slice(7))
      ) {
        return {
          ok: false,
          status: 400,
          payload: { ok: false, error: "Invalid 'contextAsset': expected normalized assets/<name> path", error_code: "invalid_request" },
        };
      }
      contextAsset = rawContextAsset;
    }

    const rawPreviewBranch = body.previewBranch !== undefined ? body.previewBranch : body.preview_branch;
    let previewBranch = "";
    if (rawPreviewBranch !== undefined && rawPreviewBranch !== null) {
      try {
        previewBranch = requireSafeBranchName(rawPreviewBranch, "previewBranch");
      } catch (branchErr) {
        return {
          ok: false,
          status: 400,
          payload: {
            ok: false,
            error: branchErr instanceof Error ? branchErr.message : "Invalid 'previewBranch'",
            error_code: "invalid_request",
          },
        };
      }
    }

    const existingSource = typeof body.existing_source === "string" ? body.existing_source : "";
    if (mode === "edit" && !existingSource.trim() && !projectPath) {
      return {
        ok: false,
        status: 400,
        payload: {
          ok: false,
          error: "Edit mode requires non-empty 'existing_source' or 'projectPath' field",
          error_code: "invalid_request",
        },
      };
    }

    let llm = {};
    if (body.llm !== undefined && body.llm !== null) {
      if (typeof body.llm !== "object" || Array.isArray(body.llm)) {
        return {
          ok: false,
          status: 400,
          payload: { ok: false, error: "Invalid 'llm' field: expected object", error_code: "invalid_request" },
        };
      }
      const provider = body.llm.provider === undefined ? "auto" : body.llm.provider;
      if (typeof provider !== "string" || !VALID_LLM_PROVIDERS.has(provider)) {
        return {
          ok: false,
          status: 400,
          payload: {
            ok: false,
            error: "Invalid 'llm.provider': expected 'auto', 'template', 'openai', 'gemini', or 'deterministic'",
            error_code: "invalid_request",
          },
        };
      }
      for (const field of ["model", "base_url", "api_key", "profile_id"]) {
        const val = body.llm[field];
        if (val !== undefined && val !== null && typeof val !== "string") {
          return {
            ok: false,
            status: 400,
            payload: { ok: false, error: `Invalid 'llm.${field}': expected string`, error_code: "invalid_request" },
          };
        }
      }
      if (
        body.llm.enable_vlm !== undefined &&
        body.llm.enable_vlm !== null &&
        typeof body.llm.enable_vlm !== "boolean"
      ) {
        return {
          ok: false,
          status: 400,
          payload: { ok: false, error: "Invalid 'llm.enable_vlm': expected boolean", error_code: "invalid_request" },
        };
      }
      if (
        body.llm.few_shot_k !== undefined &&
        body.llm.few_shot_k !== null &&
        !isValidFewShotK(body.llm.few_shot_k)
      ) {
        return {
          ok: false,
          status: 400,
          payload: {
            ok: false,
            error: "Invalid 'llm.few_shot_k': expected integer between 0 and 5",
            error_code: "invalid_request",
          },
        };
      }
      llm = {
        provider,
        model: typeof body.llm.model === "string" ? body.llm.model : undefined,
        base_url: typeof body.llm.base_url === "string" ? body.llm.base_url : undefined,
        api_key: typeof body.llm.api_key === "string" ? body.llm.api_key : undefined,
        profile_id: typeof body.llm.profile_id === "string" ? body.llm.profile_id : undefined,
        enable_vlm: body.llm.enable_vlm === true,
        few_shot_k:
          typeof body.llm.few_shot_k === "number" ? body.llm.few_shot_k : undefined,
      };
    }
    const provider = llm.provider || "auto";
    if (isUnconfiguredTemplateRequest(mode, provider, llm)) {
      const unsupported = checkUnsupportedTemplateFeatures(rawPrompt, locale);
      if (unsupported) {
        return {
          ok: false,
          status: 422,
          payload: { ok: false, ...unsupported },
        };
      }
    }
    return {
      ok: true,
      prompt: rawPrompt,
      material: typeof body.material === "string" ? body.material : "Al-6061-T6",
      manufacturingMethod:
        typeof body.manufacturing_method === "string"
          ? body.manufacturing_method
          : "CNC_3AXIS_MILLING",
      mode,
      existingSource,
      projectPath,
      selectedTopoRefs: topoRes.values,
      selectedNodeIds: nodeRes.values,
      referenceImages: refImgRes.values,
      sessionId,
      contextAsset,
      previewBranch,
      llm,
      locale,
    };
  }

  async function handleRequest(req, res, url, {
    workspaceRoot, agentCliRunner, mcpToolRunner, cadCliRunner, projectCliRunner,
  }) {
    if (req.method === "GET" && url.pathname === "/api/ai-config") {
      sendJson(res, 200, getServerAiConfig());
      return true;
    }

    if (req.method === "GET" && url.pathname === "/api/ai-profiles") {
      const store = await loadClientAiProfileStore();
      sendJson(res, 200, {
        ...store,
        envStatus: getServerAiConfig(),
      });
      return true;
    }

    if (req.method === "PUT" && url.pathname === "/api/ai-profiles") {
      let body;
      try {
        body = await readJsonBody(req);
      } catch (parseErr) {
        sendJson(res, parseErr.statusCode ?? 400, {
          ok: false,
          error: parseErr instanceof Error ? parseErr.message : "Invalid JSON request body",
        });
        return true;
      }
      const saved = await saveAiProfileStore(body);
      sendJson(res, 200, {
        ...saved,
        envStatus: getServerAiConfig(),
      });
      return true;
    }

    if (req.method === "POST" && url.pathname === "/api/ai-test") {
      let body;
      try {
        body = await readJsonBody(req);
      } catch (parseErr) {
        sendJson(res, parseErr.statusCode ?? 400, {
          ok: false,
          error: parseErr instanceof Error ? parseErr.message : "Invalid JSON request body",
        });
        return true;
      }
      const testResult = await testAiProfileConnection(body);
      sendJson(res, 200, testResult);
      return true;
    }

    if (req.method === "POST" && url.pathname === "/api/verify") {
      const body = await readJsonBody(req);
      sendJson(res, 200, await runKclVerification(body?.source, await workspaceRoot()));
      return true;
    }

    if (req.method === "POST" && url.pathname === "/api/agent-generate") {
      let body;
      try {
        body = await readJsonBody(req, MAX_AGENT_GENERATE_JSON_BYTES);
      } catch (parseErr) {
        const envSecrets = [
          process.env.OPENAI_API_KEY,
          process.env.GEMINI_API_KEY,
        ];
        sendJson(res, parseErr.statusCode ?? 400, {
          ok: false,
          error: sanitizeTextSecrets(
            parseErr instanceof Error ? parseErr.message : "Invalid JSON request body",
            envSecrets,
          ),
          error_code: "invalid_json",
        });
        return true;
      }
      const secretsToRedact = [
        body?.llm?.api_key,
        process.env.OPENAI_API_KEY,
        process.env.GEMINI_API_KEY,
      ];
      try {
        const validated = validateAgentGenerateBody(body);
        if (!validated.ok) {
          sendJson(
            res,
            validated.status,
            sanitizeValueSecrets(validated.payload, secretsToRedact),
          );
          return true;
        }
        const resolvedLlm = await resolveLlmWithSavedProfile(validated.llm);
        if (resolvedLlm.api_key) {
          secretsToRedact.push(resolvedLlm.api_key);
        }
        const result = await runAgentGenerate(
          validated.prompt,
          validated.material,
          validated.manufacturingMethod,
          await workspaceRoot(),
          {
            mode: validated.mode,
            existingSource: validated.existingSource,
            projectPath: validated.projectPath,
            selectedTopoRefs: validated.selectedTopoRefs,
            selectedNodeIds: validated.selectedNodeIds,
            referenceImages: validated.referenceImages,
            sessionId: validated.sessionId,
            contextAsset: validated.contextAsset,
            previewBranch: validated.previewBranch,
            llm: resolvedLlm,
            locale: validated.locale,
            agentCliRunner,
            mcpToolRunner,
            cadCliRunner,
            projectCliRunner,
          },
        );
        sendJson(res, 200, sanitizeValueSecrets(result, secretsToRedact));
        return true;
      } catch (agentErr) {
        const status = typeof agentErr?.statusCode === "number" ? agentErr.statusCode : 500;
        if (
          agentErr &&
          typeof agentErr === "object" &&
          agentErr.payload &&
          typeof agentErr.payload === "object"
        ) {
          sendJson(res, status, sanitizeValueSecrets(agentErr.payload, secretsToRedact));
          return true;
        }
        sendJson(res, status, {
          ok: false,
          error: sanitizeTextSecrets(
            agentErr instanceof Error ? agentErr.message : String(agentErr),
            secretsToRedact,
          ),
          error_code: "agent_error",
        });
        return true;
      }
    }

    if (req.method === "POST" && url.pathname === "/api/agent-generate-stream") {
      let body;
      try {
        body = await readJsonBody(req, MAX_AGENT_GENERATE_JSON_BYTES);
      } catch (parseErr) {
        const envSecrets = [
          process.env.OPENAI_API_KEY,
          process.env.GEMINI_API_KEY,
        ];
        res.writeHead(200, {
          "Content-Type": "text/event-stream; charset=utf-8",
          "Cache-Control": "no-cache",
          Connection: "keep-alive",
        });
        writeSseEvent(
          res,
          "error",
          {
            ok: false,
            status: 400,
            error: sanitizeTextSecrets(
              parseErr instanceof Error ? parseErr.message : "Invalid JSON request body",
              envSecrets,
            ),
            error_code: "invalid_json",
          },
          envSecrets,
        );
        res.end();
        return true;
      }

      res.writeHead(200, {
        "Content-Type": "text/event-stream; charset=utf-8",
        "Cache-Control": "no-cache",
        Connection: "keep-alive",
      });

      const abortController = new AbortController();
      const onClientDisconnect = () => {
        if (!res.writableEnded) {
          abortController.abort();
        }
      };
      res.on("close", onClientDisconnect);
      req.on("aborted", onClientDisconnect);

      try {
        const validated = validateAgentGenerateBody(body);
        const secretsToRedact = [
          validated.ok ? validated.llm.api_key : body?.llm?.api_key,
          process.env.OPENAI_API_KEY,
          process.env.GEMINI_API_KEY,
        ];
        if (!validated.ok) {
          writeSseEvent(
            res,
            "error",
            {
              ok: false,
              status: validated.status,
              ...validated.payload,
            },
            secretsToRedact,
          );
          res.end();
          return true;
        }

        const resolvedLlm = await resolveLlmWithSavedProfile(validated.llm);
        if (resolvedLlm.api_key) {
          secretsToRedact.push(resolvedLlm.api_key);
        }
        const result = await runAgentGenerate(
          validated.prompt,
          validated.material,
          validated.manufacturingMethod,
          await workspaceRoot(),
          {
            mode: validated.mode,
            existingSource: validated.existingSource,
            projectPath: validated.projectPath,
            selectedTopoRefs: validated.selectedTopoRefs,
            selectedNodeIds: validated.selectedNodeIds,
            referenceImages: validated.referenceImages,
            sessionId: validated.sessionId,
            contextAsset: validated.contextAsset,
            previewBranch: validated.previewBranch,
            llm: resolvedLlm,
            locale: validated.locale,
            streamProgress: true,
            signal: abortController.signal,
            agentCliRunner,
            mcpToolRunner,
            cadCliRunner,
            projectCliRunner,
            onProgress: (ev) => {
              writeSseEvent(res, "progress", ev, secretsToRedact);
            },
          },
        );
        if (!abortController.signal.aborted && result) {
          writeSseEvent(res, "result", result, secretsToRedact);
        }
      } catch (streamErr) {
        if (!abortController.signal.aborted) {
          const status = typeof streamErr?.statusCode === "number" ? streamErr.statusCode : 500;
          const secretsToRedact = [
            body?.llm?.api_key,
            process.env.OPENAI_API_KEY,
            process.env.GEMINI_API_KEY,
          ];
          const errPayload =
            streamErr && typeof streamErr === "object" && streamErr.payload && typeof streamErr.payload === "object"
              ? { ok: false, status, ...streamErr.payload }
              : {
                  ok: false,
                  status,
                  error: sanitizeTextSecrets(
                    streamErr instanceof Error ? streamErr.message : String(streamErr),
                    secretsToRedact,
                  ),
                  error_code: "agent_error",
                };
          writeSseEvent(res, "error", errPayload, secretsToRedact);
        }
      } finally {
        res.off("close", onClientDisconnect);
        req.off("aborted", onClientDisconnect);
        if (!res.writableEnded) {
          res.end();
        }
      }
      return true;
    }
    return false;
  }

  return { handleRequest, runMcpToolCalls };
}
