// [GPT-5.6] sq-lsp7k.1.2 — contract/dispatch tests against F1 golden JSON.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { languageTag, parseFormDescription, termKey, type FormDescription, type FormField } from "./form-description.js";
import { creationKind, dashName, dateTimeLexical, editorKind, emptyTermFor, normalizeBooleanLexical, viewerKind, widgetOptions, withDirection, withLanguage } from "./form-render-model.js";
async function golden(name: string): Promise<FormDescription> {
  const url = new URL(`../../../../crates/sparq-forms/tests/fixtures/${name}.golden.json`, import.meta.url);
  return parseFormDescription(await readFile(url, "utf8"));
}
const fields = (form: FormDescription) => form.groups.flatMap((group) => group.fields);

test("consumes F1 JSON without re-deriving layout", async () => {
  const form = await golden("person_groups");
  assert.equal(form.focus.value, "http://example.org/eve");
  assert.deepEqual(form.groups.map((g) => [g.kind, g.label, g.order]), [["declared", "Identity", 0], ["declared", "Employment", 1], ["other", "Other properties", undefined]]);
  assert.deepEqual(fields(form).slice(0, 5).map((f) => f.label), ["Full name", "Biography", "Motto", "Active", "Hire date"]);
});
test("core editors dispatch only from selected DASH IRIs", async () => {
  const person = fields(await golden("person_groups")); const order = fields(await golden("enum_nested"));
  const kind = (list: FormField[], label: string) => editorKind(list.find((f) => f.label === label)?.widget.editor);
  assert.deepEqual([kind(person, "Full name"), kind(person, "Biography"), kind(person, "Motto"), kind(person, "Active"), kind(person, "Hire date")], ["text", "textarea", "lang-text", "boolean", "date"]);
  assert.deepEqual([kind(order, "Status"), kind(order, "Customer"), kind(order, "Shipping address")], ["enum", "iri-ref", "nested"]);
  const misleading: FormField = { path: "<urn:b>", label: "No rescore", multi: false, editable: true, widget: { editor: "http://datashapes.org/dash#TextFieldEditor" }, values: [], constraints: { datatype: ["http://www.w3.org/2001/XMLSchema#boolean"] } };
  assert.equal(editorKind(misleading.widget.editor), "text");
});
test("retains nested descriptions and widget alternatives", async () => {
  const order = await golden("enum_nested"); const shipping = fields(order).find((f) => f.label === "Shipping address"); assert.ok(shipping);
  assert.deepEqual(shipping.values[0]?.nested?.groups[0]?.fields.map((f) => f.label), ["Street", "City"]);
  const name = fields(await golden("person_groups")).find((f) => f.label === "Full name"); assert.ok(name);
  assert.deepEqual(widgetOptions(name, "edit").map(dashName), ["TextFieldEditor", "TextAreaEditor"]);
  assert.deepEqual(widgetOptions(name, "view").map(dashName), ["LiteralViewer", "HyperlinkViewer", "ValueTableViewer"]);
});
test("viewer and empty-term fallbacks cover the F2 core", () => {
  assert.deepEqual([viewerKind("http://datashapes.org/dash#LabelViewer"), viewerKind("http://datashapes.org/dash#HyperlinkViewer"), viewerKind("http://datashapes.org/dash#ValueTableViewer"), viewerKind("urn:custom")], ["label", "hyperlink", "value-table", "term"]);
  const base: FormField = { path: "<urn:v>", label: "Value", multi: true, editable: true, widget: {}, values: [], constraints: {} };
  assert.equal(emptyTermFor(base, "http://datashapes.org/dash#URIEditor").kind, "iri");
  assert.equal(emptyTermFor(base, "http://datashapes.org/dash#DateTimePickerEditor").datatype, "http://www.w3.org/2001/XMLSchema#dateTime");
  assert.equal(emptyTermFor(base, "http://datashapes.org/dash#BlankNodeEditor").kind, "bnode");
  assert.notEqual(termKey({ kind: "literal", value: "x", language: "en" }), termKey({ kind: "literal", value: "x", language: "no" }));
});
test("normalizes every valid xsd:boolean lexical form for the select control", () => {
  assert.equal(normalizeBooleanLexical("true"), "true");
  assert.equal(normalizeBooleanLexical("1"), "true");
  assert.equal(normalizeBooleanLexical("false"), "false");
  assert.equal(normalizeBooleanLexical("0"), "false");
  assert.equal(normalizeBooleanLexical("TRUE"), "");
});
test("rejects malformed roots early", () => {
  assert.throws(() => parseFormDescription('{"mode":"edit","groups":[],"shapes":[]}'), /focus/);
  assert.throws(() => parseFormDescription('{"focus":{"kind":"iri","value":"urn:x"},"mode":"preview","groups":[],"shapes":[]}'), /mode/);
});
test("rejects malformed shapes, widgets, values and nested fields before React sees them", async () => {
  const base = await golden("enum_nested");
  const malformedShape = structuredClone(base) as unknown as Record<string, unknown>;
  (malformedShape.shapes as Record<string, unknown>[])[0] = { via: "target-class" };
  assert.throws(() => parseFormDescription(JSON.stringify(malformedShape)), /shapes\[0\]\.shape/);

  const malformedWidget = structuredClone(base);
  (malformedWidget.groups[0].fields[0].widget as unknown as Record<string, unknown>).editor_alternatives = "TextFieldEditor";
  assert.throws(() => parseFormDescription(JSON.stringify(malformedWidget)), /editor_alternatives/);

  const malformedValue = structuredClone(base);
  (malformedValue.groups[0].fields[0].values as unknown[]) = [{}];
  assert.throws(() => parseFormDescription(JSON.stringify(malformedValue)), /values\[0\]\.term/);

  const malformedNested = structuredClone(base);
  const nested = malformedNested.groups[0].fields.find((field) => field.label === "Shipping address")?.values[0]?.nested;
  assert.ok(nested);
  (nested.groups[0].fields[0] as unknown as Record<string, unknown>).multi = "yes";
  assert.throws(() => parseFormDescription(JSON.stringify(malformedNested)), /nested.*multi/);
});

