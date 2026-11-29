/**
 * Test-only, read-only confirm-dialog timing observation.
 *
 * Armed only when VITE_AICAD_CONFIRM_OBSERVE=1 (observation edition) or,
 * in Vite dev mode (`import.meta.env.DEV === true`), `?aicad_confirm_observe=1`.
 * Official production builds ignore URL query parameters and leave this module
 * as a no-op: no network, no DOM, and no change to confirm policy.
 *
 * The sink URL is not baked into the Rust desktop binary. The default
 * (127.0.0.1:17505) can be overridden at Vite serve time with
 * VITE_AICAD_CONFIRM_OBSERVE_URL, or per window in dev/observation mode with
 * ?aicad_confirm_observe_url=... (localhost / 127.0.0.1 only).
 * Optional ?aicad_confirm_observe_session=... or
 * VITE_AICAD_CONFIRM_OBSERVE_SESSION tags events so a shared sink cannot
 * be mistaken for another session. Optional ?aicad_window_title=... or
 * VITE_AICAD_OBSERVE_WINDOW_TITLE applies a unique document title only
 * when observation is armed; it does not change product window logic
 * for the official build.
 *
 * Recorded times must come from the real event path (performance.now() in
 * ConfirmDialog). Do not invent timestamps or call the click handlers from
 * tests and claim a native measurement.
 */

export const DEFAULT_CONFIRM_OBSERVE_URL = "http://127.0.0.1:17505/aicad-confirm-observe";
export const MAX_CONFIRM_OBSERVE_EVENTS = 256;

export type ConfirmObserveKind =
  | "confirm_opened"
  | "confirm_backdrop_mousedown"
  | "confirm_confirmed"
  | "confirm_cancelled";

export type ConfirmObserveAction = "ignore" | "cancel";

export interface ConfirmObserveEvent {
  readonly v: 1;
  readonly source: "confirmDialogObserve";
  readonly kind: ConfirmObserveKind;
  readonly title: string;
  readonly performanceNowMs: number;
  readonly openedAtMs: number;
  readonly deltaMs: number;
  readonly action?: ConfirmObserveAction;
  readonly session?: string;
}

export interface ConfirmObserveEnv {
  readonly isDev?: boolean | undefined;
  readonly viteFlag?: string | boolean | undefined;
  readonly search?: string | undefined;
  readonly url?: string | undefined;
  readonly session?: string | undefined;
  readonly windowTitle?: string | undefined;
}

const memory: ConfirmObserveEvent[] = [];

export function isConfirmObserveEnabled(env: ConfirmObserveEnv = readDefaultEnv()): boolean {
  const flag = env.viteFlag;
  if (flag === true || flag === "1" || flag === "true") return true;
  if (env.isDev !== true) return false;
  return queryParam(env.search, "aicad_confirm_observe") === "1";
}

export function confirmObserveUrl(env: ConfirmObserveEnv = readDefaultEnv()): string {
  const fromEnv = typeof env.url === "string" ? env.url.trim() : "";
  const fromQuery = queryParam(env.search, "aicad_confirm_observe_url")?.trim() ?? "";
  if (fromQuery && isAllowedObserveUrl(fromQuery)) return fromQuery;
  if (fromEnv && isAllowedObserveUrl(fromEnv)) return fromEnv;
  return DEFAULT_CONFIRM_OBSERVE_URL;
}

export function confirmObserveSession(env: ConfirmObserveEnv = readDefaultEnv()): string | undefined {
  const fromEnv = typeof env.session === "string" ? env.session.trim() : "";
  const fromQuery = queryParam(env.search, "aicad_confirm_observe_session")?.trim() ?? "";
  const session = fromQuery || fromEnv;
  return session || undefined;
}

export function confirmObserveWindowTitle(env: ConfirmObserveEnv = readDefaultEnv()): string | undefined {
  const fromEnv = typeof env.windowTitle === "string" ? env.windowTitle.trim() : "";
  const fromQuery = queryParam(env.search, "aicad_window_title")?.trim() ?? "";
  const title = fromQuery || fromEnv;
  return title || undefined;
}

