// What a form shows around a value, over the real in-tab engine: RDF 1.2 annotations, computed
// values, labels, text direction, and the classes a new value can have.
import { ask, openForm, PREFIXES, runInEditor } from "../support/forms-journey.ts";
import { webTest as test, webExpect as expect } from "../support/index.ts";

const SEED = `${PREFIXES}
DELETE WHERE { ?s ?p ?o } ;
INSERT DATA {
  ex:StaffShape a sh:NodeShape ; sh:targetClass ex:Staff ;
    sh:property ex:nameShape , ex:initialShape , ex:salaryShape , ex:bossShape , ex:mottoShape , ex:petShape , ex:defaultShape .
  ex:nameShape sh:path ex:name ; sh:name "Name" ; sh:order 1 ; sh:maxCount 1 ;
    sh:datatype xsd:string ; dash:propertyRole dash:LabelRole .
  ex:initialShape sh:path ex:initial ; sh:name "Initial" ; sh:order 2 ;
    sh:values [ sh:select "SELECT (SUBSTR(?n, 1, 1) AS ?i) { $this <http://example.org/name> ?n }" ] .
  ex:salaryShape sh:path ex:salary ; sh:name "Salary" ; sh:order 3 ; sh:datatype xsd:integer ;
    sh:reifierShape ex:SourceShape .
  ex:bossShape sh:path ex:boss ; sh:name "Boss" ; sh:order 4 ; sh:maxCount 1 ; sh:nodeKind sh:IRI .
  ex:mottoShape sh:path ex:motto ; sh:name "Motto" ; sh:order 5 ; sh:maxCount 1 ;
    sh:datatype rdf:langString .
  ex:petShape sh:path ex:pet ; sh:name "Pet" ; sh:order 6 ; sh:class ex:Animal ; sh:node ex:PetShape .
  ex:defaultShape sh:path ex:def ; sh:name "Default" ; sh:order 7 ; sh:maxCount 1 ; sh:defaultValue "local" .
  ex:SourceShape a sh:NodeShape ; sh:property ex:sourceShape .
  ex:sourceShape sh:path ex:source ; sh:name "Source" ; sh:minCount 1 ; sh:maxCount 1 ;
    sh:message "Say where this comes from" .
  ex:PetShape a sh:NodeShape ; sh:property ex:petNameShape .
  ex:petNameShape sh:path ex:petName ; sh:name "Pet name" ; sh:maxCount 1 .
  ex:Animal dash:abstract true .
  ex:Cat rdfs:subClassOf ex:Animal ; rdfs:label "House cat" .
  ex:Otter rdfs:subClassOf ex:Animal .
  ex:nora a ex:Staff ; ex:name "Nora" ; ex:salary 100 ; ex:boss ex:zoe ; ex:motto "Onward"@en .
  _:claim rdf:reifies <<( ex:nora ex:salary 100 )>> ; ex:source "HR" .
  ex:zoe a ex:Staff ; ex:name "Zoe" .
}`;

test.beforeEach(async ({ page }) => {
  await runInEditor(page, SEED, "update");
});

test("annotations of a value are edited, added, checked and removed with it", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const salary = panel.locator('[data-form-field="Salary"]').first();
  const annotations = salary.locator("[data-form-annotation]");
  const sources = annotations.getByRole("textbox", { name: "Source" });
  await expect(sources).toHaveValue("HR");
  await sources.fill("payslip");

  await panel.getByRole("button", { name: "Annotate Salary value 1" }).click();
  await expect(annotations).toHaveCount(2);
  await expect(sources).toHaveCount(2);
  // The order of two unnamed annotations follows what they say, so find the empty one.
  const empty = annotations.filter({ hasText: "Say where this comes from" });
  await expect(empty.getByRole("textbox", { name: "Source" })).toHaveAttribute("aria-invalid", "true");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="blocked"]')).toContainText("new violations");
  await empty.getByRole("textbox", { name: "Source" }).fill("contract");
  await expect(panel.locator("[data-form-validation-summary]")).toHaveText("No validation problems.");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("3 added, 1 removed");
  await ask(page, `?a rdf:reifies <<( ex:nora ex:salary 100 )>> ; ex:source "payslip" .
    ?b rdf:reifies <<( ex:nora ex:salary 100 )>> ; ex:source "contract" .`, true);

  // A new salary keeps the annotations shown under it; an annotation can go alone.
  await openForm(page, "nora");
  await salary.getByRole("textbox", { name: "Salary" }).fill("120");
  await panel.getByRole("button", { name: "Remove annotation 1 of Salary value 1" }).click();
  await expect(annotations).toHaveCount(1);
  await expect(salary).toBeFocused();
  const left = await sources.inputValue();
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toBeVisible();
  await ask(page, `?r rdf:reifies <<( ex:nora ex:salary 120 )>> ; ex:source "${left}"
    FILTER NOT EXISTS { ?o ex:source ?s FILTER(?o != ?r) }`, true);

  await openForm(page, "nora");
  await panel.getByRole("button", { name: "Remove Salary value 1" }).click();
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("3 changed triples");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("0 added, 3 removed");
  await ask(page, "{ ?r rdf:reifies ?t } UNION { ?r ex:source ?s }", false);
});

