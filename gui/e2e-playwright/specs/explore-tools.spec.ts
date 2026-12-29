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

test("a query handed to Graph view waits for the run in flight, which can still be stopped", async ({ page }) => {
  await page.locator("[data-federation-control]").click();
  await page.locator("[data-federation-input]").fill("slow.example.org");
  await page.locator("[data-federation-add]").click();
  await page.keyboard.press("Escape");

  // A remote graph query whose endpoint stays silent until the test releases it.
  await page.locator('[data-tool="graph-view"]').click();
  const panel = page.locator('[data-tool-panel="graph-view"]');
  const editor = page.locator("#graph-view-query");
  const mine = "CONSTRUCT { ?s ?p ?o } WHERE { SERVICE <http://slow.example.org/sparql> { ?s ?p ?o } }";
  await editor.fill(mine);
  await panel.getByRole("button", { name: "Run", exact: true }).click();
  const stop = panel.getByRole("button", { name: "Stop" });
  await expect(stop).toBeEnabled();

  await page.locator('[data-tool="browse"]').click();
  const browse = page.locator('[data-tool-panel="browse"]');
  await browse.locator('[data-browse-results] [data-entity-link$="alice"]').click();
  await browse.locator("[data-open-graph]").click();
  await expect(editor).toHaveValue(/alice>/);
  await expect(stop).toBeEnabled();
  await expect(panel.getByRole("button", { name: "Run", exact: true })).toBeDisabled();
  await expect(panel.locator('[data-result-view="graph"]')).toHaveCount(0);

  // Stopping it lets the handed-over query run, and the late answer does not replace its result.
  await stop.click();
  const graph = panel.locator('[data-result-view="graph"]');
  await expect(graph).toContainText("alice");
  await expect(stop).toBeDisabled();
  await page.evaluate(() =>
    (window as unknown as { __TAURI_RELEASE_HELD__: () => void }).__TAURI_RELEASE_HELD__(),
  );
  await panel.getByRole("button", { name: "Restore previous query" }).click();
  await expect(editor).toHaveValue(mine);
  await expect(graph).not.toContainText("remote-captain");
});
