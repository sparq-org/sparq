// (#2700) The query builder against the real in-tab engine: exact counts in the pickers, exact
// SPARQL for a canvas, exact rows in the preview, the same work without a pointer, and typed text
// that is never lost.
//
// Stable selectors: [data-tool-panel="builder"], [data-builder-view], [data-picker],
// [data-pick="<iri>"], [data-pick-count], [data-canvas-node="?name"], [data-link-handle],
// [data-canvas-link], [data-list-item], [data-filter], [data-value], [data-part], [data-limit],
// [data-builder-omitted], [data-builder-unshown], [data-preview-status], #builder-query.

import {
  replaceStore,
  runInQueryTool,
  waitForEngineReady,
  webExpect as expect,
  webTest as test,
} from "../support/index.ts";
import type { Locator, Page } from "@playwright/test";

const EX = "http://example.org/";
const FOAF = "http://xmlns.com/foaf/0.1/";
const PREFIXES = `PREFIX ex: <${EX}> PREFIX foaf: <${FOAF}>
PREFIX sh: <http://www.w3.org/ns/shacl#> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>`;
const QUADS = `
  ex:ada a foaf:Person ; foaf:name "Ada" ; foaf:age 36 ; foaf:knows ex:bob, ex:cyd ; ex:nick "A\\"d" .
  ex:bob a foaf:Person ; foaf:name "Bob" ; foaf:age 29 ; ex:worksFor ex:acme .
  ex:cyd a foaf:Person ; foaf:name "Cyd" ; foaf:age 51 ; ex:worksFor ex:acme .
  ex:acme a ex:Company ; foaf:name "Acme" .
  ex:PersonShape a sh:NodeShape ; sh:targetClass foaf:Person ;
    sh:property ex:mail , ex:years .
  ex:mail sh:path foaf:mbox ; sh:name "Mail address" .
  ex:years sh:path foaf:age ; sh:name "Age in years" .
  GRAPH ex:archive { ex:old a foaf:Person ; foaf:name "Olga" . }`;

const panelOf = (page: Page) => page.locator('[data-tool-panel="builder"]');
const openBuilder = (page: Page) => page.locator('[data-tool="builder"]').click();
const sparql = (page: Page) => page.locator("#builder-query");
const rows = (page: Page) => panelOf(page).locator("[data-builder-preview] tbody tr");
const preview = (page: Page) => panelOf(page).getByRole("button", { name: "Preview", exact: true }).click();

/** Preview and expect exactly these rows, cells joined with a space. */
async function expectRows(page: Page, expected: string[]) {
  await preview(page);
  await expect(panelOf(page).locator("[data-preview-status]")).toContainText(
    `${expected.length} ${expected.length === 1 ? "row" : "rows"} in `,
  );
  if (expected.length === 0) return;
  expect(await rows(page).evaluateAll((all) => all.map((row) => [...row.children].map((c) => c.textContent).join(" ")))).toEqual(expected);
}

const pick = (scope: Locator, picker: string, iri: string) =>
  scope.locator(`[data-picker="${picker}"] [data-pick="${iri}"]`);

/** Start from foaf:Person and leave its node selected. */
async function startWithPeople(page: Page) {
  await pick(panelOf(page), "Class", `${FOAF}Person`).click();
  await expect(panelOf(page).locator('[data-canvas-node="?person"]')).toBeVisible();
}

test.beforeEach(async ({ page }) => {
  await replaceStore(page, PREFIXES, QUADS);
  await openBuilder(page);
});