test("labels and computed values follow an edit and are not part of it", async ({ page }) => {
  const panel = await openForm(page, "nora");
  await expect(panel.locator("[data-form-label]")).toHaveText("Nora");
  await expect(panel.locator('[data-form-field="Boss"] [data-value-label]')).toHaveText("Zoe");
  await expect(panel.locator('[data-form-field="Boss"] [data-add-annotation]')).toHaveCount(0);
  const initial = panel.locator('[data-form-field="Initial"]');
  await expect(initial.locator("[data-form-computed]")).toContainText("N");
  await expect(initial.locator("[data-field-editor]")).toHaveCount(0);

  await panel.getByRole("textbox", { name: "Name", exact: true }).fill("Eleonora");
  await expect(initial.locator("[data-form-computed] li")).toHaveText("E");
  await expect(panel.locator("[data-form-label]")).toHaveText("Eleonora");
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("2 changed triples");

  const defaultField = panel.locator('[data-form-field="Default"]');
  await defaultField.locator("[data-use-default]").click();
  await expect(defaultField).toBeFocused();
  await expect(defaultField.getByRole("textbox", { name: "Default", exact: true })).toHaveValue("local");
});

test("a text has a language and a base direction", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const motto = panel.getByRole("textbox", { name: "Motto", exact: true });
  const direction = panel.getByRole("combobox", { name: "Motto text direction" });
  await expect(direction).toHaveValue("");
  await direction.selectOption("rtl");
  await panel.getByRole("textbox", { name: "Motto language" }).fill("he");
  await expect(motto).toHaveAttribute("dir", "rtl");
  await expect(motto).toHaveAttribute("lang", "he");
  // The shape asks for rdf:langString, which text with a direction is not.
  await expect(motto).toHaveAttribute("aria-invalid", "true");
  await panel.locator("[data-form-guard]").uncheck();
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("1 added, 1 removed");
  await ask(page, 'ex:nora ex:motto "Onward"@he--rtl', true);
  await openForm(page, "nora");
  await expect(direction).toHaveValue("rtl");
});

test("a new value is an instance of a concrete class", async ({ page }) => {
  const panel = await openForm(page, "nora");
  const picker = panel.getByRole("combobox", { name: "Class of the new Pet" });
  await expect(picker.locator("option")).toHaveText(["House cat", "Otter"]);
  await picker.selectOption({ label: "Otter" });
  await panel.locator("[data-create-node]").click();
  await expect(panel.locator('[data-form-field="Pet"]')).toBeFocused();
  await panel.getByRole("textbox", { name: "Pet name" }).fill("Olli");
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("3 changed triples");

  // Taking it out again leaves nothing of it behind.
  await panel.getByRole("button", { name: "Remove Pet value 1" }).click();
  await expect(panel.locator('[data-form-field="Pet"]')).toBeFocused();
  await expect(panel.locator("[data-form-draft-state]")).toHaveText("No unsaved edits");
  await panel.locator("[data-create-node]").click();
  await panel.getByRole("textbox", { name: "Pet name" }).fill("Minka");
  await panel.locator("[data-form-commit]").click();
  await expect(panel.locator('[data-form-notice="done"]')).toContainText("3 added, 0 removed");
  await ask(page, 'ex:nora ex:pet [ a ex:Cat ; ex:petName "Minka" ]', true);
});
