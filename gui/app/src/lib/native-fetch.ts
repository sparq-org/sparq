// Requests to other servers in the desktop app.
//
// The page of the desktop app can reach only the app's own files (the CSP in
// gui/src-tauri/tauri.conf.json). Its `fetch` hands every request to another server to the native
// `http_request` command, which asks the user once per server (gui/src-tauri/src/network.rs). Such
// a request is not bound by the browser's rules about other origins, so a server without CORS
// headers can be read too. `fetch` itself is replaced, so no caller can forget to do this.

import { isTauriRuntime } from "@sparq/client";

type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
type MessageChannel = new (onmessage: (message: unknown) => void) => unknown;

/** What of `window.__TAURI__.core` a request needs. */
export interface NativeCore {
  invoke: Invoke;
  Channel: MessageChannel;
}

/** The answer of `http_request`, before its body. */
interface HttpHead {
  status: number;
  statusText: string;
  headers: [string, string][];
  url: string;
}

function nativeCore(): NativeCore | null {
  if (typeof window === "undefined" || !isTauriRuntime()) return null;
  const core = (window as { __TAURI__?: { core?: Partial<NativeCore> } }).__TAURI__?.core;
  return core?.invoke && core.Channel ? (core as NativeCore) : null;
}

/** Whether `address` is on another server. Tauri's own calls use `ipc.localhost` on Windows. */
function isElsewhere(address: string, page: string): boolean {
  let url: URL;
  try {
    url = new URL(address, page);
  } catch {
    return false;
  }
  const web = url.protocol === "https:" || url.protocol === "http:";
  return web && url.host !== "ipc.localhost" && url.origin !== new URL(page).origin;
}

/** Replace the `fetch` of the desktop page. Does nothing in a browser. */
export function installNativeFetch(): void {
  const core = nativeCore();
  if (core) window.fetch = desktopFetch(core, window.fetch.bind(window), window.location.href);
}

/** A `fetch` that sends requests to other servers through `core` and all others through `own`. */
export function desktopFetch(core: NativeCore, own: typeof fetch, page: string): typeof fetch {
  return (input, init) => {
    const address = input instanceof Request ? input.url : String(input);
    return isElsewhere(address, page) ? nativeFetch(core, input, init) : own(input, init);
  };
}

async function nativeFetch(
  core: NativeCore,
  input: RequestInfo | URL,
  init?: RequestInit,
): Promise<Response> {
  const request = new Request(input, init);
  const text = await textOf(request);
  const { signal } = request;
  signal.throwIfAborted();

  const id = crypto.randomUUID();
  let open = true;
  const close = () => {
    open = false;
    signal.removeEventListener("abort", onAbort);
  };
  const stop = () => {
    close();
    core.invoke("cancel_http_request", { id }).catch(() => {});
  };

  let body!: ReadableStreamDefaultController<Uint8Array>;
  const stream = new ReadableStream<Uint8Array>({
    start: (controller) => void (body = controller),
    cancel: stop,
  });
  let giveUp!: (reason: unknown) => void;
  const aborted = new Promise<never>((_, reject) => (giveUp = reject));
  // Without this, an abort after the answer has begun counts as an unhandled error.
  aborted.catch(() => {});
  function onAbort() {
    stop();
    giveUp(signal.reason);
    body.error(signal.reason);
  }
  signal.addEventListener("abort", onAbort);

  const onBody = new core.Channel((message) => {
    if (!open) return;
    if (message instanceof ArrayBuffer) return body.enqueue(new Uint8Array(message));
    close();
    const { error } = message as { error?: string };
    if (error === undefined) body.close();
    else body.error(new TypeError(error));
  });
  const { url, method, redirect } = request;
  const headers = [...request.headers];
  try {
    const answer = core.invoke<HttpHead>("http_request", {
      id,
      onBody,
      request: { url, method, headers, body: text, follow: redirect === "follow" },
    });
    const head = await Promise.race([answer, aborted]);
    // The constructor refuses a body for these.
    const empty = [204, 205, 304].includes(head.status);
    const response = new Response(empty ? null : stream, head);
    return Object.defineProperty(response, "url", { value: head.url });
  } catch (reason) {
    close();
    // A failed command rejects with the text that Rust returned; `fetch` rejects with an error.
    throw typeof reason === "string" ? new TypeError(reason) : reason;
  }
}

/** The body as text, which is all that the app sends. */
async function textOf(request: Request): Promise<string | null> {
  const bytes = await request.arrayBuffer();
  if (bytes.byteLength === 0) return null;
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
}
