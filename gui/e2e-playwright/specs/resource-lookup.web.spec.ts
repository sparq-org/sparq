// Finding a resource by its name outside the SPARQL editor: in a form field that links to another
// resource, and in the command palette. Both use the editor's completion index over the store.
//
// Determinism rules: NO waitForTimeout; web-first assertions only.
import type { Locator, Page } from "@playwright/test";
import { ask, EX, openForm, PREFIXES, runInEditor } from "../support/forms-journey.ts";
import { webTest as test, webExpect as expect } from "../support/index.ts";

// Only people can lead a project. A manager is a person by the class hierarchy.
const SEED = `${PREFIXES}
DELETE WHERE { ?s ?p ?o } ;
INSERT DATA {
  ex:ProjectShape a sh:NodeShape ; sh:targetClass ex:Project ;
    sh:property [ sh:path ex:lead ; sh:name "Lead" ; sh:order 1 ; sh:maxCount 1 ; sh:class ex:Person ] ,
      [ sh:path ex:about ; sh:name "About" ; sh:order 2 ; sh:maxCount 1 ; sh:nodeKind sh:IRI ] .
  ex:Manager rdfs:subClassOf ex:Person .
  ex:p1 a ex:Person ; rdfs:label "Alice Adams" .
  ex:p2 a ex:Manager ; rdfs:label "Alina Brown" .
  ex:p3 a ex:Person ; rdfs:label "Bob Clark" .
  ex:topic a ex:Topic ; rdfs:label "Alignment" .
  ex:hours a ex:Topic ; rdfs:label "Opening hours" .
  ex:apollo a ex:Project .
}`;

const choicesOf = (panel: Locator, field: string) => panel.getByRole("listbox", { name: `Resources for ${field}` });
const optionsOf = (panel: Locator, field: string) => choicesOf(panel, field).getByRole("option");

async function openPalette(page: Page): Promise<Locator> {
  await page.keyboard.press("ControlOrMeta+k");
  return page.getByRole("combobox", { name: /Search tools/ });
}

test.beforeEach(async ({ page }) => {
  await runInEditor(page, SEED, "update");
});

test("a link field offers the resources of its class by name", async ({ page }) => {
  const panel = await openForm(page, "apollo");
  const lead = panel.getByRole("combobox", { name: "Lead", exact: true });

  // The topic also starts with "Ali", and is no person.
  await lead.pressSequentially("ali");
  await expect(optionsOf(panel, "Lead")).toHaveText([/^Alice Adams/, /^Alina Brown/]);
  await expect(lead).toHaveAttribute("aria-expanded", "true");
  await expect(lead).not.toHaveAttribute("aria-activedescendant", /.+/);
  await expect(panel.getByRole("status").filter({ hasText: /^2 resources$/ })).toBeAttached();

  await lead.press("ArrowDown");
  await lead.press("ArrowDown");
  const active = await lead.getAttribute("aria-activedescendant");
  await expect(page.locator(`[id="${active}"]`)).toHaveText(/^Alina Brown/);
  await lead.press("Enter");
  await expect(lead).toHaveValue(`${EX}p2`);
  await expect(lead).toBeFocused();
  await expect(choicesOf(panel, "Lead")).toHaveCount(0);
  await expect(panel.locator("[data-form-validation-summary]")).toHaveText("No validation problems.");

  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("1 added");
  await ask(page, "ex:apollo ex:lead ex:p2", true);
});

test("arrow down lists every choice, and Escape closes the list", async ({ page }) => {
  const panel = await openForm(page, "apollo");
  const lead = panel.getByRole("combobox", { name: "Lead", exact: true });
  await lead.press("ArrowDown");
  await expect(optionsOf(panel, "Lead")).toHaveText([/^Alice Adams/, /^Alina Brown/, /^Bob Clark/]);
  await lead.press("Escape");
  await expect(choicesOf(panel, "Lead")).toHaveCount(0);
  await expect(lead).toHaveValue("");

  // From a finished value the others are offered as well.
  await lead.press("ArrowDown");
  await optionsOf(panel, "Lead").last().click();
  await expect(lead).toHaveValue(`${EX}p3`);
  await lead.press("ArrowDown");
  await expect(optionsOf(panel, "Lead")).toHaveCount(3);

  await lead.fill("nobody of this name");
  await expect(choicesOf(panel, "Lead")).toHaveCount(0);
  await lead.press("ArrowDown");
  await expect(panel.locator("[data-iri-choices]")).toContainText("No matching resource in this workspace.");
});

test("a link field without a class offers any resource, and takes an IRI that is new", async ({ page }) => {
  const panel = await openForm(page, "apollo");
  const about = panel.getByRole("combobox", { name: "About", exact: true });
  await about.pressSequentially("ali");
  await expect(optionsOf(panel, "About")).toHaveText([/^Alice Adams/, /^Alignment/, /^Alina Brown/]);
  // The form's last field is at the bottom of the window.
  await expect(optionsOf(panel, "About").last()).toBeInViewport({ ratio: 1 });

  await about.fill("https://new.example/topic");
  await expect(choicesOf(panel, "About")).toHaveCount(0);
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("1 added");
  await ask(page, "ex:apollo ex:about <https://new.example/topic>", true);
});

test("the command palette finds a resource by name and opens it in Browse", async ({ page }) => {
  const search = await openPalette(page);
  // One letter is too many.
  await search.fill("allina brown");
  const option = page.getByRole("option", { name: /Alina Brown/ });
  await expect(option).toContainText(`${EX}p2`);
  await search.press("Enter");
  const browse = page.locator('[data-tool-panel="browse"]');
  await expect(browse.getByRole("heading", { name: "Alina Brown" })).toBeVisible();
});

test("the palette's own commands stay first, and nothing is fetched for one letter", async ({ page }) => {
  const fetched: string[] = [];
  page.on("request", (request) => fetched.push(request.url()));
  const search = await openPalette(page);
  await search.fill("a");
  await expect(page.getByRole("option").first()).toBeVisible();
  await expect(page.getByRole("group", { name: "Resources" })).toHaveCount(0);
  expect(fetched.some((url) => url.includes("sparq_text_wasm"))).toBe(false);

  await search.fill("open");
  // Only a keyword of this command matches. The resource's name matches better, and still comes last.
  await expect(page.getByRole("option", { selected: true })).toContainText("Import data");
  await expect(page.getByRole("option").last()).toContainText("Opening hours");
});
