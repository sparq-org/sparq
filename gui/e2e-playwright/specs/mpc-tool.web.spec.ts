import { expect, webTest as test } from "../support/index.ts";
import { mpcJourney, mpcOwnData } from "../support/mpc.ts";

test("answers questions over three graphs without bringing them together", async ({ page }) => {
  await mpcJourney(page);
});

test("uses the named graphs of any workspace", async ({ page }) => {
  await mpcOwnData(page);
});

test("a run can be stopped, and a missing bundle is reported", async ({ page }) => {
  let reply: "hold" | "missing" | "real" = "hold";
  await page.route("**/wasm/mpc/**", (route) => reply === "hold" ? undefined
    : reply === "missing" ? route.fulfill({ status: 404 }) : route.continue());
  await page.locator('[data-tool="mpc"]').click();
  const panel = page.locator('[data-tool-panel="mpc"]');
  const run = panel.getByRole("button", { name: "Work it out together" });
  await panel.getByRole("button", { name: "Add sample data" }).click();
  await expect(panel.getByRole("checkbox", { checked: true })).toHaveCount(3);
  await run.click();
  await expect(panel.locator("[data-mpc-status]")).toHaveText("Working out the answer…");
  // The browser reports a new worker a moment after the page made it.
  await expect.poll(() => page.workers().length).toBe(1);
  await panel.getByRole("button", { name: "Stop" }).click();
  await expect.poll(() => page.workers().length).toBe(0);
  await expect(panel.locator("[data-mpc-status]")).toBeEmpty();
  reply = "missing";
  await run.click();
  await expect(panel.getByRole("alert")).toBeVisible();
  reply = "real";
  await run.click();
  await expect(panel.locator("[data-mpc-answer]")).toHaveText("The answer is yes.");
});
