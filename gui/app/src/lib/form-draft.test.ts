import { test } from "node:test";
import assert from "node:assert/strict";

import {
  composeChanges,
  formLeaveDecision,
  hintsForValue,
  hintsOf,
  isDirty,
  latestOnly,
  mirrorEdit,
  needsRederive,
  newAnnotation,
  NO_CHANGES,
  sameValues,
  submittable,
  validationSummary,
  withTerm,
  withValidation,
} from "./form-draft.js";
import type {
  FormDescription, FormField, FormValue, TermRef, TripleRef, ValidationHint,
} from "./form-description.js";
import { languageTag, parseFormDescription, termKey } from "./form-description.js";
import { dateTimeLexical, isWritable, withDirection, withLanguage } from "./form-render-model.js";

const iri = (value: string): TermRef => ({ kind: "iri", value });
const text = (value: string): TermRef => ({ kind: "literal", value });

test("a Forms hand-off only replaces a dirty draft after asking", () => {
  const current = form("urn:alice").focus;
  assert.equal(formLeaveDecision(true, current, "urn:alice"), "stay");
  assert.equal(formLeaveDecision(false, current, "urn:alice"), "stay");
  assert.equal(formLeaveDecision(true, current, "urn:bob"), "ask");
  assert.equal(formLeaveDecision(false, current, "urn:bob"), "open");
  assert.equal(formLeaveDecision(true, { kind: "bnode", value: "alice" }, "urn:alice"), "ask");
  // A mode or shape switch still needs consent, even on the same resource.
  assert.equal(formLeaveDecision(true, current), "ask");
});

function field(path: string, values: FormValue[], extra: Partial<FormField> = {}): FormField {
  return {
    path, label: path, multi: true, editable: true, widget: {}, values, constraints: {}, ...extra,
  };
}

function form(focus: string, ...fields: FormField[]): FormDescription {
  return {
    focus: iri(focus), mode: "edit", shapes: [], groups: [{ kind: "default", fields }],
  };
}

function hint(value?: TermRef, severity = "Violation"): ValidationHint {
  return {
    source_component: "urn:c", message: "bad", severity: `http://www.w3.org/ns/shacl#${severity}`,
    ...(value ? { value } : {}),
  };
}

const triple = (object: string): TripleRef =>
  ({ subject: iri("urn:s"), predicate: "urn:p", object: text(object) });

test("a cleared control means no value, and is never sent", () => {
  const cleared = withTerm({ term: text("Alice") }, text(""));
  assert.equal(cleared.placeholder, true);
  const typed = withTerm(cleared, text("Al"));
  assert.equal("placeholder" in typed, false);

  const address = form("urn:home", field("<urn:city>", [cleared]));
  const draft = form("urn:a", field("<urn:p>", [cleared, typed]),
    field("<urn:q>", [{ term: iri("urn:home"), nested: address }]));
  const sent = submittable(draft).groups[0].fields;
  assert.deepEqual(sent[0].values, [{ term: text("Al") }]);
  assert.deepEqual(sent[1].values[0].nested?.groups[0].fields[0].values, []);
});

test("a nested form does not survive the node it describes", () => {
  const value = { term: iri("urn:home"), nested: form("urn:home") };
  assert.ok(withTerm(value, iri("urn:home")).nested);
  assert.equal(withTerm(value, iri("urn:other")).nested, undefined);
});

/** `form` after its field `index` got other values, as the renderer makes an edit. */
function edit(form: FormDescription, index: number, change: (values: FormValue[]) => FormValue[]) {
  const fields = form.groups[0].fields.map((field, at) =>
    (at === index ? { ...field, values: change(field.values) } : field));
  return { ...form, groups: [{ ...form.groups[0], fields }] };
}
const valuesOf = (form: FormDescription) => form.groups[0].fields.map((field) =>
  field.values.map((value) => (value.placeholder ? null : value.term.value)));

