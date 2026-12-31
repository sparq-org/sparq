// The one page whose code uses worker threads: the in-tab prover (src/lib/zk-prover.ts).
//
// Browsers allow threads only on a cross-origin-isolated page. GitHub Pages cannot send the headers
// that isolate one, so the service worker public/coi-serviceworker.js adds them, for this page and no
// other: isolation is decided when a document loads, so a page that is not isolated yet has to load
// twice, and a controlled page sends every request through the worker.
//
// A thread's script needs those headers too, and browsers look for the service worker of a thread by
// the address of its script, not by the page that starts it. Hence the second scope, the folder that
// holds the site's scripts. No page lives there, so it slows none down.
//
// Two rules follow for links to the page:
//   - they load it as a document, because a next/link transition keeps the document that is there;
//   - they register the worker as soon as somebody points at them, so that the page is isolated at
//     its first load. Without that (a bookmark, a search result) the page reloads itself once.

import { withBasePath } from "./base-path";

/** The route of the prover page, without the base path. */
export const PROVER_PAGE = "/showcase/zk-car-hire";

/** The service worker script, for the page's own <script> tag. */
export function isolationWorkerUrl(): string {
  return withBasePath("/coi-serviceworker.js");
}

/** The URL of the prover page as the static export serves it. */
export function proverPageUrl(): string {
  return withBasePath(`${PROVER_PAGE}/`);
}

/** What the service worker controls: the prover page and the scripts of its threads. */
export function isolationScopes(): string[] {
  return [proverPageUrl(), withBasePath("/_next/static/")];
}

/** Does this site-relative link lead to the prover page? */
export function isProverPage(href: string): boolean {
  return href.replace(/[?#].*$/, "").replace(/\/$/, "") === PROVER_PAGE;
}

/** Settles once the service worker is active for this scope. */
async function registerIsolation(scope: string): Promise<void> {
  const registration = await navigator.serviceWorker.register(isolationWorkerUrl(), { scope });
  const worker = registration?.active ? null : (registration?.installing ?? registration?.waiting);
  if (!worker) return;
  await new Promise<void>((settled) => {
    const look = () => {
      if (["activating", "activated", "redundant"].includes(worker.state)) settled();
    };
    worker.addEventListener("statechange", look);
    look();
  });
}

/**
 * Register the service worker, so that the prover page is isolated at its next load. Settles once
 * it is active, and never throws.
 */
export async function prepareProverPage(): Promise<void> {
  try {
    await Promise.all(isolationScopes().map(registerIsolation));
  } catch {
    // Off or refused (private browsing, a policy): the page then proves on one thread.
  }
}

/** Open the prover page from code. A worker that takes long does not hold the visitor up. */
export async function openProverPage(): Promise<void> {
  await Promise.race([
    prepareProverPage(),
    new Promise((resolve) => setTimeout(resolve, 1_000)),
  ]);
  window.location.assign(proverPageUrl());
}

/**
 * Inline script for every page: remove the service worker that this site used to register for all of
 * its pages. A browser that was here before keeps it, and its costs, until somebody does.
 */
export function retireSiteWideWorkerScript(): string {
  const root = JSON.stringify(withBasePath("/"));
  return `navigator.serviceWorker?.getRegistration(${root}).then((r)=>r?.unregister()).catch(()=>{})`;
}
