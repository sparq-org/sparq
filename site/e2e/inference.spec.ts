// /surface/inference: the reasoner bundle must derive exactly the triples each example's rules
// entail, and prove them from the asserted ones.
import type { Page } from "@playwright/test";
import { gotoAppReady } from "./support";
import { expect, holdEngine, requiresBundle, settled, test } from "./support/surface-demo";

requiresBundle("reason/sparq_reason_wasm_bg.wasm");

async function reason(page: Page, example: string): Promise<void> {
  await page.getByRole("button", { name: example, exact: true }).click();
  await page.getByRole("button", { name: "Reason", exact: true }).click();
}

const derived = (page: Page) => page.getByRole("main").locator("li code");

test.beforeEach(async ({ page }) => {
  await gotoAppReady(page, "surface/inference/");
});

test("RDFS types Socrates as a mortal and proves it from the two asserted triples", async ({
  page,
}) => {
  await reason(page, "Socrates (RDFS)");
  await expect(derived(page)).toHaveText(["ex:Socrates rdf:type ex:Mortal"]);

  await page.getByRole("button", { name: "why?", exact: true }).click();
  await expect(page.locator("ol li code")).toHaveText([
    "ex:Socrates rdf:type ex:Mortal",
    "ex:Human rdfs:subClassOf ex:Mortal",
    "ex:Socrates rdf:type ex:Human",
  ]);
  await expect(page.locator("ol li").getByText("asserted", { exact: true })).toHaveCount(2);
});

test("an N3 rule derives the same triple, and the asserted fact is not listed as entailed", async ({ page }) => {
  await reason(page, "Socrates (N3 rule)");
  await expect(derived(page)).toHaveText(["ex:Socrates rdf:type ex:Mortal"]);
});

test("RDFS applies domain, range and sub-property axioms", async ({ page }) => {
  await reason(page, "Domain / range (RDFS)");
  await expect.poll(async () => (await derived(page).allTextContents()).sort()).toEqual([
    "ex:Alice ex:knows ex:Bob",
    "ex:Alice rdf:type ex:Person",
    "ex:Bob rdf:type ex:Person",
  ]);
});

test("OWL 2 RL applies inverse and symmetric properties, and RDFS alone does not", async ({
  page,
}) => {
  await reason(page, "Inverse / symmetric (OWL 2 RL)");
  await expect(derived(page).getByText("ex:Bob ex:childOf ex:Alice", { exact: true })).toBeVisible();
  await expect(derived(page).getByText("ex:Carol ex:siblingOf ex:Bob", { exact: true })).toBeVisible();

  await page.getByRole("radio", { name: "RDFS", exact: true }).click();
  await page.getByRole("button", { name: "Reason", exact: true }).click();
  // The list is empty while the reasoner runs too, so wait for its verdict.
  await expect(page.getByText(/^No new triples were entailed/)).toBeVisible();
  await expect(derived(page)).toHaveCount(0);
});

test("editing the facts changes what is entailed, and a syntax error is reported", async ({
  page,
}) => {
  const editor = page.getByRole("textbox", { name: "Ontology and facts (Turtle)" });
  await editor.fill(`@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix ex: <http://ex/> .
ex:Cat rdfs:subClassOf ex:Animal .
ex:Tom a ex:Cat .`);
  await page.getByRole("button", { name: "Reason", exact: true }).click();
  await expect(derived(page)).toHaveText(["ex:Tom rdf:type ex:Animal"]);

  await editor.fill("ex:Tom a ex:Cat .");
  await page.getByRole("button", { name: "Reason", exact: true }).click();
  await expect(
    page.getByRole("main").getByText(/^Parser error at line 1 .*prefix/),
  ).toBeVisible();
  await expect(derived(page)).toHaveCount(0);
});

test("every triple about a node without a name can be explained", async ({ page }) => {
  await page.getByRole("textbox", { name: "Ontology and facts (Turtle)" }).fill(
    `@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix ex: <http://ex/> .
ex:Cat rdfs:subClassOf ex:Animal .
ex:Ann ex:owns [ a ex:Cat ] , [ a ex:Cat ] .`,
  );
  await page.getByRole("button", { name: "Reason", exact: true }).click();
  await expect(derived(page)).toHaveText([
    /^_:\S+ rdf:type ex:Animal$/,
    /^_:\S+ rdf:type ex:Animal$/,
  ]);
  const names = (await derived(page).allTextContents()).map((triple) => triple.split(" ")[0]);
  for (const [i, name] of names.entries()) {
    await page.getByRole("button", { name: "why?", exact: true }).nth(i).click();
    await expect(page.locator("ol li code")).toHaveText([
      `${name} rdf:type ex:Animal`,
      "ex:Cat rdfs:subClassOf ex:Animal",
      `${name} rdf:type ex:Cat`,
    ]);
  }
});

test("OWL 2 RL reads a list, and says so when it keeps no derivation", async ({ page }) => {
  await reason(page, "Inverse / symmetric (OWL 2 RL)");
  await page.getByRole("textbox", { name: "Ontology and facts (Turtle)" }).fill(
    `@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix ex: <http://ex/> .
ex:Mother owl:intersectionOf ( ex:Woman ex:Parent ) .
ex:ada a ex:Woman , ex:Parent .`,
  );
  await page.getByRole("button", { name: "Reason", exact: true }).click();
  const mother = page.getByRole("listitem").filter({ hasText: "ex:ada rdf:type ex:Mother" });
  await expect(mother).toBeVisible();
  await mother.getByRole("button", { name: "why?", exact: true }).click();
  await expect(page.getByText(/^This triple is entailed, but the reasoner keeps no/)).toBeVisible();
});

test.describe("while the engine still loads", () => {
  // The service worker would fetch the engine out of reach of the test.
  test.use({ serviceWorkers: "block" });

  test("an answer that arrives after another example was chosen is not shown", async ({ page }) => {
    const release = await holdEngine(page);
    await gotoAppReady(page, "surface/inference/");
    await reason(page, "Socrates (RDFS)");
    await page.getByRole("button", { name: "Domain / range (RDFS)", exact: true }).click();
    release();
    await expect(page.getByText("Reasoner ready")).toBeVisible();
    await settled(page);
    await expect(derived(page)).toHaveCount(0);
  });
});
