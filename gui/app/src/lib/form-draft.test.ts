import { test } from "node:test";
import assert from "node:assert/strict";

import {
  composeChanges,
  formLeaveDecision,
  hintsForValue,
  hintsOf,
  isDirty,
  latestOnly,
  needsRederive,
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
import { parseFormDescription } from "./form-description.js";
import { dateTimeLexical, isWritable, withLanguage } from "./form-render-model.js";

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