test("an edit shows in every field with the same path", () => {
  const shapes = { property_shape: iri("urn:other") };
  let draft = form("urn:a",
    field("<urn:p>", [{ term: text("one") }, { term: text("two") }]),
    field("<urn:p>", [{ term: text("two") }, { term: text("one") }], shapes),
    field("<urn:p>", [{ term: text("one") }], { editable: false }),
    field("<urn:q>", [{ term: text("one") }]));
  const make = (index: number, change: (values: FormValue[]) => FormValue[]) => {
    const next = edit(draft, index, change);
    draft = mirrorEdit(draft, next);
    return valuesOf(draft);
  };
  const type = (row: number, value: string) => (values: FormValue[]) =>
    values.map((old, at) => (at === row ? withTerm(old, text(value)) : old));
  const untouched = [["one"], ["one"]];

  assert.deepEqual(make(0, type(0, "uno")), [["uno", "two"], ["two", "uno"], ...untouched]);
  // An edit in the other field replaces the value instead of adding a second one.
  assert.deepEqual(make(1, type(1, "eins")), [["eins", "two"], ["two", "eins"], ...untouched]);
  // While a control is empty, its place in the other field is kept.
  assert.deepEqual(make(0, type(1, "")), [["eins", null], [null, "eins"], ...untouched]);
  assert.deepEqual(make(0, type(1, "zwei")), [["eins", "zwei"], ["zwei", "eins"], ...untouched]);
  // Two rows can hold the same text for a moment.
  assert.deepEqual(make(0, type(1, "eins")), [["eins", "eins"], ["eins", "eins"], ...untouched]);
  assert.deepEqual(make(0, type(1, "drei")).slice(0, 2).map((row) => [...row].sort()),
    [["drei", "eins"], ["drei", "eins"]]);

  // An added row is in the other field once it has a value.
  const empty = { term: text(""), placeholder: true };
  assert.deepEqual(make(0, (values) => [...values, empty])[1].length, 2);
  assert.deepEqual(make(0, type(2, "vier"))[1].includes("vier"), true);
  assert.deepEqual(make(0, (values) => values.slice(2)).slice(0, 2), [["vier"], ["vier"]]);
  assert.deepEqual(make(1, () => []).slice(0, 2), [[], []]);

  // On its way to another text, a new row can hold what an older row has.
  assert.deepEqual(make(0, () => [{ term: text("a") }, empty]).slice(0, 2), [["a", null], ["a"]]);
  assert.deepEqual(make(0, type(1, "a")).slice(0, 2), [["a", "a"], ["a", "a"]]);
  assert.deepEqual(make(0, type(1, "ab")).slice(0, 2), [["a", "ab"], ["a", "ab"]]);
  assert.deepEqual(make(1, (values) => values.slice(1)).slice(0, 2), [["ab"], ["ab"]]);
});

test("a mirrored edit keeps what belongs to the other field", () => {
  const home = (label: string) => form("urn:home", field("<urn:city>", [{ term: text("Oslo") }], { label }));
  const note = (reifier: string) => form(reifier, field("<urn:by>", [{ term: text("Bo") }]));
  const value = (label: string): FormValue => ({
    term: iri("urn:home"), nested: home(label), annotations: [note("urn:r1"), note("urn:r2")],
  });
  const stored = form("urn:a", field("<urn:p>", [value("City")]), field("<urn:p>", [value("Town")]),
    field("<urn:work>", [{ term: iri("urn:home"), nested: home("Place") }]));
  const first = (form: FormDescription) => form.groups[0].fields.map((field) => field.values[0]);

  // The same node is a part in three places, each with the fields of its own shape.
  const moved = mirrorEdit(stored, edit(stored, 0, ([old]) => [{
    ...old, nested: edit(old.nested!, 0, ([city]) => [withTerm(city, text("Bergen"))]),
  }]));
  assert.deepEqual(first(moved).map((value) => value.nested && valuesOf(value.nested)),
    [[["Bergen"]], [["Bergen"]], [["Bergen"]]]);
  assert.deepEqual(first(moved).map((value) => value.nested?.groups[0].fields[0].label), ["City", "Town", "Place"]);

  const signed = mirrorEdit(stored, edit(stored, 1, ([old]) => [{
    ...old, annotations: old.annotations!.slice(1),
  }]));
  assert.deepEqual(first(signed).map((value) => value.annotations?.map(({ focus }) => focus.value)),
    [["urn:r2"], ["urn:r2"], undefined]);

  // An annotation can go while the control of its value is empty.
  const cleared = mirrorEdit(stored, edit(stored, 0, ([old]) => [withTerm(old, iri(""))]));
  const unsigned = mirrorEdit(cleared, edit(cleared, 0, ([old]) => [{ ...old, annotations: old.annotations!.slice(1) }]));
  const refilled = mirrorEdit(unsigned, edit(unsigned, 0, ([old]) => [withTerm(old, iri("urn:new"))]));
  assert.deepEqual(first(refilled).slice(0, 2).map((value) => [value.term.value, value.annotations?.length]),
    [["urn:new", 1], ["urn:new", 1]]);

  // A part can be the node that annotates its own value. It stays when the annotation goes.
  const own = { ...value("City"), annotations: [note("urn:home")] };
  const twice = form("urn:a", field("<urn:p>", [own]), field("<urn:p>", [own]));
  const partOnly = mirrorEdit(twice, edit(twice, 0, ([old]) => [{ ...old, annotations: [] }]));
  assert.deepEqual(first(partOnly).map((value) => [value.nested?.focus.value, value.annotations]),
    [["urn:home", []], ["urn:home", []]]);

  // A created node brings the class that the edited field offers, and no other field may offer it.
  const node = { kind: "bnode", value: "new-1" } as const;
  const created = mirrorEdit(stored, edit(stored, 0, ([old]) => [
    { ...withTerm(old, node), instance_of: iri("urn:C"), nested: form("urn:x") },
  ]));
  const other = first(created)[1];
  assert.deepEqual([other.term, other.instance_of, other.nested], [node, undefined, undefined]);
  assert.equal(other.annotations?.length, 2, "annotations stay with a replaced value");
  assert.equal(mirrorEdit(stored, stored), stored);
});

