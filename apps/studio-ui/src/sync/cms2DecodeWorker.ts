import {
  decodeCms2Any,
  decodeSceneDeltaBinary,
} from "../../../../packages/workbench-shared/src/cms2V2Delta.ts";

type DecodeResults = {
  scene: ReturnType<typeof decodeCms2Any>;
  delta: ReturnType<typeof decodeSceneDeltaBinary>;
};

type DecodeKind = keyof DecodeResults;
type DecodeBytes = ArrayBuffer | Uint8Array;

export interface Cms2DecodeWorkerRequest {
  readonly id: number;
  readonly kind: DecodeKind;
  readonly bytes: ArrayBuffer;
  readonly byteOffset: number;
  readonly byteLength: number;
}

export type Cms2DecodeWorkerResponse =
  | { readonly id: number; readonly ok: true; readonly result: DecodeResults[DecodeKind] }
  | { readonly id: number; readonly ok: false; readonly error: string };

export interface Cms2DecodeWorkerLike {
  onmessage: ((event: MessageEvent<Cms2DecodeWorkerResponse>) => void) | null;
  onerror: ((event: ErrorEvent) => void) | null;
  onmessageerror: ((event: MessageEvent) => void) | null;
  postMessage(request: Cms2DecodeWorkerRequest, transfer: Transferable[]): void;
  terminate(): void;
}

export type Cms2DecodeWorkerFactory = () => Cms2DecodeWorkerLike;

type PendingDecode = {
  readonly complete: (response: Cms2DecodeWorkerResponse) => void;
  readonly reject: (reason: unknown) => void;
};

export class Cms2DecodeWorkerClient {
  private worker: Cms2DecodeWorkerLike | undefined;
  private readonly pending = new Map<number, PendingDecode>();
  private readonly workerFactory: Cms2DecodeWorkerFactory | undefined;
  private nextId = 0;
  private disposed = false;

  constructor(workerFactory?: Cms2DecodeWorkerFactory) {
    this.workerFactory = workerFactory;
  }

  /**
   * A worker dispatch transfers the entire backing ArrayBuffer, detaching even other views of it.
   * Shared-memory views are copied; in-process decoding does not detach the input.
   */
  decodeScene(bytes: DecodeBytes, signal?: AbortSignal): Promise<DecodeResults["scene"]> {
    return this.decode("scene", bytes, signal, decodeCms2Any);
  }

  /** Same buffer ownership rules as {@link decodeScene}. */
  decodeDelta(bytes: DecodeBytes, signal?: AbortSignal): Promise<DecodeResults["delta"]> {
    return this.decode("delta", bytes, signal, decodeSceneDeltaBinary);
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.stopWorker(new DOMException("CMS2 decode worker disposed", "AbortError"));
  }

  private async decode<K extends DecodeKind>(
    kind: K,
    bytes: DecodeBytes,
    signal: AbortSignal | undefined,
    decodeInProcess: (bytes: Uint8Array) => DecodeResults[K],
  ): Promise<DecodeResults[K]> {
    this.checkActive(signal);
    const worker = this.getWorker();
    if (!worker) {
      await Promise.resolve();
      this.checkActive(signal);
      return decodeInProcess(ArrayBuffer.isView(bytes) ? bytes : new Uint8Array(bytes));
    }

    const view = ArrayBuffer.isView(bytes) ? bytes : new Uint8Array(bytes);
    const { byteLength } = view;
    const canTransfer = view.buffer instanceof ArrayBuffer;
    const buffer = canTransfer ? view.buffer : new Uint8Array(view).buffer;
    const byteOffset = canTransfer ? view.byteOffset : 0;
    return new Promise((resolve, reject) => {
      const id = ++this.nextId;
      const cleanup = () => {
        this.pending.delete(id);
        signal?.removeEventListener("abort", onAbort);
      };
      const rejectRequest = (reason: unknown) => {
        cleanup();
        reject(reason);
      };
      // The worker may already be decoding synchronously. Ignore any late response for this ID.
      const onAbort = () => rejectRequest(signal?.reason);
      this.pending.set(id, {
        complete: (response) => {
          cleanup();
          // The worker selects the decoder from the request with this ID.
          if (response.ok) resolve(response.result as DecodeResults[K]);
          else reject(new Error(response.error));
        },
        reject: rejectRequest,
      });
      signal?.addEventListener("abort", onAbort, { once: true });
      try {
        this.checkActive(signal);
        worker.postMessage({ id, kind, bytes: buffer, byteOffset, byteLength }, [buffer]);
      } catch (error) {
        rejectRequest(error);
      }
    });
  }

  private checkActive(signal?: AbortSignal): void {
    if (this.disposed) throw new DOMException("CMS2 decode worker disposed", "AbortError");
    signal?.throwIfAborted();
  }

  private getWorker(): Cms2DecodeWorkerLike | undefined {
    if (this.worker) return this.worker;
    const worker = this.workerFactory ? this.workerFactory() : createBrowserWorker();
    if (!worker) return undefined;
    worker.onmessage = (event) => this.pending.get(event.data.id)?.complete(event.data);
    worker.onerror = (event) => this.stopWorker(new Error(event.message || "CMS2 decode worker failed"));
    worker.onmessageerror = () => this.stopWorker(new Error("CMS2 decode worker response could not be read"));
    this.worker = worker;
    return worker;
  }

  private stopWorker(error: Error): void {
    const worker = this.worker;
    this.worker = undefined;
    if (worker) {
      worker.onmessage = null;
      worker.onerror = null;
      worker.onmessageerror = null;
      worker.terminate();
    }
    for (const pending of this.pending.values()) pending.reject(error);
  }
}

function createBrowserWorker(): Worker | undefined {
  if (typeof Worker === "undefined" || typeof Blob === "undefined") return undefined;
  // Vite resolves this self-reference to the entry URL when building the worker itself.
  return new Worker(new URL("./cms2DecodeWorker.ts", import.meta.url), { type: "module" });
}

interface Cms2WorkerScope {
  onmessage: ((event: MessageEvent<Cms2DecodeWorkerRequest>) => void) | null;
  postMessage(response: Cms2DecodeWorkerResponse, transfer?: Transferable[]): void;
}

// The app includes DOM types. Declare only the dedicated worker global used by this shared entry.
declare const DedicatedWorkerGlobalScope: { new(): Cms2WorkerScope };

const workerGlobal: unknown = globalThis;
if (typeof DedicatedWorkerGlobalScope !== "undefined" && workerGlobal instanceof DedicatedWorkerGlobalScope) {
  workerGlobal.onmessage = ({ data: { id, kind, bytes, byteOffset, byteLength } }) => {
    try {
      const view = new Uint8Array(bytes, byteOffset, byteLength);
      const result = kind === "scene" ? decodeCms2Any(view) : decodeSceneDeltaBinary(view);
      const buffers = new Set<ArrayBuffer>();
      collectBuffers(result, buffers);
      workerGlobal.postMessage({ id, ok: true, result }, [...buffers]);
    } catch (error) {
      workerGlobal.postMessage({ id, ok: false, error: error instanceof Error ? error.message : String(error) });
    }
  };
}

function collectBuffers(value: unknown, buffers: Set<ArrayBuffer>): void {
  if (ArrayBuffer.isView(value)) value = value.buffer;
  if (value instanceof ArrayBuffer) {
    buffers.add(value);
  } else if (value !== null && typeof value === "object") {
    for (const child of Object.values(value)) collectBuffers(child, buffers);
  }
}
