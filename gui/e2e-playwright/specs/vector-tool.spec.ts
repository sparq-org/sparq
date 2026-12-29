import { test } from "../support/index.ts";
import { vectorJourney, unavailable } from "../support/dataset-tools.ts";

test("vector works over the desktop workspace", async ({ page }) => {
  await vectorJourney(page);
});

test("vector loads on demand and reports a missing desktop bundle", async ({ page }) => {
  await unavailable(page, "vector");
});