test("from a class to rows: counted choices, exact SPARQL, a filter of the right type", async ({ page }) => {
  const panel = panelOf(page);
  await expect(pick(panel, "Class", `${FOAF}Person`).locator("[data-pick-count]")).toHaveText("3");
  await expect(pick(panel, "Class", `${EX}Company`).locator("[data-pick-count]")).toHaveText("1");
  await startWithPeople(page);

  // Counts are of the people that have the predicate, not of all statements with it.
  for (const [iri, count] of [[`${FOAF}name`, 3], [`${FOAF}knows`, 1], [`${EX}worksFor`, 2]] as const) {
    await expect(pick(panel, "Predicate", iri).locator("[data-pick-count]")).toHaveText(String(count));
  }
  await pick(panel, "Predicate", `${FOAF}name`).click();
  await pick(panel, "Predicate", `${FOAF}age`).click();

  await panel.locator('[data-canvas-node="?age"]').click();
  await expect(panel.locator("[data-value-types]")).toHaveText("Values here: xsd:integer (3)");
  await panel.getByRole("button", { name: "Filter", exact: true }).click();
  // A comparison without a number is not a filter yet, and the panel says so.
  await expect(panel.locator("[data-builder-omitted]")).toContainText("?age");
  await expect(sparql(page)).not.toHaveValue(/FILTER/);
  await panel.locator("[data-filter] input[data-value]").fill("30");
  await expect(panel.locator("[data-builder-omitted]")).toHaveCount(0);

  await expect(sparql(page)).toHaveValue(`PREFIX foaf: <${FOAF}>

SELECT ?person ?name ?age WHERE {
  ?person a foaf:Person .
  ?person foaf:name ?name .
  ?person foaf:age ?age .
  FILTER(?age >= 30)
}
LIMIT 100`);
  await panel.getByRole("group", { name: "Sort by" }).getByRole("button", { name: "?name" }).click();
  await expectRows(page, [`<${EX}ada> "Ada" "36"^^xsd:integer`, `<${EX}cyd> "Cyd" "51"^^xsd:integer`]);

  // The preview says when it no longer belongs to the query or to the data.
  await panel.locator("[data-limit]").fill("1");
  await expect(panel.locator("[data-preview-status]")).toContainText("has changed since");
  await expectRows(page, [`<${EX}ada> "Ada" "36"^^xsd:integer`]);
  await runInQueryTool(page, `${PREFIXES} INSERT DATA { ex:abe a foaf:Person ; foaf:name "Abe" ; foaf:age 77 }`, "update");
  await openBuilder(page);
  await expect(panel.locator("[data-preview-status]")).toContainText("has changed since");
  await expectRows(page, [`<${EX}abe> "Abe" "77"^^xsd:integer`]);
});

test("text filters take any text as text", async ({ page }) => {
  const panel = panelOf(page);
  await startWithPeople(page);
  await pick(panel, "Predicate", `${EX}nick`).click();
  await panel.locator('[data-canvas-node="?nick"]').click();
  await panel.getByRole("button", { name: "Filter", exact: true }).click();
  await panel.locator("[data-filter] input[data-value]").fill('") } UNION { ?a ?b ?c } #');
  await expectRows(page, []);
  await panel.locator("[data-filter] input[data-value]").fill('a"D');
  await expectRows(page, [`<${EX}ada> "A"d"`]);
});