test("dirty compares values, not their order or empty rows", () => {
  const stored = form("urn:a", field("<urn:p>", [{ term: text("1") }, { term: text("2") }]));
  const reordered = form("urn:a", field("<urn:p>", [
    { term: text("2") }, { term: text("1") }, { term: text(""), placeholder: true },
  ]));
  assert.equal(isDirty(stored, reordered, NO_CHANGES), false);
  assert.equal(isDirty(stored, stored, { added: [triple("x")], removed: [] }), true);
  assert.equal(isDirty(stored, form("urn:a", field("<urn:p>", [{ term: text("1") }])), NO_CHANGES), true);
  assert.equal(sameValues(stored, reordered), false, "an empty row is a value to sameValues");
  const typed = { ...text("1"), datatype: "urn:dt" };
  assert.equal(sameValues(
    form("urn:a", field("<urn:p>", [{ term: text("1") }])),
    form("urn:a", field("<urn:p>", [{ term: typed }])),
  ), false);
});

test("a review updates the validation and leaves what is being typed alone", () => {
  const nested = (hints?: ValidationHint[]) => ({
    term: iri("urn:home"),
    nested: form("urn:home", field("<urn:city>", [], { validation: hints })),
  });
  const draft = form("urn:a", field("<urn:p>", [{ term: text("typing"), placeholder: true }], {
    validation: [hint()],
  }), field("<urn:q>", [{ term: text(""), placeholder: true }, nested()]));
  const reviewed = form("urn:a", field("<urn:p>", []), field("<urn:q>", [nested([hint()])]));
  reviewed.validation = [hint(undefined, "Warning")];

  const merged = withValidation(draft, reviewed);
  assert.equal(merged.groups[0].fields[0].validation, undefined);
  assert.deepEqual(merged.groups[0].fields[0].values, draft.groups[0].fields[0].values);
  assert.equal(hintsOf(merged).length, 2);
  assert.equal(validationSummary(merged), "2 validation problems: this resource, <urn:city>.");
  assert.equal(validationSummary(form("urn:a")), "No validation problems.");
});

test("a hint about one value marks that control; one about the field marks all", () => {
  const values = [{ term: text("a") }, { term: text("b") }];
  const marked = (about?: TermRef) => {
    const target = field("<urn:p>", values, { validation: [hint(about)] });
    return values.map((value) => hintsForValue(target, value).length);
  };
  assert.deepEqual(marked(text("b")), [0, 1]);
  assert.deepEqual(marked(), [1, 1]);
  assert.deepEqual(marked(text("gone")), [1, 1], "a hint is never dropped");
});