test("the annotated golden form keeps the reifiers, label, computation and class choices", async () => {
  const annotated = await golden("annotated");
  const at = (name: string) => fields(annotated).find((field) => field.label === name)!;
  assert.equal(annotated.label, "Nora");
  assert.equal(at("Salary").values[0].annotations?.length, 3);
  assert.equal(at("Motto").values[0].term.direction, "ltr");
  assert.equal(at("Initial").computed?.values[0].term.value, "N");
  assert.equal(at("Pet").instantiable?.classes[0].label, "House cat");
  assert.equal(editorKind(at("Pet").widget.editor), "iri-ref");
});

test("class creation respects the node kinds on link and nested editors", async () => {
  const pet = fields(await golden("annotated")).find((field) => field.label === "Pet")!;
  const withKind = (kind: string) => ({
    ...pet, constraints: { ...pet.constraints, node_kind: ["http://www.w3.org/ns/shacl#" + kind] },
  });
  for (const editor of ["iri-ref", "nested"] as const) {
    assert.equal(creationKind(pet, editor), "bnode");
    assert.equal(creationKind(withKind("BlankNodeOrIRI"), editor), "bnode");
    assert.equal(creationKind(withKind("IRI"), editor), "iri");
    assert.equal(creationKind(withKind("Literal"), editor), undefined);
    assert.equal(creationKind({ ...pet, editable: false }, editor), undefined);
    assert.equal(creationKind({ ...pet, inverse: true }, editor), undefined);
  }
  assert.equal(creationKind({ ...pet, instantiable: undefined }, "iri-ref"), undefined);
  assert.equal(creationKind(pet, "text"), undefined);
  assert.equal(emptyTermFor(withKind("BlankNode")).kind, "bnode");
  assert.equal(emptyTermFor(withKind("BlankNodeOrIRI")).kind, "iri");
});