test("without a pointer: list view, forms and the keyboard do the whole job", async ({ page }) => {
  const panel = panelOf(page);
  const press = async (target: Locator, key: string) => {
    await target.focus();
    await page.keyboard.press(key);
  };
  await press(panel.locator('[data-builder-view="list"]'), "Enter");
  const filterList = panel.getByLabel(/^Class: filter the list/);
  await filterList.focus();
  await expect(pick(panel, "Class", `${FOAF}Person`)).toBeVisible();
  await page.keyboard.type("person");
  await page.keyboard.press("Enter");
  // The picker is gone; the focus is in the form that took its place, not at the top of the page.
  await expect(panel.locator("aside")).toBeFocused();

  const person = panel.locator('[data-list-item="node"]').filter({ hasText: "?person" });
  await press(person, "Enter");
  await expect(panel.locator("aside")).toBeFocused();
  await expect(pick(panel, "Predicate", `${EX}worksFor`)).toBeVisible();
  await press(pick(panel, "Predicate", `${EX}worksFor`), "Enter");
  await press(pick(panel, "Predicate", `${FOAF}name`), "Enter");

  // Company is on the far end of the link: only what is really there is offered.
  await press(panel.locator('[data-list-item="node"]').filter({ hasText: "?worksFor" }), "Enter");
  await press(panel.getByRole("button", { name: "Class", exact: true }), "Enter");
  await expect(panel.locator('[data-picker="Class"] [data-pick]')).toHaveCount(1);
  await expect(panel.getByLabel(/^Class: filter the list/)).toBeFocused();
  await page.keyboard.type("comp");
  await page.keyboard.press("Enter");
  await panel.locator("[data-variable-name]").focus();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("employer");

  await expect(panel.locator('[data-list-item="link"]')).toHaveCount(2);
  await expect(sparql(page)).toHaveValue(/\?person ex:worksFor \?employer \./);
  await panel.getByRole("checkbox", { name: "?person" }).focus();
  await page.keyboard.press("Space");
  await panel.getByRole("group", { name: "Sort by" }).getByRole("button", { name: "?name" }).click();
  const toFront = panel.getByRole("button", { name: "Move ?name left" });
  await press(toFront, "Enter");
  await expect(toFront).toHaveAttribute("aria-disabled", "true");
  await expect(toFront).toBeFocused();
  await press(panel.getByRole("button", { name: "Preview", exact: true }), "Enter");
  await expect(rows(page)).toHaveText([`"Bob"<${EX}acme>`, `"Cyd"<${EX}acme>`]);

  // The canvas is operable from the keyboard as well.
  await press(panel.locator('[data-builder-view="canvas"]'), "Enter");
  await press(panel.locator('[data-canvas-node="?name"]'), "Delete");
  await expect(panel.locator('[data-canvas-node="?name"]')).toHaveCount(0);
  await expect(panel.getByRole("region", { name: "Pattern" })).toBeFocused();
  await press(panel.getByRole("button", { name: "Undo" }), "Enter");
  await expect(panel.locator('[data-canvas-node="?name"]')).toBeVisible();
});

test("dragging: a link to a new node, a link between nodes, and a move that is not an edit", async ({ page }) => {
  const panel = panelOf(page);
  await startWithPeople(page);
  const box = async (name: string) => (await panel.locator(`[data-canvas-node="${name}"]`).boundingBox())!;
  const handle = async () => {
    const b = (await panel.locator('[data-link-handle="?person"]').boundingBox())!;
    await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
  };
  const start = await box("?person");
  await handle();
  await page.mouse.down();
  await page.mouse.move(start.x + 320, start.y + 30, { steps: 4 });
  await page.mouse.up();

  // The new link waits for its predicate and is not in the query until it has one.
  await expect(panel.locator("[data-canvas-link]")).toHaveCount(1);
  await expect(panel.locator("[data-builder-omitted]")).toContainText("predicate");
  await pick(panel, "Predicate", `${FOAF}knows`).click();
  await expect(sparql(page)).toHaveValue(/\?person foaf:knows \?value \./);

  const before = await sparql(page).inputValue();
  const value = await box("?value");
  await page.mouse.move(value.x + 20, value.y + 20);
  await page.mouse.down();
  await page.mouse.move(value.x + 60, value.y + 90, { steps: 4 });
  await page.mouse.up();
  const moved = await box("?value");
  expect([Math.round(moved.x - value.x), Math.round(moved.y - value.y)]).toEqual([40, 70]);
  await expect(sparql(page)).toHaveValue(before);
  await expect(panel.locator('[data-canvas-node="?value"]')).toHaveAttribute("aria-pressed", "true");

  // Back to itself through a second link between the same two nodes.
  await handle();
  await page.mouse.down();
  await page.mouse.move(moved.x + 80, moved.y + 25, { steps: 4 });
  await page.mouse.up();
  await expect(panel.locator("[data-canvas-link]")).toHaveCount(2);
  // Only foaf:knows leads from a person to someone known; the other two are the shape's.
  const offered = panel.locator('[data-picker="Predicate"] [data-pick]');
  await expect(offered).toHaveCount(3);
  await expect(offered.filter({ hasNotText: "shape" })).toHaveCount(1);
  await expect(pick(panel, "Predicate", `${FOAF}knows`).locator("[data-pick-count]")).toHaveText("2");
});

