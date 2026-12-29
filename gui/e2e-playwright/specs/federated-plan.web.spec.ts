import { webTest as test } from "../support/index.ts";
import { federationJourney } from "../support/insights.ts";

test("plans offline and reads source documents only on request", async ({ page }) => {
  await federationJourney(page);
});
