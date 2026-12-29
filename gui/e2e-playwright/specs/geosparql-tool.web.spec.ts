import { expect, replaceStore, webTest as test } from "../support/index.ts";
import { geometryJourney, sampleJourney, unavailable } from "../support/dataset-tools.ts";

test("geosparql works over the browser workspace", async ({ page }) => {
  await geometryJourney(page);
});

test("geosparql adds a sample only on click and keeps existing triples", async ({ page }) => {
  await sampleJourney(page, "geosparql");
});

test("geosparql loads on demand and reports a missing browser bundle", async ({ page }) => {
  await unavailable(page, "geosparql");
});

test("Retry fetches fresh GeoSPARQL glue after a 404", async ({ page }) => {
  const urls: string[] = [];
  await page.route(/\/wasm\/geo\/[^/]+\.js(?:\?.*)?$/, (route) => {
    urls.push(route.request().url());
    return urls.length === 1 ? route.fulfill({ status: 404 }) : route.continue();
  });
  await page.locator('[data-tool="geosparql"]').click();
  const panel = page.locator('[data-tool-panel="geosparql"]');
  await panel.getByRole("button", { name: "Retry" }).click();
  await expect(panel.getByLabel("GeoSPARQL query", { exact: true })).toBeVisible();
  expect(urls).toEqual([urls[0], urls[0] + "?retry=1"]);
});

test("a hidden dataset waits for its tab before inspecting an edit", async ({ page }) => {
  await page.route("**/wasm/geo/*.js", async (route) => {
    const response = await route.fetch();
    const body = await response.text() + `
      const query = GeoDataset.prototype.query;
      GeoDataset.prototype.query = function(...args) {
        const panel = document.querySelector('[role="tabpanel"][data-tab="geosparql"]');
        panel.dataset.inspections = (panel.dataset.inspections ?? "") + (panel.hidden ? "H" : "V");
        return query.apply(this, args);
      };
    `;
    await route.fulfill({ response, body });
  });
  const open = page.locator('[data-tool="geosparql"]');
  const tab = page.locator('[role="tabpanel"][data-tab="geosparql"]');
  await open.click();
  await expect(tab).toHaveAttribute("data-inspections", "V");
  await page.locator('[data-tool="query"]').click();
  await open.click();
  await expect(tab.getByLabel("GeoSPARQL query", { exact: true })).toBeVisible();
  await replaceStore(page, "", '<urn:a> <urn:p> "POINT(2 3)"^^<http://www.opengis.net/ont/geosparql#wktLiteral> .');
  await expect(tab).toBeHidden();
  await expect(tab).toHaveAttribute("data-inspections", "V");
  await open.click();
  await expect(tab).toHaveAttribute("data-inspections", "VV");
  await tab.getByRole("button", { name: "Run query" }).click();
  await expect(tab.locator("tbody")).toContainText("POINT(2 3)");
});
