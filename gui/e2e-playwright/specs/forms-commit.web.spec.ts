// Editing journeys over the real in-tab engine: validate, repair, commit, conflicts and working
// copies. The workspace is seeded with shapes and data by SPARQL UPDATE from the Query tab, and
// every write is checked by asking the store.
import type { Locator, Page } from "@playwright/test";
import { webTest as test, webExpect as expect, waitForEngineReady } from "../support/index.ts";

const EX = "http://example.org/";
const PREFIXES = `PREFIX ex: <${EX}> PREFIX sh: <http://www.w3.org/ns/shacl#>
PREFIX dash: <http://datashapes.org/dash#> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>`;

// ex:zoe violates the shape from the start; ex:nora is the resource under edit.
const SEED = `${PREFIXES}
DELETE WHERE { ?s ?p ?o } ;
INSERT DATA {
  ex:StaffShape a sh:NodeShape ; sh:targetClass ex:Staff ;
    sh:property ex:nameShape , ex:statusShape , ex:addressShape .
  ex:nameShape sh:path ex:name ; sh:name "Name" ; sh:order 1 ; sh:maxCount 1 ;
    sh:datatype xsd:string ; sh:minLength 2 ; sh:maxLength 8 ;
    sh:message "A name has 2 to 8 characters" .
  ex:statusShape sh:path ex:status ; sh:name "Status" ; sh:order 2 ; sh:maxCount 1 ;
    sh:datatype xsd:string ; sh:pattern "^(active|retired)$" ; sh:message "Unknown status" .
  ex:addressShape sh:path ex:address ; sh:name "Address" ; sh:order 3 ;
    sh:node ex:AddressShape ; dash:composite true .
  ex:AddressShape a sh:NodeShape ;
    sh:property ex:cityShape .
  ex:cityShape sh:path ex:city ; sh:name "City" ; sh:maxCount 1 ; sh:datatype xsd:string .
  sh:MaxLengthConstraintComponent dash:suggestionGenerator ex:Shorten .
  ex:Shorten a dash:SPARQLUpdateSuggestionGenerator ;
    sh:message "Shorten to {$maxLength} characters" ;
    sh:update "DELETE { $focusNode $predicate $value } INSERT { $focusNode $predicate ?short } WHERE { BIND(SUBSTR($value, 1, $maxLength) AS ?short) }" .
  ex:nora a ex:Staff ; ex:name "Nora" ; ex:status "active" ; ex:address _:home .
  _:home ex:city "Oslo" .
  ex:zoe a ex:Staff ; ex:name "Z" .
}`;

async function runInEditor(page: Page, text: string, kind: "ask" | "update"): Promise<Locator> {
  await page.locator('[data-tool="query"]').click();
  await page.locator("#repl-query").fill(text);
  await page.getByRole("button", { name: "Run query" }).click();
  const result = page.locator(`[data-result-kind="${kind}"]`);
  await expect(result).toBeVisible();
  return result;
}

async function ask(page: Page, pattern: string, expected: boolean): Promise<void> {
  const result = await runInEditor(page, `${PREFIXES} ASK { ${pattern} }`, "ask");
  await expect(result).toContainText(String(expected));
}

async function openForm(page: Page, focus: string): Promise<Locator> {
  await page.locator('[data-tool="forms"]').click();
  const panel = page.locator('[data-tool-panel="forms"]');
  await panel
    .locator("[data-form-focus-picker]")
    .selectOption(JSON.stringify(["iri", `${EX}${focus}`, null, null]));
  await expect(panel.locator("[data-form-focus]").first()).toHaveText(`${EX}${focus}`);
  return panel;
}

const nameOf = (panel: Locator) => panel.getByRole("textbox", { name: "Name", exact: true });

test.beforeEach(async ({ page }) => {
  await runInEditor(page, SEED, "update");
});

