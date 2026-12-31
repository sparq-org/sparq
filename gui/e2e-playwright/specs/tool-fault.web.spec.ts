// A fault in one tool stays in its tab (tool-boundary.tsx). The fault here is a download that
// fails, which reaches React the same way as an error while a panel renders. Browser persona.

import { runInQueryTool, webExpect as expect, webTest as test } from "../support/index.ts";

test("a tool that fails leaves the others working, and can be opened again", async ({ page }) => {
  await runInQueryTool(page, "CLEAR ALL ; INSERT DATA { <urn:kept> <urn:p> 1 }", "update");

  const chunks = /\/_next\/static\/chunks\/.*\.js/;
  await page.route(chunks, (route) => route.abort());
  await page.locator('[data-tool="shacl"]').click();
  const fault = page.locator('[data-tab="shacl"] [data-tool-fault]');
  await expect(fault).toContainText("This tool could not be downloaded.");

  await runInQueryTool(page, "SELECT ?s WHERE { ?s ?p ?o }", "select");
  await expect(page.locator('[data-result-kind="select"]')).toContainText("urn:kept");

  // Still without a connection: it asks once more and says the same.
  await page.locator('[data-tool="shacl"]').click();
  const secondFailure = page.waitForEvent("requestfailed", (request) => chunks.test(request.url()));
  await fault.getByRole("button", { name: "Try again" }).click();
  await secondFailure;
  await expect(fault).toBeVisible();

  await page.unroute(chunks);
  await fault.getByRole("button", { name: "Try again" }).click();
  await expect(page.locator("#shacl-shapes")).toBeVisible();
  await expect(fault).toHaveCount(0);
});
