import { test } from "../support/index.ts";
import { mpcOwnData } from "../support/mpc.ts";

test("adds up numbers from the named graphs of a workspace", async ({ page }) => {
  await mpcOwnData(page);
});
