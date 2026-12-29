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
  await expect(panel.getByRole("button", { name: "Next page" })).toBeFocused();

  await expect(panel.locator('[data-facet="class"] li')).toHaveCount(12);
  await panel.getByRole("button", { name: "Show more Classes" }).click();
  await expect(panel.locator('[data-facet="class"] li')).toHaveCount(30);
  await expect(panel.getByRole("button", { name: "All shown: Classes" })).toBeFocused();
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

  // A handed-over query is a query, so it also leaves the lens side of the tool.
  const lens = page.locator('[data-graph-side="lens"]');
  await lens.click();
  await expect(graph).toBeHidden();
  await page.locator('[data-tool="browse"]').click();
  await panel.locator("[data-open-graph]").click();
  await expect(lens).toHaveAttribute("aria-pressed", "false");
  await expect(graph).toBeVisible();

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

test("blank nodes that refer to each other are each shown once per result, up to a limit", async ({ page }) => {
  const nodes = Array.from({ length: 12 }, (_, i) => `_:n${i}`);
  const everyPair = nodes.flatMap((s) => nodes.filter((o) => o !== s).map((o) => `${s} ex:knows ${o} .`));
  const panel = await openBrowse(page, everyPair.join("\n"));
  await expect(panel.locator("[data-browse-result]")).toHaveCount(12);
  // One result shows all 12 × 11 statements; 12 results stop at the page's limit and say so.
  const first = panel.locator("[data-browse-result]").first();
  await expect(first.locator("[data-blank-statement]")).toHaveCount(132);
  await expect(first).toContainText("blank node (shown above)");
  await expect(panel.locator("[data-blank-statement]")).toHaveCount(1_000);
  await expect(panel.locator("[data-results-truncated]")).toBeVisible();
});

test("an entity shows each nested statement once, and says when nesting goes deeper", async ({ page }) => {
  const nest = (n: number): string => (n === 0 ? '"end"' : `[ ex:in ${nest(n - 1)} ]`);
  const panel = await openBrowse(
    page,
    `ex:a ex:p _:b ; ex:q _:c . _:c ex:r _:b . _:b ex:name "n" .
     ex:three ex:p ${nest(3)} . ex:five ex:p ${nest(5)} .`,
  );
  const open = async (name: string) => {
    await panel.locator(`[data-browse-results] [data-entity-link="${EX}${name}"]`).click();
    const entity = panel.locator(`[data-entity-page="${EX}${name}"]`);
    await expect(entity.locator("[data-entity-out-total]")).toBeVisible();
    return entity;
  };
  const a = await open("a");
  // ex:name under ex:p, then ex:r and ex:name under ex:q.
  await expect(a.locator("[data-blank-statement]")).toHaveCount(3);
  await expect(a.locator("[data-blanks-truncated]")).toHaveCount(0);
  await a.locator("[data-entity-back]").click();

  const three = await open("three");
  await expect(three).toContainText("end");
  await expect(three.locator("[data-blanks-truncated]")).toHaveCount(0);
  await three.locator("[data-entity-back]").click();

  const five = await open("five");
  await expect(five.locator("[data-blank-statement]")).toHaveCount(3);
  await expect(five.locator("[data-blanks-truncated]")).toBeVisible();
  await expect(five).toContainText("blank node (statements not read here)");
});

test("a resource with several latitudes is not placed, and the map says why", async ({ page }) => {
  const panel = await openBrowse(
    page,
    `ex:two wgs:lat 10, 20 ; wgs:long 30, 40 . ex:same wgs:lat 10, "10.0" ; wgs:long 5 .`,
  );
  const map = panel.locator("[data-browse-map]");
  await expect(map.locator("[data-place]")).toHaveCount(1);
  await expect(map.locator('[data-place="10,5"]')).toHaveAccessibleName("ex:same at 10°N 5°E");
  await expect(map.locator("[data-map-skipped]")).toHaveText(
    "Not drawn: 1 with more than one latitude or longitude.",
  );
});