test("optional and either/or parts, and a summary", async ({ page }) => {
  const panel = panelOf(page);
  await startWithPeople(page);
  await pick(panel, "Predicate", `${FOAF}name`).click();
  await pick(panel, "Predicate", `${EX}worksFor`).click();
  await panel.getByRole("group", { name: "Sort by" }).getByRole("button", { name: "?name" }).click();
  await expectRows(page, [`<${EX}bob> "Bob" <${EX}acme>`, `<${EX}cyd> "Cyd" <${EX}acme>`]);

  const link = panel.locator("[data-canvas-link]").filter({ hasText: "worksFor" });
  await link.click();
  await panel.getByRole("button", { name: "Make optional" }).click();
  await expect(sparql(page)).toHaveValue(/OPTIONAL \{\n {4}\?person ex:worksFor \?worksFor \.\n {2}\}/);
  await expectRows(page, [`<${EX}ada> "Ada" `, `<${EX}bob> "Bob" <${EX}acme>`, `<${EX}cyd> "Cyd" <${EX}acme>`]);

  // Undo, then the same link and foaf:knows as two ways to match.
  await panel.getByRole("button", { name: "Undo" }).click();
  await link.click();
  await panel.getByRole("button", { name: "Make either/or" }).click();
  await panel.locator('[data-canvas-node="?person"]').click();
  await pick(panel, "Predicate", `${FOAF}knows`).click();
  await panel.locator("[data-canvas-link]").filter({ hasText: "knows" }).click();
  await panel.locator("[data-builder-link] [data-part]").selectOption({ label: "Either/or 1, B" });
  await expect(sparql(page)).toHaveValue(/\} UNION \{\n {4}\?person foaf:knows \?knows \./);
  await expectRows(page, [
    `<${EX}ada> "Ada"  <${EX}bob>`,
    `<${EX}ada> "Ada"  <${EX}cyd>`,
    `<${EX}bob> "Bob" <${EX}acme> `,
    `<${EX}cyd> "Cyd" <${EX}acme> `,
  ]);

  await panel.getByRole("group", { name: "Summarise by" }).getByRole("button", { name: "?name" }).click();
  await panel.locator("[data-aggregate-name]").fill("ways");
  await expect(sparql(page)).toHaveValue(/SELECT \?name \(COUNT\(\*\) AS \?ways\) WHERE/);
  await panel.getByRole("group", { name: "Then by" }).getByRole("button", { name: "?ways" }).click();
  await expectRows(page, ['"Ada" "2"^^xsd:integer', '"Bob" "1"^^xsd:integer', '"Cyd" "1"^^xsd:integer']);
});

