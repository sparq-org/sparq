import { test, expect } from "../support/index.ts";
import { credentialJourney, desktopImports } from "../support/credentials.ts";

test("Credentials workspace, drop, filters and keyboard handoffs", async ({ page }) => {
  await credentialJourney(page, desktopImports);
});

test("a slow first restore adds Credentials without taking the selected tab", async ({ page }) => {
  await page.addInitScript(() => {
    const ready = new Promise<void>((resolve) => window.addEventListener("restore", () => resolve()));
    document.addEventListener("readystatechange", () => {
      if (document.readyState !== "interactive") return;
      const id = localStorage.getItem("sparq.workspace.v1.__last__")!;
      const record = JSON.parse(localStorage.getItem("sparq.workspace.v1." + id)!);
      const host = (window as unknown as { __TAURI__: { fs: unknown } }).__TAURI__;
      host.fs = {
        BaseDirectory: { AppLocalData: 1 },
        writeTextFile: async () => {},
        remove: async () => {},
        exists: async () => true,
        mkdir: async () => {},
        readDir: async () => [],
        readTextFile: async (path: string) => {
          await ready;
          if (path.endsWith("__last__.json")) return JSON.stringify(id);
          if (path.endsWith("__index__.json")) return JSON.stringify([id]);
          return JSON.stringify({ ...record, type: "credentials" });
        },
      };
    });
  });
  await page.reload();
  await page.locator('[data-tool="browse"]').click();
  const browse = page.getByRole("tab", { name: "Browse" });
  await expect(browse).toHaveAttribute("aria-selected", "true");
  await page.evaluate(() => window.dispatchEvent(new Event("restore")));
  await expect(page.getByRole("tab", { name: "Credentials" })).toBeVisible();
  await expect(browse).toHaveAttribute("aria-selected", "true");
});
