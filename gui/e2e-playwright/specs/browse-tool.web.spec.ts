// (#2701) The Browse tool against the real in-tab engine: exact totals and facet counts for a
// hand-counted dataset, combined filters, hostile values, entity pages with blank nodes, the map,
// paging, text-index search and the hand-offs to Graph view, Query and Forms.
//
// Stable selectors: [data-tool-panel="browse"], [data-browse-search], [data-browse-total],
// [data-browse-filter], [data-browse-results], [data-facet="class|predicate|value"] with
// [data-facet-value="<iri or text>"] and [data-facet-count], [data-show-values="<iri>"],
// [data-entity-page="<iri>"], [data-entity-link="<iri>"], [data-place="<lat>,<long>"].

import {
  replaceStore,
  waitForEngineReady,
  webExpect as expect,
  webTest as test,
} from "../support/index.ts";
import { EX, EXPLORE_PREFIXES, EXPLORE_QUADS } from "../support/explore-data.ts";
import type { Locator, Page } from "@playwright/test";

const LABEL = "http://www.w3.org/2000/01/rdf-schema#label";
const panelOf = (page: Page) => page.locator('[data-tool-panel="browse"]');
const total = (panel: Locator) => panel.locator("[data-browse-total]");
const facet = (panel: Locator, kind: string, value: string) =>
  panel.locator(`[data-facet="${kind}"] [data-facet-value=${JSON.stringify(value)}]`);

async function openBrowse(page: Page, quads = EXPLORE_QUADS): Promise<Locator> {
  await replaceStore(page, EXPLORE_PREFIXES, quads);
  await page.locator('[data-tool="browse"]').click();
  return panelOf(page);
}

test("facets narrow the results, and every count follows the filters", async ({ page }) => {
  const panel = await openBrowse(page);
  // 8 typed resources, 3 schema subjects (Dog, Cat, owns) and 2 blank nodes.
  await expect(total(panel)).toHaveText("13 resources");
  // Named resources come first; the blank nodes, which have no name to sort by, come last.
  await expect(panel.locator("[data-browse-result]").first()).toContainText("ex:Cat");
  await expect(panel.locator("[data-browse-result]").last().locator("[data-blank-node]")).toBeVisible();
  await expect(facet(panel, "class", `${EX}Person`)).toContainText("2");
  await expect(facet(panel, "predicate", LABEL)).toContainText("7");

  await facet(panel, "class", `${EX}Person`).click();
  await expect(total(panel)).toHaveText("2 resources");
  await expect(facet(panel, "class", `${EX}Person`)).toHaveAttribute("aria-pressed", "true");
  await expect(panel.locator('[data-facet="class"] li')).toHaveCount(1);
  await expect(facet(panel, "predicate", LABEL)).toContainText("2");
  await expect(facet(panel, "predicate", `${EX}livesIn`)).toContainText("1");

  await panel.locator(`[data-show-values="${EX}owns"]`).click();
  await expect(panel.locator('[data-facet="value"] li')).toHaveCount(3);
  await facet(panel, "value", `${EX}rex`).click();
  await expect(total(panel)).toHaveText("1 resource");
  await expect(panel.locator("[data-browse-results] [data-entity-link]").first()).toHaveText("Ann");
  await expect(panel.locator("[data-browse-filter]")).toHaveText(["class ex:Person", "ex:owns = ex:rex"]);

  // Removing the first filter keeps the second.
  await panel.getByRole("button", { name: "Remove filter: class ex:Person" }).click();
  await expect(panel.locator("[data-browse-filter]")).toHaveText(["ex:owns = ex:rex"]);
  await expect(panel.getByRole("region", { name: "Results" })).toBeFocused();
  await expect(total(panel)).toHaveText("1 resource");
});

test("search matches labels and IRIs, whatever the case, and prefixed names", async ({ page }) => {
  const panel = await openBrowse(page);
  const search = panel.locator("[data-browse-search]");
  // In a label only, then in an IRI only.
  await search.fill("mOUSER");
  await search.press("Enter");
  await expect(panel.locator("[data-browse-results] [data-entity-link]")).toHaveText(["Mouser"]);
  await search.fill("GENERIC");
  await search.press("Enter");
  await expect(panel.locator("[data-browse-results] [data-entity-link]")).toHaveText(["ex:generic"]);
  await search.fill("ex:generic");
  await search.press("Enter");
  await expect(panel.locator("[data-browse-filter]")).toHaveText(["contains: ex:generic"]);
  await expect(panel.locator("[data-browse-results] [data-entity-link]")).toHaveText(["ex:generic"]);
  await search.fill("no such thing");
  await search.press("Enter");
  await expect(panel.locator("[data-browse-none]")).toBeVisible();
  await expect(total(panel)).toHaveText("0 resources");
});