test("an edit is validated at its field, repaired from a preview, and committed", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const name = nameOf(panel);
  await expect(name).not.toHaveAttribute("aria-invalid", "true");

  await name.fill("Nora the Great");
  await expect(name).toHaveAttribute("aria-invalid", "true");
  const hints = page.locator(`[id="${await name.getAttribute("aria-describedby")}"]`);
  await expect(hints).toContainText("A name has 2 to 8 characters");
  await expect(panel.locator("[data-form-validation-summary]")).toHaveAttribute("aria-live", "polite");
  await expect(panel.locator("[data-form-validation-summary]")).toHaveText("1 validation problem: Name.");
  await expect(name).toBeFocused();

  const repair = hints.locator('[data-form-suggestion="sparql-update"]');
  await expect(repair).toHaveText("Shorten to 8 characters");
  await repair.click();
  const preview = hints.locator("[data-form-suggestion-preview]");
  await expect(preview.locator('[data-form-change="removed"]')).toContainText("Nora the Great");
  await expect(preview.locator('[data-form-change="added"]')).toContainText("Nora the");
  await expect(name).toHaveValue("Nora the Great");
  await preview.locator("[data-form-suggestion-apply]").click();
  await expect(name).toHaveValue("Nora the");
  // The button that was used is gone; focus stays at the field instead of the top of the page.
  await expect(name).toBeFocused();
  await expect(panel.locator("[data-form-validation-summary]")).toHaveText("No validation problems.");

  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("1 added, 1 removed");
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("No unsaved edits");
  await expect(panel.getByRole("group", { name: "Form editor" })).toBeFocused();
  await ask(page, 'ex:nora ex:name "Nora the" FILTER NOT EXISTS { ex:nora ex:name "Nora" }', true);
});

test("guard mode blocks only violations the edit adds, and can be turned off", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const status = panel.getByRole("textbox", { name: "Status" });
  await status.fill("gone");
  await expect(status).toHaveAttribute("aria-invalid", "true");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="blocked"]')).toBeVisible();
  const report = panel.locator("[data-form-guard-report]");
  await expect(report).toContainText("1 new violation");
  await expect(report).toContainText("Unknown status");
  await expect(report).toContainText("1 violation that the data already had does not block");
  await ask(page, 'ex:nora ex:status "active"', true);

  // ex:zoe's own violation does not stand in the way of a valid edit.
  await openForm(page, "nora");
  await status.fill("retired");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("Committed");

  // The second commit in a row is written for the store the first one left.
  await status.fill("gone");
  await panel.locator("[data-form-guard]").uncheck();
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("No unsaved edits");
  await ask(page, 'ex:nora ex:status "gone"', true);
});

test("an existing unnamed part is edited in place, a new one created, and a removed one deleted whole", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const cities = panel.getByRole("textbox", { name: "City" });
  await cities.fill("Bergen");
  await panel.locator('[data-form-field="Address"]').locator("[data-add-value]").first().click();
  await panel.locator("[data-create-node]").click();
  await cities.nth(1).fill("Paris");
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("4 changed triples");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("3 added, 1 removed");
  await ask(page, 'ex:nora ex:address [ ex:city "Bergen" ] , [ ex:city "Paris" ]', true);

  await openForm(page, "nora");
  await expect(cities).toHaveCount(2);
  await panel.getByRole("button", { name: "Remove Address value 1" }).click();
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("2 changed triples");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("0 added, 2 removed");
  await ask(page, "?a ex:city ?c . ?b ex:city ?d FILTER(?a != ?b)", false);
});

test("a value that is no RDF term is refused at its field", async ({ page }) => {
  await runInEditor(page, `${PREFIXES} INSERT DATA {
    ex:StaffShape sh:property ex:siteShape .
    ex:siteShape sh:path ex:site ; sh:name "Site" ; sh:nodeKind sh:IRI . }`, "update");
  const panel = await openForm(page, "nora");
  const site = panel.getByRole("textbox", { name: "Site" });
  await site.fill("no iri");
  await expect(site).toHaveAttribute("aria-invalid", "true");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="blocked"]')).toContainText("cannot be written");
  await expect(panel.locator("[data-form-refusals]")).toContainText("not an absolute IRI");
  await expect(site).toHaveValue("no iri");
});

