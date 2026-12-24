// (#2703) The Overview tool against the real in-tab engine: exact class, link and predicate
// counts for a hand-counted dataset, the graph choice, refresh on a store change, and the
// hand-offs to Browse and Query.
//
// Stable selectors: [data-tool-panel="overview"], [data-overview-view], [data-overview-summary],
// [data-bubble="<iri>"], [data-class-count="<iri>"], [data-link-from][data-link-to],
// [data-pair-predicate], [data-predicate], [data-predicate-end], [data-explore-scope].

import {
  replaceStore,
  runInQueryTool,
  webExpect as expect,
  webTest as test,
} from "../support/index.ts";
import { EX, EXPLORE_PREFIXES, EXPLORE_QUADS } from "../support/explore-data.ts";
import type { Page } from "@playwright/test";

const panelOf = (page: Page) => page.locator('[data-tool-panel="overview"]');

test.beforeEach(async ({ page }) => {
  await replaceStore(page, EXPLORE_PREFIXES, EXPLORE_QUADS);
  await page.locator('[data-tool="overview"]').click();
  await expect(panelOf(page).locator("[data-overview-summary]")).toHaveText(
    "8 typed resources in 5 classes",
  );
});

test("class hierarchy: exact counts in the table and the bubbles", async ({ page }) => {
  const panel = panelOf(page);
  for (const [name, count] of [["Dog", 2], ["Cat", 1], ["Animal", 1], ["Person", 2], ["City", 2]]) {
    await expect(panel.locator(`[data-class-count="${EX}${name}"]`)).toHaveText(String(count));
    await expect(panel.locator(`[data-bubble="${EX}${name}"]`)).toHaveAttribute(
      "aria-label",
      `ex:${name}, ${count} ${count === 1 ? "instance" : "instances"}`,
    );
  }
  // Dog is nested under Animal, and the nesting is said, not only indented.
  await expect(panel.getByRole("button", { name: "ex:Dog (level 2)", exact: true })).toBeVisible();
});

test("the bubbles are one tab stop, moved by arrow keys and chosen by Enter", async ({ page }) => {
  const panel = panelOf(page);
  await expect(panel.locator('[data-bubble][tabindex="0"]')).toHaveCount(1);
  await panel.locator('[data-bubble][tabindex="0"]').focus();
  const first = await panel.locator("[data-bubble]").first().getAttribute("data-bubble");
  const second = await panel.locator("[data-bubble]").nth(1).getAttribute("data-bubble");
  await expect(panel.locator(`[data-bubble="${first}"]`)).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(panel.locator(`[data-bubble="${second}"]`)).toBeFocused();
  await expect(panel.locator("[data-bubble-readout]")).toContainText(second!);
  await page.keyboard.press("Enter");
  await expect(panel.locator(`[data-bubble="${second}"]`)).toHaveAttribute("aria-pressed", "true");
  await expect(panel.locator("[data-class-detail]")).toContainText(second!);
});

test("a class drills down to its instances, Browse and Query", async ({ page }) => {
  const panel = panelOf(page);
  await panel.locator(`[data-class="${EX}Animal"]`).click();
  const detail = panel.locator("[data-class-detail]");
  await expect(detail.locator("[data-class-with-subclasses]")).toHaveText(", 4 with subclasses");
  await expect(detail.locator("[data-class-instances]")).toHaveText(`${EX}generic`);

  await panel.locator(`[data-class="${EX}Dog"]`).click();
  await expect(detail.locator("[data-class-instances] li")).toHaveText(["Fido", "Rex"]);
  await detail.locator("[data-open-browse]").click();
  const browse = page.locator('[data-tool-panel="browse"]');
  await expect(browse.locator("[data-browse-total]")).toHaveText("2 resources");
  await expect(browse.locator("[data-browse-filter]")).toHaveText("class ex:Dog");

  await page.locator('[data-tool="overview"]').click();
  await detail.locator("[data-open-query]").click();
  await expect(page.locator("#repl-query")).toHaveValue(new RegExp(`<${EX}Dog>`));
  // The query is only placed in the editor; running it gives the same two resources.
  await page.getByRole("button", { name: "Run query" }).click();
  await expect(page.locator('[data-result-view="table"] tbody tr')).toHaveCount(2);
});

test("class links: exact directed counts and the predicates behind a cell", async ({ page }) => {
  const panel = panelOf(page);
  await panel.locator('[data-overview-view="links"]').click();
  const cell = (from: string, to: string) =>
    panel.locator(`[data-link-from="${EX}${from}"][data-link-to="${EX}${to}"]`);
  await expect(cell("Person", "Dog")).toHaveText("2");
  await expect(cell("Person", "Cat")).toHaveText("1");
  await expect(cell("Person", "City")).toHaveText("1");
  await expect(cell("Dog", "Person")).toHaveAccessibleName("ex:Dog to ex:Person: 0 links");

  await cell("Person", "Dog").click();
  const predicate = panel.locator("[data-pair-predicates] li");
  await expect(predicate).toHaveCount(1);
  await expect(predicate).toContainText("ex:owns");
  await panel.locator(`[data-pair-predicate="${EX}owns"]`).click();
  const browse = page.locator('[data-tool-panel="browse"]');
  await expect(browse.locator("[data-browse-total]")).toHaveText("2 resources");
  await expect(browse.locator("[data-browse-results] [data-entity-link]")).toHaveText(["Ann", "Bea"]);
});