test("an entity page shows both directions, nested blank nodes, and links onward", async ({ page }) => {
  const panel = await openBrowse(page);
  await facet(panel, "class", `${EX}Person`).click();
  await panel.locator(`[data-browse-results] [data-entity-link="${EX}ann"]`).click();
  const ann = panel.locator(`[data-entity-page="${EX}ann"]`);
  await expect(ann.locator("[data-entity-title]")).toHaveText("Ann");
  await expect(ann.locator("[data-entity-title]")).toBeFocused();
  await expect(ann.locator("[data-entity-types]")).toContainText("ex:Person");
  // type, label, 2 × owns, livesIn, address.
  await expect(ann.locator("[data-entity-out-total]")).toHaveText("6");
  await expect(ann.locator("[data-entity-in-total]")).toHaveText("0");
  await expect(ann.locator("[data-blank-node]")).toContainText("1 High Street");
  await expect(ann.locator("[data-blank-node]")).toContainText("York");

  await ann.locator(`[data-blank-node] [data-entity-link="${EX}york"]`).click();
  const york = panel.locator(`[data-entity-page="${EX}york"]`);
  // From ann directly, and from ann's address.
  await expect(york.locator("[data-entity-in-total]")).toHaveText("2");
  await expect(york.locator("[data-entity-in]")).toContainText(/blank node\s*of\s*Ann/);

  await york.locator("[data-entity-back]").click();
  await expect(ann).toBeVisible();
  await ann.locator("[data-entity-back]").click();
  await expect(total(panel)).toHaveText("2 resources");
  await expect(panel.getByRole("region", { name: "Results" })).toBeFocused();
});

test("hostile, tagged and typed values stay exact as facets and filters", async ({ page }) => {
  // Each value sits on its own number of resources, so a mixed-up filter shows a wrong count.
  const values: [string, string, number][] = [
    [String.raw`"\"} ; DROP ALL ; SELECT * { ?s ?p \""`, `""} ; DROP ALL ; SELECT * { ?s ?p ""`, 6],
    ['"x"@en', '"x" @en', 5],
    ['"x"', '"x"', 4],
    ['"x"^^ex:custom', '"x" ex:custom', 3],
    [String.raw`"back\\u0041slash"`, String.raw`"back\u0041slash"`, 2],
    ['"01"^^<http://www.w3.org/2001/XMLSchema#integer>', '"01" xsd:integer', 1],
  ];
  let resource = 0;
  const quads = values
    .flatMap(([token, , n]) =>
      Array.from({ length: n }, () => `ex:r${resource++} ex:v ${token} .`),
    )
    .concat("ex:blank ex:v [] .");
  const panel = await openBrowse(page, quads.join("\n"));
  await expect(total(panel)).toHaveText("22 resources");
  await panel.locator(`[data-show-values="${EX}v"]`).click();
  await expect(panel.locator('[data-facet="value"] li')).toHaveCount(values.length + 1);

  for (const [, text, n] of values) {
    const button = facet(panel, "value", text);
    await expect(button.locator("[data-facet-count]")).toHaveText(String(n));
    await button.click();
    await expect(total(panel)).toHaveText(n === 1 ? "1 resource" : `${n} resources`);
    await button.click();
    await expect(total(panel)).toHaveText("22 resources");
  }
  const blank = panel.locator('[data-facet="value"]').getByRole("button", { name: /any blank node/ });
  await expect(blank.locator("[data-facet-count]")).toHaveText("1");
  await blank.click();
  await expect(panel.locator("[data-browse-results] [data-entity-link]")).toHaveText(["ex:blank"]);
});

test("the map places WGS84 and WKT positions, and says it has no base map", async ({ page }) => {
  const panel = await openBrowse(page);
  const map = panel.locator("[data-browse-map]");
  await expect(map).toContainText("without a base map");
  await expect(map.locator("[data-place]")).toHaveCount(2);
  const york = map.locator('[data-place="53.96,-1.08"]');
  await expect(york).toHaveAccessibleName("York at 53.96°N 1.08°W");
  // The feature takes its geometry's position; the geometry itself is also a resource here.
  await expect(map.locator('[data-place="53.8,-1.55"]')).toHaveAccessibleName(
    "2 resources at 53.8°N 1.55°W",
  );
  await york.focus();
  await page.keyboard.press("Enter");
  await map.locator("[data-place-detail]").getByRole("button", { name: "York" }).click();
  await expect(panel.locator(`[data-entity-page="${EX}york"]`)).toBeVisible();

  // The map follows the filters, and goes away with the last position.
  await panel.locator("[data-entity-back]").click();
  await facet(panel, "class", `${EX}Person`).click();
  await expect(total(panel)).toHaveText("2 resources");
  await expect(map).toHaveCount(0);
});

