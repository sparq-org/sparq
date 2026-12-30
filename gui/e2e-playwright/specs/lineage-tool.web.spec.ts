import { webTest as test } from "../support/index.ts";
import { lineageJourney } from "../support/insights.ts";

test("derives a graph, exports provenance and adds both on request", async ({ page }) => {
  await lineageJourney(page, "web");
});
