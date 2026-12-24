// The ingest meter during a native import: it shows what the Rust loader reports over its IPC
// channel, and nothing it has not reported.
import { test, expect } from "../support/index.ts";

type Page = import("@playwright/test").Page;

interface NativeLoad {
  report: (message: unknown) => void;
  finish: () => void;
}

/** Hold `load_path` open, so that the test decides what is reported and when it ends. */
async function holdNativeLoad(page: Page, { channel }: { channel: boolean }) {
  await page.evaluate((channel) => {
    type Invoke = (cmd: string, args?: { onProgress?: { onmessage: (m: unknown) => void } }) => unknown;
    const core = (window as unknown as { __TAURI__: { core: { invoke: Invoke; Channel?: unknown } } })
      .__TAURI__.core;
    if (channel) {
      core.Channel = class {
        constructor(readonly onmessage: (message: unknown) => void) {}
      };
    }
    const mocked = core.invoke;
    core.invoke = (cmd, args) => {
      if (cmd === "pick_rdf_files") return Promise.resolve(["/data/big.nt.gz"]);
      if (cmd !== "load_path") return mocked(cmd, args);
      return new Promise((resolve) => {
        (window as unknown as { load: NativeLoad }).load = {
          report: (message) => args?.onProgress?.onmessage(message),
          finish: () => resolve(mocked(cmd, args)),
        };
      });
    };
  }, channel);
}

async function startNativeImport(page: Page) {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.getByRole("button", { name: "Choose files…" }).click();
  await drawer.getByRole("button", { name: /^Import/ }).click();
  return drawer;
}

const report = (page: Page, message: unknown) =>
  page.evaluate((m) => (window as unknown as { load: NativeLoad }).load.report(m), message);
const finish = (page: Page) =>
  page.evaluate(() => (window as unknown as { load: NativeLoad }).load.finish());

test("the native loader's measured bytes become the percentage", async ({ page }) => {
  await holdNativeLoad(page, { channel: true });
  const drawer = await startNativeImport(page);
  const bar = drawer.getByRole("progressbar", { name: "Importing big.nt.gz" });
  // Nothing measured yet, nothing claimed.
  await expect(bar).not.toHaveAttribute("aria-valuenow");

  await report(page, { phase: "read", done: 400, total: 1000 });
  await expect(bar).toHaveAttribute("aria-valuenow", "40");
  await expect(drawer.locator("[data-ingest-step]")).toContainText("reading 40%");

  await report(page, { phase: "parse", done: 0, total: null });
  await expect(bar).toHaveAttribute("aria-valuetext", "parsing");
  await expect(bar).not.toHaveAttribute("aria-valuenow");

  await finish(page);
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await expect(bar).toHaveCount(0);
});

test("a shell without IPC channels still imports, with no percentage", async ({ page }) => {
  await holdNativeLoad(page, { channel: false });
  const drawer = await startNativeImport(page);
  const bar = drawer.getByRole("progressbar", { name: "Importing big.nt.gz" });
  await expect(bar).toBeVisible();
  await expect(bar).not.toHaveAttribute("aria-valuenow");
  await finish(page);
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
});
