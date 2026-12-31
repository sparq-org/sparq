import { test } from "../support/index.ts";
import { zkJourney } from "../support/zk.ts";

test("proves an answer, checks it and refuses an altered or repeated one", async ({ page }) => {
  await zkJourney(page);
});
