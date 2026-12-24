// (#2701, #2703) Desktop persona: the Overview and Browse tools read the in-tab store there too.
// The full journeys are in overview-tool.web.spec.ts and browse-tool.web.spec.ts.

import { test, expect } from "../support/index.ts";

const PERSON = "http://xmlns.com/foaf/0.1/Person";

test("the sample's four people are counted, and browsed from their class", async ({ page }) => {
  await page.locator('[data-tool="overview"]').click();
  const overview = page.locator('[data-tool-panel="overview"]');
  await expect(overview.locator(`[data-class-count="${PERSON}"]`)).toHaveText("4");
  await overview.locator(`[data-class="${PERSON}"]`).click();
  await overview.locator("[data-open-browse]").click();
  await expect(page.locator('[data-tool-panel="browse"] [data-browse-total]')).toHaveText("4 resources");
});
