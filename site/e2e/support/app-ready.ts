// [OPUS-4.8] sq-ymr2e.1 — the deterministic "app is ready to drive" barrier.
//
// Design of record: research/web-gui-test-program.md §1.1 — "No time-based waits." This replaces
// the fixed 500ms `page.waitForTimeout` beats the smoke specs used to sleep after navigation with
// two DETERMINISTIC signals, so a run is reproducible and the no-timeout grep gate under site/e2e
// holds:
//
//   1. The one-time reload of the prover page (src/lib/prover-page.ts) is absorbed by waiting until
//      its service worker is active and no reload is pending, so the subsequent interaction lands on
//      the live document, never a torn-down one. `navigator.serviceWorker.controller` cannot tell:
//      the SW may claim the OUTGOING document moments before the reload replaces it. The shim's own
//      flag can: it sets `coiReloadedBySelf` when it is going to reload, and the next document clears
//      it. A page without the shim, a spec that blocks the SW, or a browser without SW support never
//      gets one, so the wait ends at once there instead of running out its timeout.
//   2. A hydration barrier: the app shell exposes `[data-app-ready]` from its client snapshot (see
//      src/components/layout/app-shell.tsx), so its appearance means React has hydrated the shell
//      AND the wrapping <CommandPalette>'s global ⌘K keydown effect is armed (the attribute is
//      applied on the hydration update AFTER the passive-effect batch). This is the deterministic
//      replacement for the old fixed 500ms hydration beat — a mere server-rendered element's
//      attachment would NOT do, since Next SSRs the whole shell (it is present pre-hydration).
//      It re-resolves after a client redirect (the redirect-stub case).
//
// Both are bounded and best-effort (`.catch`): if a signal never arrives the barrier yields to
// Playwright's own web-first auto-waiting on the assertions that follow — it never hard-fails, it
// only removes the fixed sleep.
import { expect, type Page } from "@playwright/test";

const COI_RELOAD_TIMEOUT = 10_000;
const HYDRATION_TIMEOUT = 15_000;

/** In the page: is the SW active, with no reload pending? */
async function coiReloadIsOver(): Promise<boolean> {
  if (!document.querySelector('script[src$="/coi-serviceworker.js"]')) return true;
  const sw = navigator.serviceWorker;
  // `serviceWorkers: "block"` puts its own `register` stub on the container; the native method
  // lives on the prototype.
  if (!sw || Object.hasOwn(sw, "register")) return true;
  const registration = await sw.getRegistration();
  return (
    registration?.active?.state === "activated" &&
    sessionStorage.getItem("coiReloadedBySelf") === null
  );
}

/** Wait until the coi-serviceworker reload (if any) is over, so that this document stays. */
export async function waitForCoiReload(page: Page): Promise<void> {
  // Not waitForFunction, which takes the promise itself for a yes. The reload aborts an evaluation.
  await expect
    .poll(() => page.evaluate(coiReloadIsOver).catch(() => false), {
      timeout: COI_RELOAD_TIMEOUT,
      intervals: [50],
    })
    .toBe(true)
    .catch(() => {});
}

/** Wait until the app shell is hydrated and the coi-serviceworker reload (if any) has settled. */
export async function waitForAppReady(page: Page): Promise<void> {
  await page.waitForLoadState("domcontentloaded");
  await waitForCoiReload(page);
  await page
    .locator("[data-app-ready]")
    .first()
    .waitFor({ state: "attached", timeout: HYDRATION_TIMEOUT })
    .catch(() => {});
}

/** Navigate to a route (relative to the /sparq/ baseURL) and wait for app-ready. */
export async function gotoAppReady(page: Page, route: string): Promise<void> {
  await page.goto(route, { waitUntil: "domcontentloaded" });
  await waitForAppReady(page);
}
