// (#2700) Desktop persona: the query builder reads the in-tab store there too, and a preview with
// SERVICE runs natively, so its answer can come late. The full journeys are in
// builder-tool.web.spec.ts.

import { test, expect } from "../support/index.ts";

const FOAF = "http://xmlns.com/foaf/0.1/";

test("the sample's people are counted, queried and handed to the Query tool", async ({ page }) => {
  await page.locator('[data-tool="builder"]').click();
  const panel = page.locator('[data-tool-panel="builder"]');
  const person = panel.locator(`[data-picker="Class"] [data-pick="${FOAF}Person"]`);
  await expect(person.locator("[data-pick-count]")).toHaveText("4");
  await person.click();
  await panel.locator(`[data-picker="Predicate"] [data-pick="${FOAF}name"]`).click();
  await panel.getByRole("button", { name: "Preview", exact: true }).click();
  await expect(panel.locator("[data-builder-preview] tbody tr")).toHaveCount(4);
  await panel.getByRole("button", { name: "Open in Query" }).click();
  await page.getByRole("button", { name: "Run query" }).click();
  await expect(page.locator('[data-result-kind="select"] tbody tr')).toHaveCount(4);
});

test("a newer preview replaces a slow one, whose late answer is dropped", async ({ page }) => {
  // Hold the native answer until the test lets it go.
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI__: { core: { invoke: (cmd: string, args?: unknown) => Promise<unknown> } };
      answerService: () => void;
    };
    const { invoke } = host.__TAURI__.core;
    host.__TAURI__.core.invoke = (cmd, args) =>
      cmd === "query_service"
        ? new Promise((resolve) => {
            const row = { late: { type: "literal", value: "late" } };
            host.answerService = () => resolve(JSON.stringify({ head: { vars: ["late"] }, results: { bindings: [row] } }));
          })
        : invoke(cmd, args);
  });
  await page.locator('[data-tool="builder"]').click();
  const panel = page.locator('[data-tool-panel="builder"]');
  const status = panel.locator("[data-preview-status]");
  const run = panel.getByRole("button", { name: "Preview", exact: true });

  await page.locator("#builder-query").fill("SELECT ?late { SERVICE <http://fed.example.org/sparql> { ?late ?p ?o } }");
  await run.click();
  await expect(status).toHaveText("Running…");
  await expect.poll(() => page.evaluate(() => "answerService" in window)).toBe(true);

  await page.locator("#builder-query").fill(`SELECT ?name { ?p <${FOAF}name> ?name } ORDER BY ?name LIMIT 1`);
  await run.click();
  const rows = panel.locator("[data-builder-preview] tbody tr");
  await expect(rows).toHaveText(['"Alice"']);
  // Nothing may change, not even for the moment it takes to run the newer query again.
  const changes = await panel.evaluate(async (element) => {
    const seen: string[] = [];
    const observer = new MutationObserver(() => seen.push(element.textContent ?? ""));
    observer.observe(element, { childList: true, characterData: true, subtree: true });
    (window as unknown as { answerService: () => void }).answerService();
    // Two frames: the answer has been handled and drawn if it was going to be.
    await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    observer.disconnect();
    return seen;
  });
  expect(changes).toEqual([]);
  await expect(rows).toHaveText(['"Alice"']);
  await expect(status).toContainText("1 row in");
  await expect(panel.locator("[data-builder-preview]").getByRole("alert")).toHaveCount(0);
});
