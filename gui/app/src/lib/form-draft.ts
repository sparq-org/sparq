// The state behind an edited form: pure functions over the host's FormDescription. The host
// validates, previews and writes every edit (crates/sparq-forms `review`); this module only
// keeps the draft, and hands it over in the form the host expects.
import {
  assertChangeSet,
  assertDescription,
  subForms,
  termKey,
  type ChangeSet,
  type FormDescription,
  type FormField,
  type FormValue,
  type TermRef,
  type TripleRef,
  type ValidationHint,
} from "./form-description.js";
import { isWritable } from "./form-render-model.js";

/** A hand-off to the resource already on screen leaves even the shape selection alone. */
export function formLeaveDecision(dirty: boolean, focus?: TermRef, incomingIri?: string) {
  if (focus?.kind === "iri" && focus.value === incomingIri) return "stay";
  return dirty ? "ask" : "open";
}

/** Named graphs that hold working copies of forms. */
export const FORM_DRAFT_GRAPH_PREFIX = "urn:sparq:form-draft:";

export function isFormDraftGraph(graph: string): boolean {
  return graph.startsWith(FORM_DRAFT_GRAPH_PREFIX);
}

export function newFormDraftGraph(): string {
  return `${FORM_DRAFT_GRAPH_PREFIX}${crypto.randomUUID()}`;
}

/** An annotation this draft creates. The host gives it the fields of its shape. */
export function newAnnotation(): FormDescription {
  return { focus: newBlankNode(), mode: "edit", shapes: [], groups: [] };
}

/** A label for a blank node this draft creates. */
export function newBlankNode(): TermRef {
  return { kind: "bnode", value: `new-${crypto.randomUUID()}` };
}

export const NO_CHANGES: ChangeSet = { added: [], removed: [] };

export interface FormRefusal {
  reason: string;
  message: string;
  path?: string;
}

export interface FormViolation {
  focus: TermRef;
  path?: string;
  value?: TermRef;
  source_shape: TermRef;
  source_component: string;
  severity: string;
  message: string;
}

/** TypeScript mirror of `sparq_forms::Review`. */
export interface FormReview {
  description: FormDescription;
  changes: ChangeSet;
  outside: ChangeSet;
  update?: string;
  refusals?: FormRefusal[];
  unavailable?: { label: string; value?: string }[];
  notes?: string[];
  guard?: {
    passes: boolean;
    new: FormViolation[];
    remaining: number;
    resolved: number;
    unchecked?: string[];
  };
  working_copy?: { save: string; apply?: string; discard: string };
}

/** Parses the exact JSON emitted for `sparq_forms::Review`. */
export function parseFormReview(json: string): FormReview {
  const value = JSON.parse(json) as FormReview;
  if (typeof value !== "object" || value === null) throw new Error("Review must be a JSON object");
  assertDescription(value.description, "Review.description");
  assertChangeSet(value.changes, "Review.changes");
  assertChangeSet(value.outside, "Review.outside");
  if (value.update !== undefined && typeof value.update !== "string") {
    throw new Error("Review.update must be a string");
  }
  return value;
}

function mapFields(
  form: FormDescription,
  map: (field: FormField, group: number, index: number) => FormField,
): FormDescription {
  return {
    ...form,
    groups: form.groups.map((group, g) => ({
      ...group,
      fields: group.fields.map((field, f) => map(field, g, f)),
    })),
  };
}

function mapSubForms(
  value: FormValue,
  map: (form: FormDescription) => FormDescription,
): FormValue {
  return {
    ...value,
    ...(value.nested ? { nested: map(value.nested) } : {}),
    ...(value.annotations ? { annotations: value.annotations.map(map) } : {}),
  };
}

// Object spreads keep this during validation, but JSON sent to the host omits it.
const original = Symbol("original form value");
type DraftValue = FormValue & { [original]?: FormValue };

/**
 * A value whose control holds nothing. Clearing a control means "no value", as in other DASH
 * editors, rather than an empty string or an invalid empty IRI.
 */
