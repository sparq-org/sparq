// /surface/javascript-wasm: each panel must show what its API call really returned.
// react-compiler-regressions.spec.ts covers how the panels refresh each other.
import type { Page } from "@playwright/test";
import { gotoAppReady } from "./support";
import { expect, readRows, requiresBundle, test } from "./support/surface-demo";

requiresBundle("sparq_wasm_bg.wasm");

const EX = "http://example.org/";
const FOAF = "http://xmlns.com/foaf/0.1/";

const button = (page: Page, name: string) => page.getByRole("button", { name, exact: true });

test.beforeEach(async ({ page }) => {
  await gotoAppReady(page, "surface/javascript-wasm/");
  await expect(button(page, "Stream rows")).toBeEnabled();
});

test("queryCursor() yields the ordered rows in batches of the chosen size", async ({ page }) => {
  await page.locator("#batch-size").fill("4");
  await button(page, "Stream rows").click();
  await expect(page.getByText("6 rows in 2 batches of ≤4", { exact: true })).toBeVisible();
  const batch = (index: number) => page.locator(`[data-cursor-batch="${index}"] li`);
  await expect(batch(1)).toHaveText([
    /^"Alice" · "34"/,
    /^"Bob" · "28"/,
    /^"Carol" · "41"/,
    /^"Dave" · "23"/,
  ]);
  await expect(batch(2)).toHaveText([/^"Erin" · "37"/, /^"Frank" · "52"/]);
});

test("match() returns the quads of a pattern and reports a term it cannot read", async ({
  page,
}) => {
  await button(page, ":alice's triples").click();
  await button(page, "match()").click();
  await expect(page.getByText("countQuads() = 5", { exact: true })).toBeVisible();
  const INTEGER = '"34"^^xsd:integer';
  expect((await readRows(page.getByRole("table"))).sort()).toEqual(
    [
      ["<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>", `<${FOAF}Person>`],
      [`<${FOAF}age>`, INTEGER],
      [`<${FOAF}knows>`, `<${EX}bob>`],
      [`<${FOAF}knows>`, `<${EX}carol>`],
      [`<${FOAF}name>`, '"Alice"'],
    ]
      .map((row) => [`<${EX}alice>`, ...row])
      .sort(),
  );

  await page.getByLabel("subject", { exact: true }).fill(`<${EX}nobody>`);
  await button(page, "match()").click();
  await expect(page.getByText("countQuads() = 0", { exact: true })).toBeVisible();
  await expect(page.getByText("No quads match this pattern.")).toBeVisible();

  await page.getByLabel("subject", { exact: true }).fill("not a term");
  await button(page, "match()").click();
  await expect(page.locator("pre").filter({ hasText: /term|parse|expected/i })).toBeVisible();
});

test("applyDelta() adds and removes exactly the quads it is given", async ({ page }) => {
  const size = (triples: number) => page.getByText(`${triples} triples`, { exact: true });
  await expect(size(24)).toBeVisible();
  await button(page, "+ insert :grace").click();
  await expect(size(28)).toBeVisible();
  // Inserting quads the store already holds changes nothing.
  await button(page, "+ insert :grace").click();
  await expect(size(28)).toBeVisible();
  await button(page, "− delete :frank").click();
  await expect(size(25)).toBeVisible();
  await button(page, "Reset to seed").click();
  await expect(size(24)).toBeVisible();
});

test("a term that match() cannot read leaves no older answer beside the message", async ({
  page,
}) => {
  await button(page, "all triples").click();
  await button(page, "match()").click();
  await expect(page.getByText("countQuads() = 24", { exact: true })).toBeVisible();
  await expect(page.getByText("Showing the first 20 of 24 quads.")).toBeVisible();

  await page.getByLabel("subject", { exact: true }).fill("not a term");
  await button(page, "match()").click();
  await expect(page.locator("pre").filter({ hasText: /term/i })).toBeVisible();
  await expect(page.getByText(/^countQuads\(\) = /)).toHaveCount(0);
  await expect(page.getByRole("table")).toHaveCount(0);
});

test("match() with a blank node that the store does not hold finds nothing", async ({ page }) => {
  await button(page, "all triples").click();
  await page.getByLabel("object", { exact: true }).fill("_:nobody");
  await button(page, "match()").click();
  await expect(page.getByText("countQuads() = 0", { exact: true })).toBeVisible();
  await expect(page.getByText("No quads match this pattern.")).toBeVisible();
});