test("composed changes end as the later ones say", () => {
  const first = { added: [triple("typo")], removed: [triple("old")] };
  const repair = { added: [triple("fixed")], removed: [triple("typo")] };
  const undo = { added: [triple("old")], removed: [triple("fixed")] };
  const repaired = composeChanges(first, repair);
  assert.deepEqual(repaired.added, [triple("fixed")]);
  assert.deepEqual(repaired.removed, [triple("old"), triple("typo")]);
  assert.deepEqual(composeChanges(repaired, undo).added, [triple("old")]);
});

test("only a created node with a declared shape asks for its sub-form", () => {
  const node = (value: string, shaped: boolean) => form("urn:a", field("<urn:p>",
    [{ term: { kind: "bnode", value } }],
    { constraints: shaped ? { node_shape: iri("urn:Shape") } : {} }));
  assert.equal(needsRederive(node("new-1", true)), true);
  assert.equal(needsRederive(node("new-1", false)), false);
  assert.equal(needsRederive(node("b0", true)), false);
});

test("latestOnly runs one request at a time and reports only the newest", async () => {
  const started: number[] = [];
  const finish: (() => void)[] = [];
  const seen: number[] = [];
  let settle = () => {};
  const settled = new Promise<void>((resolve) => { settle = resolve; });
  const request = latestOnly<number, number>(
    (input) => new Promise((resolve) => {
      started.push(input);
      finish.push(() => resolve(input));
    }),
    (result) => {
      if ("output" in result) seen.push(result.output);
      settle();
    },
  );
  request(1); request(2); request(3);
  assert.deepEqual(started, [1]);
  finish[0]();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, [1, 3], "the overtaken request never starts");
  finish[1]();
  await settled;
  assert.deepEqual(seen, [3]);

  request(4);
  request(null);
  finish[2]();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, [3], "a cancelled request is not reported");
});

test("only a single forward predicate can be edited", () => {
  assert.equal(isWritable(field("<urn:p>", [])), true);
  assert.equal(isWritable(field("<urn:p>", [], { inverse: true })), false);
  assert.equal(isWritable(field("<urn:p>/<urn:q>", [])), false);
  assert.equal(isWritable(field("<urn:p>", [], { editable: false })), false);
});

test("a date-time control keeps the zone of the value it edits", () => {
  assert.equal(dateTimeLexical("2026-01-02T03:04", "2025-01-01T00:00:00Z"), "2026-01-02T03:04:00Z");
  assert.equal(dateTimeLexical("2026-01-02T03:04:05", "2025-01-01T00:00:00+01:00"), "2026-01-02T03:04:05+01:00");
  assert.equal(dateTimeLexical("2026-01-02T03:04", ""), "2026-01-02T03:04:00");
  assert.equal(dateTimeLexical("", "2025-01-01T00:00:00Z"), "");
});

test("clearing the language gives plain text only where the shape takes it", () => {
  const xsdString = "http://www.w3.org/2001/XMLSchema#string";
  const tagged = { ...text("hei"), datatype: "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString", language: "no" };
  const both = field("<urn:p>", [], { constraints: { datatype: [xsdString] } });
  assert.deepEqual(withLanguage(tagged, "", both), text("hei"));
  assert.equal(withLanguage(tagged, "", field("<urn:p>", [])).language, "");
  assert.equal(withLanguage(text("hei"), "no", both).language, "no");
});

test("the parser takes every way a shape can apply, and checks suggestions", () => {
  const base = { ...form("urn:a", field("<urn:p>", [])) };
  for (const via of ["target-subjects-of", "target-objects-of"]) {
    const json = JSON.stringify({ ...base, shapes: [{ shape: iri("urn:S"), via }] });
    assert.equal(parseFormDescription(json).shapes[0].via, via);
  }
  const suggestion = { kind: "remove-value", message: "Remove", changes: { added: [] } };
  const bad = { ...base, validation: [{ ...hint(), suggestions: [suggestion] }] };
  assert.throws(() => parseFormDescription(JSON.stringify(bad)), /suggestions\[0\]\.changes\.removed/);
});

