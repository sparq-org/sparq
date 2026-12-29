import { webTest as test, webExpect as expect } from "../support/index.ts";
import { credentialJourney, refusedImports } from "../support/credentials.ts";

test("Credentials workspace, drop, filters and keyboard handoffs", async ({ page }) => {
  await credentialJourney(page);
});

test("unknown contexts and JWTs are refused", async ({ page }) => {
  await refusedImports(page);
});

test("the sample button imports both files in an ordinary workspace", async ({ page }) => {
  await page.locator('[data-tool="credentials"]').click();
  await page.getByRole("button", { name: "Load sample credentials" }).click();
  await expect(page.locator('[data-import-feedback="ok"]')).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("article", { name: "Observatory pass" })).toBeVisible();
  await expect(page.getByRole("article", { name: "Fern garden entry" })).toBeVisible();
  await page.setViewportSize({ width: 320, height: 640 });
  const panel = page.locator('[data-tool-panel="credentials"]');
  await expect.poll(() => panel.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
});
