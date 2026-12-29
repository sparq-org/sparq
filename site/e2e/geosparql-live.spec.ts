import { GEO_QUERIES } from "../src/lib/geosparql";
import { checkDataset, liveExamples } from "./support/dataset-demo";
import { test as networkTest } from "./support/fixtures";
import { expect, expectRows, openDemo, requiresBundle, test } from "./support/surface-demo";

requiresBundle("geo/sparq_geo_wasm_bg.wasm");
test.use({ serviceWorkers: "block" });

test("GeoSPARQL runs the samples and highlights only features returned by an edit", async ({ page }) => {
  const { demo, table } = await liveExamples(page, "geosparql", GEO_QUERIES);
  const index = demo.locator("[data-geo-index]");
  const near = [["london", "0"], ["region", "0"], ["bigben", "1,099.6"]];
  await expectRows(index, [...near, ["paris", "343,882.4"]]);
  await demo.getByRole("button", { name: "Within 5 km of central London (radius query)" }).click();
  await expectRows(index, near);
  await demo.getByRole("button", { name: "Intersects a box over the Channel + Paris" }).click();
  await expectRows(index, [["paris", "—"]]);
  await demo.getByRole("button", { name: GEO_QUERIES[0].caption, exact: true }).click();
  const editor = demo.getByRole("textbox");
  await editor.fill(GEO_QUERIES[0].sparql.replace("SELECT ?city ?km", "SELECT ?city").replace("< 400", "> 400"));
  await expect(table).toHaveCount(0);
  await editor.press("Control+Enter");
  await expectRows(table, [["<http://ex/lyon>"]]);
  await expect(demo.locator('[data-highlighted="true"]')).toHaveCount(1);
  await expect(demo.locator('[data-geo-feature="lyon"]')).toHaveAttribute("data-highlighted", "true");
});

test("GeoSPARQL recovers from errors and fits on a phone", async ({ page }) => {
  await checkDataset(page, "geosparql");
});

// The deliberate 404 logs a resource error in the browser.
networkTest("Retry loads the live demo after a missing glue module", async ({ page }) => {
  const urls: string[] = [];
  await page.route(/\/wasm\/geo\/[^/]+\.js(?:\?.*)?$/, (route) => {
    urls.push(route.request().url());
    return urls.length === 1 ? route.fulfill({ status: 404 }) : route.continue();
  });
  const demo = await openDemo(page, "geosparql");
  await expect(demo.locator('[data-dataset-state="captured"]')).toBeVisible();
  await demo.getByRole("button", { name: "Retry" }).click();
  await expect(demo.locator('[data-dataset-state="live"]')).toBeVisible();
  expect(urls).toEqual([urls[0], urls[0] + "?retry=1"]);
  await demo.getByRole("button", { name: "Run", exact: true }).click();
  await expectRows(demo.locator("[data-geo-result]"), GEO_QUERIES[0].rows);
});