test("annotations stay with a value that is edited, are sent, and make a draft dirty", () => {
  const source = (value: FormValue) => form("urn:r", field("<urn:source>", [value]));
  const value: FormValue = {
    term: text("100"), label: "old", annotations: [source({ term: text("HR") })],
  };
  const typed = withTerm(value, text("120"));
  assert.equal(typed.annotations?.length, 1);
  assert.equal("label" in typed, false);

  const draft = (sourceValue: FormValue) =>
    form("urn:a", field("<urn:p>", [{ ...value, annotations: [source(sourceValue)] }]));
  const stored = draft({ term: text("HR") });
  assert.equal(isDirty(stored, draft({ term: text("HR") }), NO_CHANGES), false);
  assert.equal(isDirty(stored, draft({ term: text("me") }), NO_CHANGES), true);
  const without = form("urn:a", field("<urn:p>", [{ term: text("100") }]));
  assert.equal(isDirty(stored, without, NO_CHANGES), true);
  const sent = submittable(draft({ term: text(""), placeholder: true }));
  assert.deepEqual(sent.groups[0].fields[0].values[0].annotations?.[0].groups[0].fields[0].values, []);
});

test("a new annotation asks for the fields of its shape, once", () => {
  const annotated = (annotation: FormDescription) =>
    form("urn:a", field("<urn:p>", [{ term: text("1"), annotations: [annotation] }]));
  const annotation = newAnnotation();
  assert.equal(needsRederive(annotated(annotation)), true);
  assert.equal(needsRederive(annotated({ ...annotation, shape: iri("urn:S") })), false);
  assert.notEqual(newAnnotation().focus.value, annotation.focus.value);
});

test("a review updates labels, computed values and the hints in annotations", () => {
  const annotation = (extra: Partial<FormField>) => form("urn:r", field("<urn:source>", [], extra));
  const draft = form("urn:a", field("<urn:p>", [
    { term: iri("urn:b"), annotations: [annotation({})] },
  ], { computed: { values: [{ term: text("old") }] } }));
  const reviewed: FormDescription = {
    ...form("urn:a", field("<urn:p>", [
      { term: iri("urn:b"), label: "Bob", annotations: [annotation({ validation: [hint()] })] },
    ], { computed: { values: [{ term: text("new") }] } })),
    label: "Alice",
  };
  const shown = withValidation(draft, reviewed);
  assert.equal(shown.label, "Alice");
  assert.equal(shown.groups[0].fields[0].values[0].label, "Bob");
  assert.equal(shown.groups[0].fields[0].computed?.values[0].term.value, "new");
  assert.deepEqual(hintsOf(shown).map(({ label }) => label), ["<urn:source>"]);
});

test("a base direction needs a language, and is part of the term", () => {
  const plain = field("<urn:p>", []);
  const hebrew = withDirection(withLanguage(text("shalom"), "he", plain), "rtl");
  assert.equal(hebrew.datatype, "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString");
  assert.equal(languageTag(hebrew), "@he--rtl");
  assert.equal(withLanguage(hebrew, "ar", plain).direction, "rtl");
  const none = withDirection(hebrew, undefined);
  assert.equal("direction" in none, false);
  assert.notEqual(termKey(none), termKey(hebrew));
  assert.notEqual(termKey(withDirection(hebrew, "ltr")), termKey(hebrew));
  assert.equal("direction" in withLanguage(hebrew, "", plain), false);
});

test("the parser checks what surrounds a value", () => {
  const parse = (value: object, extra: object = {}) => parseFormDescription(JSON.stringify(
    form("urn:a", field("<urn:p>", [{ term: text("1"), ...value }], extra))));
  assert.throws(() => parse({ annotations: [{}] }), /values\[0\]\.annotations\[0\]\.focus/);
  assert.throws(() => parse({ term: { ...text("1"), direction: "up" } }), /values\[0\]\.term/);
  assert.throws(() => parse({ term: { ...text("1"), language: "en", direction: "up" } }), /values\[0\]\.term/);
  assert.throws(() => parse({}, { computed: {} }), /computed\.values/);
  assert.throws(() => parse({}, { instantiable: { classes: [{}] } }), /classes\[0\]\.class/);
  parse({ annotations: [form("urn:r")], label: "One", instance_of: iri("urn:C") },
    { computed: { values: [], error: "no" }, annotation_shape: iri("urn:S"),
      instantiable: { classes: [{ class: iri("urn:C"), label: "C" }] } });
});

