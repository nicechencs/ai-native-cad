import type {
  ArchKind,
  CpuCoresBucket,
  DiagnosticCounts,
  EffectivePrivacyState,
  EnvironmentInfo,
  GpuBackendKind,
  ModelScaleBucket,
  OsKind,
  PreferencesSnapshot,
  PrivacySettingsState,
  RuntimeLogLevel,
  SessionDurationBucket,
  SessionRollup,
  SessionRollupPayload,
  TelemetryFlushResult,
  TelemetrySettings,
} from "../../../../../packages/workbench-shared/src/telemetry.ts";

export const SAFE_TELEMETRY_TOKEN_RE = /^[A-Za-z0-9_.-]{1,64}$/;

const FORBIDDEN_PROTOTYPE_KEYS = new Set([
  "__proto__",
  "constructor",
  "prototype",
  "toString",
  "valueOf",
  "hasOwnProperty",
  "isPrototypeOf",
  "propertyIsEnumerable",
  "toLocaleString",
]);
const SECRET_PREFIX_SK_RE = /^sk-/i;
const SECRET_PREFIX_GH_RE = /^gh[pousr]_/i;
const SECRET_PREFIX_JWT_RE = /^eyJ(?:[A-Za-z0-9_-]{8,}|[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)/i;

export function isSafeTelemetryToken(value: unknown): value is string {
  if (typeof value !== "string" || !SAFE_TELEMETRY_TOKEN_RE.test(value)) {
    return false;
  }
  if (FORBIDDEN_PROTOTYPE_KEYS.has(value)) {
    return false;
  }
  if (
    SECRET_PREFIX_SK_RE.test(value) ||
    SECRET_PREFIX_GH_RE.test(value) ||
    SECRET_PREFIX_JWT_RE.test(value)
  ) {
    return false;
  }
  return true;
}

export function durationMsToBucket(durationMs: number): "lt_1s" | "1s_5s" | "5s_30s" | "gt_30s" {
  const safe = Number.isFinite(durationMs) && durationMs >= 0 ? durationMs : 0;
  if (safe < 1000) return "lt_1s";
  if (safe < 5000) return "1s_5s";
  if (safe < 30_000) return "5s_30s";
  return "gt_30s";
}

export function sessionDurationMsToBucket(durationMs: number): SessionDurationBucket {
  const safe = Number.isFinite(durationMs) && durationMs >= 0 ? durationMs : 0;
  if (safe < 60_000) return "<1m";
  if (safe < 300_000) return "1-5m";
  if (safe < 900_000) return "5-15m";
  if (safe < 3_600_000) return "15-60m";
  return ">60m";
}

export function modelScaleToBucket(
  faces: number,
  edges: number,
  components: number,
): ModelScaleBucket {
  const f = Number.isFinite(faces) && faces > 0 ? Math.trunc(faces) : 0;
  const e = Number.isFinite(edges) && edges > 0 ? Math.trunc(edges) : 0;
  const c = Number.isFinite(components) && components > 0 ? Math.trunc(components) : 0;
  if (f === 0 && e === 0 && c === 0) return "empty";
  if (f <= 64 && c <= 4) return "small";
  if (f <= 512 && c <= 24) return "medium";
  if (f <= 4096 && c <= 128) return "large";
  return "xlarge";
}

export function cpuCoresToBucket(cores: number): CpuCoresBucket {
  const c = Number.isFinite(cores) && cores > 0 ? Math.trunc(cores) : 1;
  if (c <= 2) return "1-2";
  if (c <= 4) return "3-4";
  if (c <= 8) return "5-8";
  if (c <= 16) return "9-16";
  return "17+";
}

export function detectClientEnvHints(): Pick<EnvironmentInfo, "os" | "arch" | "cpu_cores_bucket"> {
  if (typeof navigator === "undefined") {
    return { os: "other", arch: "other", cpu_cores_bucket: "1-2" };
  }
  const ua = `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`.toLowerCase();
  const os: OsKind = ua.includes("win")
    ? "windows"
    : ua.includes("mac") || ua.includes("darwin")
      ? "macos"
      : ua.includes("linux") || ua.includes("x11")
        ? "linux"
        : "other";
  const arch: ArchKind = ua.includes("arm64") || ua.includes("aarch64")
    ? "aarch64"
    : ua.includes("x86_64") || ua.includes("win64") || ua.includes("x64") || ua.includes("amd64")
      ? "x86_64"
      : "other";
  const cores = typeof navigator.hardwareConcurrency === "number" ? navigator.hardwareConcurrency : 4;
  return {
    os,
    arch,
    cpu_cores_bucket: cpuCoresToBucket(cores),
  };
}

export interface RawPreferencesSnapshotInput {
  readonly mouse_preset?: unknown;
  readonly selection_rule?: unknown;
  readonly layout_preset?: unknown;
  readonly theme?: unknown;
  readonly custom_shortcut_commands?: readonly unknown[];
  readonly radial_menu_commands?: readonly unknown[];
}

function sanitizeSafeTokenList(items: readonly unknown[] | undefined): readonly string[] | undefined {
  if (!Array.isArray(items)) return undefined;
  const out: string[] = [];
  const seen = new Set<string>();
  for (const item of items) {
    if (!isSafeTelemetryToken(item) || seen.has(item)) continue;
    seen.add(item);
    out.push(item);
    if (out.length >= 64) break;
  }
  return out;
}

/**
 * Strictly constructs the 6-key `preferences_snapshot` contract from
 * `schemas/telemetry-envelope.schema.json` (`additionalProperties: false`).
 * Never reads or retains `aiPrompt`, `quickParamInput`, `commandHistory`, `customUiFont`, or `customMonoFont`.
 */
export function sanitizePreferencesSnapshot(
  input: RawPreferencesSnapshotInput | null | undefined,
): PreferencesSnapshot | undefined {
  if (!input || typeof input !== "object") return undefined;
  const mousePreset = isSafeTelemetryToken(input.mouse_preset) ? input.mouse_preset : undefined;
  const selectionRule = isSafeTelemetryToken(input.selection_rule) ? input.selection_rule : undefined;
  const layoutPreset = isSafeTelemetryToken(input.layout_preset) ? input.layout_preset : undefined;
  const theme = isSafeTelemetryToken(input.theme) ? input.theme : undefined;
  const customShortcutCommands = sanitizeSafeTokenList(input.custom_shortcut_commands);
  const radialMenuCommands = sanitizeSafeTokenList(input.radial_menu_commands);

  if (
    mousePreset === undefined &&
    selectionRule === undefined &&
    layoutPreset === undefined &&
    theme === undefined &&
    customShortcutCommands === undefined &&
    radialMenuCommands === undefined
  ) {
    return undefined;
  }

  return {
    ...(mousePreset !== undefined ? { mouse_preset: mousePreset } : {}),
    ...(selectionRule !== undefined ? { selection_rule: selectionRule } : {}),
    ...(layoutPreset !== undefined ? { layout_preset: layoutPreset } : {}),
    ...(theme !== undefined ? { theme } : {}),
    ...(customShortcutCommands !== undefined ? { custom_shortcut_commands: customShortcutCommands } : {}),
    ...(radialMenuCommands !== undefined ? { radial_menu_commands: radialMenuCommands } : {}),
  };
}

export type CommandSource =
  | "ribbon"
  | "titlebar"
  | "settings_menu"
  | "file_backstage"
  | "command_palette"
  | "top_border_bar"
  | "left_panel"
  | "right_panel"
  | "radial_menu"
  | "mini_toolbar"
  | "drawing"
  | "export_modal"
  | "toast"
  | "hud_overlay"
  | "shortcut"
  | "cmdline"
  | "context_menu"
  | "settings"
  | "ui";

const MUTATING_COMMAND_RE =
  /^(?:model\.|sketch\.|ai\.|edit\.redo|file\.(?:new|load|open|reset)|material\.)/;

function incrementCounter(map: Record<string, number>, key: string, delta = 1): void {
  if (!isSafeTelemetryToken(key) || !Number.isFinite(delta) || delta <= 0) return;
  const current = Object.hasOwn(map, key) ? map[key] : 0;
  map[key] = current + delta;
}

function createCounterMap(): Record<string, number> {
  return Object.create(null) as Record<string, number>;
}

function cloneCounterMap(source: Record<string, number>): Record<string, number> {
  const out: Record<string, number> = {};
  for (const [key, val] of Object.entries(source)) {
    if (Object.hasOwn(source, key) && isSafeTelemetryToken(key) && Number.isFinite(val) && val > 0) {
      out[key] = val;
    }
  }
  return out;
}

export interface TelemetryCollectorFlushOptions {
  readonly keepalive?: boolean;
}

export interface TelemetryCollectorOptions {
  readonly submitTelemetryRollup?: (
    payload: SessionRollupPayload,
    options?: TelemetryCollectorFlushOptions,
  ) => Promise<TelemetryFlushResult>;
  readonly now?: () => number;
  readonly undoWindowMs?: number;
  readonly rhythmBucketMs?: number;
}

interface DeltaState {
  countsById: Record<string, number>;
  sourceCounts: Record<string, number>;
  disabledHits: number;
  undoWithin30sCount: number;
  generateCount: number;
  editCount: number;
  pointSelectCount: number;
  previewAcceptCount: number;
  previewDiscardCount: number;
  repairRoundsHistogram: Record<string, number>;
  triVerdictCounts: Record<string, number>;
  mcpToolCounts: Record<string, number>;
  importCountsByFormat: Record<string, number>;
  exportCountsByFormat: Record<string, number>;
  durationBuckets: Record<string, number>;
  cancelCounts: Record<string, number>;
  activeBuckets: number;
  idleBuckets: number;
  editBurstCount: number;
  gpuFallbackDelta: number;
  errorEvents: number;
  warnEvents: number;
  crashSummaries: number;
  droppedLogEvents: number;
}

function emptyDelta(): DeltaState {
  return {
    countsById: createCounterMap(),
    sourceCounts: createCounterMap(),
    disabledHits: 0,
    undoWithin30sCount: 0,
    generateCount: 0,
    editCount: 0,
    pointSelectCount: 0,
    previewAcceptCount: 0,
    previewDiscardCount: 0,
    repairRoundsHistogram: createCounterMap(),
    triVerdictCounts: createCounterMap(),
    mcpToolCounts: createCounterMap(),
    importCountsByFormat: createCounterMap(),
    exportCountsByFormat: createCounterMap(),
    durationBuckets: createCounterMap(),
    cancelCounts: createCounterMap(),
    activeBuckets: 0,
    idleBuckets: 0,
    editBurstCount: 0,
    gpuFallbackDelta: 0,
    errorEvents: 0,
    warnEvents: 0,
    crashSummaries: 0,
    droppedLogEvents: 0,
  };
}

function hasAnyCounter(map: Record<string, number>): boolean {
  for (const [key, val] of Object.entries(map)) {
    if (Object.hasOwn(map, key) && val > 0) return true;
  }
  return false;
}

export type PrivacyStateInput = PrivacySettingsState | EffectivePrivacyState | null;

function isPrivacySettingsState(
  state: PrivacySettingsState | EffectivePrivacyState,
): state is PrivacySettingsState {
  return "effective" in state && "settings" in state;
}

function isAirgappedEffective(state: EffectivePrivacyState | null): boolean {
  return Boolean(state && (state.mode === "airgapped" || state.offline_forced));
}

export interface TelemetryCollector {
  applyPrivacyState(state: PrivacyStateInput): void;
  getEffectivePrivacyState(): EffectivePrivacyState | null;
  recordCommand(input: { readonly commandId: string; readonly source?: string; readonly enabled?: boolean }): void;
  recordEditMutation(): void;
  recordUndo(): void;
  setPreferencesSnapshot(input: RawPreferencesSnapshotInput | null | undefined): void;
  recordAiRun(input: {
    readonly mode: "generate" | "edit";
    readonly pointSelected?: boolean;
    readonly repairRounds?: number;
    readonly verdict?: string;
  }): void;
  recordAiPreviewDecision(decision: "accept" | "discard"): void;
  recordVerificationVerdict(verdict: string): void;
  recordMcpTool(toolToken: string): void;
  recordInterop(input: {
    readonly kind: "import" | "export";
    readonly format: string;
    readonly durationMs?: number;
    readonly cancelled?: boolean;
  }): void;
  setModelScale(input: { readonly faces: number; readonly edges: number; readonly components: number }): void;
  setEnvironment(input: { readonly gpuBackend?: GpuBackendKind; readonly occtAvailable?: boolean }): void;
  recordGpuFallback(): void;
  recordDiagnosticEvent(level: RuntimeLogLevel, code?: string): void;
  tickRhythm(): void;
  hasPendingDelta(): boolean;
  buildPayload(): SessionRollupPayload;
  flush(options?: TelemetryCollectorFlushOptions): Promise<TelemetryFlushResult | null>;
}

export function createTelemetryCollector(options: TelemetryCollectorOptions = {}): TelemetryCollector {
  const now = options.now ?? (() => Date.now());
  const undoWindowMs = Math.max(1000, options.undoWindowMs ?? 30_000);
  const startedAt = now();
  const baseEnv = detectClientEnvHints();

  let effective: EffectivePrivacyState | null = null;
  let settings: TelemetrySettings | null = null;
  let delta = emptyDelta();
  let preferencesSnapshot: PreferencesSnapshot | undefined;
  let gpuBackend: GpuBackendKind = "unknown";
  let occtAvailable = false;
  let modelScaleBucket: ModelScaleBucket = "empty";
  let lastMutationAt: number | null = null;
  let hadActivityInWindow = false;
  let editsInWindow = 0;
  let burstCountedInWindow = false;
  let flushing = false;
  let flushEpoch = 0;

  const isLocalUsageSummaryPermitted = (): boolean =>
    settings ? settings.local_usage_summary_enabled === true : Boolean(effective?.local_usage_summary_enabled);

  const isUsageCollectionAllowed = (): boolean => {
    if (!effective || effective.env_disabled) return false;
    if (isAirgappedEffective(effective)) {
      return isLocalUsageSummaryPermitted();
    }
    return Boolean(effective.usage_enabled || effective.local_usage_summary_enabled);
  };

  const isCrashCollectionAllowed = (): boolean =>
    Boolean(effective && !effective.env_disabled && effective.crash_report_enabled);

  const isSubmissionAllowed = (): boolean => {
    if (!effective || effective.env_disabled) return false;
    if (isAirgappedEffective(effective)) {
      return isLocalUsageSummaryPermitted();
    }
    return Boolean(effective.usage_enabled || effective.crash_report_enabled || effective.local_usage_summary_enabled);
  };

  const resetVolatileTracking = () => {
    flushEpoch += 1;
    delta = emptyDelta();
    lastMutationAt = null;
    hadActivityInWindow = false;
    editsInWindow = 0;
    burstCountedInWindow = false;
  };

  const markActivity = () => {
    hadActivityInWindow = true;
  };

  const markEditBurst = () => {
    const t = now();
    lastMutationAt = t;
    hadActivityInWindow = true;
    editsInWindow += 1;
    if (editsInWindow >= 3 && !burstCountedInWindow) {
      delta.editBurstCount += 1;
      burstCountedInWindow = true;
    }
  };

  const checkUndoCorrelation = () => {
    if (lastMutationAt === null) return;
    const elapsed = now() - lastMutationAt;
    if (elapsed >= 0 && elapsed <= undoWindowMs) {
      delta.undoWithin30sCount += 1;
    }
    lastMutationAt = null;
  };

  const applyPrivacyState = (nextInput: PrivacyStateInput) => {
    const wasAirgapped = isAirgappedEffective(effective);
    const nextEffective =
      nextInput === null ? null : isPrivacySettingsState(nextInput) ? nextInput.effective : nextInput;
    const nextSettings =
      nextInput !== null && isPrivacySettingsState(nextInput) ? nextInput.settings : null;

    effective = nextEffective;
    settings = nextSettings;

    const nowAirgapped = isAirgappedEffective(nextEffective);
    // Never carry over airgapped-era deltas across a transition to online/intranet-relay,
    // and clear usage deltas whenever usage collection is disabled.
    const leftAirgap = wasAirgapped && nextEffective !== null && !nowAirgapped;
    if (leftAirgap || !nextEffective || nextEffective.env_disabled) {
      resetVolatileTracking();
      return;
    }
    // Entering airgap invalidates any pre-airgap in-flight flush epoch.
    if (!wasAirgapped && nowAirgapped) {
      flushEpoch += 1;
    }
    if (!isUsageCollectionAllowed()) {
      const preservedErrors = delta.errorEvents;
      const preservedWarns = delta.warnEvents;
      const preservedCrashes = delta.crashSummaries;
      const preservedDropped = delta.droppedLogEvents;
      const preservedGpuFallback = delta.gpuFallbackDelta;
      resetVolatileTracking();
      if (nextEffective.crash_report_enabled && !nowAirgapped) {
        delta.errorEvents = preservedErrors;
        delta.warnEvents = preservedWarns;
        delta.crashSummaries = preservedCrashes;
        delta.droppedLogEvents = preservedDropped;
        delta.gpuFallbackDelta = preservedGpuFallback;
      }
    }
  };

  const hasPendingDelta = (): boolean =>
    hasAnyCounter(delta.countsById) ||
    hasAnyCounter(delta.sourceCounts) ||
    delta.disabledHits > 0 ||
    delta.undoWithin30sCount > 0 ||
    delta.generateCount > 0 ||
    delta.editCount > 0 ||
    delta.pointSelectCount > 0 ||
    delta.previewAcceptCount > 0 ||
    delta.previewDiscardCount > 0 ||
    hasAnyCounter(delta.repairRoundsHistogram) ||
    hasAnyCounter(delta.triVerdictCounts) ||
    hasAnyCounter(delta.mcpToolCounts) ||
    hasAnyCounter(delta.importCountsByFormat) ||
    hasAnyCounter(delta.exportCountsByFormat) ||
    hasAnyCounter(delta.durationBuckets) ||
    hasAnyCounter(delta.cancelCounts) ||
    delta.activeBuckets > 0 ||
    delta.idleBuckets > 0 ||
    delta.editBurstCount > 0 ||
    delta.gpuFallbackDelta > 0 ||
    delta.errorEvents > 0 ||
    delta.warnEvents > 0 ||
    delta.crashSummaries > 0 ||
    delta.droppedLogEvents > 0;

  const buildRollupSnapshot = (sourceDelta: DeltaState): SessionRollupPayload => {
    const session_rollup: SessionRollup = {
      session_duration_bucket: sessionDurationMsToBucket(now() - startedAt),
      active_rhythm: {
        active_buckets: sourceDelta.activeBuckets,
        idle_buckets: sourceDelta.idleBuckets,
        edit_burst_count: sourceDelta.editBurstCount,
      },
      commands: {
        counts_by_id: cloneCounterMap(sourceDelta.countsById),
        source_counts: cloneCounterMap(sourceDelta.sourceCounts),
        disabled_hits: sourceDelta.disabledHits,
        undo_within_30s_count: sourceDelta.undoWithin30sCount,
      },
      ...(isUsageCollectionAllowed() && preferencesSnapshot
        ? { preferences_snapshot: preferencesSnapshot }
        : {}),
      ai_mcp_habits: {
        generate_count: sourceDelta.generateCount,
        edit_count: sourceDelta.editCount,
        point_select_count: sourceDelta.pointSelectCount,
        preview_accept_count: sourceDelta.previewAcceptCount,
        preview_discard_count: sourceDelta.previewDiscardCount,
        repair_rounds_histogram: cloneCounterMap(sourceDelta.repairRoundsHistogram),
        tri_verdict_counts: cloneCounterMap(sourceDelta.triVerdictCounts),
        mcp_tool_counts: cloneCounterMap(sourceDelta.mcpToolCounts),
      },
      interop: {
        import_counts_by_format: cloneCounterMap(sourceDelta.importCountsByFormat),
        export_counts_by_format: cloneCounterMap(sourceDelta.exportCountsByFormat),
        duration_buckets: cloneCounterMap(sourceDelta.durationBuckets),
        cancel_counts: cloneCounterMap(sourceDelta.cancelCounts),
      },
    };

    const environment: Partial<EnvironmentInfo> = {
      os: baseEnv.os,
      arch: baseEnv.arch,
      cpu_cores_bucket: baseEnv.cpu_cores_bucket,
      gpu_backend: gpuBackend,
      occt_available: occtAvailable,
      gpu_fallback_count: sourceDelta.gpuFallbackDelta,
      model_scale_bucket: modelScaleBucket,
    };

    const counts: Partial<DiagnosticCounts> = {
      error_events: sourceDelta.errorEvents,
      warn_events: sourceDelta.warnEvents,
      crash_summaries: sourceDelta.crashSummaries,
      dropped_log_events: sourceDelta.droppedLogEvents,
    };

    return {
      session_rollup,
      environment,
      counts,
    };
  };

  return {
    applyPrivacyState,
    getEffectivePrivacyState: () => effective,
    recordCommand({ commandId, source = "ui", enabled = true }) {
      if (!isUsageCollectionAllowed()) return;
      if (!isSafeTelemetryToken(commandId)) return;
      const safeSource = isSafeTelemetryToken(source) ? source : "ui";
      markActivity();
      if (!enabled) {
        delta.disabledHits += 1;
        return;
      }
      incrementCounter(delta.countsById, commandId);
      incrementCounter(delta.sourceCounts, safeSource);
      if (commandId === "edit.undo") {
        checkUndoCorrelation();
      } else if (MUTATING_COMMAND_RE.test(commandId)) {
        markEditBurst();
      }
    },
    recordEditMutation() {
      if (!isUsageCollectionAllowed()) return;
      markEditBurst();
    },
    recordUndo() {
      if (!isUsageCollectionAllowed()) return;
      markActivity();
      checkUndoCorrelation();
    },
    setPreferencesSnapshot(input) {
      preferencesSnapshot = sanitizePreferencesSnapshot(input);
    },
    recordAiRun({ mode, pointSelected, repairRounds, verdict }) {
      if (!isUsageCollectionAllowed()) return;
      markActivity();
      if (mode === "edit") {
        delta.editCount += 1;
      } else {
        delta.generateCount += 1;
      }
      if (pointSelected) {
        delta.pointSelectCount += 1;
      }
      if (typeof repairRounds === "number" && Number.isFinite(repairRounds) && repairRounds >= 0) {
        incrementCounter(delta.repairRoundsHistogram, String(Math.trunc(repairRounds)));
      }
      if (verdict && isSafeTelemetryToken(verdict)) {
        incrementCounter(delta.triVerdictCounts, verdict);
      }
    },
    recordAiPreviewDecision(decision) {
      if (!isUsageCollectionAllowed()) return;
      markActivity();
      if (decision === "accept") {
        delta.previewAcceptCount += 1;
        markEditBurst();
      } else {
        delta.previewDiscardCount += 1;
      }
    },
    recordVerificationVerdict(verdict) {
      if (!isUsageCollectionAllowed()) return;
      markActivity();
      if (isSafeTelemetryToken(verdict)) {
        incrementCounter(delta.triVerdictCounts, verdict);
      }
    },
    recordMcpTool(toolToken) {
      if (!isUsageCollectionAllowed()) return;
      markActivity();
      if (isSafeTelemetryToken(toolToken)) {
        incrementCounter(delta.mcpToolCounts, toolToken);
      }
    },
    recordInterop({ kind, format, durationMs = 0, cancelled = false }) {
      if (!isUsageCollectionAllowed()) return;
      markActivity();
      const trimmed = format.trim();
      if (SECRET_PREFIX_JWT_RE.test(trimmed)) return;
      const normalized = trimmed.toLowerCase().replace(/[^a-z0-9_.-]/g, "");
      if (!isSafeTelemetryToken(normalized)) return;
      if (kind === "import") {
        incrementCounter(delta.importCountsByFormat, normalized);
      } else {
        incrementCounter(delta.exportCountsByFormat, normalized);
      }
      if (cancelled) {
        incrementCounter(delta.cancelCounts, normalized);
      } else {
        incrementCounter(delta.durationBuckets, durationMsToBucket(durationMs));
      }
    },
    setModelScale({ faces, edges, components }) {
      modelScaleBucket = modelScaleToBucket(faces, edges, components);
    },
    setEnvironment(input) {
      if (input.gpuBackend !== undefined) gpuBackend = input.gpuBackend;
      if (input.occtAvailable !== undefined) occtAvailable = input.occtAvailable;
    },
    recordGpuFallback() {
      if (isSubmissionAllowed()) {
        delta.gpuFallbackDelta += 1;
      }
      if (isCrashCollectionAllowed() && isSubmissionAllowed()) {
        delta.warnEvents += 1;
      }
    },
    recordDiagnosticEvent(level, code) {
      if (!isCrashCollectionAllowed() || !isSubmissionAllowed()) return;
      if (code === "R010_GPU_FALLBACK") return;
      if (level === "error") delta.errorEvents += 1;
      else if (level === "warn") delta.warnEvents += 1;
    },
    tickRhythm() {
      if (!isUsageCollectionAllowed()) return;
      if (hadActivityInWindow) {
        delta.activeBuckets += 1;
      } else {
        delta.idleBuckets += 1;
      }
      hadActivityInWindow = false;
      editsInWindow = 0;
      burstCountedInWindow = false;
    },
    hasPendingDelta,
    buildPayload() {
      return buildRollupSnapshot(delta);
    },
    async flush(flushOptions?: TelemetryCollectorFlushOptions) {
      if (flushing || !options.submitTelemetryRollup || !isSubmissionAllowed() || !hasPendingDelta()) {
        return null;
      }
      flushing = true;
      const epochAtStart = flushEpoch;
      const snapshotDelta = delta;
      delta = emptyDelta();
      const payload = buildRollupSnapshot(snapshotDelta);
      try {
        return await options.submitTelemetryRollup(payload, flushOptions);
      } catch {
        // Restore delta counters on transient IPC/HTTP failure only when no reset/mode transition occurred.
        if (epochAtStart === flushEpoch && isSubmissionAllowed()) {
          for (const [k, v] of Object.entries(snapshotDelta.countsById)) incrementCounter(delta.countsById, k, v);
          for (const [k, v] of Object.entries(snapshotDelta.sourceCounts)) incrementCounter(delta.sourceCounts, k, v);
          delta.disabledHits += snapshotDelta.disabledHits;
          delta.undoWithin30sCount += snapshotDelta.undoWithin30sCount;
          delta.generateCount += snapshotDelta.generateCount;
          delta.editCount += snapshotDelta.editCount;
          delta.pointSelectCount += snapshotDelta.pointSelectCount;
          delta.previewAcceptCount += snapshotDelta.previewAcceptCount;
          delta.previewDiscardCount += snapshotDelta.previewDiscardCount;
          for (const [k, v] of Object.entries(snapshotDelta.repairRoundsHistogram)) {
            incrementCounter(delta.repairRoundsHistogram, k, v);
          }
          for (const [k, v] of Object.entries(snapshotDelta.triVerdictCounts)) {
            incrementCounter(delta.triVerdictCounts, k, v);
          }
          for (const [k, v] of Object.entries(snapshotDelta.mcpToolCounts)) {
            incrementCounter(delta.mcpToolCounts, k, v);
          }
          for (const [k, v] of Object.entries(snapshotDelta.importCountsByFormat)) {
            incrementCounter(delta.importCountsByFormat, k, v);
          }
          for (const [k, v] of Object.entries(snapshotDelta.exportCountsByFormat)) {
            incrementCounter(delta.exportCountsByFormat, k, v);
          }
          for (const [k, v] of Object.entries(snapshotDelta.durationBuckets)) {
            incrementCounter(delta.durationBuckets, k, v);
          }
          for (const [k, v] of Object.entries(snapshotDelta.cancelCounts)) {
            incrementCounter(delta.cancelCounts, k, v);
          }
          delta.activeBuckets += snapshotDelta.activeBuckets;
          delta.idleBuckets += snapshotDelta.idleBuckets;
          delta.editBurstCount += snapshotDelta.editBurstCount;
          delta.gpuFallbackDelta += snapshotDelta.gpuFallbackDelta;
          delta.errorEvents += snapshotDelta.errorEvents;
          delta.warnEvents += snapshotDelta.warnEvents;
          delta.crashSummaries += snapshotDelta.crashSummaries;
          delta.droppedLogEvents += snapshotDelta.droppedLogEvents;
        }
        return null;
      } finally {
        flushing = false;
      }
    },
  };
}
