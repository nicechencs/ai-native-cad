export interface CameraOrientation {
  readonly yaw: number;
  readonly pitch: number;
}

let snapshot: CameraOrientation = { yaw: 0.65, pitch: 0.58 };
const listeners = new Set<() => void>();

export function getCameraOrientation(): CameraOrientation {
  return snapshot;
}

export function setCameraOrientationSnapshot(next: CameraOrientation | ((previous: CameraOrientation) => CameraOrientation)): void {
  const { yaw, pitch } = typeof next === "function" ? next(snapshot) : next;
  if (Object.is(yaw, snapshot.yaw) && Object.is(pitch, snapshot.pitch)) return;
  snapshot = { yaw, pitch };
  for (const listener of listeners) listener();
}

export function subscribeCameraOrientation(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