test("a reordered annotation or computed list leaves the same form", () => {
  const original = form("urn:a", field("<urn:p>", [{
    term: iri("urn:b"), label: "B", annotations: [form("urn:r1"), form("urn:r2")],
  }], { computed: { values: [{ term: text("1") }, { term: text("2") }] } }));
  const changed = structuredClone(original);
  const shown = changed.groups[0].fields[0];
  shown.values[0].annotations?.reverse();
  shown.computed?.values.reverse();
  assert.equal(isDirty(original, changed, NO_CHANGES), false);
  assert.equal(sameValues(original, changed), true);
  shown.values[0].label = "Changed";
  assert.equal(sameValues(original, changed), false);
  shown.values[0].label = "B";
  shown.computed = { values: [{ term: text("3") }] };
  assert.equal(sameValues(original, changed), false);
  assert.equal(isDirty(original, changed, NO_CHANGES), false);
  assert.equal(sameValues(original, { ...original, label: "New label" }), false);
  assert.equal(sameValues(form("urn:a"), form("urn:a", field("<urn:p>", []))), false);
});

test("a part and an annotation on the same node keep their own results", () => {
  const description = (nested: FormDescription, annotation: FormDescription) =>
    form("urn:a", field("<urn:p>", [{ term: iri("urn:b"), nested, annotations: [annotation] }]));
  const draft = description(form("urn:b"), form("urn:b"));
  const reviewed = description(
    { ...form("urn:b"), label: "Part" },
    { ...form("urn:b"), label: "Source", validation: [hint()] },
  );
  const value = withValidation(draft, reviewed).groups[0].fields[0].values[0];
  assert.equal(value.nested?.label, "Part");
  assert.equal(value.annotations?.[0].label, "Source");
  assert.deepEqual(value.annotations?.[0].validation, [hint()]);
});

test("a direction belongs to a language-tagged literal", () => {
  for (const term of [{ ...iri("urn:a"), direction: "rtl" }, { ...text("A"), direction: "ltr" }]) {
    const malformed = form("urn:a", field("<urn:p>", [{ term: text("A") }]));
    Object.assign(malformed.groups[0].fields[0].values[0], { term });
    assert.throws(() => parseFormDescription(JSON.stringify(malformed)), /values\[0\]\.term/);
  }
});

test("a new named part needs the fields of its shape too", () => {
  const draft = (value: FormValue) => form("urn:a", field("<urn:p>", [value], {
    constraints: { node_shape: iri("urn:S") },
  }));
  const part = { term: iri("urn:new"), instance_of: iri("urn:C") };
  assert.equal(needsRederive(draft(part)), true);
  assert.equal(needsRederive(draft({ ...part, nested: form("urn:new") })), false);
  assert.equal(needsRederive(draft({ term: iri("urn:existing") })), false);
});

test("editing minutes keeps the hidden seconds, fractions and zone", () => {
  for (const suffix of [":35.5Z", ":03.1200-07:30", ":52"]) {
    assert.equal(dateTimeLexical("2026-01-03T11:20", "2026-01-02T10:20" + suffix), "2026-01-03T11:20" + suffix);
  }
});

test("typing the original IRI back restores its sub-form and clears the edit", () => {
  const home = { term: iri("urn:home"), label: "Home", nested: form("urn:home", field("<urn:city>", [{ term: text("Oslo") }])) };
  const stored = form("urn:a", field("<urn:p>", [home]));
  const changed = withTerm(withTerm(home, iri("urn:hom")), iri("urn:house"));
  const draft = form("urn:a", field("<urn:p>", [changed]));
  const checked = withValidation(draft, structuredClone(draft));
  const restored = withTerm(checked.groups[0].fields[0].values[0], home.term);
  assert.deepEqual(restored, home);
  assert.equal(isDirty(stored, form("urn:a", field("<urn:p>", [restored])), NO_CHANGES), false);
});

test("a repair that cancels a draft addition does not ask to delete it from the store", () => {
  const first = { added: [triple("draft")], removed: [triple("stored")] };
  const repair = { added: [triple("fixed")], removed: [triple("draft")] };
  assert.deepEqual(composeChanges(first, repair, true), { added: [triple("fixed")], removed: [triple("stored")] });
});