test("cut classes and a cut graph are said to be cut", async ({ page }) => {
  const many = Array.from({ length: 205 }, (_, i) => `ex:big ex:v ${i} .`).join("\n");
  const panel = await openBrowse(page, `ex:big a ex:A, ex:B, ex:C, ex:D, ex:E, ex:F .\n${many}`);
  await expect(panel.locator("[data-browse-result]")).toContainText("ex:A, ex:B, ex:C, ex:D and 2 more");
  await panel.locator(`[data-browse-results] [data-entity-link="${EX}big"]`).click();
  await panel.locator("[data-open-graph]").click();
  await expect(page.locator("[data-graph-truncated]")).toContainText("first 200 triples; more match");
});

test("a list that stops before its end does not say that all is shown", async ({ page }) => {
  const many = `ex:big ex:v ${Array.from({ length: 4_300 }, (_, i) => i).join(", ")} .`;
  const panel = await openBrowse(page, many);
  await panel.locator(`[data-browse-results] [data-entity-link="${EX}big"]`).click();
  const entity = panel.locator("[data-entity-page]");
  for (let shown = 100; shown < 4_100; shown += 500) {
    await expect(entity).toContainText(`First ${shown.toLocaleString("en-US")} of 4,300.`);
    await entity.locator("[data-show-more]").click();
  }
  await expect(entity).toContainText("First 4,100 of 4,300.");
  await expect(entity.locator("[data-show-more]")).toHaveText("No more shown here: statements");
  await expect(entity.locator("[data-show-more]")).toBeFocused();
});

test("a blank node on another page of results is not shown as an empty one", async ({ page }) => {
  // 30 nodes hold 30 others, so the first page of 25 cannot hold them all.
  const quads = Array.from({ length: 30 }, (_, i) => `[] ex:holds [ ex:n ${i} ] .`).join("\n");
  const panel = await openBrowse(page, `${quads} [] ex:holds _:empty .`);
  await expect(total(panel)).toHaveText("61 resources");
  const unread = panel.getByText("blank node (statements not read here)");
  await expect(unread.first()).toBeVisible();
  await expect(panel.getByText("blank node", { exact: true })).toHaveCount(0);
});

test("more resources behind blank nodes than are listed is said", async ({ page }) => {
  const parents = Array.from({ length: 101 }, (_, i) => `ex:parent${i} ex:has _:b .`).join("\n");
  const panel = await openBrowse(page, `ex:target ex:name "t" . _:b ex:to ex:target .\n${parents}`);
  await panel.locator("[data-browse-search]").fill("ex:target");
  await panel.locator("[data-browse-search]").press("Enter");
  await panel.locator(`[data-browse-results] [data-entity-link="${EX}target"]`).click();
  await expect(panel.locator("[data-parents-truncated]")).toBeVisible();
  await expect(panel.locator(`[data-entity-in] [data-entity-link]`)).toHaveCount(100);
});

test("text replaced in Graph view can be put back", async ({ page }) => {
  const panel = await openBrowse(page);
  const mine = "CONSTRUCT WHERE { ?mine ?p ?o }";
  await page.locator('[data-tool="graph-view"]').click();
  await page.locator("#graph-view-query").fill(mine);
  for (const name of ["ann", "bea"]) {
    await page.locator('[data-tool="browse"]').click();
    if (name === "bea") await panel.locator("[data-entity-back]").click();
    await panel.locator(`[data-browse-results] [data-entity-link="${EX}${name}"]`).click();
    await panel.locator("[data-open-graph]").click();
    await expect(page.locator("#graph-view-query")).toHaveValue(new RegExp(`<${EX}${name}>`));
  }
  // The first generated query was never edited, so one press goes back past it.
  await page.getByRole("button", { name: "Restore previous query" }).click();
  await expect(page.locator("#graph-view-query")).toHaveValue(mine);
  await expect(page.locator("#graph-view-query")).toBeFocused();
  await expect(page.getByRole("button", { name: "Restore previous query" })).toHaveCount(0);

  // Text written after a hand-over changes places with the restored text, so neither is lost.
  await page.locator('[data-tool="browse"]').click();
  await panel.locator("[data-open-graph]").click();
  await expect(page.locator("#graph-view-query")).toHaveValue(new RegExp(`<${EX}bea>`));
  const later = "CONSTRUCT WHERE { ?later ?p ?o }";
  await page.locator("#graph-view-query").fill(later);
  for (const expected of [mine, later]) {
    await page.getByRole("button", { name: "Restore previous query" }).click();
    await expect(page.locator("#graph-view-query")).toHaveValue(expected);
  }
});

