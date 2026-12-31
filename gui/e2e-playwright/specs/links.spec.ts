// Links that leave the desktop app: the native side opens them in the system browser.

import { test, expect, readIpcLog } from "../support/index.ts";

test.describe("links (desktop)", () => {
  test("Help opens the website in the system browser, and nothing in the app", async ({ page }) => {
    const windows: unknown[] = [];
    page.context().on("page", (opened) => windows.push(opened));
    await page.getByRole("link", { name: "Help" }).click();
    const opened = async () =>
      (await readIpcLog(page)).filter((e) => e.cmd === "open_link").map((e) => e.args);
    await expect.poll(opened).toEqual([{ url: "https://sparq.jeswr.org/" }]);
    expect(windows).toEqual([]);
  });

  test("the address is shown when no browser starts", async ({ page }) => {
    await page.evaluate(() => {
      const { core } = (
        window as unknown as { __TAURI__: { core: { invoke: () => Promise<unknown> } } }
      ).__TAURI__;
      core.invoke = () => Promise.reject("No browser could be started: not found.");
    });
    await page.getByRole("link", { name: "Help" }).click();
    await expect(page.locator("[data-export-feedback]")).toContainText(
      "No browser could be started: not found. The address is https://sparq.jeswr.org/",
    );
  });
});