test("typed text: the canvas follows it, says when it cannot, and never loses it", async ({ page }) => {
  const panel = panelOf(page);
  const typed = `PREFIX foaf: <${FOAF}> # people\nSELECT ?n { ?p foaf:name ?n ; foaf:age ?a . FILTER(?a < 30) }`;
  await sparql(page).fill(typed);
  await expect(panel.locator("[data-canvas-node]")).toHaveCount(3);
  await expect(panel.locator("[data-builder-comments]")).toBeVisible();
  await expect(sparql(page)).toHaveValue(typed);
  await expectRows(page, ['"Bob"']);

  const beyond = `SELECT ?p { ?p <${FOAF}age> ?a FILTER NOT EXISTS { ?p <${EX}worksFor> ?w } }`;
  await sparql(page).fill(beyond);
  await expect(panel.locator("[data-builder-unshown]")).toContainText("The canvas cannot show this query");
  await expect(panel.getByRole("region", { name: "Pattern" })).toHaveAttribute("inert", "");
  // It still runs as written, and goes to the Query tool as written.
  await expectRows(page, [`<${EX}ada>`]);
  await panel.getByRole("button", { name: "Open in Query" }).click();
  await expect(page.locator("#repl-query")).toHaveValue(beyond);
  await openBuilder(page);

  await panel.getByRole("button", { name: "Go back to the canvas query" }).focus();
  await page.keyboard.press("Enter");
  await expect(panel.locator("[data-builder-unshown]")).toHaveCount(0);
  await expect(sparql(page)).toHaveValue(/\?p foaf:name \?n \./);
  // That button removed itself; the focus stays where it was.
  await expect(panel.getByRole("region", { name: "SPARQL" })).toBeFocused();
  await panel.getByRole("button", { name: "Undo" }).click();
  await expect(sparql(page)).toHaveValue(beyond);

  // An update is refused before it can touch the store.
  await sparql(page).fill("CLEAR ALL");
  await preview(page);
  await expect(panel.locator("[data-builder-preview]").getByRole("alert")).toContainText("Not run");
  await sparql(page).fill(`SELECT ?p { ?p a <${FOAF}Person> } ORDER BY ?p`);
  await expectRows(page, [`<${EX}ada>`, `<${EX}bob>`, `<${EX}cyd>`]);
});

test("a query from the Query tool opens on the canvas", async ({ page }) => {
  await runInQueryTool(page, `SELECT ?c { ?c a <${EX}Company> }`, "select");
  await openBuilder(page);
  // The Query tool saves its text shortly after it changes.
  await expect(async () => {
    await panelOf(page).getByRole("button", { name: "From Query" }).click();
    await expect(sparql(page)).toHaveValue(`SELECT ?c { ?c a <${EX}Company> }`, { timeout: 1000 });
  }).toPass();
  await expect(panelOf(page).locator('[data-canvas-node="?c"]')).toHaveAttribute("aria-label", /Company/);
  await expectRows(page, [`<${EX}acme>`]);
});

test("the draft belongs to its workspace and is there after a reload", async ({ page }) => {
  const panel = panelOf(page);
  await startWithPeople(page);
  await pick(panel, "Predicate", `${FOAF}name`).click();
  await panel.getByRole("group", { name: "Sort by" }).getByRole("button", { name: "?name" }).click();
  await panel.locator('[data-canvas-node="?name"]').focus();
  await page.keyboard.press("ArrowDown");
  const query = await sparql(page).inputValue();
  const place = await panel.locator('[data-canvas-node="?name"]').locator("xpath=..").getAttribute("transform");
  // Closing the tab saves at once.
  await page.locator('[data-close-tab="builder"]').click();
  await openBuilder(page);
  await expect(sparql(page)).toHaveValue(query);

  await page.locator("[data-workspace-trigger]").click();
  const popover = page.locator("[data-workspace-popover]");
  await popover.locator("[data-workspace-new]").click();
  await popover.locator("[data-workspace-create-input]").fill("Second");
  await popover.locator("[data-workspace-create-confirm]").click();
  await expect(page.locator("[data-workspace-active-name]")).toHaveText("Second");
  await expect(panel.locator("[data-builder-empty]")).toBeVisible();

  await page.locator("[data-workspace-trigger]").click();
  await popover.getByText("default workspace").click();
  await expect(sparql(page)).toHaveValue(query);

  await page.reload();
  await waitForEngineReady(page);
  await openBuilder(page);
  await expect(sparql(page)).toHaveValue(query);
  await expect(panel.locator('[data-canvas-node="?name"]').locator("xpath=..")).toHaveAttribute("transform", place!);
  await expectRows(page, [`<${EX}ada> "Ada"`, `<${EX}bob> "Bob"`, `<${EX}cyd> "Cyd"`]);
});

