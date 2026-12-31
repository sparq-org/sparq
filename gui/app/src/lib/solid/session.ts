// The one Solid session of this window, and where the user is in the pod. It lives above the
// Import drawer, which forgets everything when it closes, and ends with the window.

import type { Opened, PodFetch } from "./pod.js";
import type { Session } from "./sign-in.js";

export interface PodState {
  session: Session | null;
  /** The address in the field. */
  address: string;
  opened: Opened | null;
  /** Something that can be stopped: a folder that opens, or a user who signs in elsewhere. */
  pending: { kind: "open" | "sign-in"; cancel: () => void } | null;
  /** The provider's page, if the app could not open a window with it. */
  page: string | null;
  error: string | null;
}

let state: PodState = {
  session: null,
  address: "",
  opened: null,
  pending: null,
  page: null,
  error: null,
};
const listeners = new Set<() => void>();

export const podState = (): PodState => state;

export function subscribePod(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function setPodState(change: Partial<PodState>): void {
  state = { ...state, ...change };
  for (const listener of listeners) listener();
}

/** The provider ended the session, and the user has to sign in again. */
export class SessionOver extends Error {
  constructor() {
    super("Your session is over. Sign in again.");
  }
}

/** `fetch` as the user who is signed in, or as anyone. */
export const podFetch: PodFetch = async (url, init) => {
  const { session } = state;
  if (!session) return fetch(url, init);
  try {
    return await session.fetch(url, init);
  } catch (error) {
    if (error instanceof SessionOver && state.session === session) setPodState({ session: null });
    throw error;
  }
};

/** Let the server of `url` learn who is signed in. */
export const trust = (url: string) => void state.session?.trusted.add(new URL(url).origin);