test("opening in Forms keeps edits to the same resource and asks before dropping others", async ({ page }) => {
  const SH = "http://www.w3.org/ns/shacl#";
  const shape = `ex:Shape a <${SH}NodeShape> ; <${SH}targetClass> ex:Dog, ex:Person ;
    <${SH}property> [ <${SH}path> rdfs:label ; <${SH}name> "Label" ; <${SH}maxCount> 1 ] .`;
  const panel = await openBrowse(page, EXPLORE_QUADS + shape);
  const label = page.locator('[data-tool-panel="forms"] [data-form-field="Label"]').getByRole("textbox").first();
  const openInForms = async (name: string) => {
    await page.locator('[data-tool="browse"]').click();
    const back = panel.locator("[data-entity-back]");
    if (await back.isVisible()) await back.click();
    await panel.locator(`[data-browse-results] [data-entity-link="${EX}${name}"]`).click();
    await panel.locator("[data-open-forms]").click();
  };
  await openInForms("rex");
  await expect(label).toHaveValue("Rex");
  await label.fill("Rexy");
  await openInForms("rex");
  await expect(label).toHaveValue("Rexy");

  await openInForms("bea");
  const leave = page.locator("[data-form-leave]");
  await expect(leave).toContainText(`${EX}bea`);
  await leave.getByRole("button", { name: "Keep editing" }).click();
  await expect(leave).toHaveCount(0);
  await expect(page.locator("[data-form-focus-picker]")).toBeFocused();
  await expect(label).toHaveValue("Rexy");

  await openInForms("bea");
  await leave.getByRole("button", { name: "Discard edits and continue" }).click();
  await expect(label).toHaveValue("Bea");
  // Nothing was edited since, so the next one opens without a question.
  await openInForms("rex");
  await expect(label).toHaveValue("Rex");

  // Choosing another resource by hand replaces the question; editing that one does not revive it.
  await label.fill("Rexy");
  await openInForms("bea");
  await expect(leave).toBeVisible();
  await page.locator("[data-form-focus-picker]").selectOption({ label: "fido" });
  await expect(leave).toContainText("fido");
  await leave.getByRole("button", { name: "Discard edits and continue" }).click();
  await expect(label).toHaveValue("Fido");
  await label.fill("Fidoy");
  await expect(label).toHaveValue("Fidoy");
  await expect(leave).toHaveCount(0);
});

test("the person's own query outlasts any number of handed-over ones", async ({ page }) => {
  const panel = await openBrowse(page);
  await page.locator('[data-tool="query"]').click();
  await page.locator("#repl-query").fill("SELECT ?mine { ?mine ?p ?o }");
  // Nine different queries, one more than the list of recent queries holds.
  const facets = [
    ...["Dog", "Cat", "Animal", "Person", "City"].map((name) => ["class", name]),
    ...["owns", "livesIn", "address", "street"].map((name) => ["predicate", name]),
  ];
  for (const [kind, name] of facets) {
    await page.locator('[data-tool="browse"]').click();
    await facet(panel, kind, `${EX}${name}`).click();
    await expect(panel.locator("[data-browse-filter]")).toHaveCount(1);
    await panel.locator("[data-results-query]").click();
    await expect(page.locator("#repl-query")).toHaveValue(new RegExp(`<${EX}${name}>`));
    await page.locator('[data-tool="browse"]').click();
    await facet(panel, kind, `${EX}${name}`).click();
    await expect(panel.locator("[data-browse-filter]")).toHaveCount(0);
  }
  await page.locator('[data-tool="query"]').click();
  await page.keyboard.press("ControlOrMeta+k");
  await expect(page.getByRole("option", { name: /SELECT \?mine/ })).toBeVisible();
});
