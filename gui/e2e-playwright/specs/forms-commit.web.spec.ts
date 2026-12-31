// Editing journeys over the real in-tab engine: validate, repair, commit, conflicts and working
// copies. The workspace is seeded with shapes and data by SPARQL UPDATE from the Query tab, and
// every write is checked by asking the store.
import type { Locator, Page } from "@playwright/test";
import { ask, EX, openForm, PREFIXES, runInEditor } from "../support/forms-journey.ts";
import { webTest as test, webExpect as expect, waitForEngineReady } from "../support/index.ts";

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

test("fields that share a path show the same values while one of them is edited", async ({ page }) => {
  await runInEditor(page, `${PREFIXES} INSERT DATA {
    ex:StaffShape sh:property ex:alsoNameShape .
    ex:alsoNameShape sh:path ex:name ; sh:name "Also called" ; sh:order 9 . }`, "update");
  const panel = await openForm(page, "nora");
  const name = nameOf(panel);
  const also = panel.getByRole("textbox", { name: "Also called", exact: true });
  await expect(also).toHaveValue("Nora");

  await name.fill("Nori");
  await expect(also).toHaveValue("Nori");
  await expect(name).toBeFocused();
  await also.fill("Nele");
  await expect(name).toHaveValue("Nele");
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("2 changed triples");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("1 added, 1 removed");
  await ask(page, 'ex:nora ex:name "Nele" FILTER NOT EXISTS { ex:nora ex:name ?other FILTER(?other != "Nele") }', true);
});

test("a value that is no RDF term is refused at its field", async ({ page }) => {
  await runInEditor(page, `${PREFIXES} INSERT DATA {
    ex:StaffShape sh:property ex:siteShape .
    ex:siteShape sh:path ex:site ; sh:name "Site" ; sh:nodeKind sh:IRI . }`, "update");
  const panel = await openForm(page, "nora");
  const site = panel.getByRole("combobox", { name: "Site" });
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
  await checkNothingLeft(panel, "Nora L");
});

async function checkNothingLeft(panel: Locator, name: string) {
  const question = panel.locator("[data-form-conflict]");
  await question.locator("[data-form-keep-edits]").press("Enter");
  await expect(question.getByRole("list")).toContainText('Name "' + name + '"');
  await expect(question).toContainText("Nothing can be carried over");
  await expect(nameOf(panel)).toHaveValue(name);
  await expect(question.getByRole("button")).toHaveCount(1);
  const discard = question.getByRole("button", { name: "Discard my edits" });
  await expect(discard).toBeFocused();
  await discard.press("Enter");
  await expect(question).toHaveCount(0);
}

test("losing the class leaves the typed value available to copy", async ({ page }) => {
  const panel = await openForm(page, "nora");
  await nameOf(panel).fill("Nora K");
  await runInEditor(page, `${PREFIXES} DELETE DATA { ex:nora a ex:Staff }`, "update");
  await page.locator('[data-tool="forms"]').click();
  await checkNothingLeft(panel, "Nora K");
  await ask(page, 'ex:nora ex:name "Nora"', true);
});