/**
 * Test-mode only. Sets document.title when observation is armed and a
 * unique title was provided. Official product builds never pass the flag
 * or the title env, so this is a no-op there.
 */
export function applyObserveWindowTitle(
  env: ConfirmObserveEnv = readDefaultEnv(),
  apply: (title: string) => void = defaultApplyTitle,
): string | null {
  if (!isConfirmObserveEnabled(env)) return null;
  const title = confirmObserveWindowTitle(env);
  if (!title) return null;
  apply(title);
  return title;
}

export function recordedConfirmObserveEvents(): readonly ConfirmObserveEvent[] {
  return memory.slice();
}

export function resetConfirmObserveEventsForTests(): void {
  memory.length = 0;
}

export function buildConfirmObserveEvent(input: {
  readonly kind: ConfirmObserveKind;
  readonly title: string;
  readonly performanceNowMs: number;
  readonly openedAtMs: number;
  readonly action?: ConfirmObserveAction;
  readonly session?: string;
}): ConfirmObserveEvent {
  return {
    v: 1,
    source: "confirmDialogObserve",
    kind: input.kind,
    title: input.title,
    performanceNowMs: input.performanceNowMs,
    openedAtMs: input.openedAtMs,
    deltaMs: input.performanceNowMs - input.openedAtMs,
    ...(input.action ? { action: input.action } : {}),
    ...(input.session ? { session: input.session } : {}),
  };
}

export function recordConfirmObserve(
  input: {
    readonly kind: ConfirmObserveKind;
    readonly title: string;
    readonly performanceNowMs: number;
    readonly openedAtMs: number;
    readonly action?: ConfirmObserveAction;
  },
  env: ConfirmObserveEnv = readDefaultEnv(),
  post: (url: string, body: string) => Promise<unknown> = defaultPost,
): ConfirmObserveEvent | null {
  if (!isConfirmObserveEnabled(env)) return null;
  if (!Number.isFinite(input.performanceNowMs) || !Number.isFinite(input.openedAtMs)) return null;
  const event = buildConfirmObserveEvent({
    ...input,
    session: confirmObserveSession(env),
  });
  memory.push(event);
  if (memory.length > MAX_CONFIRM_OBSERVE_EVENTS) {
    memory.splice(0, memory.length - MAX_CONFIRM_OBSERVE_EVENTS);
  }
  const url = confirmObserveUrl(env);
  void post(url, JSON.stringify(event)).catch(() => undefined);
  return event;
}

export function readDefaultEnv(): ConfirmObserveEnv {
  const env = import.meta.env;
  const search = typeof location === "undefined" ? undefined : location.search;
  return {
    isDev: env?.DEV === true,
    viteFlag: env?.VITE_AICAD_CONFIRM_OBSERVE as string | boolean | undefined,
    search,
    url: env?.VITE_AICAD_CONFIRM_OBSERVE_URL as string | undefined,
    session: env?.VITE_AICAD_CONFIRM_OBSERVE_SESSION as string | undefined,
    windowTitle: env?.VITE_AICAD_OBSERVE_WINDOW_TITLE as string | undefined,
  };
}

export function isAllowedObserveUrl(url: string): boolean {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "http:") return false;
    if (parsed.hostname !== "127.0.0.1" && parsed.hostname !== "localhost") return false;
    if (parsed.username || parsed.password) return false;
    return true;
  } catch {
    return false;
  }
}

function queryParam(search: string | undefined, name: string): string | null {
  const raw = search ?? "";
  try {
    return new URLSearchParams(raw.startsWith("?") ? raw.slice(1) : raw).get(name);
  } catch {
    return null;
  }
}

function defaultApplyTitle(title: string): void {
  if (typeof document !== "undefined") {
    document.title = title;
  }
}

function defaultPost(url: string, body: string): Promise<unknown> {
  if (typeof fetch !== "function") return Promise.resolve(undefined);
  return fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body,
    mode: "cors",
    keepalive: true,
  });
}
