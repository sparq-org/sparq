// Every tool asks lib/query-form.ts what kind of query it has, and picks the engine call by the
// answer. Here an IRI is written with an escape and holds a word that also starts an update.
// Runs over the real in-tab engine. The lens side of it is in graph-lens.web.spec.ts.

import {
  replaceStore,
  runInQueryTool,
  webExpect as expect,
  webTest as test,
} from "../support/index.ts";

const PREFIX = "PREFIX e: <http://ex/\\u00e9/add/>";

test("an IRI with an escape does not turn a query into an update", async ({ page }) => {
  await replaceStore(page, PREFIX, "e:a e:b e:c .");

  await runInQueryTool(page, `${PREFIX} SELECT ?o { e:a e:b ?o }`, "select");
  await expect(page.locator('[data-result-kind="select"]')).toContainText("http://ex/é/add/c");
  await runInQueryTool(page, `${PREFIX} ASK { e:a e:b e:c }`, "ask");
  await expect(page.locator('[data-result-kind="ask"]')).toContainText("true");

  await page.locator('[data-tool="builder"]').click();
  const builder = page.locator('[data-tool-panel="builder"]');
  await builder.locator("#builder-query").fill(`${PREFIX} SELECT ?o { e:a e:b ?o }`);
  await builder.getByRole("button", { name: "Preview", exact: true }).click();
  await expect(builder.locator("[data-builder-preview] tbody tr")).toHaveText(["<http://ex/é/add/c>"]);

  await page.locator('[data-tool="graph-view"]').click();
  await page.locator("#graph-view-query").fill(`${PREFIX} CONSTRUCT WHERE { e:a e:b ?o }`);
  await page.locator("[data-graph-view-run]").click();
  await expect(page.locator("[data-graph-view-result] [data-graph-edge]")).toHaveCount(1);
});
