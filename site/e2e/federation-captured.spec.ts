// The captured sample must work even on builds that omit the planner bundle.
import { expect, test } from "./support/fixtures";
import { checkPhone, openFederation, steps } from "./support/federation";

test.use({ serviceWorkers: "block" });

test("the demo shows the captured output and says so", async ({ page }) => {
  const demo = await openFederation(page, "captured");
  await expect(demo).not.toContainText("Change a number");
  await expect(page.getByText("The planner bundle did not load")).toBeVisible();
  await expect(page.getByLabel("social foaf:name triples")).toBeDisabled();
  await expect(page.getByLabel("Request cost")).toBeDisabled();

  // The presets still replay their captured plans.
  await page.getByRole("button", { name: "Bounded memory" }).click();
  await expect(page.locator("[data-fed-total]")).toHaveAttribute("data-fed-total", "19600");
  expect(await steps(page)).toEqual(["Bind", "Streaming"]);
});

test("the captured demo fits on a phone and is accessible", async ({ page }) => {
  await checkPhone(page, "captured");
});