test("predicates: declared and observed domain and range", async ({ page }) => {
  const panel = panelOf(page);
  await panel.locator('[data-overview-view="predicates"]').click();
  await expect(panel.locator(`[data-predicate="${EX}owns"]`)).toContainText("3");
  await panel.locator(`[data-predicate="${EX}owns"]`).click();
  const detail = panel.locator(`[data-predicate-detail="${EX}owns"]`);
  const subjects = detail.locator('[data-predicate-end="Subjects"]');
  const values = detail.locator('[data-predicate-end="Values"]');
  await expect(subjects).toContainText("2 distinct");
  await expect(subjects).toContainText("Declared rdfs:domain: ex:Person");
  await expect(subjects.getByRole("listitem")).toHaveText(["ex:Person2"]);
  await expect(values).toContainText("3 distinct");
  await expect(values).toContainText("Declared rdfs:range: ex:Animal");
  await expect(values.getByRole("listitem")).toHaveText(["ex:Dog2", "ex:Cat1"]);
  await expect(values).toContainText("No literal values.");
});

test("the graph choice changes what is counted, and a repeat counts once", async ({ page }) => {
  const panel = panelOf(page);
  const dogs = panel.locator(`[data-class-count="${EX}Dog"]`);
  await panel.locator("[data-explore-scope]").selectOption("all");
  await expect(dogs).toHaveText("3");
  await panel.locator("[data-explore-scope]").selectOption(`named:${EX}shelter`);
  await expect(dogs).toHaveText("2");
  await expect(panel.locator("[data-overview-summary]")).toHaveText("2 typed resources in 1 class");
});

test("an update in another tool refreshes the counts without touching the last-run figures", async ({
  page,
}) => {
  const panel = panelOf(page);
  await runInQueryTool(page, `INSERT DATA { <${EX}new> a <${EX}Dog> }`, "update");
  await runInQueryTool(page, "SELECT * { ?s ?p ?o } LIMIT 3", "select");
  await page.locator('[data-tool="overview"]').click();
  await expect(panel.locator(`[data-class-count="${EX}Dog"]`)).toHaveText("3");
  // The status bar still reports the query the person ran, not the tool's own reads.
  await expect(page.getByText("3 rows", { exact: true })).toBeVisible();
});

test("data only in named graphs: says so and offers to count them", async ({ page }) => {
  await replaceStore(page, EXPLORE_PREFIXES, "GRAPH ex:g { ex:a a ex:Thing }");
  await page.locator('[data-tool="overview"]').click();
  const panel = panelOf(page);
  await expect(panel.locator("[data-explore-empty]")).toContainText("Default graph only");
  await panel.getByRole("button", { name: "Count all graphs instead" }).click();
  await expect(panel.locator(`[data-class-count="${EX}Thing"]`)).toHaveText("1");
});

test("with inference on, the counts are those of the closure the Query tool reads", async ({ page }) => {
  await page.locator('[data-tool="inference"]').click();
  await page.locator('[data-tab="inference"] [data-inference-mode="rdfs"]').click();
  await expect(
    page.locator('[data-tab="inference"] [data-inference-status="ready"]').first(),
  ).toBeVisible();
  await page.locator('[data-tool="overview"]').click();
  const panel = panelOf(page);
  // Every dog and cat is an animal now, and zed's graph is folded in: 2 + 1 dogs, tom, generic.
  await expect(panel.locator(`[data-class-count="${EX}Animal"]`)).toHaveText("5");
  await expect(panel.locator(`[data-class-count="${EX}Dog"]`)).toHaveText("3");
  await expect(panel.locator("[data-explore-scope]")).toBeDisabled();
});

test("a cut list of declared domains says so", async ({ page }) => {
  const domains = Array.from({ length: 51 }, (_, i) => `ex:p rdfs:domain ex:D${i} .`).join("\n");
  await replaceStore(page, EXPLORE_PREFIXES, `${domains} ex:a ex:p 1 .`);
  await page.locator('[data-tool="overview"]').click();
  const panel = panelOf(page);
  await panel.locator('[data-overview-view="predicates"]').click();
  await panel.locator(`[data-predicate="${EX}p"]`).click();
  await expect(panel.locator("[data-declared-truncated]")).toBeVisible();
});

test("a store above the size limit is read only after agreeing", async ({ page }) => {
  // 501 × 500 generated statements, just above the limit.
  const values = (name: string, n: number) =>
    `VALUES ?${name} { ${Array.from({ length: n }, (_, i) => i).join(" ")} }`;
  await runInQueryTool(
    page,
    `CLEAR ALL ; INSERT { ?s a <${EX}Many> } WHERE { ${values("a", 501)} ${values("b", 500)}
     BIND(IRI(CONCAT("${EX}", STR(?a), "-", STR(?b))) AS ?s) }`,
    "update",
  );
  await page.locator('[data-tool="overview"]').click();
  const panel = panelOf(page);
  await expect(panel.locator("[data-explore-large]")).toContainText("250,500 quads");
  await expect(panel.locator("[data-class-table]")).toHaveCount(0);
  await panel.getByRole("button", { name: "Read the store anyway" }).click();
  await expect(panel.locator(`[data-class-count="${EX}Many"]`)).toHaveText("250,500");
});
