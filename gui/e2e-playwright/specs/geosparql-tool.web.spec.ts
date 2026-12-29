import { webTest as test } from "../support/index.ts";
import { geometryJourney, sampleJourney, unavailable } from "../support/dataset-tools.ts";

test("geosparql works over the browser workspace", async ({ page }) => {
  await geometryJourney(page);
});

test("geosparql adds a sample only on click and keeps existing triples", async ({ page }) => {
  await sampleJourney(page, "geosparql");
});

test("geosparql loads on demand and reports a missing browser bundle", async ({ page }) => {
  await unavailable(page, "geosparql");
});
