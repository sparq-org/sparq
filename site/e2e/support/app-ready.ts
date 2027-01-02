// [OPUS-4.8] sq-ymr2e.1 — the deterministic "app is ready to drive" barrier.
//
// Design of record: research/web-gui-test-program.md §1.1 — "No time-based waits." This replaces
// the fixed 500ms `page.waitForTimeout` beats the smoke specs used to sleep after navigation with a
// DETERMINISTIC signal, so a run is reproducible and the no-timeout grep gate under site/e2e holds:
// the app shell exposes `[data-app-ready]` from its client snapshot (see
// src/components/layout/app-shell.tsx), so its appearance means React has hydrated the shell AND the
// wrapping <CommandPalette>'s global ⌘K keydown effect is armed (the attribute is applied on the
// hydration update AFTER the passive-effect batch). A mere server-rendered element's attachment would
// NOT do, since Next SSRs the whole shell (it is present pre-hydration). It re-resolves after a
// client redirect (the redirect-stub case).
//
// It is bounded and best-effort (`.catch`): if the signal never arrives the barrier yields to
// Playwright's own web-first auto-waiting on the assertions that follow — it never hard-fails, it
// only removes the fixed sleep.
import type { Page } from "@playwright/test";

const HYDRATION_TIMEOUT = 15_000;

/** Wait until the app shell is hydrated. */
export async function waitForAppReady(page: Page): Promise<void> {
  await page.waitForLoadState("domcontentloaded");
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
