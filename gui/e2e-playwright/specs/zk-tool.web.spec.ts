import { expect, webTest as test } from "../support/index.ts";
import { zkJourney, zkOwnData } from "../support/zk.ts";

test("proves an answer, checks it and refuses an altered or repeated one", async ({ page }) => {
  await zkJourney(page);
});

test("signs facts of any workspace and names those it cannot sign", async ({ page }) => {
  await zkOwnData(page);
});

test("a proof can be stopped and started again", async ({ page }) => {
  let held = true;
  await page.route("**/wasm/zk-exact/*.wasm", (route) => held ? undefined : route.continue());
  await page.locator('[data-tool="zk"]').click();
  const panel = page.locator('[data-tool-panel="zk"]');
  await panel.getByRole("button", { name: "Prove and check" }).click();
  await expect(panel.locator("[data-zk-status]")).toHaveText("Loading the proof method…");
  await panel.getByRole("button", { name: "Stop" }).click();
  await expect(panel.locator("[data-zk-status]")).toBeEmpty();
  held = false;
  await panel.getByRole("button", { name: "Prove and check" }).click();
  await expect(panel.locator("[data-zk-answer]")).toHaveText("Proved: the answer is yes.");
});

test("a missing bundle is reported and can be retried", async ({ page }) => {
  await page.route("**/wasm/zk-exact/**", (route) => route.fulfill({ status: 404 }), { times: 1 });
  await page.locator('[data-tool="zk"]').click();
  const panel = page.locator('[data-tool-panel="zk"]');
  await panel.getByRole("button", { name: "Prove and check" }).click();
  await expect(panel.getByRole("alert")).toBeVisible();
  await panel.getByRole("button", { name: "Prove and check" }).click();
  await expect(panel.locator("[data-zk-answer]")).toHaveText("Proved: the answer is yes.");
});
