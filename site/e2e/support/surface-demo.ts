// Shared by the per-surface specs: a `test` that fails on any console error, the wasm-bundle
// skip gate, and the readers for the demos' tables.
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { ConsoleMessage, Locator, Page } from "@playwright/test";
import { gotoAppReady } from "./app-ready";
import { expect, test as base } from "./fixtures";

export { expect };

export const test = base.extend<{ consoleErrors: void }>({
  consoleErrors: [
    async ({ page }, use) => {
      const errors: string[] = [];
      page.on("console", (message: ConsoleMessage) => {
        if (message.type() === "error") errors.push(message.text());
      });
      page.on("pageerror", (error) => errors.push(String(error)));
      await use();
      expect(errors, "the page logged errors").toEqual([]);
    },
    { auto: true },
  ],
});

/**
 * Skip the spec when the bundle its demo loads was not built; site-e2e.yml builds only the main
 * one. `path` is relative to public/wasm/. The nightly a11y-sweep job builds every bundle named
 * here, so each spec runs there; test/e2e-bundle-lanes.test.mjs holds that job to it.
 */
export function requiresBundle(path: string): void {
  const file = fileURLToPath(new URL(`../../public/wasm/${path}`, import.meta.url));
  test.skip(!existsSync(file), `public/wasm/${path} is not built`);
}

/** Open the demo of `slug` on /capabilities and return its body. */
export async function openDemo(page: Page, slug: string): Promise<Locator> {
  await gotoAppReady(page, "capabilities/");
  await page.locator(`[data-capability="${slug}"]`).click();
  return page.locator(`[data-demo-body="${slug}"]`);
}

/** The trimmed cell texts of the body rows of the one table in `scope`. */
export function readRows(scope: Locator): Promise<string[][]> {
  return scope
    .locator("tbody tr")
    .evaluateAll((rows) =>
      rows.map((row) => Array.from(row.children, (cell) => (cell.textContent ?? "").trim())),
    );
}

/** Wait until the table in `scope` holds exactly `expected`, in order. */
export async function expectRows(scope: Locator, expected: string[][]): Promise<void> {
  await expect.poll(() => readRows(scope)).toEqual(expected);
}

/**
 * Hold back the engine of every page opened from now on, and return the function that lets it load.
 * What a demo was asked in between is answered late. Needs `serviceWorkers: "block"`.
 */
export async function holdEngine(page: Page): Promise<() => void> {
  let release!: () => void;
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route("**/*.wasm", async (route) => {
    await released;
    await route.fallback();
  });
  return release;
}

/** Wait until the page has drawn what the work before this call changed. */
export async function settled(page: Page): Promise<void> {
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
}
