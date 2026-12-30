import { capturedDemo, checkPhone } from "./support/dataset-demo";
import { expect, expectRows, test } from "./support/surface-demo";

test.use({ serviceWorkers: "block" });

const DOUBLE = "^^<http://www.w3.org/2001/XMLSchema#double>";

const QUERIES = [
  { name: "Nearest neighbours of a query vector", rows: [["<http://ex/a>"], ["<http://ex/c>"]] },
  { name: "Nearest neighbour of a seed IRI (seed excluded)", rows: [["<http://ex/c>"]] },
  {
    name: "Neighbours joined to ordinary triples (their labels)",
    rows: [['"epsilon"'], ['"beta"']],
  },
  {
    name: "vec:search binds the cosine score (ORDER BY DESC)",
    rows: [
      ["<http://ex/a>", `"1"${DOUBLE}`],
      ["<http://ex/c>", `"0.9938837289810181"${DOUBLE}`],
      ["<http://ex/e>", `"0.19996000826358795"${DOUBLE}`],
    ],
  },
];

test("label search ranks the neighbours of the seed by cosine", async ({ page }) => {
  const demo = await capturedDemo(page, "vector");
  await expectRows(demo.locator("[data-vec-neighbours]"), [
    ["bolt2", "0.8763"],
    ["blake", "0.1201"],
    ["powell", "-0.0220"],
    ["coubertin", "-0.0878"],
  ]);
});

test("each vec: query shows its own rows, only after Run", async ({ page }) => {
  const demo = await capturedDemo(page, "vector");
  const result = demo.locator("[data-vec-result]");
  for (const { name, rows } of QUERIES) {
    await demo.getByRole("button", { name, exact: true }).click();
    await expect(result).toHaveCount(0);
    await demo.getByRole("button", { name: "Run", exact: true }).click();
    await expectRows(result, rows);
  }
  await checkPhone(page, "vector");
});
