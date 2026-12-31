// What the Pod tab of the Import drawer does: open an address, sign in and sign out. The state is
// in session.ts, so all of it survives closing the drawer.

import { loadSparq } from "@sparq/client";

import { basePath } from "../base-path.js";
import { openAddress, parseAddress, PodError, readFolder, type PodReader } from "./pod.js";
import { prepareRedirect } from "./redirect.js";
import { podFetch, podState, setPodState, trust, type PodState } from "./session.js";

export async function podReader(signal?: AbortSignal): Promise<PodReader> {
  return { Store: await loadSparq({ basePath: basePath() }), fetch: podFetch, trust, signal };
}

/** Do `work` in place of what is pending. It changes the state only if nothing replaced it. */
async function run(
  kind: "open" | "sign-in",
  work: (signal: AbortSignal) => Promise<Partial<PodState>>,
): Promise<void> {
  podState().pending?.cancel();
  const stop = new AbortController();
  const pending = {
    kind,
    cancel() {
      stop.abort(new Error("cancelled"));
      if (podState().pending === pending) setPodState({ pending: null, page: null });
    },
  };
  setPodState({ pending, page: null, error: null });
  let change: Partial<PodState>;
  try {
    change = await work(stop.signal);
  } catch (error) {
    change = { error: error instanceof Error ? error.message : String(error) };
  }
  if (podState().pending === pending) setPodState({ ...change, pending: null, page: null });
}

async function lookUp(address: string, signal: AbortSignal): Promise<Partial<PodState>> {
  const reader = await podReader(signal);
  const opened = await openAddress(reader, address);
  // At a provider there is nothing to see. The user who is signed in wants their own pod.
  const { session } = podState();
  if (opened.kind !== "provider" || !session) return { opened };
  return { address: session.webId, opened: await openAddress(reader, session.webId) };
}

/** Open what the user typed. */
export function open(typed: string): Promise<void> {
  setPodState({ address: typed, opened: null });
  return run("open", (signal) => lookUp(parseAddress(typed), signal));
}

/** Go to another folder of the pod. */
export function openFolder(url: string): Promise<void> {
  return run("open", async (signal) => {
    const reader = await podReader(signal);
    trust(url);
    const { opened } = podState();
    const profile = opened?.profile ?? null;
    try {
      return { opened: { kind: "folder", folder: await readFolder(reader, url), profile } };
    } catch (error) {
      if (!(error instanceof PodError && error.denied) || podState().session) throw error;
      // Signing in opens the address again, so that has to be this folder.
      const from = opened?.kind === "folder" ? opened.folder.url : undefined;
      const providers = profile?.providers ?? [];
      return { address: url, opened: { kind: "locked", providers, profile, from } };
    }
  });
}

/** Sign in, then open the address again as that user. Call it right in the click (redirect.ts). */
export function signInAt(typed: string): Promise<void> {
  return run("sign-in", async (signal) => {
    const provider = parseAddress(typed);
    const openRedirect = prepareRedirect((page) => {
      if (!signal.aborted) setPodState({ page });
    });
    const { signIn } = await import("./sign-in.js");
    const session = await signIn(provider, openRedirect, signal);
    setPodState({ session });
    const { address } = podState();
    return lookUp(address.trim() === "" ? session.webId : parseAddress(address), signal);
  });
}

/** Forget the session, and what only that user could see. */
export async function signOut(): Promise<void> {
  const { session, pending } = podState();
  pending?.cancel();
  setPodState({ session: null, opened: null, error: null });
  await session?.end().catch((error: unknown) => console.warn("could not end the session", error));
}