export function withTerm(value: DraftValue | undefined, term: TermRef): FormValue {
  const next: DraftValue = { ...value, term };
  delete next.placeholder;
  // What describes the old node goes with it. Annotations stay: they are shown at this
  // value, and the host makes them annotate whatever it is when the form is committed.
  if (value && termKey(value.term) !== termKey(term)) {
    const prior = value[original] ?? value;
    if (termKey(prior.term) === termKey(term)) {
      const restored = { ...prior };
      if (value.annotations) restored.annotations = value.annotations;
      else delete restored.annotations;
      return restored;
    }
    if (prior.nested || prior.label || prior.instance_of) next[original] = prior;
    delete next.nested;
    delete next.label;
    delete next.instance_of;
  }
  return term.value === "" ? { ...next, placeholder: true } : next;
}

/** What one edit did to the rows of a field. */
interface RowEdit {
  field: FormField;
  subject: string;
  /** The row in `from` became the one in `to`; without one of them, it is new or gone. */
  rows: { index: number; from?: FormValue; to?: FormValue }[];
  /** Annotations that were taken off a value, by value and annotation. */
  dropped: { value: string; annotation: string }[];
}

/**
 * `next` with its last edit made in every field that shows the same values as the edited one:
 * property shapes can share a path, and a node can be shown as a part in two places. Without
 * this, the other field would keep the old value until the form is derived again.
 */
export function mirrorEdit(previous: FormDescription, next: FormDescription): FormDescription {
  const edits: RowEdit[] = [];
  collectEdits(previous, next, edits);
  return edits.length === 0 ? next : withEdits(next, edits);
}

/** Relies on an edit leaving every object alone that it does not change. */
function collectEdits(previous: FormDescription, next: FormDescription, edits: RowEdit[]): void {
  next.groups.forEach((group, g) => group.fields.forEach((field, f) => {
    const old = previous.groups[g]?.fields[f];
    if (!old || old === field || old.path !== field.path) return;
    const edit: RowEdit = { field, subject: termKey(next.focus), rows: [], dropped: [] };
    const gone = old.values.filter((value) => !field.values.includes(value));
    const added = field.values.filter((value) => !old.values.includes(value));
    if (gone.length === 1 && added.length === 1) {
      const [from] = gone;
      const [to] = added;
      if (sameRow(from, to)) {
        const value = termKey(to.term);
        if (from.nested && to.nested) collectEdits(from.nested, to.nested, edits);
        for (const form of from.annotations ?? []) {
          const annotation = termKey(form.focus);
          const same = to.annotations?.find((other) => termKey(other.focus) === annotation);
          if (same) collectEdits(form, same, edits);
          else edit.dropped.push({ value, annotation });
        }
      } else {
        edit.rows.push({ index: old.values.indexOf(from), from, to });
      }
    } else {
      for (const from of gone) edit.rows.push({ index: old.values.indexOf(from), from });
      for (const to of added) edit.rows.push({ index: field.values.indexOf(to), to });
    }
    if (edit.rows.length + edit.dropped.length > 0) edits.push(edit);
  }));
}

function sameRow(a: FormValue, b: FormValue): boolean {
  return !a.placeholder === !b.placeholder && termKey(a.term) === termKey(b.term);
}

function withEdits(form: FormDescription, edits: RowEdit[]): FormDescription {
  const subject = termKey(form.focus);
  return mapFields(form, (field) => {
    const values = edits
      .filter((edit) => edit.field !== field && edit.subject === subject &&
        edit.field.path === field.path && isWritable(field))
      .reduce((rows, edit) => withRows(rows, edit), field.values);
    return { ...field, values: values.map((value) => mapSubForms(value, (sub) => withEdits(sub, edits))) };
  });
}