test("custom widget IRIs with DASH local names keep the fallback", () => {
  assert.equal(editorKind("https://example.org/DatePickerEditor"), "text");
});

test("a foreign viewer with a DASH local name uses the term fallback", () => {
  assert.equal(viewerKind("urn:other#LabelViewer"), "term");
});

test("form choices use RDF literal identity", () => {
  const x = { kind: "literal" as const, value: "x" };
  assert.equal(termKey(x), termKey({ ...x, datatype: "http://www.w3.org/2001/XMLSchema#string" }));
});

test("language tag case and base direction in form choices", () => {
  const x = { kind: "literal" as const, value: "x" };
  assert.equal(termKey({ ...x, language: "EN" }), termKey({ ...x, language: "en" }));
  assert.notEqual(termKey({ ...x, language: "en", direction: "rtl" }), termKey({ ...x, language: "en" }));
});

test("a text flag cannot mark the form incomplete", async () => {
  const form = await golden("person_groups");
  Object.assign(form, { sub_forms_cut: "false" });
  assert.throws(() => parseFormDescription(JSON.stringify(form)), /sub_forms_cut/);
});

test("a text placeholder flag cannot hide a value", async () => {
  const form = await golden("person_groups");
  const field = fields(form)[0];
  Object.assign(field.values[0], { placeholder: "false" });
  assert.throws(() => parseFormDescription(JSON.stringify(form)), /placeholder/);
});

test("form counts must be whole numbers, zero or more", async () => {
  const form = await golden("person_groups");
  const field = fields(form)[0];
  const parse = () => parseFormDescription(JSON.stringify(form));
  for (const min_count of [-1, 1.5]) {
    field.constraints.min_count = min_count;
    assert.throws(parse, /min_count/);
  }
});

test("language and direction edits preserve the value and change the datatype together", async () => {
  const field = fields(await golden("person_groups"))[0];
  const x = { kind: "literal" as const, value: "hello" };
  const lang = withLanguage(x, "en", field);
  assert.equal(lang.datatype, "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString");
  const rtl = withDirection(lang, "rtl");
  assert.equal(rtl.datatype, "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString");
  assert.equal(languageTag(withLanguage(rtl, "ar", field)), "@ar--rtl");
  assert.deepEqual(withDirection(rtl, undefined), lang);
  assert.deepEqual(withLanguage(rtl, "", field), x);
});

test("editing a minute preserves fractional seconds and the original time zone", () => {
  const previous = "2025-12-30T10:15:07.010-03:30";
  assert.equal(dateTimeLexical("2025-12-31T10:30", previous), "2025-12-31T10:30:07.010-03:30");
  assert.equal(dateTimeLexical("2025-12-31T10:30", ""), "2025-12-31T10:30:00");
  assert.equal(dateTimeLexical("", previous), "");
});

test("separate allowed IRI and blank node kinds still offer the IRI input", async () => {
  const pet = fields(await golden("annotated")).find((field) => field.label === "Pet")!;
  pet.constraints.node_kind = ["http://www.w3.org/ns/shacl#BlankNode", "http://www.w3.org/ns/shacl#IRI"];
  assert.equal(emptyTermFor(pet).kind, "iri");
  assert.equal(creationKind(pet, "iri-ref"), "bnode");
});

test("a resource cannot carry literal language or datatype metadata", async () => {
  const form = await golden("person_groups");
  for (const extra of [{ language: "en" }, { datatype: "urn:dt" }]) {
    const focus = { ...form.focus, ...extra };
    assert.throws(() => parseFormDescription(JSON.stringify({ ...form, focus })), /focus/);
  }
});

test("the language and direction imply the corresponding RDF datatype", () => {
  const text = { kind: "literal" as const, value: "hi", language: "en" };
  const rdf = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
  assert.equal(termKey(text), termKey({ ...text, datatype: rdf + "langString" }));
  const rtl = { ...text, direction: "rtl" as const };
  assert.equal(termKey(rtl), termKey({ ...rtl, datatype: rdf + "dirLangString" }));
});