test("Undo keeps the focus when there is nothing left to undo", async ({ page }) => {
  await startWithPeople(page);
  const undo = panelOf(page).getByRole("button", { name: "Undo" });
  await undo.focus();
  await page.keyboard.press("Enter");
  await expect(panelOf(page).locator("[data-builder-empty]")).toBeVisible();
  await expect(undo).toHaveAttribute("aria-disabled", "true");
  await expect(undo).toBeFocused();
});

test("names typed in a form are read with the query's own prefixes", async ({ page }) => {
  const panel = panelOf(page);
  await sparql(page).fill("PREFIX ex: <http://corp.test/> PREFIX my: <http://my.test/> SELECT * { ?x ex:worksFor ?y }");
  await panel.locator("[data-canvas-link]").click();
  const filterList = panel.locator("[data-builder-link]").getByLabel(/^Predicate: filter the list/);
  await filterList.fill("ex:manages");
  await filterList.press("Enter");
  await expect(sparql(page)).toHaveValue(/PREFIX ex: <http:\/\/corp\.test\/>[^]*\?x ex:manages \?y \./);
  await filterList.fill("my:thing");
  await filterList.press("Enter");
  await expect(sparql(page)).toHaveValue(/PREFIX my: <http:\/\/my\.test\/>[^]*\?x my:thing \?y \./);
});

test("Enter in a picker takes the exact name typed, not a more frequent longer one", async ({ page }) => {
  await replaceStore(page, PREFIXES, `ex:a a ex:T ; ex:nameOf 1 ; ex:name 1 . ex:b a ex:T ; ex:nameOf 2 .`);
  await openBuilder(page);
  const panel = panelOf(page);
  await pick(panel, "Class", `${EX}T`).click();
  const filterList = panel.getByLabel(/^Predicate: filter the list/);
  await expect(pick(panel, "Predicate", `${EX}name`)).toBeVisible();
  await filterList.fill("ex:name");
  await filterList.press("Enter");
  await expect(sparql(page)).toHaveValue(/\?t ex:name \?name \./);
  // A partial word still takes the most frequent match.
  await filterList.fill("nam");
  await filterList.press("Enter");
  await expect(sparql(page)).toHaveValue(/\?t ex:nameOf \?nameOf \./);
});

test("a class that is not required says which part it is in", async ({ page }) => {
  const panel = panelOf(page);
  const node = panel.locator('[data-canvas-node="?x"]');
  await sparql(page).fill(`PREFIX ex: <${EX}> SELECT * { { ?x a ex:A } UNION { ?x a ex:B } }`);
  await expect(node).toHaveAttribute("aria-label", "?x, ex:A (Either/or 1, A), ex:B (Either/or 1, B)");
  await expect(node.locator("text")).toHaveText(["?x", "ex:A (Either/or 1, A)", "ex:B (Either/or 1, B)"]);
  await sparql(page).fill(`PREFIX ex: <${EX}> SELECT * { ?x a ex:A OPTIONAL { ?x a ex:B } }`);
  await expect(node).toHaveAttribute("aria-label", "?x, ex:A, ex:B (Optional 1)");
  await panel.locator('[data-builder-view="list"]').click();
  await expect(panel.locator('[data-list-item="node"]')).toHaveText("?xex:A · ex:B (Optional 1)");
});