function withRows(values: FormValue[], edit: RowEdit): FormValue[] {
  const next = values.map((value) => {
    const dropped = edit.dropped.filter((drop) => drop.value === termKey(value.term));
    return dropped.length === 0 ? value : {
      ...value,
      annotations: value.annotations?.filter((annotation) =>
        !dropped.some((drop) => drop.annotation === termKey(annotation.focus))),
    };
  });
  for (const { index, from, to } of edit.rows) {
    const at = !from ? -1
      : next[index] && sameRow(next[index], from) ? index
        : next.findIndex((value) => sameRow(value, from));
    if (at >= 0) next.splice(at, 1, ...(to ? [withTerm(next[at], to.term)] : []));
    // Only the term: a sub-form or a class belongs to the shape of the edited field. Two rows
    // of the edited field can hold the same value, and then two do here: the next edit changes
    // one of them, and the other must stay.
    else if (to && !to.placeholder && count(next, to) < count(edit.field.values, to)) next.push({ term: to.term });
  }
  return next;
}

function count(values: FormValue[], row: FormValue): number {
  return values.filter((value) => sameRow(value, row)).length;
}

/** The draft without rows that have no value: what the host reviews. */
export function submittable(form: FormDescription): FormDescription {
  return mapFields(form, (field) => ({
    ...field,
    values: field.values
      .filter((value) => !value.placeholder)
      .map((value) => mapSubForms(value, submittable)),
  }));
}

/** Whether the draft, or a change outside its fields, differs from the stored form. */
export function isDirty(stored: FormDescription, draft: FormDescription, patch: ChangeSet): boolean {
  return patch.added.length + patch.removed.length > 0 ||
    valueRows(stored).join("\n") !== valueRows(submittable(draft)).join("\n");
}

/** Whether two derivations show the same values, whatever their order. */
export function sameValues(a: FormDescription, b: FormDescription): boolean {
  return valueRows(a, true).join("\n") === valueRows(b, true).join("\n");
}

// Labels and computed values can signal a stale form, but are never edits.
function valueRows(form: FormDescription, display = false): string[] {
  const rows: string[] = [];
  if (display) rows.push(JSON.stringify([termKey(form.focus), form.shape && termKey(form.shape), form.label]));
  for (const field of form.groups.flatMap((group) => group.fields)) {
    if (display) {
      const computed = field.computed?.values.map(({ term, label }) => JSON.stringify([termKey(term), label]));
      rows.push(JSON.stringify([field.path, field.property_shape && termKey(field.property_shape), computed?.sort()]));
    }
    for (const value of field.values) {
      const annotations = (value.annotations ?? []).map((annotation) =>
        JSON.stringify([termKey(annotation.focus), valueRows(annotation, display)])).sort();
      rows.push(JSON.stringify([
        field.path, termKey(value.term), display ? value.label : undefined,
        value.nested && valueRows(value.nested, display), annotations,
      ]));
    }
  }
  return rows.sort();
}

/**
 * The draft with the validation, labels and computed values of a review of it. The review's own
 * values are not taken over: a control must not change under the cursor, and rows without a value
 * are only in the draft.
 */
export function withValidation(draft: FormDescription, reviewed: FormDescription): FormDescription {
  const merged = mapFields(draft, (field, g, f) => {
    const other = reviewed.groups[g]?.fields[f];
    if (!other || other.path !== field.path) return field;
    return {
      ...field,
      validation: other.validation,
      computed: other.computed,
      values: field.values.map((value) => {
        const match = other.values.find((candidate) => termKey(candidate.term) === termKey(value.term));
        if (!match) return value;
        return mapSubForms({ ...value, label: match.label }, (form) => {
          const same = form === value.nested ? match.nested
            : match.annotations?.find((candidate) => termKey(candidate.focus) === termKey(form.focus));
          return same ? withValidation(form, same) : form;
        });
      }),
    };
  });
  return { ...merged, label: reviewed.label, validation: reviewed.validation };
}

