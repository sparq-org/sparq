// GeoSPARQL on /capabilities replays captured engine output, so it needs no wasm bundle. Each query
// must show its own rows, and the map must highlight the features they name.
import type { Locator } from "@playwright/test";
import { expect, expectRows, openDemo, test } from "./support/surface-demo";

const highlighted = (demo: Locator) =>
  demo
    .getByRole("img", { name: /^Map of the fixture geometry/ })
    .first()
    .locator('[data-highlighted="true"]')
    .evaluateAll((shapes) => shapes.map((shape) => shape.getAttribute("data-geo-feature")).sort());

const QUERIES = [
  {
    name: "Cities within 400 km of London (geof:distance)",
    rows: [
      ["<http://ex/paris>", '"343.55653488088325"^^<http://www.w3.org/2001/XMLSchema#double>'],
    ],
    features: ["london", "paris"],
  },
  {
    name: "Which city is within which polygon (geof:sfWithin join)",
    rows: [
      ["<http://ex/london>", "<http://ex/uk>"],
      ["<http://ex/lyon>", "<http://ex/france>"],
      ["<http://ex/paris>", "<http://ex/france>"],
    ],
    features: ["france", "london", "lyon", "paris", "uk"],
  },
  {
    name: "Inside a 400 km buffer of London (geof:buffer ∘ geof:sfWithin)",
    rows: [["<http://ex/paris>"]],
    features: ["london", "paris"],
  },
  {
    name: "Topology PROPERTY form — ?f geo:sfWithin ex:region (query rewrite)",
    rows: [
      ["<http://example.org/bigben>"],
      ["<http://example.org/london>"],
      ["<http://example.org/region>"],
    ],
    features: ["bigben", "london", "region"],
  },
];

test("each query shows its rows and highlights the features they name", async ({ page }) => {
  const demo = await openDemo(page, "geosparql");
  const result = demo.locator("[data-geo-result]");
  for (const { name, rows, features } of QUERIES) {
    await demo.getByRole("button", { name, exact: true }).click();
    // Choosing a query clears the previous answer until it is run.
    await expect(result).toHaveCount(0);
    expect(await highlighted(demo)).toEqual([]);
    await demo.getByRole("button", { name: "Run", exact: true }).click();
    await expectRows(result, rows);
    expect(await highlighted(demo)).toEqual(features);
  }
});

test("the index answers nearest, radius and box queries", async ({ page }) => {
  const demo = await openDemo(page, "geosparql");
  const index = demo.locator("[data-geo-index]");
  const near = [
    ["london", "0"],
    ["region", "0"],
    ["bigben", "1,099.6"],
  ];
  await expectRows(index, [...near, ["paris", "343,882.4"]]);
  await demo.getByRole("button", { name: "Within 5 km of central London (radius query)" }).click();
  await expectRows(index, near);
  await demo.getByRole("button", { name: "Intersects a box over the Channel + Paris" }).click();
  await expectRows(index, [["paris", "—"]]);
});

test("the lane heading scrolls away instead of covering the open demo", async ({ page }) => {
  const demo = await openDemo(page, "geosparql");
  const heading = page.getByRole("heading", { name: "Query & data", exact: true });
  await demo
    .locator("[data-geo-index]")
    .evaluate((el) => el.scrollIntoView({ block: "start", behavior: "instant" }));
  const box = (await heading.boundingBox())!;
  expect(box.y + box.height).toBeLessThanOrEqual((await demo.boundingBox())!.y);
});
