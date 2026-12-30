import { test } from "../support/index.ts";
import { geometryJourney, unavailable } from "../support/dataset-tools.ts";

test("geosparql works over the desktop workspace", async ({ page }) => {
  await geometryJourney(page);
});

test("geosparql loads on demand and reports a missing desktop bundle", async ({ page }) => {
  await unavailable(page, "geosparql");
});