test("a replaced part leaves its city behind only after confirmation", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const city = panel.getByRole("textbox", { name: "City" });
  await city.fill("Leeds");
  await nameOf(panel).fill("Nora K");
  await runInEditor(page, `${PREFIXES} DELETE WHERE { ex:nora ex:address ?a } ;
    INSERT DATA { ex:nora ex:address ex:new . ex:new ex:city "Paris" }`, "update");
  await page.locator('[data-tool="forms"]').click();
  const question = panel.locator("[data-form-conflict]");
  const carry = question.locator("[data-form-keep-edits]");
  await carry.press("Enter");
  await expect(question.getByRole("list")).toContainText('City "Leeds"');
  await expect(question).toHaveAttribute("role", "alert");
  await expect(city).toHaveValue("Leeds");
  await expect(carry).toHaveText("Carry over the rest");
  await expect(carry).toBeFocused();
  await carry.press("Enter");
  await expect(question).toHaveCount(0);
  await expect(city).toHaveValue("Paris");
  await expect(nameOf(panel)).toHaveValue("Nora K");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toBeVisible();
  await ask(page, 'ex:nora ex:name "Nora K" ; ex:address [ ex:city "Paris" ]', true);
  await ask(page, '?a ex:city "Leeds"', false);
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

// Delay just the review IPC call so the pending state lasts until the test releases it.
async function holdReview(page: Page) {
  await page.evaluate(() => {
    const host = window as Window & { __TAURI__?: unknown };
    host.__TAURI__ = { core: { invoke: (command: string) => {
      if (command !== "review_form") throw new Error("Unexpected command " + command);
      return new Promise((_, reject) => {
        window.addEventListener("fail-review", () => {
          delete host.__TAURI__;
          reject(new Error("Review interrupted"));
        }, { once: true });
        document.body.dataset.reviewPending = "true";
      });
    } } };
  });
  return async () => {
    await expect(page.locator("body")).toHaveAttribute("data-review-pending", "true");
    await page.evaluate(() => window.dispatchEvent(new Event("fail-review")));
    await expect(page.locator("[data-form-notice]")).toContainText("Review interrupted");
  };
}

test("reapplying edits locks the fields and draft actions until review returns", async ({ page }) => {
  const panel = await openForm(page, "nora");
  await nameOf(panel).fill("Nora K");
  await runInEditor(page, `${PREFIXES} DELETE DATA { ex:nora ex:status "active" }`, "update");
  await page.locator('[data-tool="forms"]').click();
  const keep = panel.locator("[data-form-keep-edits]");
  await expect(keep).toBeVisible();
  const fail = await holdReview(page);
  await keep.click();
  await expect(nameOf(panel)).toBeDisabled();
  await expect(keep).toBeDisabled();
  await expect(panel.getByRole("button", { name: "Discard my edits" })).toBeDisabled();
  await fail();
  await expect(keep).toBeEnabled();
  await expect(nameOf(panel)).toBeEnabled();
  await keep.click();
  await expect(keep).toHaveCount(0);
  await expect(nameOf(panel)).toBeEnabled();
  await expect(nameOf(panel)).toHaveValue("Nora K");
  await expect(panel.locator("[data-form-discard]")).toBeEnabled();
});

test("a repair from an earlier value cannot be applied during review", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const name = nameOf(panel);
  await name.fill("Nora the Great");
  const repair = panel.locator('[data-form-suggestion="sparql-update"]');
  await repair.click();
  const apply = panel.locator("[data-form-suggestion-apply]");
  const fail = await holdReview(page);
  await name.fill("Nora the Greater");
  await expect(apply).toHaveAttribute("aria-disabled", "true");
  await apply.focus();
  await apply.press("Enter");
  await expect(apply).toBeFocused();
  await fail();
  await expect(apply).toBeDisabled();
  await expect(name).toHaveValue("Nora the Greater");
  await name.fill("Nora the Greatest");
  await expect(apply).toHaveCount(0);
  await repair.click();
  await expect(apply).toBeEnabled();
  await expect(panel.locator('[data-form-suggestion-preview] [data-form-change="removed"]')).toContainText("Nora the Greatest");
});

test("closing a dirty Forms tab asks before discarding by every route", async ({ page }) => {
  const panel = await openForm(page, "nora");
  await nameOf(panel).fill("Nora K");
  const tab = page.getByRole("tab", { name: /Forms/ });
  for (const close of [
    () => tab.press("Delete"),
    async () => {
      await page.locator('[data-tool="query"]').click();
      await tab.hover();
      await page.locator('[data-close-tab="forms"]').click();
    },
    async () => {
      await page.keyboard.press("Control+k");
      await page.getByRole("dialog").getByRole("combobox").fill("Close the active tab");
      await page.keyboard.press("Enter");
    },
  ]) {
    await close();
    await expect(panel.locator("[data-form-leave]")).toContainText("This form has unsaved edits.");
    await panel.getByRole("button", { name: "Keep editing" }).click();
    await expect(nameOf(panel)).toHaveValue("Nora K");
  }
  await tab.press("Delete");
  await panel.getByRole("button", { name: "Discard edits and continue" }).click();
  await expect(tab).toHaveCount(0);
  await expect(nameOf(await openForm(page, "nora"))).toHaveValue("Nora");
});