/** A created node or annotation whose fields only the host can derive. */
export function needsRederive(form: FormDescription): boolean {
  return form.groups.flatMap((group) => group.fields).some((field) =>
    field.values.some((value) =>
      (value.annotations ?? []).some((annotation) => !annotation.shape && isNew(annotation.focus)) ||
      (!value.nested && !!field.constraints.node_shape && (!!value.instance_of || isNew(value.term))) ||
      subForms(value).some(needsRederive)));
}

function isNew(term: TermRef): boolean {
  return term.kind === "bnode" && term.value.startsWith("new-");
}

export interface PlacedHint {
  hint: ValidationHint;
  /** The field's label, or null for a result about the resource as a whole. */
  label: string | null;
}

/** Every validation result in the form, including its nested forms and annotations. */
export function hintsOf(form: FormDescription): PlacedHint[] {
  return [
    ...(form.validation ?? []).map((hint) => ({ hint, label: null })),
    ...form.groups.flatMap((group) => group.fields).flatMap((field) => [
      ...(field.validation ?? []).map((hint) => ({ hint, label: field.label })),
      ...field.values.flatMap((value) => subForms(value).flatMap(hintsOf)),
    ]),
  ];
}

const VIOLATION = "http://www.w3.org/ns/shacl#Violation";

export function isViolation(hint: ValidationHint): boolean {
  return hint.severity === VIOLATION;
}

/** What the live region announces after a review. */
export function validationSummary(form: FormDescription): string {
  const hints = hintsOf(form);
  if (hints.length === 0) return "No validation problems.";
  const labels = [...new Set(hints.map(({ label }) => label ?? "this resource"))];
  return `${hints.length} validation ${hints.length === 1 ? "problem" : "problems"}: ${labels.join(", ")}.`;
}

/** The hints a control shows: those about its value, and those about the field as a whole. */
export function hintsForValue(field: FormField, value: FormValue): ValidationHint[] {
  return (field.validation ?? []).filter((hint) => {
    const about = hint.value && termKey(hint.value);
    return about === undefined || value.placeholder ||
      about === termKey(value.term) ||
      !field.values.some((other) => !other.placeholder && termKey(other.term) === about);
  });
}

function tripleKey(triple: TripleRef): string {
  return JSON.stringify([termKey(triple.subject), triple.predicate, termKey(triple.object)]);
}

/** `first` followed by `next`: where the two disagree, `next` decides. */
export function composeChanges(first: ChangeSet, next: ChangeSet, firstIsDelta = false): ChangeSet {
  const merge = (own: TripleRef[], undone: TripleRef[], more: TripleRef[]) => {
    const drop = new Set(undone.map(tripleKey));
    const out = new Map(own.filter((t) => !drop.has(tripleKey(t))).map((t) => [tripleKey(t), t]));
    for (const triple of more) out.set(tripleKey(triple), triple);
    return [...out.values()];
  };
  // The host's outside changes are relative to the store. Cancelling one
  // of those additions must not request removal of a nonexistent triple.
  const added = new Set(firstIsDelta ? first.added.map(tripleKey) : []);
  return {
    added: merge(first.added, next.removed, next.added),
    removed: merge(first.removed, next.added, next.removed.filter((t) => !added.has(tripleKey(t)))),
  };
}

/**
 * Runs one request at a time and only ever the latest one next, so typing never queues a
 * review per keystroke. `done` is skipped for a result that a newer request has overtaken.
 */
export function latestOnly<Input, Output>(
  run: (input: Input) => Promise<Output>,
  done: (result: { output: Output } | { error: unknown }, input: Input) => void,
): (input: Input | null) => void {
  let running = false;
  let wanted = 0;
  let next: { input: Input } | null = null;
  const pump = async () => {
    running = true;
    while (next) {
      const { input } = next;
      const ticket = wanted;
      next = null;
      const result = await run(input).then(
        (output) => ({ output }),
        (error: unknown) => ({ error }),
      );
      if (ticket === wanted) done(result, input);
    }
    running = false;
  };
  // A null request cancels: whatever is running is stale by the time it returns.
  return (input) => {
    wanted += 1;
    next = input === null ? null : { input };
    if (next && !running) void pump();
  };
}
