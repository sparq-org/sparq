// /showcase/mpc-100k: an in-page simulation, so it needs no wasm bundle. The verdict must turn on
// the threshold exactly, and must not outlive the inputs it was computed from.
import type { Page } from "@playwright/test";
import { gotoAppReady } from "./support";
import { expect, test } from "./support/surface-demo";

const verdict = (page: Page) => page.locator("[data-mpc-verdict]");

async function verdictFor(page: Page, incomes: number[]): Promise<string | null> {
  for (const [i, income] of incomes.entries()) {
    await page.locator(`#party-${i}`).fill(String(income));
  }
  await expect(verdict(page)).toHaveCount(0);
  await page.getByRole("button", { name: "Run secure threshold" }).click();
  return verdict(page).getAttribute("data-mpc-verdict");
}

test("the verdict is true from exactly £100,000 up", async ({ page }) => {
  await gotoAppReady(page, "showcase/mpc-100k/");
  expect(await verdictFor(page, [30_000, 28_000, 26_000, 16_000])).toBe("true");
  await expect(verdict(page)).toContainText("Combined income clears £100,000");
  expect(await verdictFor(page, [30_000, 28_000, 26_000, 15_000])).toBe("false");
  await expect(verdict(page)).toContainText("Combined income is below £100,000");
  expect(await verdictFor(page, [0, 0, 0, 0])).toBe("false");
  expect(await verdictFor(page, [60_000, 60_000, 60_000, 60_000])).toBe("true");
});

test("Reset restores the sample incomes and clears the verdict", async ({ page }) => {
  await gotoAppReady(page, "showcase/mpc-100k/");
  expect(await verdictFor(page, [0, 0, 0, 0])).toBe("false");
  await page.getByRole("button", { name: "Reset", exact: true }).click();
  await expect(verdict(page)).toHaveCount(0);
  const incomes = page.getByRole("slider");
  await expect(incomes).toHaveCount(4);
  expect(await incomes.evaluateAll((inputs) => inputs.map((i) => (i as HTMLInputElement).value)))
    .toEqual(["30000", "28000", "26000", "24000"]);
});