test("long results page, long facets show more, and totals stay exact", async ({ page }) => {
  const quads = Array.from({ length: 60 }, (_, i) => `ex:n${i} a ex:K${i % 30} .`).join("\n");
  const panel = await openBrowse(page, quads);
  await expect(total(panel)).toHaveText("60 resources");
  await expect(panel.locator("[data-browse-result]")).toHaveCount(25);
  await panel.getByRole("button", { name: "Next page" }).click();
  await panel.getByRole("button", { name: "Next page" }).click();
  await expect(panel.locator("[data-browse-page]")).toHaveText("Page 3 of 3");
  await expect(panel.locator("[data-browse-result]")).toHaveCount(10);
  await expect(panel.getByRole("button", { name: "Next page" })).toBeDisabled();

  await expect(panel.locator('[data-facet="class"] li')).toHaveCount(12);
  await panel.getByRole("button", { name: "Show more Classes" }).click();
  await expect(panel.locator('[data-facet="class"] li')).toHaveCount(30);
});

test("results and entities open in Graph view, Query and Forms", async ({ page }) => {
  const panel = await openBrowse(page);
  await facet(panel, "class", `${EX}Cat`).click();
  await expect(total(panel)).toHaveText("1 resource");
  await panel.locator("[data-results-query]").click();
  await expect(page.locator("#repl-query")).toHaveValue(new RegExp(`<${EX}Cat>`));

  await page.locator('[data-tool="browse"]').click();
  await panel.locator(`[data-browse-results] [data-entity-link="${EX}tom"]`).click();
  await panel.locator("[data-open-graph]").click();
  // The query runs on arrival: tom, his class, his owner, and his label as a literal.
  const graph = page.locator('[data-tool-panel="graph-view"] [data-result-view="graph"]');
  await expect(graph.locator("circle")).toHaveCount(3);
  await expect(graph).toContainText("ex:ann");

  await page.locator('[data-tool="browse"]').click();
  await panel.locator("[data-open-forms]").click();
  await expect(page.locator("[data-form-focus]")).toContainText(`${EX}tom`);
});

test("a text index loaded by the Full-text tool is offered and matches whole words", async ({ page }) => {
  const panel = await openBrowse(
    page,
    `ex:a rdfs:label "red fox" . ex:b ex:note "a quick FOX" . ex:c rdfs:label "foxglove" .
     GRAPH ex:g { ex:d ex:note "fox elsewhere" }`,
  );
  const search = panel.locator("[data-browse-search]");
  await expect(panel.locator("[data-browse-match]")).toHaveCount(0);
  await search.fill("fox");
  await search.press("Enter");
  // Labels containing the text: "red fox" and "foxglove". The note is not a label.
  await expect(total(panel)).toHaveText("2 resources");

  await page.locator('[data-tool="full-text"]').click();
  await page.locator("[data-text-search-input]").fill("fox");
  await page.locator("[data-text-search-btn]").click();
  await expect(page.locator("[data-text-hit]").first()).toBeVisible();

  await page.locator('[data-tool="browse"]').click();
  await expect(panel.locator("[data-browse-match]")).toHaveValue("index");
  await search.press("Enter");
  await expect(panel.locator("[data-browse-filter]")).toHaveText("words: fox");
  // The word in any text value of the chosen graph: "red fox" and "a quick FOX".
  await expect(panel.locator("[data-browse-results] [data-entity-link]")).toHaveText(["red fox", "ex:b"]);
  await expect(total(panel)).toHaveText("2 resources");
});

test("browsing changes nothing: the store survives a reload as it was loaded", async ({ page }) => {
  const panel = await openBrowse(page);
  await expect(total(panel)).toHaveText("13 resources");
  await facet(panel, "class", `${EX}Dog`).click();
  await expect(total(panel)).toHaveText("2 resources");
  await page.reload();
  await waitForEngineReady(page);
  await page.locator('[data-tool="browse"]').click();
  await expect(total(panel)).toHaveText("13 resources");
});
