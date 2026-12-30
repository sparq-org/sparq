import { webTest as test } from "../support/index.ts";
import { vectorJourney, sampleJourney, unavailable } from "../support/dataset-tools.ts";

test("vector works over the browser workspace", async ({ page }) => {
  await vectorJourney(page);
});

test("vector adds a sample only on click and keeps existing triples", async ({ page }) => {
  await sampleJourney(page, "vector");
});

test("vector loads on demand and reports a missing browser bundle", async ({ page }) => {
  await unavailable(page, "vector");
});