test("a change of the data under an edit asks before it is built on", async ({ page }) => {
  const panel = await openForm(page, "nora");
  await nameOf(panel).fill("Nora K");
  // A change elsewhere does not disturb the draft.
  await runInEditor(page, `${PREFIXES} INSERT DATA { ex:kim a ex:Staff ; ex:name "Kim" }`, "update");
  await page.locator('[data-tool="forms"]').click();
  await expect(nameOf(panel)).toHaveValue("Nora K");
  await expect(panel.locator("[data-form-conflict]")).toHaveCount(0);

  await runInEditor(page, `${PREFIXES} DELETE DATA { ex:nora ex:status "active" } ;
    INSERT DATA { ex:nora ex:status "retired" }`, "update");
  await page.locator('[data-tool="forms"]').click();
  await expect(panel.locator("[data-form-conflict]")).toBeVisible();
  await expect(panel.locator("[data-form-commit]")).toBeDisabled();
  await panel.locator("[data-form-keep-edits]").click();
  await expect(panel.locator("[data-form-conflict]")).toHaveCount(0);
  await expect(nameOf(panel)).toHaveValue("Nora K");
  await expect(panel.getByRole("textbox", { name: "Status" })).toHaveValue("retired");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("1 added, 1 removed");
  await ask(page, 'ex:nora ex:name "Nora K" ; ex:status "retired"', true);

  // Nor are edits dropped when the whole resource is deleted elsewhere.
  await openForm(page, "nora");
  await nameOf(panel).fill("Nora L");
  await runInEditor(page, `${PREFIXES} DELETE WHERE { ex:nora ?p ?o }`, "update");
  await page.locator('[data-tool="forms"]').click();
  await expect(panel.locator("[data-form-conflict]")).toBeVisible();
  await expect(nameOf(panel)).toHaveValue("Nora L");
});

test("a working copy survives a reload, asserts nothing, and is applied or deleted", async ({ page }) => {
  let panel = await openForm(page, "nora");
  await nameOf(panel).fill("Eleonora");
  await panel.locator("[data-form-save-copy]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("Saved as a working copy");
  await expect(panel.locator("[data-form-working-copy]")).toBeVisible();
  await ask(page, '{ ?s ex:name "Eleonora" } UNION { GRAPH ?g { ?s ex:name "Eleonora" } }', false);
  await ask(page, 'ex:nora ex:name "Nora"', true);

  await page.reload();
  await waitForEngineReady(page, { timeout: 90_000 });
  panel = await openForm(page, "nora");
  await expect(nameOf(panel)).toHaveValue("Nora");
  // The copy's own bookkeeping nodes are not offered as resources to edit.
  await expect(panel.locator("[data-form-focus-picker] option", { hasText: "added-0" })).toHaveCount(0);
  await panel.locator("[data-form-open-copy]").click();
  await expect(nameOf(panel)).toHaveValue("Eleonora");
  await panel.locator("[data-form-diff] summary").click();
  await expect(panel.locator('[data-form-diff] [data-form-change="added"]')).toContainText("Eleonora");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("Committed");
  await expect(panel.locator("[data-form-copies]")).toHaveCount(0);
  await ask(page, 'ex:nora ex:name "Eleonora" FILTER NOT EXISTS { GRAPH ?g { ?s ?p ?o } }', true);

  await openForm(page, "nora");
  await nameOf(panel).fill("Norah");
  await panel.locator("[data-form-save-copy]").click();
  await panel.locator("[data-form-delete-copy]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("deleted");
  await expect(nameOf(panel)).toHaveValue("Eleonora");
  await ask(page, "GRAPH ?g { ?s ?p ?o }", false);
});

test("leaving an edited form asks first", async ({ page }) => {
  const panel = await openForm(page, "nora");
  await nameOf(panel).fill("Nora K");
  const picker = panel.locator("[data-form-focus-picker]");
  const zoe = JSON.stringify(["iri", `${EX}zoe`, null, null]);
  await picker.selectOption(zoe);
  await expect(panel.locator("[data-form-leave]")).toBeVisible();
  await panel.locator("[data-form-leave-stay]").click();
  await expect(nameOf(panel)).toHaveValue("Nora K");
  await picker.selectOption(zoe);
  await panel.locator("[data-form-leave-discard]").click();
  await expect(nameOf(panel)).toHaveValue("Z");
  await expect(nameOf(panel)).toHaveAttribute("aria-invalid", "true");
});