test("every list that is cut says so", async ({ page }) => {
  const many = (n: number, one: (i: number) => string) => Array.from({ length: n }, (_, i) => one(i)).join("\n");
  await replaceStore(
    page,
    PREFIXES,
    `ex:a a ex:C0 ; ex:value ${Array.from({ length: 13 }, (_, i) => `"v"^^ex:t${i}`).join(", ")} .
     ex:b a ex:C0 ; ex:value "v" .
     ${many(200, (i) => `ex:a a ex:C${i + 1} ; ex:p${i} ex:a .`)}
     ex:Shape a sh:NodeShape ; sh:targetClass ex:C0 .
     ${many(501, (i) => `ex:Shape sh:property ex:s${i} . ex:s${i} sh:path ex:q${i} .`)}
     ${many(501, (i) => `GRAPH ex:g${i} { ex:a ex:p ex:a }`)}`,
  );
  await openBuilder(page);
  const panel = panelOf(page);
  const cut = "Only the 200 most frequent are listed.";
  await expect(panel.locator('[data-picker="Class"]')).toContainText(cut);
  await expect(panel.getByText("first 500 graphs listed")).toBeVisible();
  await pick(panel, "Class", `${EX}C0`).click();
  const predicates = panel.locator('[data-picker="Predicate"]');
  await expect(predicates).toContainText(cut);
  await expect(predicates).toContainText("(first 500 statements)");
  await pick(panel, "Predicate", `${EX}value`).click();
  await panel.locator('[data-canvas-node="?value"]').click();
  await expect(panel.locator("[data-value-types]")).toContainText(", and more");
});

test("shapes in the store add declared predicates, marked, with their real counts", async ({ page }) => {
  const panel = panelOf(page);
  await startWithPeople(page);
  const mail = pick(panel, "Predicate", `${FOAF}mbox`);
  await expect(mail).toContainText("shape: Mail address");
  await expect(mail.locator("[data-pick-count]")).toHaveText("0");
  await expect(pick(panel, "Predicate", `${FOAF}age`)).toContainText("shape: Age in years");
  await expect(pick(panel, "Predicate", `${FOAF}age`).locator("[data-pick-count]")).toHaveText("3");
});

test("an edit right before a switch or a reload is saved", async ({ page }) => {
  const query = `SELECT ?p { ?p a <${FOAF}Person> }`;
  await page.locator("[data-workspace-trigger]").click();
  const popover = page.locator("[data-workspace-popover]");
  await popover.locator("[data-workspace-new]").click();
  await popover.locator("[data-workspace-create-input]").fill("Second");
  await popover.locator("[data-workspace-create-confirm]").click();
  await expect(page.locator("[data-workspace-active-name]")).toHaveText("Second");
  await page.locator("[data-workspace-trigger]").click();
  // Typing and switching in one go, before the delayed save can run.
  await popover.getByText("default workspace").evaluate((target, text) => {
    const box = document.querySelector<HTMLTextAreaElement>("#builder-query")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, text);
    box.dispatchEvent(new Event("input", { bubbles: true }));
    (target as HTMLElement).click();
  }, query);
  await expect(page.locator("[data-workspace-active-name]")).toHaveText("default workspace");
  await page.locator("[data-workspace-trigger]").click();
  await popover.getByText("Second").click();
  await expect(sparql(page)).toHaveValue(query);

  await sparql(page).fill(`${query} LIMIT 1`);
  await page.reload();
  await waitForEngineReady(page);
  await openBuilder(page);
  await expect(sparql(page)).toHaveValue(`${query} LIMIT 1`);
});

test("a named graph is its own place to look", async ({ page }) => {
  const panel = panelOf(page);
  await panel.locator("[data-builder-graph]").selectOption(`${EX}archive`);
  await expect(pick(panel, "Class", `${FOAF}Person`).locator("[data-pick-count]")).toHaveText("1");
  await expect(panel.locator('[data-picker="Class"] [data-pick]')).toHaveCount(1);
  await startWithPeople(page);
  await pick(panel, "Predicate", `${FOAF}name`).click();
  await expect(sparql(page)).toHaveValue(/GRAPH ex:archive \{/);
  await expectRows(page, [`<${EX}old> "Olga"`]);
});
