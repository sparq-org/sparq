// The one live stream session, above every tab, so the workbench shell can reach it while the
// Streaming panel is closed. Part of the first-load bundle: it must import the session as a TYPE
// only (the session itself arrives with the lazy panel chunk).

import type { StreamSession } from "./rsp-session.js";

let current: StreamSession | null = null;
const listeners = new Set<() => void>();

function set(next: StreamSession | null): void {
  current = next;
  for (const listener of listeners) listener();
}

export function subscribeStream(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function currentStream(): StreamSession | null {
  return current;
}

/** The session of workspace `key`, created on first use. Another workspace's session is ended. */
export function acquireStream(key: string, create: () => StreamSession): StreamSession {
  if (current?.key === key) return current;
  current?.dispose();
  const session = create();
  session.onDispose(() => {
    if (current === session) set(null);
  });
  set(session);
  return session;
}

/** End the session unless it belongs to workspace `key`. */
export function endOtherStreams(key: string | null): void {
  if (current && current.key !== key) current.dispose();
}
